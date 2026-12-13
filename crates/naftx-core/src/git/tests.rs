use std::fs;
use std::path::Path;

use git2::Repository;

use super::*;
use crate::worktree::{self, tests::init_repo};

struct Fixture {
    _project: tempfile::TempDir,
    _home: tempfile::TempDir,
    project: std::path::PathBuf,
    path: std::path::PathBuf,
    branch: String,
}

fn fixture() -> Fixture {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    init_repo(project.path());
    Repository::open(project.path())
        .unwrap()
        .config()
        .unwrap()
        .set_bool("core.autocrlf", false)
        .unwrap();
    set_identity(project.path());
    fs::write(project.path().join(".gitignore"), "*.log\n").unwrap();
    commit_all(project.path(), "ignore logs").unwrap();
    let created = worktree::ensure(project.path(), &home.path().join("worktrees"), "t1").unwrap();
    Fixture {
        project: project.path().to_owned(),
        path: created.path,
        branch: created.branch,
        _project: project,
        _home: home,
    }
}

fn index_bytes(repo_path: &Path) -> Vec<u8> {
    let repo = Repository::open(repo_path).unwrap();
    fs::read(repo.path().join("index")).unwrap()
}

fn head(path: &Path) -> String {
    let repo = Repository::open(path).unwrap();
    repo.head().unwrap().target().unwrap().to_string()
}

fn checkpoint_diff(path: &Path, from: &str, to: &str) -> Diff {
    let repo = Repository::open(path).unwrap();
    let tree = |id: &str| {
        let oid = git2::Oid::from_str(id).unwrap();
        repo.find_commit(oid).unwrap().tree().unwrap()
    };
    diff::between(&repo, Some(&tree(from)), Some(&tree(to)), true).unwrap()
}

fn file<'a>(diff: &'a Diff, path: &str) -> &'a FileDiff {
    diff.files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("{path} not in {diff:#?}"))
}

#[test]
fn checkpoints_leave_index_head_and_files_alone() {
    let wt = fixture();
    fs::write(wt.path.join("README.md"), "changed\n").unwrap();
    fs::write(wt.path.join("new.txt"), "untracked\n").unwrap();
    let index_before = index_bytes(&wt.path);
    let head_before = head(&wt.path);

    let checkpoint = snapshot(&wt.path, &checkpoint_ref("t1", 1, "start"), "cp").unwrap();

    assert_eq!(index_bytes(&wt.path), index_before);
    assert_eq!(head(&wt.path), head_before);
    assert_eq!(
        fs::read_to_string(wt.path.join("README.md")).unwrap(),
        "changed\n"
    );
    let repo = Repository::open(&wt.path).unwrap();
    let statuses = repo.statuses(None).unwrap();
    assert!(
        statuses
            .iter()
            .any(|s| s.path().ok() == Some("new.txt") && s.status().contains(git2::Status::WT_NEW))
    );
    let stored = repo
        .find_reference(&checkpoint_ref("t1", 1, "start"))
        .unwrap();
    assert_eq!(stored.target().unwrap().to_string(), checkpoint.commit);
    // Checkpoints are not on the user's branch.
    assert_eq!(current_branch_head(&repo), head_before);
}

fn current_branch_head(repo: &Repository) -> String {
    repo.head().unwrap().target().unwrap().to_string()
}

#[test]
fn turn_diff_includes_untracked_files_and_skips_ignored_ones() {
    let wt = fixture();
    fs::write(wt.path.join("old-untracked.txt"), "was here\n").unwrap();
    let start = snapshot(&wt.path, &checkpoint_ref("t1", 1, "start"), "s").unwrap();

    fs::write(wt.path.join("README.md"), "hello\nworld\n").unwrap();
    fs::write(wt.path.join("added.rs"), "fn main() {}\n").unwrap();
    fs::write(wt.path.join("debug.log"), "ignored\n").unwrap();
    fs::remove_file(wt.path.join("old-untracked.txt")).unwrap();
    let end = snapshot(&wt.path, &checkpoint_ref("t1", 1, "end"), "e").unwrap();

    let diff = checkpoint_diff(&wt.path, &start.commit, &end.commit);
    assert_eq!(diff.files.len(), 3, "{diff:#?}");
    let readme = file(&diff, "README.md");
    assert_eq!(readme.change, diff::FileChange::Modified);
    assert_eq!((readme.additions, readme.deletions), (1, 0));
    let line = readme.hunks[0]
        .lines
        .iter()
        .find(|line| line.kind == LineKind::Added)
        .unwrap();
    assert_eq!(
        (line.text.as_str(), line.old_line, line.new_line),
        ("world", None, Some(2))
    );
    assert_eq!(file(&diff, "added.rs").change, diff::FileChange::Added);
    assert_eq!(
        file(&diff, "old-untracked.txt").change,
        diff::FileChange::Deleted
    );
    assert!(!diff.files.iter().any(|file| file.path == "debug.log"));
    assert_eq!((diff.additions, diff.deletions), (2, 1));
}

