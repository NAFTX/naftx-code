//! Local branch operations: where the branch came from, its status, its
//! commits, and committing everything in the worktree.

use std::path::Path;

use git2::{BranchType, ErrorCode, IndexAddOption, Oid, Repository, Sort, StatusOptions};

use super::{GitError, Result};

/// Commits listed at most.
const MAX_COMMITS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub id: String,
    pub short_id: String,
    /// The first line of the message.
    pub summary: String,
    pub author: String,
    pub time_ms: i64,
}

/// Computed from local data only: the remote is never contacted, so
/// `ahead`/`behind` are as of the last push or fetch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchStatus {
    /// `None` when `HEAD` is detached.
    pub branch: Option<String>,
    pub head: Option<String>,
    /// The branch the worktree was made from, if known.
    pub base: Option<String>,
    pub ahead_of_base: u32,
    pub behind_base: u32,
    /// For example `origin/naftx/<id>`, once pushed with `-u`.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Changed, deleted and untracked files, not counting ignored ones.
    pub changed_files: u32,
    /// `origin`'s URL with any credentials removed.
    pub remote_url: Option<String>,
}

/// The base of a branch: a name when one is known, and the commit to compare
/// against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    pub name: Option<String>,
    pub tip: Oid,
}

fn base_key(branch: &str) -> String {
    format!("branch.{branch}.naftxbase")
}

fn base_commit_key(branch: &str) -> String {
    format!("branch.{branch}.naftxbasecommit")
}

/// Remembers, in the repository's config, what `branch` was made from: the
/// branch `HEAD` is on in `repo` (if any) and its commit.
pub fn record_base(repo: &Repository, branch: &str) -> Result<()> {
    let head = repo.head()?;
    let mut config = repo.config()?;
    if head.is_branch()
        && let Ok(name) = head.name()
    {
        config.set_str(&base_key(branch), name)?;
    }
    if let Some(oid) = head.target() {
        config.set_str(&base_commit_key(branch), &oid.to_string())?;
    }
    Ok(())
}

fn commit_of(repo: &Repository, reference: &str) -> Option<Oid> {
    let reference = repo.find_reference(reference).ok()?.resolve().ok()?;
    Some(reference.peel_to_commit().ok()?.id())
}

fn short_name(reference: &str) -> String {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .unwrap_or(reference)
        .to_owned()
}

/// The base recorded for `branch`, else the remote's default branch, else a
/// local `main` or `master`.
pub fn base(repo: &Repository, branch: &str) -> Result<Base> {
    let config = repo.config()?.snapshot()?;
    if let Ok(name) = config.get_string(&base_key(branch))
        && let Some(tip) = commit_of(repo, &name)
    {
        return Ok(Base {
            name: Some(short_name(&name)),
            tip,
        });
    }
    if let Ok(id) = config.get_string(&base_commit_key(branch))
        && let Ok(tip) = Oid::from_str(&id)
        && repo.find_commit(tip).is_ok()
    {
        return Ok(Base { name: None, tip });
    }
    let default = repo
        .find_reference("refs/remotes/origin/HEAD")
        .ok()
        .and_then(|head| head.symbolic_target().ok().flatten().map(str::to_owned));
    let candidates = default
        .into_iter()
        .chain(["refs/heads/main".to_owned(), "refs/heads/master".to_owned()]);
    for name in candidates {
        if name == format!("refs/heads/{branch}") {
            continue;
        }
        if let Some(tip) = commit_of(repo, &name) {
            return Ok(Base {
                name: Some(short_name(&name)),
                tip,
            });
        }
    }
    Err(GitError::NoBase)
}

/// The branch `HEAD` is on.
pub fn current_branch(repo: &Repository) -> Option<String> {
    let head = repo.head().ok()?;
    head.is_branch()
        .then(|| head.shorthand().ok().map(str::to_owned))
        .flatten()
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Removes `user:password@` from a URL.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let host_end = rest.find('/').unwrap_or(rest.len());
    match rest[..host_end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

pub fn changed_files(repo: &Repository) -> Result<u32> {
    let mut options = StatusOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .exclude_submodules(true);
    Ok(count(repo.statuses(Some(&mut options))?.len()))
}

pub fn status(worktree: &Path) -> Result<BranchStatus> {
    let repo = Repository::open(worktree)?;
    let mut status = BranchStatus {
        changed_files: changed_files(&repo)?,
        remote_url: match repo.find_remote("origin") {
            Ok(remote) => remote.url().ok().map(redact_url),
            Err(_) => None,
        },
        ..BranchStatus::default()
    };
    let head = match repo.head() {
        Ok(head) => head.peel_to_commit()?.id(),
        Err(err) if err.code() == ErrorCode::UnbornBranch => return Ok(status),
        Err(err) => return Err(err.into()),
    };
    status.head = Some(head.to_string());
    status.branch = current_branch(&repo);
    let Some(branch) = status.branch.clone() else {
        return Ok(status);
    };
    if let Ok(base) = base(&repo, &branch) {
        let (ahead, behind) = repo.graph_ahead_behind(head, base.tip)?;
        status.base = base.name;
        status.ahead_of_base = count(ahead);
        status.behind_base = count(behind);
    }
    let upstream = repo
        .find_branch(&branch, BranchType::Local)
        .and_then(|local| local.upstream());
    if let Ok(upstream) = upstream
        && let Some(tip) = upstream.get().target()
    {
        let (ahead, behind) = repo.graph_ahead_behind(head, tip)?;
        status.upstream = upstream.name().ok().flatten().map(str::to_owned);
        status.ahead = count(ahead);
        status.behind = count(behind);
    }
    Ok(status)
}

fn info(commit: &git2::Commit<'_>) -> CommitInfo {
    let id = commit.id().to_string();
    CommitInfo {
        short_id: id.chars().take(7).collect(),
        id,
        summary: commit
            .summary()
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_owned(),
        author: commit.author().name().unwrap_or_default().to_owned(),
        time_ms: commit.time().seconds().saturating_mul(1000),
    }
}

/// Commits on the worktree's branch that its base does not have, newest first.
pub fn commits_since_base(worktree: &Path) -> Result<Vec<CommitInfo>> {
    let repo = Repository::open(worktree)?;
    let head = match repo.head() {
        Ok(head) => head.peel_to_commit()?.id(),
        Err(err) if err.code() == ErrorCode::UnbornBranch => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut walk = repo.revwalk()?;
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
    walk.push(head)?;
    if let Some(branch) = current_branch(&repo)
        && let Ok(base) = base(&repo, &branch)
    {
        walk.hide(base.tip)?;
    }
    walk.take(MAX_COMMITS)
        .map(|oid| Ok(info(&repo.find_commit(oid?)?)))
        .collect()
}

/// Stages every change, untracked files included and ignored ones not, and
/// commits it on the current branch as the user configured in git.
pub fn commit_all(worktree: &Path, message: &str) -> Result<CommitInfo> {
    let repo = Repository::open(worktree)?;
    let signature = repo.signature().map_err(|_| GitError::NoIdentity)?;
    let mut index = repo.index()?;
    index.add_all(["*"], IndexAddOption::DEFAULT, None)?;
    index.update_all(["*"], None)?;
    let tree = repo.find_tree(index.write_tree()?)?;
    let head = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
    if head
        .as_ref()
        .is_some_and(|head| head.tree_id() == tree.id())
    {
        return Err(GitError::NothingToCommit);
    }
    index.write()?;
    let parents: Vec<_> = head.iter().collect();
    let oid = repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        message,
        &tree,
        &parents,
    )?;
    Ok(info(&repo.find_commit(oid)?))
}
