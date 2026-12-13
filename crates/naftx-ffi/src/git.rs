//! A thread's worktree: checkpoints, diffs, revert, commit, push and pull
//! requests. Push and the pull request calls wait on the network.

use naftx_protocol as wire;

use crate::client::NaftxClient;
use crate::records::FfiError;

type Result<T> = std::result::Result<T, FfiError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GitFileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GitLineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitDiffLine {
    pub kind: GitLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitDiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<GitDiffLine>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitFileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub change: GitFileChange,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<GitDiffHunk>,
    pub truncated: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitDiff {
    pub from: Option<String>,
    /// Absent for the files on disk now.
    pub to: Option<String>,
    pub files: Vec<GitFileDiff>,
    pub additions: u32,
    pub deletions: u32,
    pub truncated: bool,
}

/// Which diff to fetch.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum GitDiffTarget {
    Uncommitted,
    LatestTurn,
    Turn { turn: u32 },
    Commit { id: String },
    Branch,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitTurn {
    pub thread_id: String,
    pub turn: u32,
    pub start_commit: String,
    pub end_commit: Option<String>,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitBranchStatus {
    pub thread_id: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub base: Option<String>,
    pub ahead_of_base: u32,
    pub behind_base: u32,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changed_files: u32,
    pub remote_url: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitCommit {
    pub id: String,
    pub short_id: String,
    pub summary: String,
    pub author: String,
    pub time_ms: i64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitPushResult {
    pub remote: String,
    pub branch: String,
    pub output: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct GitPullRequest {
    pub url: String,
    pub number: Option<u64>,
    pub state: Option<String>,
    pub title: Option<String>,
}

impl From<GitDiffTarget> for wire::DiffTarget {
    fn from(target: GitDiffTarget) -> Self {
        match target {
            GitDiffTarget::Uncommitted => Self::Uncommitted,
            GitDiffTarget::LatestTurn => Self::LatestTurn,
            GitDiffTarget::Turn { turn } => Self::Turn { turn },
            GitDiffTarget::Commit { id } => Self::Commit { id },
            GitDiffTarget::Branch => Self::Branch,
        }
    }
}

impl From<wire::DiffLine> for GitDiffLine {
    fn from(line: wire::DiffLine) -> Self {
        Self {
            kind: match line.kind {
                wire::DiffLineKind::Context => GitLineKind::Context,
                wire::DiffLineKind::Added => GitLineKind::Added,
                wire::DiffLineKind::Removed => GitLineKind::Removed,
            },
            old_line: line.old_line,
            new_line: line.new_line,
            text: line.text,
        }
    }
}

impl From<wire::DiffHunk> for GitDiffHunk {
    fn from(hunk: wire::DiffHunk) -> Self {
        Self {
            header: hunk.header,
            old_start: hunk.old_start,
            old_lines: hunk.old_lines,
            new_start: hunk.new_start,
            new_lines: hunk.new_lines,
            lines: hunk.lines.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<wire::FileDiff> for GitFileDiff {
    fn from(file: wire::FileDiff) -> Self {
        Self {
            path: file.path,
            old_path: file.old_path,
            change: match file.change {
                wire::FileChange::Added => GitFileChange::Added,
                wire::FileChange::Modified => GitFileChange::Modified,
                wire::FileChange::Deleted => GitFileChange::Deleted,
                wire::FileChange::Renamed => GitFileChange::Renamed,
                wire::FileChange::Copied => GitFileChange::Copied,
                wire::FileChange::TypeChanged => GitFileChange::TypeChanged,
            },
            binary: file.binary,
            additions: file.additions,
            deletions: file.deletions,
            hunks: file.hunks.into_iter().map(Into::into).collect(),
            truncated: file.truncated,
        }
    }
}

impl From<wire::Diff> for GitDiff {
    fn from(diff: wire::Diff) -> Self {
        Self {
            from: diff.from,
            to: diff.to,
            files: diff.files.into_iter().map(Into::into).collect(),
            additions: diff.additions,
            deletions: diff.deletions,
            truncated: diff.truncated,
        }
    }
}

impl From<wire::TurnCheckpoint> for GitTurn {
    fn from(turn: wire::TurnCheckpoint) -> Self {
        Self {
            thread_id: turn.thread_id,
            turn: turn.turn,
            start_commit: turn.start_commit,
            end_commit: turn.end_commit,
            started_at_ms: turn.started_at_ms,
            ended_at_ms: turn.ended_at_ms,
        }
    }
}

impl From<wire::GitStatus> for GitBranchStatus {
    fn from(status: wire::GitStatus) -> Self {
        Self {
            thread_id: status.thread_id,
            branch: status.branch,
            head: status.head,
            base: status.base,
            ahead_of_base: status.ahead_of_base,
            behind_base: status.behind_base,
            upstream: status.upstream,
            ahead: status.ahead,
            behind: status.behind,
            changed_files: status.changed_files,
            remote_url: status.remote_url,
        }
    }
}

impl From<wire::CommitSummary> for GitCommit {
    fn from(commit: wire::CommitSummary) -> Self {
        Self {
            id: commit.id,
            short_id: commit.short_id,
            summary: commit.summary,
            author: commit.author,
            time_ms: commit.time_ms,
        }
    }
}

impl From<wire::PushResult> for GitPushResult {
    fn from(pushed: wire::PushResult) -> Self {
        Self {
            remote: pushed.remote,
            branch: pushed.branch,
            output: pushed.output,
        }
    }
}

impl From<wire::PullRequest> for GitPullRequest {
    fn from(pr: wire::PullRequest) -> Self {
        Self {
            url: pr.url,
            number: pr.number,
            state: pr.state,
            title: pr.title,
        }
    }
}

#[uniffi::export]
impl NaftxClient {
    /// Branch, base, upstream and changed files, from local data only.
    pub fn git_status(&self, thread_id: String) -> Result<GitBranchStatus> {
        Ok(self.inner.git_status(&thread_id)?.into())
    }

    /// The thread's agent turns, oldest first.
    pub fn list_turns(&self, thread_id: String) -> Result<Vec<GitTurn>> {
        let turns = self.inner.turns(&thread_id)?;
        Ok(turns.into_iter().map(Into::into).collect())
    }

    /// With `files_only`, files carry line counts but no hunks.
    pub fn git_diff(
        &self,
        thread_id: String,
        target: GitDiffTarget,
        files_only: bool,
    ) -> Result<GitDiff> {
        let target = target.into();
        Ok(self.inner.diff(&thread_id, &target, files_only)?.into())
    }

    /// Rewinds to before turn `turn`, deleting that turn and newer history
    /// and closing the agent session. Fails if the agent is busy.
    pub fn revert_turn(&self, thread_id: String, turn: u32) -> Result<GitBranchStatus> {
        Ok(self.inner.revert_turn(&thread_id, turn)?.into())
    }

    /// Commits on the thread's branch since its base, newest first.
    pub fn list_commits(&self, thread_id: String) -> Result<Vec<GitCommit>> {
        let commits = self.inner.commits(&thread_id)?;
        Ok(commits.into_iter().map(Into::into).collect())
    }

    /// Stages every change in the worktree and commits it.
    pub fn commit_all(&self, thread_id: String, message: String) -> Result<GitCommit> {
        Ok(self.inner.commit(&thread_id, &message)?.into())
    }

    pub fn push_branch(&self, thread_id: String) -> Result<GitPushResult> {
        Ok(self.inner.push(&thread_id)?.into())
    }

    pub fn find_pull_request(&self, thread_id: String) -> Result<Option<GitPullRequest>> {
        Ok(self.inner.pull_request(&thread_id)?.map(Into::into))
    }

    pub fn create_pull_request(
        &self,
        thread_id: String,
        title: String,
        body: String,
    ) -> Result<GitPullRequest> {
        Ok(self
            .inner
            .create_pull_request(&thread_id, &title, &body)?
            .into())
    }
}