#[test]
fn uncommitted_diff_and_binary_files() {
    let wt = fixture();
    fs::write(wt.path.join("image.bin"), [0u8, 1, 2, 0, 255]).unwrap();
    fs::write(wt.path.join("README.md"), "bye\n").unwrap();
    let repo = Repository::open(&wt.path).unwrap();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let diff = diff::to_workdir(&repo, Some(&head), true).unwrap();
    assert!(file(&diff, "image.bin").binary);
    assert!(file(&diff, "image.bin").hunks.is_empty());
    let readme = file(&diff, "README.md");
    assert_eq!((readme.additions, readme.deletions), (1, 1));

    let summary = diff::to_workdir(&repo, Some(&head), false).unwrap();
    assert!(summary.files.iter().all(|file| file.hunks.is_empty()));
    assert_eq!(summary.additions, diff.additions);
}

#[test]
fn renames_are_detected() {
    let wt = fixture();
    let start = snapshot(&wt.path, &checkpoint_ref("t1", 1, "start"), "s").unwrap();
    fs::rename(wt.path.join("README.md"), wt.path.join("README.txt")).unwrap();
    let end = snapshot(&wt.path, &checkpoint_ref("t1", 1, "end"), "e").unwrap();
    let diff = checkpoint_diff(&wt.path, &start.commit, &end.commit);
    let renamed = file(&diff, "README.txt");
    assert_eq!(renamed.change, diff::FileChange::Renamed);
    assert_eq!(renamed.old_path.as_deref(), Some("README.md"));
}

#[test]
fn huge_diffs_are_truncated() {
    let wt = fixture();
    let big: String = (0..30_000).map(|n| format!("line {n}\n")).collect();
    fs::write(wt.path.join("big.txt"), big).unwrap();
    fs::write(wt.path.join("small.txt"), "x\n").unwrap();
    let repo = Repository::open(&wt.path).unwrap();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let diff = diff::to_workdir(&repo, Some(&head), true).unwrap();
    assert!(diff.truncated);
    let big = file(&diff, "big.txt");
    assert!(big.truncated && big.hunks.is_empty());
    assert_eq!(big.additions, 30_000);
    assert_eq!(file(&diff, "small.txt").hunks.len(), 1);
}

#[test]
fn restoring_a_checkpoint_rewinds_the_files_only() {
    let wt = fixture();
    Repository::open(&wt.project)
        .unwrap()
        .config()
        .unwrap()
        .set_bool("core.autocrlf", true)
        .unwrap();
    fs::write(wt.path.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    fs::write(wt.path.join("README.md"), b"hello\n").unwrap();
    fs::write(wt.path.join("kept-untracked.txt"), "mine\n").unwrap();
    fs::write(wt.path.join("mixed.txt"), b"first\r\nsecond\n").unwrap();
    let start = snapshot(&wt.path, &checkpoint_ref("t1", 1, "start"), "s").unwrap();
    let repo = Repository::open(&wt.path).unwrap();
    let tree = repo
        .find_commit(git2::Oid::from_str(&start.commit).unwrap())
        .unwrap()
        .tree()
        .unwrap();
    let blob = tree
        .get_name("README.md")
        .unwrap()
        .to_object(&repo)
        .unwrap();
    assert_eq!(blob.as_blob().unwrap().content(), b"hello\n");
    let index_before = index_bytes(&wt.path);
    let head_before = head(&wt.path);

    fs::write(wt.path.join("README.md"), b"hello\r\n").unwrap();
    fs::remove_file(wt.path.join("kept-untracked.txt")).unwrap();
    fs::write(wt.path.join("mixed.txt"), b"first\nsecond\n").unwrap();
    fs::create_dir(wt.path.join("src")).unwrap();
    fs::write(wt.path.join("src/new.rs"), "new\n").unwrap();
    fs::write(wt.path.join("build.log"), "ignored output\n").unwrap();

    restore(&wt.path, &start.commit).unwrap();

    let read = |name: &str| fs::read(wt.path.join(name)).unwrap();
    assert_eq!(read("README.md"), b"hello\n");
    assert_eq!(read("kept-untracked.txt"), b"mine\n");
    assert_eq!(read("mixed.txt"), b"first\r\nsecond\n");
    assert!(!wt.path.join("src/new.rs").exists());
    // Ignored files are not the turn's to take back.
    assert!(wt.path.join("build.log").exists());
    assert_eq!(index_bytes(&wt.path), index_before);
    assert_eq!(head(&wt.path), head_before);
}

#[test]
fn deleting_thread_refs_removes_only_that_threads() {
    let wt = fixture();
    snapshot(&wt.path, &checkpoint_ref("t1", 1, "start"), "s").unwrap();
    snapshot(&wt.path, &checkpoint_ref("t1", 1, "end"), "e").unwrap();
    snapshot(&wt.path, &checkpoint_ref("other", 1, "start"), "o").unwrap();

    assert_eq!(delete_thread_refs(&wt.project, "t1").unwrap(), 2);
    let repo = Repository::open(&wt.project).unwrap();
    assert!(
        repo.find_reference(&checkpoint_ref("t1", 1, "end"))
            .is_err()
    );
    assert!(
        repo.find_reference(&checkpoint_ref("other", 1, "start"))
            .is_ok()
    );
    assert_eq!(delete_thread_refs(&wt.project, "../*").unwrap(), 0);
}

fn set_identity(path: &Path) {
    let repo = Repository::open(path).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "Test").unwrap();
    config
        .set_str("user.email", "test@example.invalid")
        .unwrap();
}

