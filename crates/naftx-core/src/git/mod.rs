//! Git features of a thread's worktree: turn checkpoints, structured diffs,
//! rewinding, committing, and handing the branch to the user's own `git` and
//! `gh` for pushing and pull requests.
//!
//! Everything here works on plain paths so it can be tested on temporary
//! repositories. Nothing touches the network unless a caller asks to push or to
//! open or look up a pull request.

pub mod checkpoint;
pub mod diff;
pub mod ops;
pub mod remote;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

pub use checkpoint::{Checkpoint, checkpoint_ref, delete_thread_refs, restore, snapshot};
pub use diff::{Diff, DiffLine, FileChange, FileDiff, Hunk, LineKind};
pub use ops::{BranchStatus, CommitInfo, commit_all, commits_since_base, status};
pub use remote::{PullRequest, PushOutcome};

pub type Result<T> = std::result::Result<T, GitError>;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git error: {0}")]
    Git(#[from] git2::Error),
    #[error("there are no changes to commit")]
    NothingToCommit,
    #[error("set user.name and user.email in your git config to commit")]
    NoIdentity,
    #[error("the branch this worktree was made from is unknown")]
    NoBase,
    #[error("no remote named `{0}` is configured")]
    NoRemote(String),
    #[error("`{0}` is not installed or not on PATH")]
    ToolMissing(&'static str),
    #[error("`{program}` failed: {message}")]
    CommandFailed {
        program: &'static str,
        message: String,
    },
    #[error("`{0}` took too long and was stopped")]
    TimedOut(&'static str),
    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
