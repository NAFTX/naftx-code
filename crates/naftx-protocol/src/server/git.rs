//! `/api/threads/{thread}/git/...`: checkpoints, diffs, revert, commit, push
//! and pull requests for a thread's worktree.
//!
//! Only push and the pull request endpoints reach the network, through the
//! user's own `git` and `gh`, and only when a client calls them.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use naftx_core::daemon::DiffTarget;
use naftx_core::db::TurnRecord;
use naftx_core::git::{self, GitError};
use serde::Deserialize;

use super::AppState;
use super::auth::Principal;
use super::error::{Failure, blocking};
use crate::{
    CommitRequest, CommitSummary, CreatePullRequest, Diff, DiffHunk, DiffLine, DiffLineKind,
    FileChange, FileDiff, GitStatus, PullRequest, PushResult, TurnCheckpoint,
};

type Reply<T> = Result<Json<T>, Failure>;
type App = State<Arc<AppState>>;

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/threads/{thread}/git/status", get(status))
        .route("/threads/{thread}/git/turns", get(turns))
        .route("/threads/{thread}/git/turns/{turn}/revert", post(revert))
        .route("/threads/{thread}/git/commits", get(commits))
        .route("/threads/{thread}/git/commit", post(commit))
        .route("/threads/{thread}/git/push", post(push))
        .route(
            "/threads/{thread}/git/pull-request",
            get(find_pull_request).post(create_pull_request),
        )
        .route("/threads/{thread}/git/diff/uncommitted", get(uncommitted))
        .route("/threads/{thread}/git/diff/latest-turn", get(latest_turn))
        .route("/threads/{thread}/git/diff/turns/{turn}", get(turn_diff))
        .route(
            "/threads/{thread}/git/diff/commits/{commit}",
            get(commit_diff),
        )
        .route("/threads/{thread}/git/diff/branch", get(branch_diff))
}

/// The status and code for a git failure; `None` for internal errors.
pub(super) fn failure(err: &GitError) -> Option<(StatusCode, &'static str)> {
    Some(match err {
        GitError::Git(_) => (StatusCode::UNPROCESSABLE_ENTITY, "git"),
        GitError::NothingToCommit => (StatusCode::CONFLICT, "nothing_to_commit"),
        GitError::NoIdentity => (StatusCode::UNPROCESSABLE_ENTITY, "no_git_identity"),
        GitError::NoBase => (StatusCode::UNPROCESSABLE_ENTITY, "no_base"),
        GitError::NoRemote(_) => (StatusCode::UNPROCESSABLE_ENTITY, "no_remote"),
        GitError::ToolMissing(_) => (StatusCode::NOT_IMPLEMENTED, "tool_missing"),
        GitError::CommandFailed { .. } => (StatusCode::BAD_GATEWAY, "command_failed"),
        GitError::TimedOut(_) => (StatusCode::GATEWAY_TIMEOUT, "timed_out"),
        GitError::Io { .. } => return None,
    })
}

pub(super) fn checkpoint(record: TurnRecord) -> TurnCheckpoint {
    TurnCheckpoint {
        thread_id: record.thread_id,
        turn: record.turn,
        start_commit: record.start_commit,
        end_commit: record.end_commit,
        started_at_ms: record.started_at_ms,
        ended_at_ms: record.ended_at_ms,
    }
}

fn line(line: git::DiffLine) -> DiffLine {
    DiffLine {
        kind: match line.kind {
            git::LineKind::Context => DiffLineKind::Context,
            git::LineKind::Added => DiffLineKind::Added,
            git::LineKind::Removed => DiffLineKind::Removed,
        },
        old_line: line.old_line,
        new_line: line.new_line,
        text: line.text,
    }
}

fn file(file: git::FileDiff) -> FileDiff {
    FileDiff {
        path: file.path,
        old_path: file.old_path,
        change: match file.change {
            git::diff::FileChange::Added => FileChange::Added,
            git::diff::FileChange::Modified => FileChange::Modified,
            git::diff::FileChange::Deleted => FileChange::Deleted,
            git::diff::FileChange::Renamed => FileChange::Renamed,
            git::diff::FileChange::Copied => FileChange::Copied,
            git::diff::FileChange::TypeChanged => FileChange::TypeChanged,
        },
        binary: file.binary,
        additions: file.additions,
        deletions: file.deletions,
        hunks: file
            .hunks
            .into_iter()
            .map(|hunk| DiffHunk {
                header: hunk.header,
                old_start: hunk.old_start,
                old_lines: hunk.old_lines,
                new_start: hunk.new_start,
                new_lines: hunk.new_lines,
                lines: hunk.lines.into_iter().map(line).collect(),
            })
            .collect(),
        truncated: file.truncated,
    }
}

