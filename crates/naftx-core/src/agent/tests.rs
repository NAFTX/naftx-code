//! The engine driving a scripted agent.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::fake::{Behaviour, FakeAgent};
use super::{
    AgentChange, AgentKind, AgentState, ModePreset, PlanStatus, ToolContent, ToolKind, ToolStatus,
    TurnOutcome,
};
use crate::daemon::{Engine, EngineEvent};
use crate::db::Role;
use crate::handoff::{FOOTER, HEADER};
use crate::pty::{SessionEvent, SessionInterface};
use crate::worktree::tests::init_repo;
use crate::{CoreError, db};

struct Fixture {
    home: tempfile::TempDir,
    _project: tempfile::TempDir,
    agent: FakeAgent,
    engine: Engine,
    events: Receiver<EngineEvent>,
    thread: String,
}

fn fixture(behaviour: Behaviour) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_repo(project.path());
    let agent = FakeAgent::new(behaviour);
    let engine = Engine::open_with(home.path(), Arc::new(agent.clone())).unwrap();
    engine.trust_project(project.path()).unwrap();
    let events = engine.subscribe();
    let thread = engine.create_thread("t", project.path()).unwrap().id;
    Fixture {
        home,
        _project: project,
        agent,
        engine,
        events,
        thread,
    }
}

impl Fixture {
    fn start(&self) -> String {
        self.start_as(AgentKind::Claude)
    }

    fn start_as(&self, agent: AgentKind) -> String {
        self.engine.start_agent(&self.thread, agent).unwrap().id
    }

    /// Sends a prompt and waits for its turn to end.
    fn turn(&mut self, session: &str, text: &str) -> TurnOutcome {
        self.engine.prompt_agent(session, text).unwrap();
        self.turn_end()
    }

