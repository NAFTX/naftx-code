//! A thread's worktree: checkpoints, diffs, revert, commit, push and pull
//! requests.

use std::time::Duration;

use super::{Client, Result, json, segment, transport};
use crate::{
    CommitRequest, CommitSummary, CreatePullRequest, Diff, DiffTarget, GitStatus, PullRequest,
    PushResult, TurnCheckpoint,
};

/// Pushing and `gh` wait on the network and possibly on a credential prompt.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(330);

impl Client {
    fn git_path(thread_id: &str, rest: &str) -> Result<String> {
        Ok(format!("/api/threads/{}/git/{rest}", segment(thread_id)?))
    }

    fn post_slow<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<T> {
        let request = self.agent.post(self.url(path));
        let response = request
            .config()
            .timeout_global(Some(REMOTE_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .send_json(body);
        json(response.map_err(transport)?)
    }

    /// Branch, base, upstream and changed files, from local data only.
    pub fn git_status(&self, thread_id: &str) -> Result<GitStatus> {
        self.get(&Self::git_path(thread_id, "status")?)
    }

    /// The thread's agent turns and their checkpoints, oldest first.
    pub fn turns(&self, thread_id: &str) -> Result<Vec<TurnCheckpoint>> {
        self.get(&Self::git_path(thread_id, "turns")?)
    }

    /// A structured diff. With `files_only`, files carry counts but no hunks.
    pub fn diff(&self, thread_id: &str, target: &DiffTarget, files_only: bool) -> Result<Diff> {
        let rest = match target {
            DiffTarget::Uncommitted => "diff/uncommitted".to_owned(),
            DiffTarget::LatestTurn => "diff/latest-turn".to_owned(),
            DiffTarget::Turn { turn } => format!("diff/turns/{turn}"),
            DiffTarget::Commit { id } => format!("diff/commits/{}", segment(id)?),
            DiffTarget::Branch => "diff/branch".to_owned(),
        };
        let query = if files_only { "?files_only=true" } else { "" };
        self.get(&format!("{}{query}", Self::git_path(thread_id, &rest)?))
    }

    /// Rewinds to before turn `turn`. Drops that turn, later turns and their
    /// messages, and closes the agent session. Returns HTTP 409 during a turn.
    pub fn revert_turn(&self, thread_id: &str, turn: u32) -> Result<GitStatus> {
        let path = Self::git_path(thread_id, &format!("turns/{turn}/revert"))?;
        json(self.post(&path, &())?)
    }

    /// Commits on the thread's branch since its base, newest first.
    pub fn commits(&self, thread_id: &str) -> Result<Vec<CommitSummary>> {
        self.get(&Self::git_path(thread_id, "commits")?)
    }

    /// Stages every change in the worktree and commits it.
    pub fn commit(&self, thread_id: &str, message: &str) -> Result<CommitSummary> {
        let request = CommitRequest {
            message: message.to_owned(),
        };
        json(self.post(&Self::git_path(thread_id, "commit")?, &request)?)
    }

    /// Pushes the thread's branch to `origin` with the daemon user's own git.
    pub fn push(&self, thread_id: &str) -> Result<PushResult> {
        self.post_slow(&Self::git_path(thread_id, "push")?, &())
    }

    /// The branch's pull request, if `gh` finds one. Contacts GitHub.
    pub fn pull_request(&self, thread_id: &str) -> Result<Option<PullRequest>> {
        let path = Self::git_path(thread_id, "pull-request")?;
        let request = self.agent.get(self.url(&path));
        let response = request
            .config()
            .timeout_global(Some(REMOTE_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .call();
        json(response.map_err(transport)?)
    }

    /// Opens a pull request for the thread's branch with `gh`.
    pub fn create_pull_request(
        &self,
        thread_id: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest> {
        let request = CreatePullRequest {
            title: title.to_owned(),
            body: body.to_owned(),
        };
        self.post_slow(&Self::git_path(thread_id, "pull-request")?, &request)
    }
}
