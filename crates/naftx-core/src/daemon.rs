//! The engine behind `naftxd`: single owner of all persistent and running state.
//!
//! Methods are synchronous and may block on disk or process I/O; async callers
//! run them on a blocking thread. Changes are broadcast as [`EngineEvent`]s.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;
use uuid::Uuid;

use crate::config::{self, Config};
use crate::db::{self, Db, DeviceRecord, MessageRecord, Role, ThreadRecord};
use crate::pty::{AgentCommand, SessionEvent, SessionInfo, SessionManager, TerminalSize};
use crate::{CoreError, Result, fsutil, telemetry, worktree};

const EVENT_CAPACITY: usize = 1024;
const MAX_TITLE_BYTES: usize = 512;
const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub enum EngineEvent {
    ThreadCreated(ThreadRecord),
    ThreadDeleted { thread_id: String },
    MessageAdded(MessageRecord),
    MessageDeleted { thread_id: String, id: String },
    SettingsChanged(Config),
    DeviceRevoked { device_id: String },
    Session(SessionEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadDeletion {
    /// Set when the thread's worktree was left on disk, normally because it
    /// holds uncommitted work.
    pub worktree_retained: Option<PathBuf>,
}

pub struct Engine {
    home: PathBuf,
    config: Mutex<Config>,
    db: Db,
    sessions: SessionManager,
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
        fsutil::create_private_dir(home)?;
        let config = Config::load(&home.join(config::FILE_NAME))?;
        let db = Db::open(&home.join(db::FILE_NAME))?;
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let session_events = events.clone();
        let sessions = SessionManager::new(move |event| {
            // Sending fails only when nobody is subscribed.
            let _ = session_events.send(EngineEvent::Session(event));
        });
        Ok(Self {
            home: home.to_owned(),
            config: Mutex::new(config),
            db,
            sessions,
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
    /// directory name.
    pub fn create_thread(&self, title: &str, project_path: &Path) -> Result<ThreadRecord> {
        let project = fsutil::canonical_dir(project_path)?;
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
        };
        self.db.insert_thread(&thread)?;
        self.emit(EngineEvent::ThreadCreated(thread.clone()));
        Ok(thread)
    }

    /// Stops the thread's agents, hard-deletes its records and removes its
    /// worktree if that loses no work.
    pub fn delete_thread(&self, id: &str) -> Result<ThreadDeletion> {
        let thread = self.db.thread(id)?;
        self.sessions.kill_thread(id);
        self.db.delete_thread(id)?;
        self.emit(EngineEvent::ThreadDeleted {
            thread_id: id.to_owned(),
        });

        let worktrees = self.worktrees_dir();
        let removed = worktree::remove_if_clean(Path::new(&thread.project_path), &worktrees, id);
        Ok(ThreadDeletion {
            worktree_retained: removed.err().map(|_| worktrees.join(id)),
        })
    }

    pub fn messages(&self, thread_id: &str) -> Result<Vec<MessageRecord>> {
        self.db.thread(thread_id)?;
        self.db.messages(thread_id)
    }

    pub fn add_message(&self, thread_id: &str, role: Role, body: &str) -> Result<MessageRecord> {
        require_text("message", body, MAX_BODY_BYTES)?;
        let message = MessageRecord {
            id: new_id(),
            thread_id: thread_id.to_owned(),
            role,
            body: body.to_owned(),
            created_at_ms: now_ms(),
        };
        self.db.insert_message(&message)?;
        self.emit(EngineEvent::MessageAdded(message.clone()));
        Ok(message)
    }

    pub fn delete_message(&self, thread_id: &str, id: &str) -> Result<()> {
        self.db.delete_message(thread_id, id)?;
        self.emit(EngineEvent::MessageDeleted {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        });
        Ok(())
    }

    fn worktrees_dir(&self) -> PathBuf {
        self.home.join("worktrees")
    }

    /// Launches an agent in the thread's isolated worktree.
    pub fn start_session(
        &self,
        thread_id: &str,
        command: &AgentCommand,
        size: TerminalSize,
    ) -> Result<SessionInfo> {
        require_text("program", &command.program, MAX_TITLE_BYTES)?;
        let thread = self.db.thread(thread_id)?;
        let worktree = worktree::ensure(
            Path::new(&thread.project_path),
            &self.worktrees_dir(),
            &thread.id,
        )?;
        self.sessions
            .spawn(&thread.id, command, &worktree.path, size)
    }

    pub fn sessions(&self) -> &SessionManager {
        &self.sessions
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

    /// Stops all agent processes.
    pub fn shutdown(&self) {
        self.sessions.kill_all();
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
            Ok(EngineEvent::ThreadDeleted { .. })
        ));
    }

    #[test]
    fn deleting_a_thread_keeps_a_dirty_worktree() {
        let (home, project, engine) = engine();
        let thread = engine.create_thread("x", project.path()).unwrap();
        let worktree =
            worktree::ensure(project.path(), &home.path().join("worktrees"), &thread.id).unwrap();
        std::fs::write(worktree.path.join("work.txt"), "unsaved").unwrap();

        let deletion = engine.delete_thread(&thread.id).unwrap();

        assert_eq!(deletion.worktree_retained, Some(worktree.path.clone()));
        assert!(worktree.path.join("work.txt").is_file());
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
}