    /// Waits for an event, failing the test if it never arrives.
    fn wait_for<T>(&mut self, mut pick: impl FnMut(EngineEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.events.try_recv() {
                Ok(event) => {
                    if let Some(found) = pick(event) {
                        return found;
                    }
                }
                Err(TryRecvError::Empty) => {
                    assert!(Instant::now() < deadline, "the event never arrived");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("event stream failed: {err}"),
            }
        }
    }

    fn turn_end(&mut self) -> TurnOutcome {
        self.wait_for(|event| match event {
            EngineEvent::Agent(update) => match update.change {
                AgentChange::TurnEnded { outcome, .. } => Some(outcome),
                _ => None,
            },
            _ => None,
        })
    }

    fn state_when(&self, session: &str, ready: impl Fn(&AgentState) -> bool) -> AgentState {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = self.engine.agent_state(session).unwrap();
            if ready(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "state never reached: {state:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn transcript(&self) -> Vec<(Role, String)> {
        let messages = self.engine.messages(&self.thread).unwrap();
        messages.into_iter().map(|m| (m.role, m.body)).collect()
    }
}

fn said(role: Role, body: &str) -> (Role, String) {
    (role, body.to_owned())
}

#[test]
fn starts_in_ask_mode_and_saves_the_conversation() {
    let mut f = fixture(Behaviour::Normal);
    let info = f.engine.start_agent(&f.thread, AgentKind::Claude).unwrap();
    assert_eq!(info.interface, SessionInterface::Agent);
    assert_eq!(info.program, "claude");
    assert!(info.worktree_path.contains(&f.thread));
    assert_eq!(
        f.engine.start_agent(&f.thread, AgentKind::Claude).unwrap(),
        info
    );
    assert_eq!(f.engine.list_sessions(), std::slice::from_ref(&info));
    let mode = f.agent.received("session/set_config_option");
    assert_eq!(mode.len(), 1);
    assert_eq!(
        (&mode[0]["configId"], &mode[0]["value"]),
        (&"mode".into(), &"default".into())
    );
    let settings = f.engine.agent_state(&info.id).unwrap().settings;
    assert_eq!(settings.mode.as_deref(), Some("default"));
    assert_eq!(settings.modes.len(), 4);
    assert_eq!(settings.model(), Some("small"));

    f.engine.prompt_agent(&info.id, "hi").unwrap();
    assert_eq!(f.turn_end(), TurnOutcome::Completed);
    assert_eq!(
        f.transcript(),
        [said(Role::User, "hi"), said(Role::Agent, "Hello, world.")]
    );
    let state = f.engine.agent_state(&info.id).unwrap();
    assert!(!state.busy);
    assert!(state.text.is_empty());
}

#[test]
fn nothing_runs_until_a_person_approves() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    f.engine.prompt_agent(&session, "edit").unwrap();
    let state = f.state_when(&session, |state| !state.permissions.is_empty());
    let prompt = &state.permissions[0];
    assert_eq!(prompt.title, "Write notes.txt");
    assert_eq!(prompt.detail, "echo hi > notes.txt");
    assert_eq!(state.tools[0].status, ToolStatus::Pending);
    assert!(state.busy);
    assert!(f.agent.received("answer").is_empty());
    assert!(matches!(
        f.engine.prompt_agent(&session, "again"),
        Err(CoreError::Busy)
    ));
    assert!(matches!(
        f.engine
            .respond_permission(&session, &prompt.id, "invented"),
        Err(CoreError::Invalid(_))
    ));

    f.engine
        .respond_permission(&session, &prompt.id, "yes")
        .unwrap();
    assert!(matches!(
        f.engine.respond_permission(&session, &prompt.id, "yes"),
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(f.turn_end(), TurnOutcome::Completed);
    assert_eq!(f.agent.received("answer")[0]["outcome"]["optionId"], "yes");
    assert_eq!(
        f.transcript(),
        [
            said(Role::User, "edit"),
            said(Role::Agent, "I will edit."),
            said(Role::System, "✓ Write notes.txt"),
            said(Role::Agent, "Done."),
        ]
    );
}

#[test]
fn cancelling_refuses_pending_approvals_and_keeps_the_session() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    f.engine.prompt_agent(&session, "edit").unwrap();
    f.state_when(&session, |state| !state.permissions.is_empty());

    f.engine.cancel_turn(&session).unwrap();
    assert_eq!(f.turn_end(), TurnOutcome::Cancelled);
    assert_eq!(
        f.agent.received("answer")[0]["outcome"]["outcome"],
        "cancelled"
    );
    assert!(
        f.engine
            .agent_state(&session)
            .unwrap()
            .permissions
            .is_empty()
    );

    f.engine.prompt_agent(&session, "hi").unwrap();
    assert_eq!(f.turn_end(), TurnOutcome::Completed);
}

#[test]
fn stopping_cancels_the_turn_first() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    f.engine.prompt_agent(&session, "wait").unwrap();
    f.state_when(&session, |state| state.text == "working");

    f.engine.stop_session(&session).unwrap();
    assert_eq!(f.agent.received("session/cancel").len(), 1);
    // Closed, so that the agent can exit as soon as its input closes.
    assert_eq!(f.agent.received("session/close").len(), 1);
    assert!(f.engine.list_sessions().is_empty());
    f.wait_for(|event| match event {
        EngineEvent::Session(SessionEvent::Exited { session_id, .. }) => Some(session_id),
        _ => None,
    });
    assert_eq!(
        f.transcript(),
        [
            said(Role::User, "wait"),
            said(Role::Agent, "working"),
            said(Role::System, "Stopped by you."),
        ]
    );
}

#[test]
fn a_crash_keeps_the_partial_reply_and_says_so() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    f.engine.prompt_agent(&session, "crash").unwrap();
    assert_eq!(f.turn_end(), TurnOutcome::Failed);
    f.wait_for(|event| match event {
        EngineEvent::Session(SessionEvent::Exited { .. }) => Some(()),
        _ => None,
    });
    let transcript = f.transcript();
    assert_eq!(transcript[1], said(Role::Agent, "half a re"));
    assert!(transcript[2].1.starts_with("Claude could not finish"));
}

