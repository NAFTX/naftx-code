//! SQLite storage.
//!
//! Deletion is always physical: rows are removed with `DELETE`, freed pages are
//! zeroed (`secure_delete`) and the file is rebuilt with `VACUUM`. There are no
//! soft-delete flags. A rollback journal is used instead of WAL so that no side
//! file retains deleted content after a commit.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::agent::{AgentKind, PermissionMode};
use crate::handoff::{StoredTurn, TurnRecord as TurnLog};
use crate::trust::TrustedProject;
use crate::{CoreError, Result};

mod turns;

pub use turns::TurnRecord;

pub const FILE_NAME: &str = "naftx.db";

/// Each entry moves the schema up one `user_version`. Applied in order, each in
/// its own transaction, so a database is always at exactly one version. Never
/// edit a released entry: add another.
const MIGRATIONS: &[&str] = &[
    // 1: the first schema. `IF NOT EXISTS` because databases created before
    // versions were read already have these tables.
    "
CREATE TABLE IF NOT EXISTS threads (
    id            TEXT PRIMARY KEY,
    title         TEXT NOT NULL,
    project_path  TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id            TEXT PRIMARY KEY,
    thread_id     TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    role          TEXT NOT NULL CHECK (role IN ('user', 'agent', 'system')),
    body          TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_by_thread ON messages(thread_id, created_at_ms);
-- Conversations an agent keeps in its own storage, so they can be erased too.
CREATE TABLE IF NOT EXISTS agent_sessions (
    thread_id        TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    agent_session_id TEXT NOT NULL,
    PRIMARY KEY (thread_id, agent_session_id)
);
CREATE TABLE IF NOT EXISTS devices (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    token_hash    TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL
);
",
    // 2: more than one agent, settings remembered per thread, titles taken
    // from the first message, and what is needed to hand a thread to another
    // session or agent.
    "
ALTER TABLE agent_sessions ADD COLUMN agent TEXT NOT NULL DEFAULT 'claude';
ALTER TABLE threads ADD COLUMN title_is_default INTEGER NOT NULL DEFAULT 0;
-- The agent last started for the thread.
ALTER TABLE threads ADD COLUMN agent TEXT;
-- Who wrote an agent's message. Every earlier one was Claude's.
ALTER TABLE messages ADD COLUMN agent TEXT;
ALTER TABLE messages ADD COLUMN model TEXT;
UPDATE messages SET agent = 'claude' WHERE role = 'agent';
-- What each finished turn did with tools, and its plan. Removed with the
-- user message that started the turn.
CREATE TABLE turn_logs (
    thread_id       TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    user_message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    agent           TEXT NOT NULL,
    model           TEXT,
    record          TEXT NOT NULL,
    created_at_ms   INTEGER NOT NULL
);
CREATE INDEX turn_logs_by_thread ON turn_logs(thread_id, created_at_ms);
-- The permission mode and options (such as the model) last chosen for a
-- thread's agent.
CREATE TABLE thread_settings (
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    agent     TEXT NOT NULL,
    key       TEXT NOT NULL,
    value     TEXT NOT NULL,
    PRIMARY KEY (thread_id, agent, key)
);
",
    // 3: projects the user has trusted to run agents in.
    "
CREATE TABLE trusted_projects (
    project_key   TEXT PRIMARY KEY,
    project_path  TEXT NOT NULL,
    trusted_at_ms INTEGER NOT NULL
);
",
    // 4: agent turns and the worktree checkpoints taken around them.
    turns::SCHEMA,
    // 5: the permission mode chosen for a thread, and projects' defaults for
    // new ones. Threads that already exist were started supervised and stay so.
    // Modes used to be remembered per agent, including ones the agent chose
    // itself, so those are dropped.
    "
ALTER TABLE threads ADD COLUMN permission_mode TEXT NOT NULL DEFAULT 'supervised';
ALTER TABLE threads ADD COLUMN plan INTEGER NOT NULL DEFAULT 0;
DELETE FROM thread_settings WHERE key = 'mode';
CREATE TABLE project_modes (
    project_key     TEXT PRIMARY KEY,
    permission_mode TEXT NOT NULL
);
",
];

/// Brings the schema up to date.
fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let latest = MIGRATIONS.len();
    let applied = usize::try_from(current).unwrap_or(usize::MAX);
    if applied > latest {
        return Err(CoreError::Invalid(format!(
            "the database is from a newer NAFTX (schema {current}, this one knows {latest})"
        )));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        let version = i64::try_from(index + 1).unwrap_or(i64::MAX);
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRecord {
    pub id: String,
    pub title: String,
    pub project_path: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// The title is a placeholder, to be replaced by one taken from the first
    /// message.
    pub title_is_default: bool,
    /// The agent last started for the thread.
    pub agent: Option<AgentKind>,
    /// What the thread's agent may do without asking.
    pub permission_mode: PermissionMode,
    /// The agent plans and does not change anything.
    pub plan: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Agent,
    System,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "user" => Self::User,
            "agent" => Self::Agent,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRecord {
    pub id: String,
    pub thread_id: String,
    pub role: Role,
    pub body: String,
    pub created_at_ms: i64,
    /// The agent that wrote it, for messages from an agent session.
    pub agent: Option<AgentKind>,
    /// The model behind an agent's reply, where the agent names it.
    pub model: Option<String>,
}

/// A paired remote device. Only the hash of its session token is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
}

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        migrate(&mut conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(CoreError::io(path))?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // SQLite rolls back an interrupted transaction itself, so a poisoned
        // lock does not leave the connection in a bad state.
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn insert_thread(&self, thread: &ThreadRecord) -> Result<()> {
        self.conn().execute(
            "INSERT INTO threads
               (id, title, project_path, created_at_ms, updated_at_ms, title_is_default, agent,
                permission_mode, plan)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                thread.id,
                thread.title,
                thread.project_path,
                thread.created_at_ms,
                thread.updated_at_ms,
                thread.title_is_default,
                thread.agent.map(AgentKind::as_str),
                thread.permission_mode.as_str(),
                thread.plan
            ],
        )?;
        Ok(())
    }

    /// Most recently updated first.
    pub fn threads(&self) -> Result<Vec<ThreadRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, title, project_path, created_at_ms, updated_at_ms, title_is_default, agent,
                    permission_mode, plan
             FROM threads ORDER BY updated_at_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], thread_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn thread(&self, id: &str) -> Result<ThreadRecord> {
        self.conn()
            .query_row(
                "SELECT id, title, project_path, created_at_ms, updated_at_ms, title_is_default,
                        agent, permission_mode, plan
                 FROM threads WHERE id = ?1",
                [id],
                thread_from_row,
            )
            .optional()?
            .ok_or(CoreError::NotFound("thread"))
    }

    /// Gives a thread the title a person chose.
    pub fn rename_thread(&self, id: &str, title: &str) -> Result<()> {
        let changed = self.conn().execute(
            "UPDATE threads SET title = ?2, title_is_default = 0 WHERE id = ?1",
            params![id, title],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound("thread"));
        }
        Ok(())
    }

    /// Replaces a placeholder title. Returns `false`, changing nothing, when
    /// the thread already has a real one.
    pub fn replace_default_title(&self, id: &str, title: &str) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE threads SET title = ?2, title_is_default = 0
             WHERE id = ?1 AND title_is_default = 1",
            params![id, title],
        )?;
        Ok(changed > 0)
    }

    /// Records which agent the thread runs now. Returns whether it changed.
    pub fn set_thread_agent(&self, id: &str, agent: AgentKind) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE threads SET agent = ?2 WHERE id = ?1 AND agent IS NOT ?2",
            params![id, agent.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Records a thread's permission mode and whether it is planning. Returns
    /// whether either changed.
    pub fn set_thread_mode(&self, id: &str, mode: PermissionMode, plan: bool) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE threads SET permission_mode = ?2, plan = ?3
             WHERE id = ?1 AND (permission_mode IS NOT ?2 OR plan IS NOT ?3)",
            params![id, mode.as_str(), plan],
        )?;
        Ok(changed > 0)
    }

    /// The permission mode a project gives its new threads, if it has one.
    pub fn project_mode(&self, project_key: &str) -> Result<Option<PermissionMode>> {
        let mode: Option<String> = self
            .conn()
            .query_row(
                "SELECT permission_mode FROM project_modes WHERE project_key = ?1",
                [project_key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(mode.as_deref().and_then(PermissionMode::parse))
    }

    /// Sets a project's mode for new threads, or with `None` removes it.
    pub fn set_project_mode(&self, project_key: &str, mode: Option<PermissionMode>) -> Result<()> {
        let Some(mode) = mode else {
            let conn = self.conn();
            conn.execute(
                "DELETE FROM project_modes WHERE project_key = ?1",
                [project_key],
            )?;
            conn.execute_batch("VACUUM")?;
            return Ok(());
        };
        self.conn().execute(
            "INSERT INTO project_modes (project_key, permission_mode) VALUES (?1, ?2)
             ON CONFLICT (project_key) DO UPDATE SET permission_mode = excluded.permission_mode",
            params![project_key, mode.as_str()],
        )?;
        Ok(())
    }

    /// The agent that wrote the thread's latest message from an agent session.
    pub fn last_agent(&self, thread_id: &str) -> Result<Option<AgentKind>> {
        let agent: Option<String> = self
            .conn()
            .query_row(
                "SELECT agent FROM messages WHERE thread_id = ?1 AND agent IS NOT NULL
                 ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
                [thread_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(agent.as_deref().and_then(AgentKind::parse))
    }

    /// Keeps what a finished turn did, tied to the user message that opened
    /// the turn. Nothing is kept if that has been deleted.
    pub fn insert_turn_log(
        &self,
        thread_id: &str,
        user_message_id: &str,
        agent: AgentKind,
        model: Option<&str>,
        record: &TurnLog,
        created_at_ms: i64,
    ) -> Result<()> {
        let record = serde_json::to_string(record)
            .map_err(|err| CoreError::Invalid(format!("turn record: {err}")))?;
        self.conn().execute(
            "INSERT INTO turn_logs (thread_id, user_message_id, agent, model, record, created_at_ms)
             SELECT ?1, id, ?2, ?3, ?4, ?5 FROM messages
             WHERE thread_id = ?1 AND id = ?6",
            params![
                thread_id,
                agent.as_str(),
                model,
                record,
                created_at_ms,
                user_message_id
            ],
        )?;
        Ok(())
    }

    /// The kept turn records of a thread, oldest first. Unreadable ones are
    /// skipped.
    pub fn turn_logs(&self, thread_id: &str) -> Result<Vec<StoredTurn>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT user_message_id, record FROM turn_logs
             WHERE thread_id = ?1 ORDER BY created_at_ms, rowid",
        )?;
        let rows = stmt.query_map([thread_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let rows: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(user_message_id, record)| {
                Some(StoredTurn {
                    user_message_id,
                    record: serde_json::from_str(&record).ok()?,
                })
            })
            .collect())
    }

    pub fn insert_message(&self, message: &MessageRecord) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let touched = tx.execute(
            "UPDATE threads SET updated_at_ms = ?2 WHERE id = ?1",
            params![message.thread_id, message.created_at_ms],
        )?;
        if touched == 0 {
            return Err(CoreError::NotFound("thread"));
        }
        tx.execute(
            "INSERT INTO messages (id, thread_id, role, body, created_at_ms, agent, model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                message.id,
                message.thread_id,
                message.role.as_str(),
                message.body,
                message.created_at_ms,
                message.agent.map(AgentKind::as_str),
                message.model
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remembers that a thread used an agent's session. Repeats are ignored.
    pub fn add_agent_session(
        &self,
        thread_id: &str,
        agent: AgentKind,
        agent_session_id: &str,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO agent_sessions (thread_id, agent_session_id, agent)
             VALUES (?1, ?2, ?3)",
            params![thread_id, agent_session_id, agent.as_str()],
        )?;
        Ok(())
    }

    /// The agents' names for a thread's conversations, oldest first. Rows of
    /// an agent this build does not know are left out.
    pub fn agent_sessions(&self, thread_id: &str) -> Result<Vec<(AgentKind, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT agent, agent_session_id FROM agent_sessions
             WHERE thread_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([thread_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let rows: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(agent, id)| Some((AgentKind::parse(&agent)?, id)))
            .collect())
    }

    /// The conversation a thread last had with an agent, to continue it.
    pub fn latest_agent_session(
        &self,
        thread_id: &str,
        agent: AgentKind,
    ) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT agent_session_id FROM agent_sessions
                 WHERE thread_id = ?1 AND agent = ?2 ORDER BY rowid DESC LIMIT 1",
                params![thread_id, agent.as_str()],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Remembers a setting of a thread's agent, replacing any earlier value.
    pub fn set_thread_setting(
        &self,
        thread_id: &str,
        agent: AgentKind,
        key: &str,
        value: &str,
    ) -> Result<()> {
        self.conn().execute(
            "INSERT INTO thread_settings (thread_id, agent, key, value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (thread_id, agent, key) DO UPDATE SET value = excluded.value",
            params![thread_id, agent.as_str(), key, value],
        )?;
        Ok(())
    }

    /// Every remembered setting of a thread's agent, by key.
    pub fn thread_settings(
        &self,
        thread_id: &str,
        agent: AgentKind,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT key, value FROM thread_settings
             WHERE thread_id = ?1 AND agent = ?2 ORDER BY key",
        )?;
        let rows = stmt.query_map(params![thread_id, agent.as_str()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Oldest first.
    pub fn messages(&self, thread_id: &str) -> Result<Vec<MessageRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, role, body, created_at_ms, agent, model
             FROM messages WHERE thread_id = ?1 ORDER BY created_at_ms, rowid",
        )?;
        let rows = stmt.query_map([thread_id], |row| {
            Ok(MessageRecord {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                role: Role::parse(&row.get::<_, String>(2)?),
                body: row.get(3)?,
                created_at_ms: row.get(4)?,
                agent: row
                    .get::<_, Option<String>>(5)?
                    .as_deref()
                    .and_then(AgentKind::parse),
                model: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Hard-deletes a thread and, by cascade, all of its messages.
    pub fn delete_thread(&self, id: &str) -> Result<()> {
        self.delete_and_vacuum("DELETE FROM threads WHERE id = ?1", &[id], "thread")
    }

    /// Hard-deletes a message, the record of the turn it belongs to, and the
    /// thread's agent sessions: those still remember it, so none of them may
    /// be resumed.
    pub fn delete_message(&self, thread_id: &str, id: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        // The turn that was running when the message was written: opened at or
        // before it, and finished at or after it.
        tx.execute(
            "DELETE FROM turn_logs WHERE rowid IN (
                 SELECT log.rowid FROM turn_logs log
                 JOIN messages opener ON opener.id = log.user_message_id
                 JOIN messages gone ON gone.thread_id = opener.thread_id
                 WHERE gone.id = ?1 AND gone.thread_id = ?2
                   AND (opener.created_at_ms, opener.rowid) <= (gone.created_at_ms, gone.rowid)
                   AND log.created_at_ms >= gone.created_at_ms
             )",
            params![id, thread_id],
        )?;
        let removed = tx.execute(
            "DELETE FROM messages WHERE id = ?1 AND thread_id = ?2",
            params![id, thread_id],
        )?;
        if removed == 0 {
            return Err(CoreError::NotFound("message"));
        }
        tx.execute(
            "DELETE FROM agent_sessions WHERE thread_id = ?1",
            params![thread_id],
        )?;
        tx.commit()?;
        conn.execute_batch("VACUUM")?;
        Ok(())
    }

    pub fn insert_device(&self, device: &DeviceRecord, token_hash: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO devices (id, name, token_hash, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![device.id, device.name, token_hash, device.created_at_ms],
        )?;
        Ok(())
    }

    pub fn devices(&self) -> Result<Vec<DeviceRecord>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT id, name, created_at_ms FROM devices ORDER BY created_at_ms, rowid")?;
        let rows = stmt.query_map([], device_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn device_by_token_hash(&self, token_hash: &str) -> Result<Option<DeviceRecord>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, name, created_at_ms FROM devices WHERE token_hash = ?1",
                [token_hash],
                device_from_row,
            )
            .optional()?)
    }

    pub fn delete_device(&self, id: &str) -> Result<()> {
        self.delete_and_vacuum("DELETE FROM devices WHERE id = ?1", &[id], "device")
    }

    pub fn upsert_trusted_project(
        &self,
        project_key: &str,
        project_path: &str,
        trusted_at_ms: i64,
    ) -> Result<TrustedProject> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO trusted_projects (project_key, project_path, trusted_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_key) DO UPDATE SET project_path = excluded.project_path",
            params![project_key, project_path, trusted_at_ms],
        )?;
        let record = conn.query_row(
            "SELECT project_path, trusted_at_ms FROM trusted_projects WHERE project_key = ?1",
            [project_key],
            trusted_project_from_row,
        )?;
        Ok(record)
    }

    pub fn trusted_project(&self, project_key: &str) -> Result<Option<TrustedProject>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT project_path, trusted_at_ms FROM trusted_projects WHERE project_key = ?1",
                [project_key],
                trusted_project_from_row,
            )
            .optional()?)
    }

    pub fn trusted_projects(&self) -> Result<Vec<TrustedProject>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT project_path, trusted_at_ms
             FROM trusted_projects ORDER BY trusted_at_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], trusted_project_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Hard-deletes a trusted project entry and compacts the database file.
    pub fn delete_trusted_project(&self, project_key: &str) -> Result<()> {
        self.delete_and_vacuum(
            "DELETE FROM trusted_projects WHERE project_key = ?1",
            &[project_key],
            "trusted project",
        )
    }

    fn delete_and_vacuum(&self, sql: &str, args: &[&str], what: &'static str) -> Result<()> {
        let conn = self.conn();
        if conn.execute(sql, rusqlite::params_from_iter(args))? == 0 {
            return Err(CoreError::NotFound(what));
        }
        // VACUUM cannot run inside a transaction; the DELETE above has committed.
        conn.execute_batch("VACUUM")?;
        Ok(())
    }
}