fn diff(diff: git::Diff) -> Diff {
    Diff {
        from: diff.from,
        to: diff.to,
        files: diff.files.into_iter().map(file).collect(),
        additions: diff.additions,
        deletions: diff.deletions,
        truncated: diff.truncated,
    }
}

fn status_of(thread_id: String, status: git::BranchStatus) -> GitStatus {
    GitStatus {
        thread_id,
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

fn commit_summary(commit: git::CommitInfo) -> CommitSummary {
    CommitSummary {
        id: commit.id,
        short_id: commit.short_id,
        summary: commit.summary,
        author: commit.author,
        time_ms: commit.time_ms,
    }
}

fn pull_request(pr: git::PullRequest) -> PullRequest {
    PullRequest {
        url: pr.url,
        number: pr.number,
        state: pr.state,
        title: pr.title,
    }
}

async fn status(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
) -> Reply<GitStatus> {
    let id = thread_id.clone();
    let status = blocking(&state, move |engine| engine.git_status(&id)).await?;
    Ok(Json(status_of(thread_id, status)))
}

async fn turns(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
) -> Reply<Vec<TurnCheckpoint>> {
    let records = blocking(&state, move |engine| engine.turns(&thread_id)).await?;
    Ok(Json(records.into_iter().map(checkpoint).collect()))
}

/// Rewind to before turn N, removing history from that turn onward.
async fn revert(
    _: Principal,
    State(state): App,
    Path((thread_id, turn)): Path<(String, u32)>,
) -> Reply<GitStatus> {
    let id = thread_id.clone();
    let status = blocking(&state, move |engine| engine.revert_turn(&id, turn)).await?;
    Ok(Json(status_of(thread_id, status)))
}

async fn commits(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
) -> Reply<Vec<CommitSummary>> {
    let commits = blocking(&state, move |engine| engine.git_commits(&thread_id)).await?;
    Ok(Json(commits.into_iter().map(commit_summary).collect()))
}

async fn commit(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Json(request): Json<CommitRequest>,
) -> Reply<CommitSummary> {
    let commit = blocking(&state, move |engine| {
        engine.git_commit(&thread_id, &request.message)
    })
    .await?;
    Ok(Json(commit_summary(commit)))
}

async fn push(_: Principal, State(state): App, Path(thread_id): Path<String>) -> Reply<PushResult> {
    let pushed = blocking(&state, move |engine| engine.git_push(&thread_id)).await?;
    Ok(Json(PushResult {
        remote: pushed.remote,
        branch: pushed.branch,
        output: pushed.output,
    }))
}

/// `null` when there is no pull request for the branch.
async fn find_pull_request(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
) -> Reply<Option<PullRequest>> {
    let found = blocking(&state, move |engine| engine.pull_request(&thread_id)).await?;
    Ok(Json(found.map(pull_request)))
}

async fn create_pull_request(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Json(request): Json<CreatePullRequest>,
) -> Reply<PullRequest> {
    let created = blocking(&state, move |engine| {
        engine.create_pull_request(&thread_id, &request.title, &request.body)
    })
    .await?;
    Ok(Json(pull_request(created)))
}

#[derive(Debug, Default, Deserialize)]
struct DiffQuery {
    /// Leave out hunks: files and line counts only.
    #[serde(default)]
    files_only: bool,
}

async fn diff_of(
    state: &Arc<AppState>,
    thread_id: String,
    target: DiffTarget,
    query: DiffQuery,
) -> Reply<Diff> {
    let hunks = !query.files_only;
    let found = blocking(state, move |engine| {
        engine.git_diff(&thread_id, &target, hunks)
    })
    .await?;
    Ok(Json(diff(found)))
}

async fn uncommitted(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Reply<Diff> {
    diff_of(&state, thread_id, DiffTarget::Uncommitted, query).await
}

async fn latest_turn(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Reply<Diff> {
    diff_of(&state, thread_id, DiffTarget::LatestTurn, query).await
}

async fn turn_diff(
    _: Principal,
    State(state): App,
    Path((thread_id, turn)): Path<(String, u32)>,
    Query(query): Query<DiffQuery>,
) -> Reply<Diff> {
    diff_of(&state, thread_id, DiffTarget::Turn(turn), query).await
}

async fn commit_diff(
    _: Principal,
    State(state): App,
    Path((thread_id, commit)): Path<(String, String)>,
    Query(query): Query<DiffQuery>,
) -> Reply<Diff> {
    diff_of(&state, thread_id, DiffTarget::Commit(commit), query).await
}

async fn branch_diff(
    _: Principal,
    State(state): App,
    Path(thread_id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Reply<Diff> {
    diff_of(&state, thread_id, DiffTarget::Branch, query).await
}
