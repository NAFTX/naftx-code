//! A thread's worktree as git sees it: turn checkpoints, diffs, branch status,
//! committing, pushing and pull requests.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// Absent for added lines.
    pub old_line: Option<u32>,
    /// Absent for removed lines.
    pub new_line: Option<u32>,
    /// Without its line ending; very long lines are cut.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    /// For example `@@ -1,3 +1,4 @@ fn main()`.
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// The path after the change, or before it for a deleted file. Always
    /// `/`-separated and relative to the worktree.
    pub path: String,
    /// Set for renames and copies.
    pub old_path: Option<String>,
    pub change: FileChange,
    /// Binary files never carry hunks.
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    /// Empty when the diff was asked for without hunks, or was too large.
    pub hunks: Vec<DiffHunk>,
    /// Hunks were left out or lines cut to keep the response small.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    /// The commit compared from; absent for an empty tree.
    pub from: Option<String>,
    /// The commit compared to; absent for the files on disk now.
    pub to: Option<String>,
    pub files: Vec<FileDiff>,
    pub additions: u32,
    pub deletions: u32,
    /// Some files or hunks were left out.
    pub truncated: bool,
}

/// Snapshots of the worktree taken when an agent turn started and ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    pub thread_id: String,
    /// Counts from 1 within the thread.
    pub turn: u32,
    pub start_commit: String,
    /// Absent while the turn is in progress, or if the daemon stopped during it.
    pub end_commit: Option<String>,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

/// From local data only; `ahead`/`behind` are as of the last push or fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    pub thread_id: String,
    /// Absent when `HEAD` is detached.
    pub branch: Option<String>,
    pub head: Option<String>,
    /// The branch the worktree was made from, when known.
    pub base: Option<String>,
    pub ahead_of_base: u32,
    pub behind_base: u32,
    /// For example `origin/naftx/<thread>`, once pushed.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Changed, deleted and untracked files, not counting ignored ones.
    pub changed_files: u32,
    /// `origin`'s URL without credentials.
    pub remote_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitSummary {
    pub id: String,
    pub short_id: String,
    /// The first line of the message.
    pub summary: String,
    pub author: String,
    pub time_ms: i64,
}

/// Stages everything (untracked included, ignored not) and commits it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRequest {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushResult {
    pub remote: String,
    pub branch: String,
    /// What `git push` printed.
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePullRequest {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub url: String,
    pub number: Option<u64>,
    /// `OPEN`, `CLOSED` or `MERGED`, as `gh` reports it.
    pub state: Option<String>,
    pub title: Option<String>,
}

/// Which diff a client asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiffTarget {
    /// The files on disk against `HEAD`.
    Uncommitted,
    /// The thread's most recent agent turn.
    LatestTurn,
    Turn {
        turn: u32,
    },
    /// A commit against its first parent.
    Commit {
        id: String,
    },
    /// The branch's commits since it left the branch it was made from.
    Branch,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServerEvent;

    #[test]
    fn git_messages_have_a_stable_json_shape() {
        let target: DiffTarget = serde_json::from_str(r#"{"kind":"turn","turn":3}"#).unwrap();
        assert_eq!(target, DiffTarget::Turn { turn: 3 });
        let event = ServerEvent::GitChanged {
            thread_id: "t".into(),
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"git_changed","thread_id":"t"}"#
        );
        let line = DiffLine {
            kind: DiffLineKind::Added,
            old_line: None,
            new_line: Some(2),
            text: "x".into(),
        };
        assert_eq!(
            serde_json::to_string(&line).unwrap(),
            r#"{"kind":"added","old_line":null,"new_line":2,"text":"x"}"#
        );
    }
}
