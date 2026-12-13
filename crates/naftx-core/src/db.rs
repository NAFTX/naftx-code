//! SQLite storage.
//!
//! Deletion is always physical: rows are removed with `DELETE`, freed pages are
//! zeroed (`secure_delete`) and the file is rebuilt with `VACUUM`. There are no
//! soft-delete flags. A rollback journal is used instead of WAL so that no side
//! file retains deleted content after a commit.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::trust::TrustedProject;
use crate::{CoreError, Result};

mod turns;

pub use turns::TurnRecord;

pub const FILE_NAME: &str = "naftx.db";

const SCHEMA_V1: &str = "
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
PRAGMA user_version = 1;
";

const SCHEMA_V2: &str = "
CREATE TABLE IF NOT EXISTS trusted_projects (
    project_key   TEXT PRIMARY KEY,
    project_path  TEXT NOT NULL,
    trusted_at_ms INTEGER NOT NULL
);
PRAGMA user_version = 2;
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRecord {
    pub id: String,
    pub title: String,
    pub project_path: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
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
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        migrate(&conn)?;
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
            "INSERT INTO threads (id, title, project_path, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                thread.id,
                thread.title,
                thread.project_path,
                thread.created_at_ms,
                thread.updated_at_ms
            ],
        )?;
        Ok(())
    }

    /// Most recently updated first.
    pub fn threads(&self) -> Result<Vec<ThreadRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, title, project_path, created_at_ms, updated_at_ms
             FROM threads ORDER BY updated_at_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], thread_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn thread(&self, id: &str) -> Result<ThreadRecord> {
        self.conn()
            .query_row(
                "SELECT id, title, project_path, created_at_ms, updated_at_ms
                 FROM threads WHERE id = ?1",
                [id],
                thread_from_row,
            )
            .optional()?
            .ok_or(CoreError::NotFound("thread"))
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
            "INSERT INTO messages (id, thread_id, role, body, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                message.id,
                message.thread_id,
                message.role.as_str(),
                message.body,
                message.created_at_ms
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remembers that a thread used an agent's session. Repeats are ignored.
    pub fn add_agent_session(&self, thread_id: &str, agent_session_id: &str) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO agent_sessions (thread_id, agent_session_id)
             VALUES (?1, ?2)",
            params![thread_id, agent_session_id],
        )?;
        Ok(())
    }

    /// The agent's names for a thread's conversations, oldest first.
    pub fn agent_sessions(&self, thread_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT agent_session_id FROM agent_sessions WHERE thread_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([thread_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Oldest first.
    pub fn messages(&self, thread_id: &str) -> Result<Vec<MessageRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, role, body, created_at_ms
             FROM messages WHERE thread_id = ?1 ORDER BY created_at_ms, rowid",
        )?;
        let rows = stmt.query_map([thread_id], |row| {
            Ok(MessageRecord {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                role: Role::parse(&row.get::<_, String>(2)?),
                body: row.get(3)?,
                created_at_ms: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Hard-deletes a thread and, by cascade, all of its messages.
    pub fn delete_thread(&self, id: &str) -> Result<()> {
        self.delete_and_vacuum("DELETE FROM threads WHERE id = ?1", &[id], "thread")
    }

    pub fn delete_message(&self, thread_id: &str, id: &str) -> Result<()> {
        self.delete_and_vacuum(
            "DELETE FROM messages WHERE id = ?1 AND thread_id = ?2",
            &[id, thread_id],
            "message",
        )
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

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA_V1)?;
    }
    if version < 2 {
        conn.execute_batch(SCHEMA_V2)?;
    }
    if version < 3 {
        conn.execute_batch(turns::SCHEMA)?;
        conn.pragma_update(None, "user_version", 3)?;
    }
    Ok(())
}

fn trusted_project_from_row(row: &Row<'_>) -> rusqlite::Result<TrustedProject> {
    Ok(TrustedProject {
        project_path: row.get(0)?,
        trusted_at_ms: row.get(1)?,
    })
}

fn thread_from_row(row: &Row<'_>) -> rusqlite::Result<ThreadRecord> {
    Ok(ThreadRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        project_path: row.get(2)?,
        created_at_ms: row.get(3)?,
        updated_at_ms: row.get(4)?,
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
        }
    }

    fn message(id: &str, thread_id: &str, body: &str) -> MessageRecord {
        MessageRecord {
            id: id.into(),
            thread_id: thread_id.into(),
            role: Role::User,
            body: body.into(),
            created_at_ms: 2,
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
            conn.execute_batch(SCHEMA_V1).unwrap();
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
