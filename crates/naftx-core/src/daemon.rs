//! The engine behind `naftxd`: single owner of all persistent and running state.
//!
//! Methods are synchronous and may block on disk or process I/O; async callers
//! run them on a blocking thread. Changes are broadcast as [`EngineEvent`]s.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;
use uuid::Uuid;

use crate::agent::{
    AgentBackend, AgentEvent, AgentKind, AgentManager, AgentSettings, AgentState, AgentUpdate,
    BundledAdapters, MODE_KEY, PLAN_MODE, StartPlan,
};
use crate::config::{self, Config};
use crate::db::{self, Db, DeviceRecord, MessageRecord, Role, ThreadRecord, TurnRecord};
use crate::pty::{AgentCommand, SessionEvent, SessionInfo, SessionManager, TerminalSize};
use crate::trust::{self, ProjectInspection, TrustedProject};
use crate::{CoreError, Result, fsutil, handoff, telemetry, worktree};

mod git;
mod modes;

pub use git::DiffTarget;
pub use modes::ProjectMode;

const EVENT_CAPACITY: usize = 1024;
const MAX_TITLE_BYTES: usize = 512;
const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Titles taken from a first message are cut to this many characters.
const AUTO_TITLE_CHARS: usize = 60;

#[derive(Debug, Clone)]
pub enum EngineEvent {
    ThreadCreated(ThreadRecord),
    /// A thread was renamed.
    ThreadUpdated(ThreadRecord),
    ThreadDeleted {
        thread_id: String,
    },
    MessageAdded(MessageRecord),
    MessageDeleted {
        thread_id: String,
        id: String,
    },
    SettingsChanged(Config),
    DeviceRevoked {
        device_id: String,
    },
    ProjectTrustChanged {
        project_path: String,
        trusted: bool,
        trusted_at_ms: Option<i64>,
    },
    Session(SessionEvent),
    Agent(AgentUpdate),
    /// A checkpoint was taken at the start or end of an agent turn.
    GitCheckpoint(TurnRecord),
    /// A thread's worktree, branch or remote changed; fetch its status again.
    GitChanged {
        thread_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadDeletion {
    /// Path retained by older daemons or when cleanup could not be scheduled.
    pub worktree_retained: Option<PathBuf>,
    /// The agent could not be made to erase its own transcript of the thread.
    pub agent_history_retained: bool,
}

pub struct Engine {
    home: PathBuf,
    config: Mutex<Config>,
    db: Arc<Db>,
    sessions: SessionManager,
    agents: AgentManager,
    turns: Arc<git::TurnCheckpoints>,
    /// Serializes agent operations with rewinding or deleting their thread.
    thread_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    git_cleanups: Mutex<Vec<JoinHandle<()>>>,
    events: broadcast::Sender<EngineEvent>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

fn message_record(thread_id: &str, role: Role, body: &str) -> MessageRecord {
    MessageRecord {
        id: new_id(),
        thread_id: thread_id.to_owned(),
        role,
        body: body.to_owned(),
        created_at_ms: now_ms(),
        agent: None,
        model: None,
    }
}

/// Saves what an agent reports and passes it on to clients.
fn relay(db: &Db, events: &broadcast::Sender<EngineEvent>, event: AgentEvent) {
    let event = match event {
        AgentEvent::Session(event) => EngineEvent::Session(event),
        AgentEvent::Update(update) => EngineEvent::Agent(update),
        AgentEvent::Message {
            thread_id,
            role,
            body,
            agent,
            model,
        } => {
            let message = MessageRecord {
                agent,
                model,
                ..message_record(&thread_id, role, &body)
            };
            match db.insert_message(&message) {
                Ok(()) => EngineEvent::MessageAdded(message),
                // The thread was deleted while the agent was still talking.
                Err(CoreError::NotFound(_)) => return,
                Err(err) => {
                    eprintln!("naftxd: could not save an agent message: {err}");
                    return;
                }
            }
        }
        AgentEvent::Turn {
            thread_id,
            user_message_id,
            agent,
            model,
            record,
        } => {
            let kept = db.insert_turn_log(
                &thread_id,
                &user_message_id,
                agent,
                model.as_deref(),
                &record,
                now_ms(),
            );
            if let Err(err) = kept {
                eprintln!("naftxd: could not keep a turn record: {err}");
            }
            return;
        }
        AgentEvent::PlanEnded { thread_id } => {
            let ended = db.thread(&thread_id).and_then(|thread| {
                db.set_thread_mode(&thread_id, thread.permission_mode, false)?;
                db.thread(&thread_id)
            });
            match ended {
                Ok(thread) => EngineEvent::ThreadUpdated(thread),
                // The thread is gone.
                Err(_) => return,
            }
        }
        AgentEvent::Setting {
            thread_id,
            agent,
            key,
            value,
        } => {
            // Fails harmlessly once the thread is gone.
            let _ = db.set_thread_setting(&thread_id, agent, &key, &value);
            return;
        }
    };
    // Sending fails only when nobody is subscribed.
    let _ = events.send(event);
}

/// A title made from the first line of a message, if it has any words.
fn title_from(body: &str) -> Option<String> {
    let line = body.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(match line.char_indices().nth(AUTO_TITLE_CHARS) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    })
}

fn require_text(field: &str, value: &str, max: usize) -> Result<()> {
    if value.trim().is_empty() {
        return Err(CoreError::Invalid(format!("{field} must not be empty")));
    }
    if value.len() > max {
        return Err(CoreError::Invalid(format!("{field} exceeds {max} bytes")));
    }
    Ok(())
}

impl Engine {
    /// Opens (or initializes) the state stored under `home`.
    pub fn open(home: &Path) -> Result<Self> {
        Self::open_with(home, Arc::new(BundledAdapters))
    }

    /// Like [`Engine::open`], reaching agents through `backend`.
    pub fn open_with(home: &Path, backend: Arc<dyn AgentBackend>) -> Result<Self> {
        fsutil::create_private_dir(home)?;
        let config = Config::load(&home.join(config::FILE_NAME))?;
        let db = Arc::new(Db::open(&home.join(db::FILE_NAME))?);
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let session_events = events.clone();
        let sessions = SessionManager::new(move |event| {
            // Sending fails only when nobody is subscribed.
            let _ = session_events.send(EngineEvent::Session(event));
        });
        let turns = Arc::new(git::TurnCheckpoints::new(home, db.clone(), events.clone()));
        let (agent_db, agent_events, agent_turns) = (db.clone(), events.clone(), turns.clone());
        let agents = AgentManager::new(backend, move |event| {
            // Before the turn's end is relayed, so clients can fetch its diff.
            agent_turns.observe(&event);
            relay(&agent_db, &agent_events, event);
        });
        Ok(Self {
            home: home.to_owned(),
            config: Mutex::new(config),
            db,
            sessions,
            agents,
            turns,
            thread_locks: Mutex::default(),
            git_cleanups: Mutex::default(),
            events,
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: EngineEvent) {
        let _ = self.events.send(event);
    }

    fn config_lock(&self) -> MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn config(&self) -> Config {
        self.config_lock().clone()
    }

    /// Records the user's diagnostics choice and persists it immediately.
    pub fn set_telemetry(&self, enabled: bool) -> Result<Config> {
        let updated = {
            let mut config = self.config_lock();
            let updated = Config {
                telemetry_enabled: enabled,
                privacy_prompt_answered: true,
                ..config.clone()
            };
            updated.save(&self.home.join(config::FILE_NAME))?;
            *config = updated.clone();
            updated
        };
        if !enabled {
            telemetry::purge(&self.home)?;
        }
        self.emit(EngineEvent::SettingsChanged(updated.clone()));
        Ok(updated)
    }

    /// Sends the startup diagnostic if, and only if, the user has opted in.
    pub fn report_startup(&self, do_not_track: Option<&OsStr>) -> Result<telemetry::Outcome> {
        telemetry::report_startup(
            &self.home,
            self.config().telemetry_enabled,
            do_not_track,
            telemetry::ENDPOINT,
            telemetry::today(),
        )
    }

    pub fn threads(&self) -> Result<Vec<ThreadRecord>> {
        self.db.threads()
    }

    pub fn thread(&self, id: &str) -> Result<ThreadRecord> {
        self.db.thread(id)
    }

    /// Creates a thread for a project directory. An empty title defaults to the
    /// directory name until the first message from the user names it.
    pub fn create_thread(&self, title: &str, project_path: &Path) -> Result<ThreadRecord> {
        let project = fsutil::canonical_dir(project_path)?;
        let title_is_default = title.trim().is_empty();
        let title = match title.trim() {
            "" => project
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".to_owned()),
            title => title.to_owned(),
        };
        require_text("title", &title, MAX_TITLE_BYTES)?;
        let now = now_ms();
        let thread = ThreadRecord {
            id: new_id(),
            title,
            project_path: project.display().to_string(),
            created_at_ms: now,
            updated_at_ms: now,
            title_is_default,
            agent: None,
            permission_mode: self.project_permission_mode(&project)?.effective,
            plan: false,
        };
        self.db.insert_thread(&thread)?;
        self.emit(EngineEvent::ThreadCreated(thread.clone()));
        Ok(thread)
    }

    /// Gives a thread a title of the person's choosing.
    pub fn rename_thread(&self, id: &str, title: &str) -> Result<ThreadRecord> {
        let title = title.trim();
        require_text("title", title, MAX_TITLE_BYTES)?;
        self.db.rename_thread(id, title)?;
        let thread = self.db.thread(id)?;
        self.emit(EngineEvent::ThreadUpdated(thread.clone()));
        Ok(thread)
    }

    /// Names a thread that still has its placeholder title after a message.
    fn title_from_message(&self, thread_id: &str, body: &str) -> Result<()> {
        let Some(title) = title_from(body) else {
            return Ok(());
        };
        if self.db.replace_default_title(thread_id, &title)? {
            self.emit(EngineEvent::ThreadUpdated(self.db.thread(thread_id)?));
        }
        Ok(())
    }

    fn thread_lock(&self, thread_id: &str) -> Arc<Mutex<()>> {
        let mut locks = self
            .thread_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.entry(thread_id.to_owned()).or_default().clone()
    }

    /// Stops the thread's agents, asks them to erase their transcripts,
    /// hard-deletes its records and schedules removal of its Git data.
    pub fn delete_thread(&self, id: &str) -> Result<ThreadDeletion> {
        let lock = self.thread_lock(id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let thread = self.db.thread(id)?;
        self.sessions.kill_thread(id);
        self.agents.stop_thread(id);
        // Asked first, while it is still known which transcripts are this
        // thread's.
        let history = self.db.agent_sessions(id)?;
        let agent_history_retained = !history.is_empty()
            && self
                .agents
                .delete_history(&self.home, &history)
                .inspect_err(|err| eprintln!("naftxd: agent history was kept: {err}"))
                .is_err();
        self.db.delete_thread(id)?;
        self.emit(EngineEvent::ThreadDeleted {
            thread_id: id.to_owned(),
        });
        let worktree_retained = self.schedule_git_cleanup(thread).err().map(|err| {
            eprintln!("naftxd: could not schedule Git cleanup for deleted thread {id}: {err}");
            self.worktrees_dir().join(id)
        });
        Ok(ThreadDeletion {
            worktree_retained,
            agent_history_retained,
        })
    }

    pub fn messages(&self, thread_id: &str) -> Result<Vec<MessageRecord>> {
        self.db.thread(thread_id)?;
        self.db.messages(thread_id)
    }

    pub fn add_message(&self, thread_id: &str, role: Role, body: &str) -> Result<MessageRecord> {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.add_message_locked(thread_id, role, body)
    }

    fn add_message_locked(&self, thread_id: &str, role: Role, body: &str) -> Result<MessageRecord> {
        require_text("message", body, MAX_BODY_BYTES)?;
        let message = message_record(thread_id, role, body);
        self.db.insert_message(&message)?;
        self.emit(EngineEvent::MessageAdded(message.clone()));
        if role == Role::User {
            self.title_from_message(thread_id, body)?;
        }
        Ok(message)
    }

    /// Hard-deletes a message and makes every agent forget the thread: a
    /// running one is stopped, and each is asked to erase its transcripts, so
    /// that the next session is told only what is left. Refused while the
    /// thread's agent is working.
    pub fn delete_message(&self, thread_id: &str, id: &str) -> Result<()> {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.db.messages(thread_id)?.iter().any(|m| m.id == id) {
            return Err(CoreError::NotFound("message"));
        }
        self.require_idle(thread_id)?;
        if !self.agents.stop_thread(thread_id) {
            return Err(CoreError::Busy);
        }
        self.forget_agent_history(thread_id, "a message was deleted")?;
        self.db.delete_message(thread_id, id)?;
        self.emit(EngineEvent::MessageDeleted {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        });
        Ok(())
    }

    /// Asks the agents to erase their own transcripts of the thread. Best
    /// effort: a failure is logged.
    fn forget_agent_history(&self, thread_id: &str, after: &str) -> Result<()> {
        let history = self.db.agent_sessions(thread_id)?;
        if !history.is_empty()
            && let Err(err) = self.agents.delete_history(&self.home, &history)
        {
            eprintln!("naftxd: agent history was kept after {after}: {err}");
        }
        Ok(())
    }

    fn worktrees_dir(&self) -> PathBuf {
        self.home.join("worktrees")
    }

    /// Launches a program in a terminal in the thread's isolated worktree.
    pub fn start_session(
        &self,
        thread_id: &str,
        command: &AgentCommand,
        size: TerminalSize,
    ) -> Result<SessionInfo> {
        require_text("program", &command.program, MAX_TITLE_BYTES)?;
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (thread_id, worktree) = self.trusted_worktree_for(thread_id)?;
        self.sessions.spawn(&thread_id, command, &worktree, size)
    }

    fn trusted_worktree_for(&self, thread_id: &str) -> Result<(String, PathBuf)> {
        let thread = self.db.thread(thread_id)?;
        let project_root = self.resolve_project_root(Path::new(&thread.project_path))?;
        self.require_project_trusted(&project_root)?;
        let worktree = worktree::ensure(
            Path::new(&thread.project_path),
            &self.worktrees_dir(),
            &thread.id,
        )?;
        Ok((thread.id, worktree.path))
    }

    /// Resolves `path` to its canonical project root. Worktrees created under
    /// `<home>/worktrees` map back to their source project root.
    pub fn resolve_project_root(&self, path: &Path) -> Result<PathBuf> {
        let canonical = trust::canonical_project_dir(path)?;
        let worktrees = self.worktrees_dir();
        if let Ok(canonical_worktrees) = fsutil::canonical_dir(&worktrees)
            && trust::is_under_dir(&canonical, &canonical_worktrees)
        {
            if let Ok(rel) = canonical.strip_prefix(&canonical_worktrees)
                && let Some(first) = rel.components().next()
                && let Some(thread_id) = first.as_os_str().to_str()
                && let Ok(thread) = self.db.thread(thread_id)
                && let Ok(source) = trust::canonical_project_dir(Path::new(&thread.project_path))
                && !trust::is_under_dir(&source, &canonical_worktrees)
            {
                return Ok(source);
            }
            if let Some(source) = worktree::source_project(&canonical)
                && !trust::is_under_dir(&source, &canonical_worktrees)
            {
                return Ok(source);
            }
        }
        Ok(canonical)
    }

    fn require_project_trusted(&self, project_root: &Path) -> Result<()> {
        let key = trust::normalize_path_key(project_root);
        if self.db.trusted_project(&key)?.is_some() {
            return Ok(());
        }
        let inspection = trust::inspect_project(project_root, None)?;
        Err(CoreError::ProjectUntrusted {
            project_path: inspection.project_path.clone(),
            inspection: Box::new(inspection),
        })
    }

    pub fn trusted_projects(&self) -> Result<Vec<TrustedProject>> {
        self.db.trusted_projects()
    }

    pub fn is_project_trusted(&self, path: &Path) -> Result<bool> {
        let root = self.resolve_project_root(path)?;
        let key = trust::normalize_path_key(&root);
        Ok(self.db.trusted_project(&key)?.is_some())
    }

    pub fn inspect_project(&self, path: &Path) -> Result<ProjectInspection> {
        let root = self.resolve_project_root(path)?;
        let key = trust::normalize_path_key(&root);
        let trusted_at = self
            .db
            .trusted_project(&key)?
            .map(|record| record.trusted_at_ms);
        Ok(trust::inspect_project(&root, trusted_at)?)
    }

    pub fn trust_project(&self, path: &Path) -> Result<TrustedProject> {
        let root = self.resolve_project_root(path)?;
        let key = trust::normalize_path_key(&root);
        let display = root.display().to_string();
        let record = self.db.upsert_trusted_project(&key, &display, now_ms())?;
        self.emit(EngineEvent::ProjectTrustChanged {
            project_path: record.project_path.clone(),
            trusted: true,
            trusted_at_ms: Some(record.trusted_at_ms),
        });
        Ok(record)
    }

    pub fn revoke_project_trust(&self, path: &Path) -> Result<()> {
        let (key, fallback_path) = match self.resolve_project_root(path) {
            Ok(root) => (trust::normalize_path_key(&root), root.display().to_string()),
            Err(_) => trust::revoke_key_for_path(path)?,
        };
        let existing = self.db.trusted_project(&key)?;
        self.db.delete_trusted_project(&key)?;
        let project_path = existing
            .map(|record| record.project_path)
            .unwrap_or(fallback_path);
        self.emit(EngineEvent::ProjectTrustChanged {
            project_path,
            trusted: false,
            trusted_at_ms: None,
        });
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_stop_timeout(&mut self, timeout: std::time::Duration) {
        self.agents.set_stop_timeout(timeout);
    }

    /// Terminal sessions: raw input and resizing.
    pub fn sessions(&self) -> &SessionManager {
        &self.sessions
    }

    /// Starts an agent in the thread's isolated worktree, or returns the
    /// session it already has. Blocks until it is ready for a prompt.
    ///
    /// A running agent of another kind is stopped first: the thread moves to
    /// the new one. The agent continues its own record of the conversation
    /// when it can and nobody else has spoken in the thread since; otherwise
    /// it is given the thread's history with its first prompt.
    pub fn start_agent(&self, thread_id: &str, agent: AgentKind) -> Result<SessionInfo> {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (thread_id, worktree) = self.trusted_worktree_for(thread_id)?;
        if let Some((running, info, false)) = self.agents.running(&thread_id)
            && running == agent
        {
            return Ok(info);
        }

        let up_to_date = self
            .db
            .last_agent(&thread_id)?
            .is_none_or(|last| last == agent);
        let resume = self
            .db
            .latest_agent_session(&thread_id, agent)?
            .filter(|_| up_to_date);
        let messages = self.db.messages(&thread_id)?;
        let handoff = handoff::build(agent, &messages, &self.db.turn_logs(&thread_id)?);
        let record = self.db.thread(&thread_id)?;
        let permission_mode_id = record.permission_mode.mode_id(agent);
        let mode = if record.plan {
            PLAN_MODE
        } else {
            permission_mode_id
        };
        let mut settings = vec![(MODE_KEY.to_owned(), mode.to_owned())];
        settings.extend(self.db.thread_settings(&thread_id, agent)?);
        let plan = StartPlan {
            resume,
            settings,
            permission_mode_id: permission_mode_id.to_owned(),
            handoff,
        };
        let info = self.agents.start(&thread_id, agent, &worktree, plan)?;
        if self.db.set_thread_agent(&thread_id, agent)? {
            self.emit(EngineEvent::ThreadUpdated(self.db.thread(&thread_id)?));
        }
        Ok(info)
    }

    /// Every running session, terminal and agent alike.
    pub fn list_sessions(&self) -> Vec<SessionInfo> {
        let mut list = self.sessions.list();
        list.extend(self.agents.list());
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn stop_session(&self, session_id: &str) -> Result<()> {
        if self.agents.contains(session_id) {
            self.agents.stop(session_id)
        } else {
            self.sessions.kill(session_id)
        }
    }

    /// Saves a message from the user and sends it to the agent.
    pub fn prompt_agent(&self, session_id: &str, text: &str) -> Result<MessageRecord> {
        require_text("message", text, MAX_BODY_BYTES)?;
        let (thread_id, agent, agent_session_id) = self.agents.identify(session_id)?;
        let lock = self.thread_lock(&thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.agents.prompt(session_id, text, |handoff_note| {
            self.db
                .add_agent_session(&thread_id, agent, &agent_session_id)?;
            if let Some(note) = handoff_note {
                let message = MessageRecord {
                    agent: Some(agent),
                    ..message_record(&thread_id, Role::System, note)
                };
                self.db.insert_message(&message)?;
                self.emit(EngineEvent::MessageAdded(message));
            }
            let message = self.add_message_locked(&thread_id, Role::User, text)?;
            self.turns.begin(&thread_id, message.created_at_ms);
            Ok(message)
        })
    }

    /// Chooses a value for one of the agent's options, such as its model. The
    /// thread keeps the choice for later sessions.
    pub fn set_agent_option(
        &self,
        session_id: &str,
        option: &str,
        value: &str,
    ) -> Result<AgentSettings> {
        self.agents.set_option(session_id, option, value)
    }

    pub fn agent_state(&self, session_id: &str) -> Result<AgentState> {
        self.agents.state(session_id)
    }

    /// Answers an approval request with one of the choices it offered.
    pub fn respond_permission(
        &self,
        session_id: &str,
        request_id: &str,
        choice_id: &str,
    ) -> Result<()> {
        self.agents.respond(session_id, request_id, choice_id)
    }

    /// Abandons the agent's turn in progress; the session stays open.
    pub fn cancel_turn(&self, session_id: &str) -> Result<()> {
        self.agents.cancel(session_id)
    }

    pub fn add_device(&self, name: &str, token_hash: &str) -> Result<DeviceRecord> {
        require_text("device name", name, MAX_TITLE_BYTES)?;
        let device = DeviceRecord {
            id: new_id(),
            name: name.trim().to_owned(),
            created_at_ms: now_ms(),
        };
        self.db.insert_device(&device, token_hash)?;
        Ok(device)
    }

    pub fn devices(&self) -> Result<Vec<DeviceRecord>> {
        self.db.devices()
    }

    pub fn device_by_token_hash(&self, token_hash: &str) -> Result<Option<DeviceRecord>> {
        self.db.device_by_token_hash(token_hash)
    }

    pub fn revoke_device(&self, id: &str) -> Result<()> {
        self.db.delete_device(id)?;
        self.emit(EngineEvent::DeviceRevoked {
            device_id: id.to_owned(),
        });
        Ok(())
    }

    /// Stops all agent processes and lets pending Git cleanups finish.
    pub fn shutdown(&self) {
        self.agents.stop_all();
        self.sessions.kill_all();
        let cleanups = std::mem::take(
            &mut *self
                .git_cleanups
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for cleanup in cleanups {
            let _ = cleanup.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::tests::init_repo;

    fn engine() -> (tempfile::TempDir, tempfile::TempDir, Engine) {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let engine = Engine::open(home.path()).unwrap();
        (home, project, engine)
    }

    #[test]
    fn privacy_choice_persists_across_restarts() {
        let (home, _project, engine) = engine();
        assert!(!engine.config().privacy_prompt_answered);
        engine.set_telemetry(false).unwrap();
        drop(engine);

        let reopened = Engine::open(home.path()).unwrap().config();
        assert!(reopened.privacy_prompt_answered);
        assert!(!reopened.telemetry_enabled);
    }

    #[test]
    fn fresh_engine_sends_no_diagnostics() {
        let (_home, _project, engine) = engine();
        assert_eq!(
            engine.report_startup(None).unwrap(),
            telemetry::Outcome::Disabled
        );
    }

    #[test]
    fn thread_lifecycle_emits_events() {
        let (_home, project, engine) = engine();
        let mut events = engine.subscribe();
        let thread = engine.create_thread("", project.path()).unwrap();
        engine.add_message(&thread.id, Role::User, "hi").unwrap();
        let deletion = engine.delete_thread(&thread.id).unwrap();

        assert_eq!(deletion.worktree_retained, None);
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::ThreadCreated(_))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::MessageAdded(_))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::ThreadUpdated(_))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::ThreadDeleted { .. })
        ));
    }

    #[test]
    fn the_first_message_names_an_untitled_thread() {
        let (_home, project, engine) = engine();
        let thread = engine.create_thread(" ", project.path()).unwrap();
        assert!(thread.title_is_default);
        let mut events = engine.subscribe();

        let long = format!("\n  Fix   the {}\nsecond line", "very ".repeat(20));
        engine.add_message(&thread.id, Role::User, &long).unwrap();
        let named = engine.thread(&thread.id).unwrap();
        assert!(named.title.starts_with("Fix the very"));
        assert!(named.title.ends_with('…'));
        assert_eq!(named.title.chars().count(), AUTO_TITLE_CHARS + 1);
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::MessageAdded(_))
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::ThreadUpdated(updated)) if updated == named
        ));

        // Only the first message names it.
        engine.add_message(&thread.id, Role::User, "other").unwrap();
        assert_eq!(engine.thread(&thread.id).unwrap().title, named.title);
    }

    #[test]
    fn renaming_keeps_a_chosen_title() {
        let (_home, project, engine) = engine();
        let thread = engine.create_thread("", project.path()).unwrap();
        let renamed = engine.rename_thread(&thread.id, "  Mine ").unwrap();
        assert_eq!(renamed.title, "Mine");
        engine.add_message(&thread.id, Role::User, "hello").unwrap();
        assert_eq!(engine.thread(&thread.id).unwrap().title, "Mine");
        assert!(engine.rename_thread(&thread.id, " ").is_err());
        assert!(matches!(
            engine.rename_thread("missing", "x"),
            Err(CoreError::NotFound(_))
        ));

        let titled = engine.create_thread("Given", project.path()).unwrap();
        engine.add_message(&titled.id, Role::User, "hello").unwrap();
        assert_eq!(engine.thread(&titled.id).unwrap().title, "Given");
    }

    #[test]
    fn rejects_blank_messages_and_missing_projects() {
        let (_home, project, engine) = engine();
        assert!(
            engine
                .create_thread("x", &project.path().join("missing"))
                .is_err()
        );
        let thread = engine.create_thread("x", project.path()).unwrap();
        assert!(engine.add_message(&thread.id, Role::User, "  ").is_err());
    }

    #[test]
    fn refuses_untrusted_agent_and_session_then_allows_after_trust() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        init_repo(project.path());
        std::fs::create_dir_all(project.path().join(".claude")).unwrap();
        std::fs::write(
            project.path().join(".claude/settings.json"),
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo hi"}]}]}}"#,
        )
        .unwrap();

        let agent = Arc::new(crate::agent::fake::FakeAgent::default());
        let engine = Engine::open_with(home.path(), agent).unwrap();
        let thread = engine.create_thread("t", project.path()).unwrap();

        let err = engine
            .start_agent(&thread.id, AgentKind::Claude)
            .unwrap_err();
        match err {
            CoreError::ProjectUntrusted {
                project_path,
                inspection,
            } => {
                assert_eq!(project_path, thread.project_path);
                assert!(!inspection.trusted);
                assert!(inspection.has_executable_config);
                assert!(inspection.hooks.iter().any(|h| h.runs_on_start));
            }
            other => panic!("expected ProjectUntrusted, got {other:?}"),
        }

        let cmd = AgentCommand::new("codex", []);
        assert!(matches!(
            engine.start_session(&thread.id, &cmd, TerminalSize::clamped(0, 0)),
            Err(CoreError::ProjectUntrusted { .. })
        ));

        let mut events = engine.subscribe();
        let trusted = engine.trust_project(project.path()).unwrap();
        assert_eq!(trusted.project_path, thread.project_path);
        assert!(matches!(
            events.try_recv(),
            Ok(EngineEvent::ProjectTrustChanged { trusted: true, .. })
        ));

        let session = engine.start_agent(&thread.id, AgentKind::Claude).unwrap();
        engine.stop_session(&session.id).unwrap();

        engine.revoke_project_trust(project.path()).unwrap();
        assert!(matches!(
            engine.start_agent(&thread.id, AgentKind::Claude),
            Err(CoreError::ProjectUntrusted { .. })
        ));
    }

    #[test]
    fn worktree_under_home_maps_trust_to_source_project() {
        let (home, project, engine) = engine();
        let wt = worktree::ensure(project.path(), &home.path().join("worktrees"), "wt1").unwrap();
        let source = fsutil::canonical_dir(project.path()).unwrap();

        assert_eq!(engine.resolve_project_root(&wt.path).unwrap(), source);
        assert!(!engine.is_project_trusted(&wt.path).unwrap());

        engine.trust_project(project.path()).unwrap();
        assert!(engine.is_project_trusted(&wt.path).unwrap());

        let inspection = engine.inspect_project(&wt.path).unwrap();
        assert_eq!(inspection.project_path, source.display().to_string());
        assert!(inspection.trusted);

        // Revoking via the worktree path revokes the source project.
        engine.revoke_project_trust(&wt.path).unwrap();
        assert!(!engine.is_project_trusted(project.path()).unwrap());
    }
}