#[test]
fn refuses_to_run_signed_out_or_without_asking_first() {
    for (behaviour, expected) in [
        (Behaviour::SignedOut, "claude auth login"),
        (Behaviour::NeverAsks, "ask before acting"),
    ] {
        let f = fixture(behaviour);
        let err = f
            .engine
            .start_agent(&f.thread, AgentKind::Claude)
            .unwrap_err()
            .to_string();
        assert!(err.contains(expected), "{err}");
        assert!(f.engine.list_sessions().is_empty());
    }
}

#[test]
fn deleting_a_thread_erases_the_agents_history() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    f.engine.prompt_agent(&session, "hi").unwrap();
    f.turn_end();

    let deletion = f.engine.delete_thread(&f.thread).unwrap();

    assert!(!deletion.agent_history_retained);
    assert_eq!(
        f.agent.received("session/delete")[0]["sessionId"],
        "fake-claude-session-1"
    );
    assert!(f.engine.list_sessions().is_empty());
    let database = std::fs::read(f.home.path().join(db::FILE_NAME)).unwrap();
    assert!(
        !database
            .windows(b"fake-claude-session-1".len())
            .any(|w| w == b"fake-claude-session-1")
    );
}

#[test]
fn reports_history_the_agent_would_not_erase() {
    let mut f = fixture(Behaviour::KeepsHistory);
    let session = f.start();
    f.engine.prompt_agent(&session, "hi").unwrap();
    f.turn_end();

    let deletion = f.engine.delete_thread(&f.thread).unwrap();
    assert!(deletion.agent_history_retained);
    assert!(f.engine.threads().unwrap().is_empty());
}

#[test]
fn an_unused_session_leaves_no_history_to_erase() {
    let f = fixture(Behaviour::Normal);
    f.start();
    let deletion = f.engine.delete_thread(&f.thread).unwrap();
    assert!(!deletion.agent_history_retained);
    assert!(f.agent.received("session/delete").is_empty());
}

#[test]
fn codex_runs_over_acp_and_asks_first() {
    let mut f = fixture(Behaviour::Normal);
    let info = f.engine.start_agent(&f.thread, AgentKind::Codex).unwrap();
    assert_eq!(info.program, "codex");
    assert_eq!(f.agent.received("connect")[0]["agent"], "codex");
    // Its modes are not a config option, so they are set the older way.
    assert_eq!(
        f.agent.received("session/set_mode")[0]["modeId"],
        "read-only"
    );
    let settings = f.engine.agent_state(&info.id).unwrap().settings;
    assert_eq!(settings.modes[0].preset, Some(ModePreset::Supervised));

    assert_eq!(f.turn(&info.id, "hi"), TurnOutcome::Completed);
    let reply = f.engine.messages(&f.thread).unwrap().pop().unwrap();
    assert_eq!(reply.agent, Some(AgentKind::Codex));
    assert_eq!(reply.model.as_deref(), Some("small"));
    assert_eq!(
        f.engine.thread(&f.thread).unwrap().agent,
        Some(AgentKind::Codex)
    );
}

