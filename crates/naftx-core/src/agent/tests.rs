//! The engine driving a scripted agent.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::fake::{Behaviour, FakeAgent};
use super::{AgentChange, AgentState, ToolStatus, TurnOutcome};
use crate::daemon::{Engine, EngineEvent};
use crate::db::Role;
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
        self.engine.start_agent(&self.thread).unwrap().id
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
    let info = f.engine.start_agent(&f.thread).unwrap();
    assert_eq!(info.interface, SessionInterface::Agent);
    assert!(info.worktree_path.contains(&f.thread));
    assert_eq!(f.engine.start_agent(&f.thread).unwrap(), info);
    assert_eq!(f.engine.list_sessions(), std::slice::from_ref(&info));
    let mode = f.agent.received("session/set_config_option");
    assert_eq!(mode.len(), 1);
    assert_eq!(mode[0]["value"], "default");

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
        let err = f.engine.start_agent(&f.thread).unwrap_err().to_string();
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
        "fake-session-1"
    );
    assert!(f.engine.list_sessions().is_empty());
    let database = std::fs::read(f.home.path().join(db::FILE_NAME)).unwrap();
    assert!(
        !database
            .windows(b"fake-session-1".len())
            .any(|w| w == b"fake-session-1")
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