#[test]
fn commits_everything_and_tracks_the_base() {
    let wt = fixture();
    assert!(matches!(
        commit_all(&wt.path, "nothing"),
        Err(GitError::NothingToCommit)
    ));
    fs::write(wt.path.join("README.md"), "edited\n").unwrap();
    fs::write(wt.path.join("feature.rs"), "pub fn f() {}\n").unwrap();
    fs::write(wt.path.join("trace.log"), "ignored\n").unwrap();

    let commit = commit_all(&wt.path, "Add feature").unwrap();

    assert_eq!(commit.summary, "Add feature");
    assert_eq!(commit.author, "Test");
    let state = status(&wt.path).unwrap();
    assert_eq!(state.branch.as_deref(), Some(wt.branch.as_str()));
    assert_eq!(state.changed_files, 0, "only the ignored file is left");
    assert_eq!((state.ahead_of_base, state.behind_base), (1, 0));
    assert!(state.base.is_some());
    assert_eq!(state.upstream, None);

    let commits = commits_since_base(&wt.path).unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].id, commit.id);

    // Branch vs base: the merge base to HEAD.
    let repo = Repository::open(&wt.path).unwrap();
    let base = ops::base(&repo, &wt.branch).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let merge_base = repo.merge_base(head.id(), base.tip).unwrap();
    let old = repo.find_commit(merge_base).unwrap().tree().unwrap();
    let diff = diff::between(&repo, Some(&old), Some(&head.tree().unwrap()), false).unwrap();
    assert_eq!(diff.files.len(), 2);
}

#[test]
fn redacts_credentials_in_urls() {
    assert_eq!(
        ops::redact_url("https://user:tok@github.com/a/b.git"),
        "https://github.com/a/b.git"
    );
    assert_eq!(
        ops::redact_url("git@github.com:a/b.git"),
        "git@github.com:a/b.git"
    );
}

#[test]
fn pushes_to_a_local_origin() {
    if !remote::have("git") {
        eprintln!("skipped: git is not on PATH");
        return;
    }
    let wt = fixture();
    let origin = tempfile::tempdir().unwrap();
    Repository::init_bare(origin.path()).unwrap();
    assert!(matches!(
        remote::push(&wt.path, &wt.branch),
        Err(GitError::NoRemote(_))
    ));
    Repository::open(&wt.project)
        .unwrap()
        .remote("origin", &origin.path().to_string_lossy())
        .unwrap();
    fs::write(wt.path.join("feature.rs"), "pub fn f() {}\n").unwrap();
    let commit = commit_all(&wt.path, "Add feature").unwrap();

    let pushed = remote::push(&wt.path, &wt.branch).unwrap();

    assert_eq!(pushed.branch, wt.branch);
    let bare = Repository::open_bare(origin.path()).unwrap();
    let remote_tip = bare
        .find_reference(&format!("refs/heads/{}", wt.branch))
        .unwrap();
    assert_eq!(remote_tip.target().unwrap().to_string(), commit.id);
    let state = status(&wt.path).unwrap();
    assert_eq!(
        state.upstream.as_deref(),
        Some(format!("origin/{}", wt.branch).as_str())
    );
    assert_eq!((state.ahead, state.behind), (0, 0));
}

#[test]
fn pull_requests_need_gh() {
    let wt = fixture();
    if remote::have("gh") {
        // Without a GitHub remote gh fails; it must not hang or prompt.
        assert!(remote::find_pull_request(&wt.path, &wt.branch).is_err());
    } else {
        assert!(matches!(
            remote::create_pull_request(&wt.path, &wt.branch, None, "t", "b"),
            Err(GitError::ToolMissing("gh"))
        ));
    }
}

#[test]
fn restoring_removes_files_the_agent_staged() {
    let wt = fixture();
    let start = snapshot(&wt.path, &checkpoint_ref("t1", 1, "start"), "s").unwrap();
    fs::write(wt.path.join("staged.rs"), "staged\n").unwrap();
    let repo = Repository::open(&wt.path).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("staged.rs")).unwrap();
    index.write().unwrap();

    restore(&wt.path, &start.commit).unwrap();

    assert!(!wt.path.join("staged.rs").exists());
}
