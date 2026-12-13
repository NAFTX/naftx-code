//! Agent sessions spoken to over ACP, as opposed to raw terminal sessions.
//!
//! Each session has its own thread and single-threaded runtime, so the engine
//! can stay synchronous.

mod connection;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod kind;
mod process;
mod state;
mod turn;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub use kind::AgentKind;
pub use process::{ADAPTER_ENV, AgentBackend, AgentConnection, AgentProcess, ClaudeBackend};
pub use state::{
    AgentChange, AgentState, AgentUpdate, ChoiceKind, PermissionChoice, PermissionPrompt,
    ToolActivity, ToolStatus, TurnOutcome,
};

use self::connection::Command;
use self::turn::Shared;
use crate::db::Role;
use crate::pty::{SessionEvent, SessionInfo, SessionInterface};
use crate::{CoreError, Result};

const START_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const PROGRAM: &str = "claude";

#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// A session started or exited.
    Session(SessionEvent),
    Update(AgentUpdate),
    /// Finished text to keep in the thread's history.
    Message {
        thread_id: String,
        role: Role,
        body: String,
    },
}

type Sink = Arc<dyn Fn(AgentEvent) + Send + Sync>;
type Registry = Arc<Mutex<HashMap<String, Arc<Session>>>>;

struct Session {
    info: SessionInfo,
    /// The agent's own name for the conversation.
    agent_session_id: String,
    shared: Arc<Shared>,
    commands: UnboundedSender<Command>,
}

pub struct AgentManager {
    backend: Arc<dyn AgentBackend>,
    sessions: Registry,
    sink: Sink,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| CoreError::Agent(format!("could not start a runtime: {err}")))
}

impl AgentManager {
    pub fn new(
        backend: Arc<dyn AgentBackend>,
        sink: impl Fn(AgentEvent) + Send + Sync + 'static,
    ) -> Self {
        Self {
            backend,
            sessions: Registry::default(),
            sink: Arc::new(sink),
        }
    }

    /// Starts an agent in `cwd`, or returns the one the thread already has.
    /// Blocks until it is ready for a prompt.
    ///
    /// Callers must not start the same thread's agent concurrently.
    pub fn start(&self, thread_id: &str, cwd: &Path) -> Result<SessionInfo> {
        let existing = lock(&self.sessions)
            .values()
            .find(|session| session.info.thread_id == thread_id)
            .map(|session| session.info.clone());
        if let Some(info) = existing {
            return Ok(info);
        }

        let info = SessionInfo {
            id: uuid::Uuid::new_v4().to_string(),
            thread_id: thread_id.to_owned(),
            program: PROGRAM.to_owned(),
            worktree_path: cwd.display().to_string(),
            interface: SessionInterface::Agent,
        };
        let (commands, inbox) = unbounded_channel();
        let (ready_tx, ready) = mpsc::sync_channel(1);
        let task = SessionTask {
            backend: self.backend.clone(),
            sessions: self.sessions.clone(),
            sink: self.sink.clone(),
            info: info.clone(),
            cwd: cwd.to_owned(),
        };
        let handle = commands.clone();
        std::thread::spawn(move || task.run(handle, inbox, ready_tx));

        match ready.recv_timeout(START_TIMEOUT) {
            Ok(result) => result.map(|()| info),
            Err(RecvTimeoutError::Timeout) => {
                let _ = commands.send(Command::Stop);
                Err(CoreError::Agent("Claude took too long to start".to_owned()))
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err(CoreError::Agent("Claude stopped while starting".to_owned()))
            }
        }
    }

    fn session(&self, id: &str) -> Result<Arc<Session>> {
        lock(&self.sessions)
            .get(id)
            .cloned()
            .ok_or(CoreError::NotFound("session"))
    }

    pub fn contains(&self, id: &str) -> bool {
        lock(&self.sessions).contains_key(id)
    }

    /// Running sessions.
    pub fn list(&self) -> Vec<SessionInfo> {
        lock(&self.sessions)
            .values()
            .map(|session| session.info.clone())
            .collect()
    }

    pub fn state(&self, id: &str) -> Result<AgentState> {
        Ok(self.session(id)?.shared.snapshot())
    }

    /// The thread a session belongs to and the agent's name for it.
    pub fn identify(&self, id: &str) -> Result<(String, String)> {
        let session = self.session(id)?;
        Ok((
            session.info.thread_id.clone(),
            session.agent_session_id.clone(),
        ))
    }

