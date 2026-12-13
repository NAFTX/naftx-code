//! Isolated git worktrees, one per thread, kept outside the user's checkout.

use std::path::{Path, PathBuf};

use git2::{BranchType, Repository, StatusOptions, WorktreeAddOptions, WorktreePruneOptions};

use crate::{CoreError, Result, fsutil};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub name: String,
    pub path: PathBuf,
    pub branch: String,
}

fn describe(worktrees_dir: &Path, id: &str) -> Result<Worktree> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(CoreError::Invalid(format!("invalid worktree id `{id}`")));
    }
    Ok(Worktree {
        name: format!("naftx-{id}"),
        path: worktrees_dir.join(id),
        branch: format!("naftx/{id}"),
    })
}

/// Returns the worktree for `id`, creating it from the repository's `HEAD` on
/// a `naftx/<id>` branch if it does not exist yet.
pub fn ensure(project: &Path, worktrees_dir: &Path, id: &str) -> Result<Worktree> {
    let worktree = describe(worktrees_dir, id)?;
    if worktree.path.exists() {
        Repository::open(&worktree.path)?;
        return Ok(worktree);
    }

    let repo = Repository::discover(project)?;
    fsutil::create_private_dir(worktrees_dir)?;

    // A registration whose directory was removed by hand would block re-adding.
    if let Ok(stale) = repo.find_worktree(&worktree.name) {
        stale.prune(None)?;
    }

    let branch = match repo.find_branch(&worktree.branch, BranchType::Local) {
        Ok(existing) => existing,
        Err(_) => {
            let head = repo.head()?.peel_to_commit()?;
            let branch = repo.branch(&worktree.branch, &head, false)?;
            // Diffs against the base and pull requests need to know it later.
            crate::git::ops::record_base(&repo, &worktree.branch)?;
            branch
        }
    };
    let mut options = WorktreeAddOptions::new();
    options.reference(Some(branch.get()));
    repo.worktree(&worktree.name, &worktree.path, Some(&options))?;
    Ok(worktree)
}

/// Removes a clean worktree. The branch, and so any commits made on it, is kept.
///
/// Returns [`CoreError::DirtyWorktree`] rather than discarding uncommitted work.
pub fn remove_if_clean(project: &Path, worktrees_dir: &Path, id: &str) -> Result<()> {
    let worktree = describe(worktrees_dir, id)?;
    if !worktree.path.exists() {
        return Ok(());
    }
    {
        let checkout = Repository::open(&worktree.path)?;
        let mut options = StatusOptions::new();
        options.include_untracked(true).recurse_untracked_dirs(true);
        if !checkout.statuses(Some(&mut options))?.is_empty() {
            return Err(CoreError::DirtyWorktree(worktree.path));
        }
    }
    let repo = Repository::discover(project)?;
    let registered = repo.find_worktree(&worktree.name)?;
    let mut options = WorktreePruneOptions::new();
    options.valid(true).working_tree(true);
    registered.prune(Some(&mut options))?;
    Ok(())
}

/// Removes the thread's worktree even if it is dirty, then deletes its branch.
pub(crate) fn remove_thread(
    repo: Option<&Repository>,
    worktrees_dir: &Path,
    id: &str,
) -> Result<()> {
    let worktree = describe(worktrees_dir, id)?;
    match std::fs::canonicalize(&worktree.path) {
        Ok(path) => {
            let root =
                std::fs::canonicalize(worktrees_dir).map_err(CoreError::io(worktrees_dir))?;
            if path != root.join(id) {
                return Err(CoreError::Invalid(format!(
                    "worktree path {} resolves outside its assigned directory",
                    worktree.path.display()
                )));
            }
            std::fs::remove_dir_all(&path).map_err(CoreError::io(&path))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(CoreError::io(worktree.path)(err)),
    }

    let Some(repo) = repo else {
        return Ok(());
    };
    match repo.find_worktree(&worktree.name) {
        Ok(registered) => {
            let mut options = WorktreePruneOptions::new();
            options.valid(true).locked(true);
            registered.prune(Some(&mut options))?;
        }
        Err(err) if err.code() == git2::ErrorCode::NotFound => {}
        Err(err) => return Err(err.into()),
    }

    match repo.find_branch(&worktree.branch, BranchType::Local) {
        Ok(mut branch) => branch.delete()?,
        Err(err) if err.code() == git2::ErrorCode::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

/// If `path` is inside a linked git worktree, returns the canonical root of
/// the source repository's working tree.
pub fn source_project(path: &Path) -> Option<PathBuf> {
    let repo = Repository::discover(path).ok()?;
    if !repo.is_worktree() {
        return None;
    }
    let common = Repository::open(repo.commondir()).ok()?;
    let workdir = common.workdir()?;
    fsutil::canonical_dir(workdir).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use git2::Signature;

    /// A repository with one commit.
    pub(crate) fn init_repo(dir: &Path) {
        let repo = Repository::init(dir).unwrap();
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("README.md")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let author = Signature::now("Test", "test@example.invalid").unwrap();
        repo.commit(Some("HEAD"), &author, &author, "init", &tree, &[])
            .unwrap();
    }

    #[test]
    fn creates_reuses_and_removes_a_worktree() {
        let project = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let root = home.path().join("worktrees");

        let created = ensure(project.path(), &root, "abc").unwrap();
        assert!(created.path.join("README.md").is_file());
        assert_eq!(ensure(project.path(), &root, "abc").unwrap(), created);

        remove_if_clean(project.path(), &root, "abc").unwrap();
        assert!(!created.path.exists());

        // The branch survives, so the worktree can be recreated on it.
        let repo = Repository::open(project.path()).unwrap();
        assert!(repo.find_branch("naftx/abc", BranchType::Local).is_ok());
        ensure(project.path(), &root, "abc").unwrap();
    }

    #[test]
    fn refuses_to_remove_uncommitted_work() {
        let project = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let root = home.path().join("worktrees");
        let created = ensure(project.path(), &root, "abc").unwrap();
        std::fs::write(created.path.join("notes.txt"), "unsaved").unwrap();

        assert!(matches!(
            remove_if_clean(project.path(), &root, "abc"),
            Err(CoreError::DirtyWorktree(_))
        ));
        assert!(created.path.join("notes.txt").is_file());
    }

    #[test]
    fn rejects_ids_that_could_escape_the_worktree_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ensure(dir.path(), dir.path(), "../x").is_err());
    }

    #[test]
    fn resolves_linked_worktree_to_source_project() {
        let project = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let root = home.path().join("worktrees");

        let created = ensure(project.path(), &root, "abc").unwrap();
        let expected = fsutil::canonical_dir(project.path()).unwrap();
        assert_eq!(source_project(&created.path), Some(expected));
        assert_eq!(source_project(project.path()), None);
    }
}