#[test]
fn modes_and_models_change_mid_thread_and_are_remembered() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    assert_eq!(f.turn(&session, "hi"), TurnOutcome::Completed);

    let settings = f.engine.set_agent_mode(&session, "plan").unwrap();
    assert_eq!(settings.mode.as_deref(), Some("plan"));
    let settings = f
        .engine
        .set_agent_option(&session, "model", "large")
        .unwrap();
    assert_eq!(settings.model(), Some("large"));
    assert!(matches!(
        f.engine.set_agent_mode(&session, "yolo"),
        Err(CoreError::Invalid(_))
    ));
    assert!(matches!(
        f.engine.set_agent_option(&session, "model", "huge"),
        Err(CoreError::Invalid(_))
    ));
    // Changes reach clients as numbered updates too.
    f.wait_for(|event| match event {
        EngineEvent::Agent(update) => match update.change {
            AgentChange::Settings(settings) if settings.model() == Some("large") => Some(()),
            _ => None,
        },
        _ => None,
    });
    // The next reply is attributed to the new model.
    assert_eq!(f.turn(&session, "hi"), TurnOutcome::Completed);
    let reply = f.engine.messages(&f.thread).unwrap().pop().unwrap();
    assert_eq!(reply.model.as_deref(), Some("large"));

    f.engine.stop_session(&session).unwrap();
    let session = f.start();
    // Supervised first, then what the thread chose.
    let set: Vec<_> = f
        .agent
        .received("session/set_config_option")
        .iter()
        .map(|params| params["value"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(set[set.len() - 3..], ["default", "plan", "large"]);
    let settings = f.engine.agent_state(&session).unwrap().settings;
    assert_eq!(settings.mode.as_deref(), Some("plan"));
    assert_eq!(settings.model(), Some("large"));
}

#[test]
fn shows_reasoning_plans_and_what_tools_do() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    assert_eq!(f.turn(&session, "tools"), TurnOutcome::Completed);
    let state = f.engine.agent_state(&session).unwrap();
    assert_eq!(state.thought, "Let me think.");
    assert_eq!(state.plan.len(), 2);
    assert_eq!(state.plan[1].status, PlanStatus::InProgress);
    let tool = &state.tools[0];
    assert_eq!(tool.kind, ToolKind::Edit);
    assert_eq!(tool.status, ToolStatus::Completed);
    assert_eq!(tool.locations[0].label(), "/w/src/lib.rs:3");
    assert!(tool.input.as_deref().unwrap().contains("file_path"));
    assert_eq!(
        tool.content,
        [
            ToolContent::Diff {
                path: "/w/src/lib.rs".into(),
                old_text: Some("a".into()),
                new_text: "b".into(),
            },
            ToolContent::Text("edited".into()),
        ]
    );
}

#[test]
fn continues_its_own_conversation_without_a_handoff() {
    for (behaviour, method) in [
        (Behaviour::Normal, "session/resume"),
        (Behaviour::LoadsOnly, "session/load"),
    ] {
        let mut f = fixture(behaviour);
        let session = f.start();
        assert_eq!(f.turn(&session, "hi"), TurnOutcome::Completed);
        f.engine.stop_session(&session).unwrap();

        let session = f.start();
        assert_eq!(
            f.agent.received(method)[0]["sessionId"],
            "fake-claude-session-1"
        );
        assert_eq!(f.agent.received("session/new").len(), 1);
        assert_eq!(f.turn(&session, "again"), TurnOutcome::Completed);
        assert_eq!(f.agent.prompts()[1], "again");
        // A replayed history is not shown or saved twice.
        let transcript = f.transcript();
        assert!(
            transcript
                .iter()
                .all(|(_, body)| !body.contains("REPLAYED"))
        );
        assert_eq!(transcript.len(), 4, "{transcript:?}");
    }
}

/// The first prompt of the newest session.
fn handoff(f: &Fixture) -> String {
    let prompts = f.agent.prompts();
    prompts
        .into_iter()
        .rev()
        .find(|prompt| prompt.starts_with(HEADER))
        .expect("no handoff was sent")
}

#[test]
fn a_lost_conversation_is_handed_over_from_the_thread() {
    for lose in ["cannot resume", "forgot", "crashed"] {
        let behaviour = if lose == "cannot resume" {
            Behaviour::Forgetful
        } else {
            Behaviour::Normal
        };
        let mut f = fixture(behaviour);
        let session = f.start();
        assert_eq!(f.turn(&session, "hi"), TurnOutcome::Completed);
        if lose == "crashed" {
            assert_eq!(f.turn(&session, "crash"), TurnOutcome::Failed);
            f.wait_for(|event| match event {
                EngineEvent::Session(SessionEvent::Exited { .. }) => Some(()),
                _ => None,
            });
            f.agent.forget_sessions();
        } else {
            // Killed in the middle of a turn.
            f.engine.prompt_agent(&session, "wait").unwrap();
            f.state_when(&session, |state| state.text == "working");
            f.engine.stop_session(&session).unwrap();
            assert_eq!(f.turn_end(), TurnOutcome::Cancelled);
            if lose == "forgot" {
                f.agent.forget_sessions();
            }
        }

        let session = f.start();
        assert_eq!(f.agent.received("session/new").len(), 2, "{lose}");
        assert_eq!(f.turn(&session, "next"), TurnOutcome::Completed);
        let sent = handoff(&f);
        assert!(sent.contains("[User]\nhi"), "{lose}: {sent}");
        assert!(sent.contains("[Claude (small)]\nHello, world."), "{sent}");
        let (history, after) = sent.rsplit_once(FOOTER).unwrap();
        assert!(history.starts_with(HEADER));
        assert!(after.ends_with("===\n\nnext"), "{sent}");
        // Only the first prompt carries it, and the user's message stays theirs.
        assert_eq!(f.turn(&session, "more"), TurnOutcome::Completed);
        assert_eq!(f.agent.prompts().last().unwrap(), "more");
        let transcript = f.transcript();
        let note = transcript
            .iter()
            .position(|(role, body)| *role == Role::System && body.contains("passed to Claude"))
            .expect("no note was saved");
        assert_eq!(transcript[note + 1], said(Role::User, "next"));
    }
}