    /// Sends a prompt. `record` runs only once the agent has accepted the turn.
    pub fn prompt<T>(&self, id: &str, text: &str, record: impl FnOnce() -> Result<T>) -> Result<T> {
        let session = self.session(id)?;
        let recorded = session.shared.begin(record)?;
        if session
            .commands
            .send(Command::Prompt(text.to_owned()))
            .is_err()
        {
            session.shared.finish(
                TurnOutcome::Failed,
                Some("Claude is no longer running".to_owned()),
            );
        }
        Ok(recorded)
    }

    /// Answers a pending approval request with one of its choices.
    pub fn respond(&self, id: &str, request_id: &str, choice_id: &str) -> Result<()> {
        self.session(id)?.shared.respond(request_id, choice_id)
    }

    /// Abandons the turn in progress; the session stays open.
    pub fn cancel(&self, id: &str) -> Result<()> {
        self.session(id)?.shared.cancel();
        Ok(())
    }

    /// Stops a session and waits for it to end.
    pub fn stop(&self, id: &str) -> Result<()> {
        self.session(id)?;
        self.stop_matching(|info| info.id == id);
        Ok(())
    }

    pub fn stop_thread(&self, thread_id: &str) {
        self.stop_matching(|info| info.thread_id == thread_id);
    }

    pub fn stop_all(&self) {
        self.stop_matching(|_| true);
    }

    fn stop_matching(&self, matches: impl Fn(&SessionInfo) -> bool) {
        for session in lock(&self.sessions).values() {
            if matches(&session.info) {
                session.shared.stopping();
                let _ = session.commands.send(Command::Stop);
            }
        }
        let deadline = Instant::now() + STOP_TIMEOUT;
        while Instant::now() < deadline && lock(&self.sessions).values().any(|s| matches(&s.info)) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Asks the agent to erase its own transcripts of the given sessions.
    pub fn delete_history(&self, cwd: &Path, agent_session_ids: &[String]) -> Result<()> {
        let backend = self.backend.clone();
        let cwd = cwd.to_owned();
        let ids = agent_session_ids.to_vec();
        std::thread::spawn(move || {
            runtime()?.block_on(connection::delete_history(backend.as_ref(), &cwd, &ids))
        })
        .join()
        .map_err(|_| CoreError::Agent("history removal failed".to_owned()))?
    }
}

impl Drop for AgentManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// What a session's thread owns.
struct SessionTask {
    backend: Arc<dyn AgentBackend>,
    sessions: Registry,
    sink: Sink,
    info: SessionInfo,
    cwd: PathBuf,
}

impl SessionTask {
    fn run(
        self,
        commands: UnboundedSender<Command>,
        inbox: tokio::sync::mpsc::UnboundedReceiver<Command>,
        ready: mpsc::SyncSender<Result<()>>,
    ) {
        let runtime = match runtime() {
            Ok(runtime) => runtime,
            Err(err) => {
                let _ = ready.send(Err(err));
                return;
            }
        };
        let shared = Arc::new(Shared::new(
            &self.info.id,
            &self.info.thread_id,
            self.sink.clone(),
        ));
        let opened = |result: Result<String>| match result {
            Ok(agent_session_id) => {
                let session = Session {
                    info: self.info.clone(),
                    agent_session_id,
                    shared: shared.clone(),
                    commands,
                };
                lock(&self.sessions).insert(self.info.id.clone(), Arc::new(session));
                (self.sink)(AgentEvent::Session(SessionEvent::Started(
                    self.info.clone(),
                )));
                ready.send(Ok(())).is_ok()
            }
            Err(err) => ready.send(Err(err)).is_ok(),
        };
        runtime.block_on(connection::serve(
            self.backend.as_ref(),
            &self.cwd,
            shared.clone(),
            inbox,
            opened,
        ));

        if lock(&self.sessions).contains_key(&self.info.id) {
            shared.close();
            (self.sink)(AgentEvent::Session(SessionEvent::Exited {
                session_id: self.info.id.clone(),
                thread_id: self.info.thread_id.clone(),
                exit_code: None,
            }));
            // Last, so that anyone waiting for the removal sees a settled state.
            lock(&self.sessions).remove(&self.info.id);
        }
    }
}

#[cfg(test)]
mod tests;
