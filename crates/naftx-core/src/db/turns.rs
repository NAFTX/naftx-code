//! Agent turns and the worktree checkpoints taken around them. The checkpoints
//! themselves are git commits; only their ids are stored here.

use rusqlite::{OptionalExtension, Row, params};

use super::Db;
use crate::{CoreError, Result};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS turns (
    thread_id     TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    turn          INTEGER NOT NULL,
    start_commit  TEXT NOT NULL,
    end_commit    TEXT,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms   INTEGER,
    PRIMARY KEY (thread_id, turn)
);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRecord {
    pub thread_id: String,
    /// Counts from 1 within a thread.
    pub turn: u32,
    pub start_commit: String,
    pub end_commit: Option<String>,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

const COLUMNS: &str = "thread_id, turn, start_commit, end_commit, started_at_ms, ended_at_ms";

fn turn_from_row(row: &Row<'_>) -> rusqlite::Result<TurnRecord> {
    Ok(TurnRecord {
        thread_id: row.get(0)?,
        turn: row.get(1)?,
        start_commit: row.get(2)?,
        end_commit: row.get(3)?,
        started_at_ms: row.get(4)?,
        ended_at_ms: row.get(5)?,
    })
}

impl Db {
    /// Hard-deletes the turn, subsequent turns and messages from its start.
    pub(crate) fn rewind_turn(&self, turn: &TurnRecord) -> Result<Vec<String>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let removed = {
            let mut messages = tx.prepare(
                "DELETE FROM messages WHERE thread_id = ?1 AND created_at_ms >= ?2 RETURNING id",
            )?;
            let rows = messages.query_map(params![turn.thread_id, turn.started_at_ms], |row| {
                row.get(0)
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        tx.execute(
            "DELETE FROM turns WHERE thread_id = ?1 AND turn >= ?2",
            params![turn.thread_id, turn.turn],
        )?;
        // The agents' own sessions still hold the dropped turns, so none of
        // them may be resumed: the next session starts from what is left.
        tx.execute(
            "DELETE FROM agent_sessions WHERE thread_id = ?1",
            params![turn.thread_id],
        )?;
        tx.commit()?;
        conn.execute_batch("VACUUM")?;
        Ok(removed)
    }

    /// The number the thread's next turn gets.
    pub fn next_turn(&self, thread_id: &str) -> Result<u32> {
        let last: Option<u32> = self.conn().query_row(
            "SELECT MAX(turn) FROM turns WHERE thread_id = ?1",
            [thread_id],
            |row| row.get(0),
        )?;
        Ok(last.unwrap_or(0) + 1)
    }

    pub fn insert_turn(&self, turn: &TurnRecord) -> Result<()> {
        self.conn().execute(
            "INSERT INTO turns (thread_id, turn, start_commit, end_commit, started_at_ms, ended_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                turn.thread_id,
                turn.turn,
                turn.start_commit,
                turn.end_commit,
                turn.started_at_ms,
                turn.ended_at_ms
            ],
        )?;
        Ok(())
    }

    /// The thread's latest turn, if it has not ended.
    pub fn open_turn(&self, thread_id: &str) -> Result<Option<TurnRecord>> {
        let latest = self
            .conn()
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM turns WHERE thread_id = ?1 ORDER BY turn DESC LIMIT 1"
                ),
                [thread_id],
                turn_from_row,
            )
            .optional()?;
        Ok(latest.filter(|turn| turn.end_commit.is_none()))
    }

    pub fn end_turn(
        &self,
        thread_id: &str,
        turn: u32,
        end_commit: &str,
        ended_at_ms: i64,
    ) -> Result<()> {
        self.conn().execute(
            "UPDATE turns SET end_commit = ?3, ended_at_ms = ?4
             WHERE thread_id = ?1 AND turn = ?2",
            params![thread_id, turn, end_commit, ended_at_ms],
        )?;
        Ok(())
    }

    /// Oldest first.
    pub fn turns(&self, thread_id: &str) -> Result<Vec<TurnRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM turns WHERE thread_id = ?1 ORDER BY turn"
        ))?;
        let rows = stmt.query_map([thread_id], turn_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn turn(&self, thread_id: &str, turn: u32) -> Result<TurnRecord> {
        self.conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM turns WHERE thread_id = ?1 AND turn = ?2"),
                params![thread_id, turn],
                turn_from_row,
            )
            .optional()?
            .ok_or(CoreError::NotFound("turn"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FILE_NAME, ThreadRecord};
    use super::*;

    #[test]
    fn turns_are_numbered_ended_and_deleted_with_their_thread() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join(FILE_NAME)).unwrap();
        db.insert_thread(&ThreadRecord {
            id: "t".into(),
            title: "t".into(),
            project_path: "/p".into(),
            created_at_ms: 1,
            updated_at_ms: 1,
            title_is_default: false,
            agent: None,
            permission_mode: Default::default(),
            plan: false,
        })
        .unwrap();
        assert_eq!(db.next_turn("t").unwrap(), 1);
        let turn = TurnRecord {
            thread_id: "t".into(),
            turn: 1,
            start_commit: "a".into(),
            end_commit: None,
            started_at_ms: 5,
            ended_at_ms: None,
        };
        db.insert_turn(&turn).unwrap();
        assert_eq!(db.open_turn("t").unwrap(), Some(turn.clone()));
        db.end_turn("t", 1, "b", 6).unwrap();
        assert_eq!(db.open_turn("t").unwrap(), None);
        assert_eq!(db.next_turn("t").unwrap(), 2);
        assert_eq!(db.turn("t", 1).unwrap().end_commit.as_deref(), Some("b"));

        db.delete_thread("t").unwrap();
        assert!(db.turns("t").unwrap().is_empty());
    }
}
