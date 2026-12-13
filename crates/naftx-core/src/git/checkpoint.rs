//! Turn checkpoints: commits of a worktree's files, kept under private refs.
//!
//! A checkpoint holds every file that is not ignored, tracked or not, exactly
//! as it is on disk. Taking one writes objects and a ref under
//! `refs/naftx/checkpoints/`, and nothing else: the index file, `HEAD`, the
//! branch and the working files are left as they were.

use std::fs;
use std::io;
use std::path::Path;

use git2::build::CheckoutBuilder;
use git2::{DiffOptions, FileMode, Index, IndexEntry, IndexTime, Oid, Repository, Signature};

use super::{GitError, Result};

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

/// Writes the worktree's current files as a tree using a temporary index.
pub fn snapshot_tree(repo: &Repository) -> Result<Oid> {
    let workdir = repo
        .workdir()
        .ok_or_else(|| git2::Error::from_str("checkpoint requires a worktree"))?;
    let mut options = DiffOptions::new();
    options
        .include_unmodified(true)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_typechange(true);
    // Let Git select paths and modes, but write blobs without a filter hint.
    let mut tracked = repo.index()?;
    let files = repo.diff_index_to_workdir(Some(&tracked), Some(&mut options))?;
    let mut snapshot = Index::new()?;
    for delta in files.deltas() {
        let file = delta.new_file();
        let mode = file.mode();
        let Some(relative) = file.path().filter(|_| file.exists()) else {
            continue;
        };
        let path = workdir.join(relative);
        let io_error = |source| GitError::Io {
            path: path.clone(),
            source,
        };
        let id = match mode {
            FileMode::Link if fs::symlink_metadata(&path).map_err(io_error)?.is_symlink() => {
                let target = fs::read_link(&path).map_err(io_error)?;
                repo.blob(target.as_os_str().as_encoded_bytes())?
            }
            FileMode::Commit => {
                tracked.add_path(relative)?;
                tracked
                    .get_path(relative, 0)
                    .ok_or_else(|| git2::Error::from_str("missing gitlink in checkpoint"))?
                    .id
            }
            FileMode::Blob
            | FileMode::BlobExecutable
            | FileMode::BlobGroupWritable
            | FileMode::Link => {
                let mut input = fs::File::open(&path).map_err(io_error)?;
                let mut blob = repo.blob_writer(None)?;
                io::copy(&mut input, &mut blob).map_err(io_error)?;
                blob.commit()?
            }
            _ => continue,
        };
        snapshot.add(&IndexEntry {
            ctime: IndexTime::new(0, 0),
            mtime: IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: mode.into(),
            uid: 0,
            gid: 0,
            file_size: 0,
            id,
            flags: 0,
            flags_extended: 0,
            path: file.path_bytes().unwrap_or_default().to_vec(),
        })?;
    }
    Ok(snapshot.write_tree_to(repo)?)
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
    delete_refs(project, thread_id, 0)
}

/// Deletes the start and end refs from the selected turn onward.
pub(crate) fn delete_turn_refs(worktree: &Path, thread_id: &str, first_turn: u32) -> Result<()> {
    delete_refs(worktree, thread_id, first_turn)?;
    Ok(())
}

fn delete_refs(project: &Path, thread_id: &str, first_turn: u32) -> Result<usize> {
    let safe = !thread_id.is_empty()
        && thread_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !safe {
        return Ok(0);
    }
    let repo = Repository::discover(project)?;
    let prefix = format!("{REF_PREFIX}/{thread_id}/");
    let mut deleted = 0;
    for reference in repo.references_glob(&format!("{prefix}*"))? {
        let mut reference = reference?;
        let turn = reference
            .name()?
            .strip_prefix(&prefix)
            .and_then(|suffix| suffix.split_once('/'))
            .and_then(|(turn, _)| turn.parse::<u32>().ok());
        if first_turn == 0 || turn.is_some_and(|turn| turn >= first_turn) {
            reference.delete()?;
            deleted += 1;
        }
    }
    Ok(deleted)
}

/// Puts the worktree's files back as they were in checkpoint `commit`: changed
/// and deleted files are restored, and files that are not in the checkpoint
/// are removed unless they are ignored. `HEAD` and the index are not changed.
pub fn restore(worktree: &Path, commit: &str) -> Result<()> {
    let repo = Repository::open(worktree)?;
    let commit = repo.find_commit(Oid::from_str(commit)?)?;
    let tree = commit.tree()?;
    let mut checkout = CheckoutBuilder::new();
    checkout
        .force()
        .remove_untracked(true)
        .update_index(false)
        .disable_filters(true);
    repo.checkout_tree(tree.as_object(), Some(&mut checkout))?;
    // Checkout can still skip a tracked path when Git's comparison filters
    // consider its working bytes equivalent to the target blob.
    let mut snapshot = Index::new()?;
    snapshot.read_tree(&tree)?;
    for entry in snapshot.iter() {
        if entry.mode & 0o170000 != 0o100000 {
            continue;
        }
        let path = worktree.join(git_path(&entry.path)?);
        if !fs::symlink_metadata(&path)
            .map_err(|source| GitError::Io {
                path: path.clone(),
                source,
            })?
            .is_file()
        {
            return Err(git2::Error::from_str("checkpoint file is not a regular file").into());
        }
        if Oid::hash_file(git2::ObjectType::Blob, &path)? != entry.id {
            fs::write(&path, repo.find_blob(entry.id)?.content())
                .map_err(|source| GitError::Io { path, source })?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn git_path(bytes: &[u8]) -> Result<&Path> {
    use std::os::unix::ffi::OsStrExt;
    Ok(Path::new(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn git_path(bytes: &[u8]) -> Result<&Path> {
    let path = std::str::from_utf8(bytes)
        .map_err(|_| git2::Error::from_str("checkpoint path is not UTF-8"))?;
    Ok(Path::new(path))
}