#[test]
fn switching_agents_hands_the_thread_over() {
    let mut f = fixture(Behaviour::Normal);
    let claude = f.start();
    assert_eq!(f.turn(&claude, "tools"), TurnOutcome::Completed);

    let codex = f.start_as(AgentKind::Codex);
    // The thread runs one agent at a time.
    let running = f.engine.list_sessions();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, codex);
    assert_eq!(f.turn(&codex, "hi"), TurnOutcome::Completed);
    let sent = handoff(&f);
    assert!(sent.contains("[Claude (small)]\nChanged it."), "{sent}");
    assert!(sent.contains("- [edit] Edit src/lib.rs → completed (/w/src/lib.rs:3)"));
    assert!(sent.contains("another agent"));
    assert!(sent.ends_with("hi"));

    // Back to Claude: its own conversation lacks what Codex said, so it is
    // not resumed but told.
    let claude = f.start_as(AgentKind::Claude);
    assert!(f.agent.received("session/resume").is_empty());
    assert_eq!(f.turn(&claude, "back"), TurnOutcome::Completed);
    let sent = handoff(&f);
    assert!(sent.contains("[Codex (small)]\nHello, world."), "{sent}");
    assert!(sent.contains("[Claude (small)]\nChanged it."), "{sent}");
    assert!(
        f.transcript()
            .iter()
            .any(|(_, body)| body.contains("with Claude and Codex was passed to Claude"))
    );
}

#[test]
fn deleting_a_message_stops_the_agent_from_resuming_it() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    assert_eq!(f.turn(&session, "NAFTX-SECRET"), TurnOutcome::Completed);
    let secret = f.engine.messages(&f.thread).unwrap().remove(0);
    assert_eq!(secret.body, "NAFTX-SECRET");

    f.engine.delete_message(&f.thread, &secret.id).unwrap();
    // The running agent remembers it, so it is stopped and told to forget.
    assert!(f.engine.list_sessions().is_empty());
    assert_eq!(
        f.agent.received("session/delete")[0]["sessionId"],
        "fake-claude-session-1"
    );

    let session = f.start();
    assert!(f.agent.received("session/resume").is_empty());
    assert_eq!(f.turn(&session, "next"), TurnOutcome::Completed);
    assert!(!handoff(&f).contains("NAFTX-SECRET"));
}

#[test]
fn a_message_cannot_be_deleted_while_the_agent_is_working() {
    let f = fixture(Behaviour::Normal);
    let session = f.start();
    let sent = f.engine.prompt_agent(&session, "wait").unwrap();
    f.state_when(&session, |state| state.text == "working");
    assert!(matches!(
        f.engine.delete_message(&f.thread, &sent.id),
        Err(CoreError::Busy)
    ));
    assert!(matches!(
        f.engine.delete_message(&f.thread, "missing"),
        Err(CoreError::NotFound(_))
    ));
    assert_eq!(f.engine.list_sessions().len(), 1);
}