fn trusted_project_from_row(row: &Row<'_>) -> rusqlite::Result<TrustedProject> {
    Ok(TrustedProject {
        project_path: row.get(0)?,
        trusted_at_ms: row.get(1)?,
    })
}

fn mode_from_row(row: &Row<'_>, index: usize) -> rusqlite::Result<PermissionMode> {
    let mode: String = row.get(index)?;
    // One this build does not know is treated as the most careful.
    Ok(PermissionMode::parse(&mode).unwrap_or_default())
}

fn thread_from_row(row: &Row<'_>) -> rusqlite::Result<ThreadRecord> {
    Ok(ThreadRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        project_path: row.get(2)?,
        created_at_ms: row.get(3)?,
        updated_at_ms: row.get(4)?,
        title_is_default: row.get(5)?,
        agent: row
            .get::<_, Option<String>>(6)?
            .as_deref()
            .and_then(AgentKind::parse),
        permission_mode: mode_from_row(row, 7)?,
        plan: row.get(8)?,
    })
}

fn device_from_row(row: &Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        created_at_ms: row.get(2)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, title: &str) -> ThreadRecord {
        ThreadRecord {
            id: id.into(),
            title: title.into(),
            project_path: "/tmp/project".into(),
            created_at_ms: 1,
            updated_at_ms: 1,
            title_is_default: false,
            agent: None,
            permission_mode: PermissionMode::Supervised,
            plan: false,
        }
    }

    fn message(id: &str, thread_id: &str, body: &str) -> MessageRecord {
        MessageRecord {
            id: id.into(),
            thread_id: thread_id.into(),
            role: Role::User,
            body: body.into(),
            created_at_ms: 2,
            agent: None,
            model: None,
        }
    }

    /// True if `needle` appears anywhere in any file under `dir`.
    fn on_disk(dir: &Path, needle: &str) -> bool {
        std::fs::read_dir(dir).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
        })
    }

    #[test]
    fn deleting_a_message_removes_its_bytes_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        db.insert_thread(&thread("t", "keep")).unwrap();
        // Large enough to spill onto overflow pages.
        let secret = "NAFTX-MESSAGE-CANARY ".repeat(500);
        db.insert_message(&message("m", "t", &secret)).unwrap();
        assert!(on_disk(dir.path(), "NAFTX-MESSAGE-CANARY"));

        db.delete_message("t", "m").unwrap();

        assert!(db.messages("t").unwrap().is_empty());
        assert!(!on_disk(dir.path(), "NAFTX-MESSAGE-CANARY"));
    }

    #[test]
    fn deleting_a_thread_cascades_and_removes_bytes_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        db.insert_thread(&thread("t", "NAFTX-TITLE-CANARY"))
            .unwrap();
        db.insert_message(&message("m", "t", "NAFTX-BODY-CANARY"))
            .unwrap();

        db.delete_thread("t").unwrap();

        assert!(db.threads().unwrap().is_empty());
        assert!(db.messages("t").unwrap().is_empty());
        assert!(!on_disk(dir.path(), "NAFTX-TITLE-CANARY"));
        assert!(!on_disk(dir.path(), "NAFTX-BODY-CANARY"));
    }

    #[test]
    fn missing_rows_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        assert!(matches!(
            db.delete_thread("nope"),
            Err(CoreError::NotFound("thread"))
        ));
        assert!(matches!(
            db.insert_message(&message("m", "nope", "x")),
            Err(CoreError::NotFound("thread"))
        ));
    }

    #[test]
    fn upgrades_a_database_from_before_versions_were_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(
                "PRAGMA user_version = 1;
                 INSERT INTO threads VALUES ('t', 'old', '/p', 1, 1);
                 INSERT INTO messages VALUES ('m', 't', 'agent', 'hi', 2);
                 INSERT INTO agent_sessions VALUES ('t', 'old-session');",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let version: i64 = db
            .conn()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, i64::try_from(MIGRATIONS.len()).unwrap());
        assert_eq!(
            db.agent_sessions("t").unwrap(),
            [(AgentKind::Claude, "old-session".to_owned())]
        );
        assert!(!db.thread("t").unwrap().title_is_default);
        assert_eq!(db.messages("t").unwrap()[0].agent, Some(AgentKind::Claude));
        assert_eq!(db.last_agent("t").unwrap(), Some(AgentKind::Claude));
        drop(db);
        // Opening again applies nothing twice.
        Db::open(&path).unwrap();
    }

    #[test]
    fn refuses_a_database_from_a_newer_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 999;")
            .unwrap();
        assert!(matches!(Db::open(&path), Err(CoreError::Invalid(_))));
    }

    #[test]
    fn remembers_agent_sessions_and_settings_per_agent() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        db.insert_thread(&thread("t", "t")).unwrap();
        db.add_agent_session("t", AgentKind::Claude, "c1").unwrap();
        db.add_agent_session("t", AgentKind::Codex, "x1").unwrap();
        db.add_agent_session("t", AgentKind::Claude, "c2").unwrap();
        db.add_agent_session("t", AgentKind::Claude, "c1").unwrap();
        let latest = db.latest_agent_session("t", AgentKind::Claude).unwrap();
        assert_eq!(latest.as_deref(), Some("c2"));
        assert_eq!(db.agent_sessions("t").unwrap().len(), 3);

        db.set_thread_setting("t", AgentKind::Claude, "mode", "plan")
            .unwrap();
        db.set_thread_setting("t", AgentKind::Claude, "mode", "default")
            .unwrap();
        assert_eq!(
            db.thread_settings("t", AgentKind::Claude).unwrap(),
            [("mode".to_owned(), "default".to_owned())]
        );
        assert!(
            db.thread_settings("t", AgentKind::Codex)
                .unwrap()
                .is_empty()
        );

        db.delete_thread("t").unwrap();
        assert!(
            db.thread_settings("t", AgentKind::Claude)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn turn_records_go_with_the_message_that_started_them() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        db.insert_thread(&thread("t", "t")).unwrap();
        let record = TurnLog {
            tools: vec![crate::handoff::ToolSummary {
                kind: "edit".into(),
                title: "NAFTX-TOOL-CANARY".into(),
                paths: vec![],
                outcome: "completed".into(),
            }],
            plan: vec![],
        };
        // Without the opening message there is no turn to keep it for.
        db.insert_turn_log("t", "m", AgentKind::Codex, None, &record, 1)
            .unwrap();
        assert!(db.turn_logs("t").unwrap().is_empty());

        db.insert_message(&message("m", "t", "hi")).unwrap();
        db.insert_turn_log("t", "m", AgentKind::Codex, Some("gpt"), &record, 3)
            .unwrap();
        assert_eq!(db.turn_logs("t").unwrap()[0].user_message_id, "m");

        db.delete_message("t", "m").unwrap();
        assert!(db.turn_logs("t").unwrap().is_empty());
        assert!(!on_disk(dir.path(), "NAFTX-TOOL-CANARY"));
    }

    #[test]
    fn only_placeholder_titles_are_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        let mut placeholder = thread("t", "project");
        placeholder.title_is_default = true;
        db.insert_thread(&placeholder).unwrap();
        assert!(db.replace_default_title("t", "Fix the build").unwrap());
        assert!(!db.replace_default_title("t", "Later").unwrap());
        assert_eq!(db.thread("t").unwrap().title, "Fix the build");

        db.rename_thread("t", "Mine").unwrap();
        assert_eq!(db.thread("t").unwrap().title, "Mine");
        assert!(matches!(
            db.rename_thread("nope", "x"),
            Err(CoreError::NotFound("thread"))
        ));
    }

    #[test]
    fn message_deletion_is_scoped_to_its_thread() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        db.insert_thread(&thread("a", "a")).unwrap();
        db.insert_thread(&thread("b", "b")).unwrap();
        db.insert_message(&message("m", "a", "x")).unwrap();
        assert!(db.delete_message("b", "m").is_err());
        assert_eq!(db.messages("a").unwrap().len(), 1);
    }

    #[test]
    fn revoking_a_trusted_project_removes_its_bytes_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        let path = "/tmp/NAFTX-TRUST-CANARY-PROJECT";
        let record = db.upsert_trusted_project(path, path, 42).unwrap();
        assert_eq!(record.trusted_at_ms, 42);
        assert!(on_disk(dir.path(), "NAFTX-TRUST-CANARY-PROJECT"));

        db.delete_trusted_project(path).unwrap();

        assert!(db.trusted_projects().unwrap().is_empty());
        assert!(!on_disk(dir.path(), "NAFTX-TRUST-CANARY-PROJECT"));
        assert!(matches!(
            db.delete_trusted_project(path),
            Err(CoreError::NotFound("trusted project"))
        ));
    }

    #[test]
    fn migrates_v1_database_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch("PRAGMA user_version = 1;").unwrap();
            conn.execute(
                "INSERT INTO threads (id, title, project_path, created_at_ms, updated_at_ms)
                 VALUES ('t1', 'kept', '/tmp/p', 1, 1)",
                [],
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.threads().unwrap().len(), 1);
        assert!(db.trusted_projects().unwrap().is_empty());
        let saved = db.upsert_trusted_project("/tmp/p", "/tmp/p", 99).unwrap();
        assert_eq!(saved.project_path, "/tmp/p");
    }
}
