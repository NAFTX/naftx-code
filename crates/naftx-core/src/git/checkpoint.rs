//! Turn checkpoints: commits of a worktree's files, kept under private refs.
//!
//! A checkpoint holds every file that is not ignored, tracked or not, exactly
//! as it is on disk. Taking one writes objects and a ref under
//! `refs/naftx/checkpoints/`, and nothing else: the index file, `HEAD`, the
//! branch and the working files are left as they were.

use std::path::Path;

use git2::build::CheckoutBuilder;
use git2::{IndexAddOption, Oid, Repository, Signature};

use super::Result;

const REF_PREFIX: &str = "refs/naftx/checkpoints";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// The checkpoint commit. Its parent is the worktree's `HEAD` at the time.
    pub commit: String,
}

/// The ref holding a turn's checkpoint; `phase` is `start` or `end`.
pub fn checkpoint_ref(thread_id: &str, turn: u32, phase: &str) -> String {
    format!("{REF_PREFIX}/{thread_id}/{turn}/{phase}")
}

/// Writes the worktree's current files as a tree. Works on an in-memory copy
/// of the index, which is never written back.
pub fn snapshot_tree(repo: &Repository) -> Result<Oid> {
    let mut index = repo.index()?;
    index.add_all(["*"], IndexAddOption::DEFAULT, None)?;
    index.update_all(["*"], None)?;
    Ok(index.write_tree()?)
}

/// Takes a checkpoint of the worktree at `worktree` and points `ref_name` at it.
pub fn snapshot(worktree: &Path, ref_name: &str, message: &str) -> Result<Checkpoint> {
    let repo = Repository::open(worktree)?;
    let tree = repo.find_tree(snapshot_tree(&repo)?)?;
    let head = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
    // A fixed identity: checkpoints are not the user's commits.
    let signature = Signature::now("NAFTX Code", "checkpoints@naftx.invalid")?;
    let parents: Vec<_> = head.iter().collect();
    let commit = repo.commit(None, &signature, &signature, message, &tree, &parents)?;
    repo.reference(ref_name, commit, true, message)?;
    Ok(Checkpoint {
        commit: commit.to_string(),
    })
}

/// Deletes every checkpoint ref of a thread. Their objects become unreachable
/// and are removed by the next `git gc`.
pub fn delete_thread_refs(project: &Path, thread_id: &str) -> Result<usize> {
    let safe = !thread_id.is_empty()
        && thread_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !safe {
        return Ok(0);
    }
    let repo = Repository::discover(project)?;
    let names: Vec<String> = repo
        .references_glob(&format!("{REF_PREFIX}/{thread_id}/*"))?
        .filter_map(|reference| reference.ok()?.name().ok().map(str::to_owned))
        .collect();
    for name in &names {
        repo.find_reference(name)?.delete()?;
    }
    Ok(names.len())
}

/// Puts the worktree's files back as they were in checkpoint `commit`: changed
/// and deleted files are restored, and files that are not in the checkpoint
/// are removed unless they are ignored. `HEAD` and the index are not changed.
pub fn restore(worktree: &Path, commit: &str) -> Result<()> {
    let repo = Repository::open(worktree)?;
    let commit = repo.find_commit(Oid::from_str(commit)?)?;
    let mut checkout = CheckoutBuilder::new();
    checkout.force().remove_untracked(true).update_index(false);
    repo.checkout_tree(commit.as_object(), Some(&mut checkout))?;
    Ok(())
}
