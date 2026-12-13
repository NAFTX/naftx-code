//! Agent sessions spoken to over ACP, as opposed to raw terminal sessions.
//!
//! Each session has its own thread and single-threaded runtime, so the engine
//! can stay synchronous.

mod connection;
mod controls;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod kind;
mod modes;
mod process;
mod state;
mod turn;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub(crate) use controls::MODE_KEY;
pub use kind::AgentKind;
pub(crate) use modes::PLAN_MODE;
pub use modes::PermissionMode;
pub use process::{
    ADAPTER_ENV, AgentBackend, AgentConnection, AgentProcess, BundledAdapters, CODEX_ADAPTER_ENV,
};
pub use state::{
    AgentChange, AgentMode, AgentOption, AgentSettings, AgentState, AgentUpdate, ChoiceKind,
    ModePreset, OptionCategory, OptionValue, PermissionChoice, PermissionPrompt, PlanEntry,
    PlanPriority, PlanStatus, ToolActivity, ToolContent, ToolKind, ToolLocation, ToolStatus,
    TurnOutcome,
};

use self::connection::{Command, Opened, Reply, Resume};
use self::turn::Shared;
use crate::db::{MessageRecord, Role};
use crate::handoff::{Handoff, TurnRecord};
use crate::pty::{SessionEvent, SessionInfo, SessionInterface};
use crate::{CoreError, Result};

const START_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a change of mode or option may take.
const SETTING_TIMEOUT: Duration = Duration::from_secs(30);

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
        agent: Option<AgentKind>,
        /// The model that wrote an agent's reply, where the agent names it.
        model: Option<String>,
    },
    /// What a finished turn did, for handing the thread to another session.
    Turn {
        thread_id: String,
        /// The user message that opened the turn.
        user_message_id: String,
        agent: AgentKind,
        model: Option<String>,
        record: TurnRecord,
    },
    /// A person approved the agent's plan, so it has stopped planning.
    PlanEnded {
        thread_id: String,
    },
    /// An option of the thread's agent to remember. Modes are not reported
    /// here: only a client's choice of one is kept.
    Setting {
        thread_id: String,
        agent: AgentKind,
        key: String,
        value: String,
    },
}

type Sink = Arc<dyn Fn(AgentEvent) + Send + Sync>;
type Registry = Arc<Mutex<HashMap<String, Arc<Session>>>>;

/// How a session starts: what to continue, or else what to tell the agent.
#[derive(Debug, Clone, Default)]
pub struct StartPlan {
    /// The agent's own id of the thread's last conversation with it.
    pub resume: Option<String>,
    /// Remembered settings, by key: the mode to start in, then options.
    pub settings: Vec<(String, String)>,
    /// The thread's permission mode by the agent's id, to return to once it
    /// stops planning.
    pub permission_mode_id: String,
    /// Sent ahead of the first prompt unless the conversation is continued.
    pub handoff: Option<Handoff>,
}

struct Session {
    info: SessionInfo,
    agent: AgentKind,
    /// The agent's own name for the conversation.
    agent_session_id: String,
    shared: Arc<Shared>,
    commands: UnboundedSender<Command>,
    /// Context still to be sent with the first prompt.
    handoff: Mutex<Option<Handoff>>,
}

pub struct AgentManager {
    backend: Arc<dyn AgentBackend>,
    sessions: Registry,
    sink: Sink,
    /// How long a stopped session has to end.
    stop_timeout: Duration,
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
            stop_timeout: STOP_TIMEOUT,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_stop_timeout(&mut self, timeout: Duration) {
        self.stop_timeout = timeout;
    }

    /// The agent the thread has running, if any, and whether it has been told
    /// to stop. A thread never has more than one.
    pub fn running(&self, thread_id: &str) -> Option<(AgentKind, SessionInfo, bool)> {
        let sessions = lock(&self.sessions);
        let mut matching = sessions
            .values()
            .filter(|session| session.info.thread_id == thread_id);
        let session = matching.next()?;
        debug_assert!(matching.next().is_none(), "two agents for one thread");
        Some((
            session.agent,
            session.info.clone(),
            session.shared.is_stopping(),
        ))
    }