#[test]
fn deleting_a_reply_forgets_what_its_turn_did() {
    let mut f = fixture(Behaviour::Forgetful);
    let session = f.start();
    assert_eq!(f.turn(&session, "tools"), TurnOutcome::Completed);
    let reply = f.engine.messages(&f.thread).unwrap().pop().unwrap();
    assert_eq!(reply.body, "Changed it.");
    f.engine.delete_message(&f.thread, &reply.id).unwrap();

    let session = f.start();
    assert_eq!(f.turn(&session, "next"), TurnOutcome::Completed);
    let sent = handoff(&f);
    assert!(sent.contains("[User]\ntools"), "{sent}");
    assert!(!sent.contains("Edit src/lib.rs"), "{sent}");
}

#[test]
fn a_turn_record_belongs_to_the_message_that_opened_it() {
    let mut f = fixture(Behaviour::Forgetful);
    let session = f.start();
    f.engine.prompt_agent(&session, "edit").unwrap();
    let state = f.state_when(&session, |state| !state.permissions.is_empty());
    // Written by a person while the turn runs.
    let aside = f
        .engine
        .add_message(&f.thread, Role::User, "an aside")
        .unwrap();
    f.engine
        .respond_permission(&session, &state.permissions[0].id, "yes")
        .unwrap();
    assert_eq!(f.turn_end(), TurnOutcome::Completed);
    f.engine.stop_session(&session).unwrap();

    let session = f.start();
    assert_eq!(f.turn(&session, "next"), TurnOutcome::Completed);
    let sent = handoff(&f);
    let (opening, _) = sent.split_once("[User]\nan aside").unwrap();
    assert!(opening.contains("Write notes.txt → completed"), "{sent}");

    // The aside was written during that turn, so deleting it forgets the
    // turn's record too.
    f.engine.delete_message(&f.thread, &aside.id).unwrap();
    let session = f.start();
    assert_eq!(f.turn(&session, "again"), TurnOutcome::Completed);
    assert!(!handoff(&f).contains("Write notes.txt → completed"));
}

#[test]
fn a_second_agent_waits_for_the_first_to_end() {
    let mut f = fixture(Behaviour::Normal);
    f.engine.set_stop_timeout(Duration::from_millis(200));
    let claude = f.start();
    f.agent.linger(true);

    assert!(matches!(
        f.engine.start_agent(&f.thread, AgentKind::Codex),
        Err(CoreError::Busy)
    ));
    // Nor is the stopping one handed out again.
    assert!(matches!(
        f.engine.start_agent(&f.thread, AgentKind::Claude),
        Err(CoreError::Busy)
    ));
    assert_eq!(f.agent.received("connect").len(), 1);
    let sessions = f.engine.list_sessions();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, claude);

    f.agent.linger(false);
    let codex = f.start_as(AgentKind::Codex);
    assert_eq!(f.engine.list_sessions().len(), 1);
    assert_eq!(f.turn(&codex, "hi"), TurnOutcome::Completed);
}

#[test]
fn deleted_messages_are_never_handed_over() {
    let mut f = fixture(Behaviour::Forgetful);
    let session = f.start();
    assert_eq!(f.turn(&session, "NAFTX-SECRET"), TurnOutcome::Completed);
    assert_eq!(f.turn(&session, "tools"), TurnOutcome::Completed);
    f.engine.stop_session(&session).unwrap();
    for message in f.engine.messages(&f.thread).unwrap() {
        if message.body.contains("NAFTX-SECRET") || message.body == "Changed it." {
            f.engine.delete_message(&f.thread, &message.id).unwrap();
        }
        // Deleting the message that started a turn forgets what its tools did.
        if message.body == "tools" {
            f.engine.delete_message(&f.thread, &message.id).unwrap();
        }
    }

    let session = f.start();
    assert_eq!(f.turn(&session, "next"), TurnOutcome::Completed);
    let sent = handoff(&f);
    assert!(!sent.contains("NAFTX-SECRET"), "{sent}");
    assert!(!sent.contains("Changed it."), "{sent}");
    assert!(!sent.contains("Edit src/lib.rs"), "{sent}");
    assert!(sent.contains("Hello, world."), "{sent}");
}
