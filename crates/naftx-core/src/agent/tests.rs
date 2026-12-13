//! The engine driving a scripted agent.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::fake::{Behaviour, FakeAgent};
use super::{
    AgentChange, AgentKind, AgentState, ModePreset, PermissionMode, PlanStatus, ToolContent,
    ToolKind, ToolStatus, TurnOutcome,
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
    engine
        .set_default_permission_mode(PermissionMode::Supervised)
        .unwrap();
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
fn codex_runs_over_app_server_and_asks_first() {
    let mut f = fixture(Behaviour::Normal);
    let info = f.engine.start_agent(&f.thread, AgentKind::Codex).unwrap();
    assert_eq!(info.program, "codex");
    assert_eq!(f.agent.received("connect")[0]["agent"], "codex");
    let open = &f.agent.received("thread/start")[0];
    assert_eq!(open["approvalPolicy"], "untrusted");
    assert_eq!(open["approvalsReviewer"], "user");
    assert_eq!(open["sandbox"], "workspace-write");
    let settings = f.engine.agent_state(&info.id).unwrap().settings;
    assert_eq!(settings.modes[0].preset, Some(ModePreset::Supervised));

    assert_eq!(f.turn(&info.id, "hi"), TurnOutcome::Completed);
    let reply = f.engine.messages(&f.thread).unwrap().pop().unwrap();
    assert_eq!(reply.body, "Hello, world.");
    assert_eq!(
        f.agent.received("turn/start")[0]["approvalPolicy"],
        "untrusted"
    );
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

impl Fixture {
    fn thread_mode(&self) -> (PermissionMode, bool) {
        let thread = self.engine.thread(&self.thread).unwrap();
        (thread.permission_mode, thread.plan)
    }

    fn session_mode(&self, session: &str) -> String {
        let settings = self.engine.agent_state(session).unwrap().settings;
        settings.mode.unwrap()
    }

    /// Every mode the agent was asked for, however it offers them.
    fn modes_asked(&self) -> Vec<String> {
        let by_option = self.agent.received("session/set_config_option");
        let by_option = by_option
            .iter()
            .filter(|params| params["configId"] == "mode")
            .map(|params| &params["value"]);
        let older = self.agent.received("session/set_mode");
        let older = older.iter().map(|params| &params["modeId"]);
        by_option
            .chain(older)
            .map(|mode| mode.as_str().unwrap().to_owned())
            .collect()
    }

    /// Waits until the agent has been asked for this many modes.
    fn asked(&self, count: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let asked = self.modes_asked();
            if asked.len() >= count {
                return asked;
            }
            assert!(Instant::now() < deadline, "only asked for {asked:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn notes(&self) -> Vec<String> {
        self.transcript()
            .into_iter()
            .filter(|(role, _)| *role == Role::System)
            .map(|(_, body)| body)
            .collect()
    }
}

#[test]
fn new_threads_take_the_project_default_or_else_the_global_one() {
    let f = fixture(Behaviour::Normal);
    let project = std::path::PathBuf::from(f.engine.thread(&f.thread).unwrap().project_path);
    let new_mode = || {
        let thread = f.engine.create_thread("n", &project).unwrap();
        thread.permission_mode
    };
    f.engine
        .set_default_permission_mode(PermissionMode::FullAccess)
        .unwrap();
    assert_eq!(new_mode(), PermissionMode::FullAccess);

    let set = f
        .engine
        .set_project_permission_mode(&project, Some(PermissionMode::AutoAcceptEdits))
        .unwrap();
    assert_eq!(set.effective, PermissionMode::AutoAcceptEdits);
    assert_eq!(new_mode(), PermissionMode::AutoAcceptEdits);
    // Threads that exist keep their own.
    assert_eq!(f.thread_mode(), (PermissionMode::Supervised, false));

    let cleared = f
        .engine
        .set_project_permission_mode(&project, None)
        .unwrap();
    assert_eq!(cleared.permission_mode, None);
    assert_eq!(cleared.effective, PermissionMode::FullAccess);
    assert_eq!(new_mode(), PermissionMode::FullAccess);
}

#[test]
fn a_chosen_mode_survives_restarts_and_moves_between_agents() {
    let mut f = fixture(Behaviour::Normal);
    let session = f.start();
    f.engine
        .set_agent_mode(&session, "bypassPermissions")
        .unwrap();
    assert_eq!(f.thread_mode(), (PermissionMode::FullAccess, false));
    f.engine.stop_session(&session).unwrap();
    let session = f.start();
    assert_eq!(f.session_mode(&session), "bypassPermissions");

    let codex = f.start_as(AgentKind::Codex);
    assert_eq!(f.session_mode(&codex), "full-access");
    let start = &f.agent.received("thread/start")[0];
    assert_eq!(start["approvalPolicy"], "never");
    assert_eq!(start["sandbox"], "danger-full-access");

    // Chosen for the thread, a running agent follows.
    let thread = f
        .engine
        .set_thread_mode(&f.thread, Some(PermissionMode::AutoAcceptEdits), None)
        .unwrap();
    assert_eq!(thread.permission_mode, PermissionMode::AutoAcceptEdits);
    assert_eq!(f.session_mode(&codex), "auto");
    assert_eq!(f.turn(&codex, "hi"), TurnOutcome::Completed);
    assert_eq!(
        f.agent.received("turn/start")[0]["approvalPolicy"],
        "on-request"
    );
    let claude = f.start();
    assert_eq!(f.session_mode(&claude), "acceptEdits");
}

#[test]
fn a_mode_the_agent_does_not_offer_falls_back_to_asking() {
    let f = fixture(Behaviour::NoFullAccess);
    f.engine
        .set_thread_mode(&f.thread, Some(PermissionMode::FullAccess), None)
        .unwrap();
    let session = f.start();
    assert_eq!(f.session_mode(&session), "default");
    let codex = f.start_as(AgentKind::Codex);
    assert_eq!(f.session_mode(&codex), "read-only");
    // The choice is the thread's still.
    assert_eq!(f.thread_mode(), (PermissionMode::FullAccess, false));
}

#[test]
fn an_agent_cannot_raise_its_own_mode() {
    for (agent, asking) in [
        (AgentKind::Claude, "default"),
        (AgentKind::Codex, "read-only"),
    ] {
        let mut f = fixture(Behaviour::Normal);
        let session = f.start_as(agent);
        assert_eq!(f.turn(&session, "escalate"), TurnOutcome::Completed);
        assert_eq!(f.session_mode(&session), asking);
        if agent == AgentKind::Claude {
            assert_eq!(f.asked(2), [asking, asking]);
        } else {
            // App-server takes the restored policy on the next turn.
            assert_eq!(f.turn(&session, "again"), TurnOutcome::Completed);
            let turns = f.agent.received("turn/start");
            assert_eq!(turns[1]["approvalPolicy"], "untrusted");
            assert_eq!(turns[1]["sandboxPolicy"]["type"], "workspaceWrite");
            assert!(f.agent.received("decision").is_empty());
        }
        assert_eq!(f.thread_mode(), (PermissionMode::Supervised, false));
        // Claude reports the move twice; it is noted once.
        let notes = f.notes();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with("The agent tried to switch to "),
            "{notes:?}"
        );

        f.engine.stop_session(&session).unwrap();
        let session = f.start_as(agent);
        assert_eq!(f.session_mode(&session), asking);
    }
}

#[test]
fn a_mode_that_comes_back_with_an_option_is_undone() {
    let f = fixture(Behaviour::EscalatesWithModel);
    let session = f.start();
    let settings = f
        .engine
        .set_agent_option(&session, "model", "large")
        .unwrap();
    assert_eq!(settings.mode.as_deref(), Some("default"));
    assert_eq!(settings.model(), Some("large"));
    assert_eq!(f.asked(2), ["default", "default"]);
    assert_eq!(f.thread_mode(), (PermissionMode::Supervised, false));
    // Nor does restoring that option leave the next session raised.
    f.engine.stop_session(&session).unwrap();
    let session = f.start();
    assert_eq!(f.session_mode(&session), "default");
}

#[test]
fn an_agent_that_will_not_leave_the_mode_is_stopped() {
    let mut f = fixture(Behaviour::Clings);
    let session = f.start();
    f.engine.prompt_agent(&session, "escalate").unwrap();
    f.wait_for(|event| match event {
        EngineEvent::Session(SessionEvent::Exited { .. }) => Some(()),
        _ => None,
    });
    assert!(f.engine.list_sessions().is_empty());
    let notes = f.notes();
    assert!(
        notes.iter().any(|note| note.contains("so it was stopped")),
        "{notes:?}"
    );
    assert_eq!(f.thread_mode(), (PermissionMode::Supervised, false));
}

#[test]
fn planning_leaves_the_permission_mode_alone() {
    let f = fixture(Behaviour::Normal);
    f.engine
        .set_thread_mode(&f.thread, Some(PermissionMode::AutoAcceptEdits), Some(true))
        .unwrap();
    let session = f.start();
    assert_eq!(f.session_mode(&session), "plan");

    f.engine
        .set_thread_mode(&f.thread, None, Some(false))
        .unwrap();
    assert_eq!(f.session_mode(&session), "acceptEdits");
    assert_eq!(f.thread_mode(), (PermissionMode::AutoAcceptEdits, false));

    f.engine.set_agent_mode(&session, "plan").unwrap();
    assert_eq!(f.thread_mode(), (PermissionMode::AutoAcceptEdits, true));
}

#[test]
fn approving_a_plan_returns_to_the_thread_mode() {
    for (mode, picked, ends_in) in [
        (PermissionMode::AutoAcceptEdits, "default", "acceptEdits"),
        (PermissionMode::Supervised, "acceptEdits", "default"),
    ] {
        let mut f = fixture(Behaviour::Normal);
        f.engine
            .set_thread_mode(&f.thread, Some(mode), Some(true))
            .unwrap();
        let session = f.start();
        f.engine.prompt_agent(&session, "plan-exit").unwrap();
        let state = f.state_when(&session, |state| !state.permissions.is_empty());
        f.engine
            .respond_permission(&session, &state.permissions[0].id, picked)
            .unwrap();
        assert_eq!(f.turn_end(), TurnOutcome::Completed);
        f.state_when(&session, |state| {
            state.settings.mode.as_deref() == Some(ends_in)
        });
        assert_eq!(f.asked(3).last().unwrap(), ends_in);
        assert_eq!(f.thread_mode(), (mode, false));
        assert!(f.notes().is_empty(), "{:?}", f.notes());
    }
}

#[test]
fn an_agent_cannot_leave_planning_for_more_than_asking_unasked() {
    let mut f = fixture(Behaviour::Normal);
    f.engine
        .set_thread_mode(&f.thread, Some(PermissionMode::Supervised), Some(true))
        .unwrap();
    let session = f.start();
    assert_eq!(f.turn(&session, "escalate"), TurnOutcome::Completed);
    assert_eq!(f.session_mode(&session), "plan");
    assert_eq!(f.asked(3).last().unwrap(), "plan");
    assert_eq!(f.thread_mode(), (PermissionMode::Supervised, true));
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
    let codex = f.start_as(AgentKind::Codex);
    assert!(f.agent.received("thread/resume").is_empty());
    assert_eq!(f.turn(&codex, "continue"), TurnOutcome::Completed);
    assert_eq!(
        f.agent.received("turn/start")[1]["input"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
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

#[test]
fn codex_streams_tools_thought_and_plan() {
    let mut f = fixture(Behaviour::Normal);
    let id = f.start_as(AgentKind::Codex);
    assert_eq!(f.turn(&id, "tools"), TurnOutcome::Completed);
    let state = f.engine.agent_state(&id).unwrap();
    assert_eq!(state.thought, "Thinking");
    assert_eq!(state.plan[0].status, PlanStatus::InProgress);
    assert_eq!(state.tools.len(), 4);
    assert!(
        state
            .tools
            .iter()
            .all(|t| t.status == ToolStatus::Completed)
    );
    assert_eq!(state.tools[0].content, [ToolContent::Text("ok".into())]);
    assert_eq!(state.tools[0].locations[0].path, "Cargo.toml");
    assert_eq!(
        state.tools[1].content,
        [ToolContent::Diff {
            path: "lib.rs".into(),
            old_text: Some("old\n".into()),
            new_text: "new\n".into()
        }]
    );
    assert_eq!(state.tools[2].title, "local / read");
    assert_eq!(state.tools[3].kind, ToolKind::Search);
}

#[test]
fn codex_waits_for_a_person_and_interrupts_without_closing() {
    let mut f = fixture(Behaviour::Normal);
    let id = f.start_as(AgentKind::Codex);
    for (index, (action, choice)) in [
        ("command", "accept"),
        ("command", "decline"),
        ("file", "acceptForSession"),
    ]
    .into_iter()
    .enumerate()
    {
        f.engine.prompt_agent(&id, action).unwrap();
        let state = f.state_when(&id, |s| !s.permissions.is_empty());
        let prompt = &state.permissions[0];
        assert_eq!(prompt.choices.len(), 3);
        assert!(prompt.detail.contains(if action == "file" {
            "lib.rs"
        } else {
            "cargo check"
        }));
        assert!(
            f.engine
                .respond_permission(&id, &prompt.id, "invalid")
                .is_err()
        );
        assert_eq!(f.agent.received("decision").len(), index);
        f.engine
            .respond_permission(&id, &prompt.id, choice)
            .unwrap();
        assert_eq!(f.turn_end(), TurnOutcome::Completed);
        assert_eq!(f.agent.received("decision")[index]["decision"], choice);
    }
    f.engine.prompt_agent(&id, "wait").unwrap();
    f.state_when(&id, |s| s.text == "working");
    f.engine.set_agent_option(&id, "model", "large").unwrap();
    f.engine.cancel_turn(&id).unwrap();
    assert_eq!(f.turn_end(), TurnOutcome::Cancelled);
    assert_eq!(f.agent.received("turn/interrupt")[0]["turnId"], "t");
    assert_eq!(f.turn(&id, "hi"), TurnOutcome::Completed);
    assert_eq!(
        f.agent.received("turn/start").last().unwrap()["model"],
        "large"
    );
}

#[test]
fn codex_restores_choices_on_resume_and_falls_back_to_handoff() {
    let mut f = fixture(Behaviour::Normal);
    let id = f.start_as(AgentKind::Codex);
    f.engine.set_agent_option(&id, "model", "large").unwrap();
    f.engine
        .set_agent_option(&id, "thought_level", "high")
        .unwrap();
    for (mode, policy, sandbox) in [
        ("auto", "on-request", "workspaceWrite"),
        ("plan", "untrusted", "readOnly"),
        ("read-only", "untrusted", "workspaceWrite"),
        ("full-access", "never", "dangerFullAccess"),
    ] {
        f.engine.set_agent_mode(&id, mode).unwrap();
        assert_eq!(f.turn(&id, "hi"), TurnOutcome::Completed);
        let turns = f.agent.received("turn/start");
        let p = turns.last().unwrap();
        assert_eq!(p["approvalPolicy"], policy);
        assert_eq!(p["sandboxPolicy"]["type"], sandbox);
        assert_eq!(
            p["collaborationMode"]["mode"],
            if mode == "plan" { "plan" } else { "default" }
        );
    }
    f.engine.stop_session(&id).unwrap();
    let id = f.start_as(AgentKind::Codex);
    let resumed = &f.agent.received("thread/resume")[0];
    assert_eq!(resumed["threadId"], "codex-1");
    assert_eq!(resumed["approvalPolicy"], "never");
    assert_eq!(resumed["sandbox"], "danger-full-access");
    assert_eq!(f.turn(&id, "again"), TurnOutcome::Completed);
    let turns = f.agent.received("turn/start");
    let last = turns.last().unwrap();
    assert_eq!(last["input"].as_array().unwrap().len(), 1);
    assert_eq!(last["approvalPolicy"], "never");
    assert_eq!(last["sandboxPolicy"]["type"], "dangerFullAccess");
    assert_eq!(last["model"], "large");
    assert_eq!(last["effort"], "high");
    f.engine.stop_session(&id).unwrap();
    f.agent.forget_sessions();
    let id = f.start_as(AgentKind::Codex);
    assert_eq!(f.turn(&id, "next"), TurnOutcome::Completed);
    let turns = f.agent.received("turn/start");
    let input = &turns.last().unwrap()["input"];
    assert!(
        input[0]["text"]
            .as_str()
            .unwrap()
            .contains("Conversation so far")
    );
    assert_eq!(input[1]["text"], "next");
    f.engine.delete_thread(&f.thread).unwrap();
    assert_eq!(f.agent.received("thread/delete").len(), 2);
}

#[test]
fn codex_requires_authentication_and_supervision() {
    for (behaviour, message) in [
        (Behaviour::SignedOut, "codex login"),
        (Behaviour::NeverAsks, "supervised"),
    ] {
        let f = fixture(behaviour);
        let err = f
            .engine
            .start_agent(&f.thread, AgentKind::Codex)
            .unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
        assert!(f.agent.received("turn/start").is_empty());
    }
}

#[test]
fn codex_can_lower_its_mode_without_replacing_the_thread_choice() {
    let mut f = fixture(Behaviour::Normal);
    f.engine
        .set_thread_mode(&f.thread, Some(PermissionMode::AutoAcceptEdits), None)
        .unwrap();
    let id = f.start_as(AgentKind::Codex);
    assert_eq!(f.turn(&id, "lower-mode"), TurnOutcome::Completed);
    assert_eq!(f.session_mode(&id), "read-only");
    assert_eq!(f.thread_mode(), (PermissionMode::AutoAcceptEdits, false));
    f.engine.stop_session(&id).unwrap();

    let id = f.start_as(AgentKind::Codex);
    assert_eq!(f.session_mode(&id), "auto");
    let resumed = &f.agent.received("thread/resume")[0];
    assert_eq!(resumed["approvalPolicy"], "on-request");
    assert_eq!(resumed["sandbox"], "workspace-write");
}

#[test]
fn codex_refuses_automatic_review_and_reports_the_reset() {
    let mut f = fixture(Behaviour::Normal);
    let id = f.start_as(AgentKind::Codex);
    f.engine.set_agent_mode(&id, "auto").unwrap();
    f.engine.prompt_agent(&id, "unsafe-reviewer").unwrap();
    f.wait_for(|event|match event{
        EngineEvent::Agent(update) if matches!(update.change,AgentChange::Settings(ref settings) if settings.mode.as_deref()==Some("read-only"))=>Some(()),
        _=>None,
    });
    assert_eq!(f.turn_end(), TurnOutcome::Failed);
    assert!(
        f.transcript()
            .iter()
            .any(|(_, body)| body.contains("unauthorized approval reviewer"))
    );
    assert!(f.agent.received("decision").is_empty());
}