    /// Starts an agent in `cwd`, or returns the one the thread already has.
    /// A thread runs one agent at a time: one of another kind is stopped
    /// first, and nothing starts until it has ended. Blocks until it is ready
    /// for a prompt.
    ///
    /// Callers must not start the same thread's agent concurrently.
    pub fn start(
        &self,
        thread_id: &str,
        agent: AgentKind,
        cwd: &Path,
        plan: StartPlan,
    ) -> Result<SessionInfo> {
        match self.running(thread_id) {
            Some((running, info, false)) if running == agent => return Ok(info),
            // Still alive past its deadline: a second agent must not join it
            // in the worktree.
            Some(_) if !self.stop_thread(thread_id) => return Err(CoreError::Busy),
            Some(_) | None => {}
        }

        let info = SessionInfo {
            id: uuid::Uuid::new_v4().to_string(),
            thread_id: thread_id.to_owned(),
            program: agent.as_str().to_owned(),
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
            agent,
            cwd: cwd.to_owned(),
            plan,
        };
        let handle = commands.clone();
        std::thread::spawn(move || task.run(handle, inbox, ready_tx));

        match ready.recv_timeout(START_TIMEOUT) {
            Ok(result) => result.map(|()| info),
            Err(RecvTimeoutError::Timeout) => {
                let _ = commands.send(Command::Stop);
                Err(CoreError::Agent(format!(
                    "{} took too long to start",
                    agent.name()
                )))
            }
            Err(RecvTimeoutError::Disconnected) => Err(CoreError::Agent(format!(
                "{} stopped while starting",
                agent.name()
            ))),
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

    /// The thread a session belongs to, its agent and the agent's name for it.
    pub fn identify(&self, id: &str) -> Result<(String, AgentKind, String)> {
        let session = self.session(id)?;
        Ok((
            session.info.thread_id.clone(),
            session.agent,
            session.agent_session_id.clone(),
        ))
    }

    /// Sends a prompt. `record` runs only once the agent has accepted the turn,
    /// with the note to save when earlier context goes along with it, and
    /// returns the saved user message.
    pub fn prompt(
        &self,
        id: &str,
        text: &str,
        record: impl FnOnce(Option<&str>) -> Result<MessageRecord>,
    ) -> Result<MessageRecord> {
        let session = self.session(id)?;
        let note = lock(&session.handoff).as_ref().map(|h| h.note.clone());
        let recorded = session.shared.begin(|| record(note.as_deref()))?;
        let mut blocks = Vec::new();
        if let Some(handoff) = lock(&session.handoff).take() {
            blocks.push(handoff.text);
        }
        blocks.push(text.to_owned());
        if session.commands.send(Command::Prompt(blocks)).is_err() {
            session.shared.finish(
                TurnOutcome::Failed,
                Some(format!("{} is no longer running", session.agent.name())),
            );
        }
        Ok(recorded)
    }

    fn setting(&self, id: &str, command: impl FnOnce(Reply) -> Command) -> Result<AgentSettings> {
        let session = self.session(id)?;
        let (reply, result) = mpsc::sync_channel(1);
        session
            .commands
            .send(command(reply))
            .map_err(|_| CoreError::Agent(format!("{} is no longer running", session.agent)))?;
        match result.recv_timeout(SETTING_TIMEOUT) {
            Ok(outcome) => outcome.map(|()| session.shared.settings()),
            Err(_) => Err(CoreError::Agent(format!(
                "{} did not confirm the change",
                session.agent
            ))),
        }
    }

    /// Switches the session to one of the modes its agent offers, because a
    /// client asked. No other change of mode may give the agent more reach.
    pub fn set_mode(&self, id: &str, mode: &str) -> Result<AgentSettings> {
        let shared = self.session(id)?.shared.clone();
        shared.expect_mode(mode);
        let result = self.setting(id, |reply| Command::SetMode(mode.to_owned(), reply));
        shared.mode_settled(mode);
        result
    }

    /// Records the thread's permission mode, to return to after planning.
    pub fn set_permission_mode_id(&self, id: &str, mode: &str) -> Result<()> {
        self.session(id)?.shared.set_permission_mode_id(mode);
        Ok(())
    }

    /// Chooses a value for one of the agent's options, such as its model.
    pub fn set_option(&self, id: &str, option: &str, value: &str) -> Result<AgentSettings> {
        self.setting(id, |reply| Command::SetOption {
            option: option.to_owned(),
            value: value.to_owned(),
            reply,
        })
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

    /// Stops the thread's agent. `false` if it had not ended in time; it stays
    /// told to stop.
    pub fn stop_thread(&self, thread_id: &str) -> bool {
        self.stop_matching(|info| info.thread_id == thread_id)
    }

    pub fn stop_all(&self) {
        self.stop_matching(|_| true);
    }

    /// Returns whether every matching session ended before the deadline.
    fn stop_matching(&self, matches: impl Fn(&SessionInfo) -> bool) -> bool {
        for session in lock(&self.sessions).values() {
            if matches(&session.info) {
                session.shared.stopping();
                let _ = session.commands.send(Command::Stop);
            }
        }
        let deadline = Instant::now() + self.stop_timeout;
        loop {
            if !lock(&self.sessions).values().any(|s| matches(&s.info)) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Asks each agent to erase its own transcripts of the given sessions.
    /// Fails if any of them could not.
    pub fn delete_history(&self, cwd: &Path, sessions: &[(AgentKind, String)]) -> Result<()> {
        let mut by_agent: BTreeMap<AgentKind, Vec<String>> = BTreeMap::new();
        for (agent, id) in sessions {
            by_agent.entry(*agent).or_default().push(id.clone());
        }
        let mut outcome = Ok(());
        for (agent, ids) in by_agent {
            let backend = self.backend.clone();
            let cwd = cwd.to_owned();
            let deleted = std::thread::spawn(move || {
                runtime()?.block_on(connection::delete_history(
                    backend.as_ref(),
                    agent,
                    &cwd,
                    &ids,
                ))
            })
            .join()
            .map_err(|_| CoreError::Agent("history removal failed".to_owned()))
            .and_then(|result| result);
            if deleted.is_err() && outcome.is_ok() {
                outcome = deleted;
            }
        }
        outcome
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
    agent: AgentKind,
    cwd: PathBuf,
    plan: StartPlan,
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
            self.agent,
            self.sink.clone(),
        ));
        let StartPlan {
            resume,
            settings,
            permission_mode_id,
            handoff,
        } = self.plan;
        shared.set_permission_mode_id(&permission_mode_id);
        shared.attach(Arc::downgrade(&shared), commands.downgrade());
        let opened = |result: Result<Opened>| match result {
            Ok(opened) => {
                let session = Session {
                    info: self.info.clone(),
                    agent: self.agent,
                    agent_session_id: opened.agent_session_id,
                    shared: shared.clone(),
                    commands,
                    // A continued conversation needs no reminder.
                    handoff: Mutex::new(handoff.filter(|_| !opened.resumed)),
                };
                {
                    let mut sessions = lock(&self.sessions);
                    if sessions
                        .values()
                        .any(|other| other.info.thread_id == self.info.thread_id)
                    {
                        let _ = ready.send(Err(CoreError::Busy));
                        return false;
                    }
                    sessions.insert(self.info.id.clone(), Arc::new(session));
                }
                (self.sink)(AgentEvent::Session(SessionEvent::Started(
                    self.info.clone(),
                )));
                ready.send(Ok(())).is_ok()
            }
            Err(err) => ready.send(Err(err)).is_ok(),
        };
        let resume = Resume {
            session: resume,
            settings,
        };
        runtime.block_on(connection::serve(
            self.backend.as_ref(),
            self.agent,
            &self.cwd,
            resume,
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
