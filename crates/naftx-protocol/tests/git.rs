//! End to end: turn checkpoints, diffs, revert, commit and push through a real
//! daemon and the real client.

use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use naftx_core::agent::fake::FakeAgent;
use naftx_protocol::client::{Client, ClientError, connect_local};
use naftx_protocol::server::Daemon;
use naftx_protocol::{AgentKind, DiffTarget, FileChange, ServerEvent, TurnCheckpoint};

struct TestDaemon {
    _home: tempfile::TempDir,
    project: tempfile::TempDir,
    client: Client,
    thread: Option<JoinHandle<()>>,
}

impl TestDaemon {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(project.path()).unwrap();
        let mut config = repo.config().unwrap();
        config.set_str("user.name", "Test").unwrap();
        config
            .set_str("user.email", "test@example.invalid")
            .unwrap();
        std::fs::write(project.path().join("README.md"), "hello\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("README.md")).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let author = git2::Signature::now("Test", "test@example.invalid").unwrap();
        repo.commit(Some("HEAD"), &author, &author, "init", &tree, &[])
            .unwrap();

        let (ready_tx, ready_rx) = mpsc::channel();
        let path = home.path().to_owned();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let agent = Arc::new(FakeAgent::default());
                let daemon = Daemon::bind_with(&path, 0, agent).await.unwrap();
                ready_tx.send(()).unwrap();
                daemon.run(std::future::pending()).await.unwrap();
            });
        });
        ready_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        let client = connect_local(home.path()).unwrap();
        Self {
            _home: home,
            project,
            client,
            thread: Some(thread),
        }
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.client.shutdown();
            let _ = thread.join();
        }
    }
}

fn checkpoint(events: &mut naftx_protocol::client::EventStream, ended: bool) -> TurnCheckpoint {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "no checkpoint");
        if let ServerEvent::GitCheckpoint { checkpoint } = events.next_event().unwrap()
            && checkpoint.end_commit.is_some() == ended
        {
            return checkpoint;
        }
    }
}

fn have_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn a_turn_is_checkpointed_diffed_reverted_committed_and_pushed() {
    let daemon = TestDaemon::start();
    let client = &daemon.client;
    let project = daemon.project.path().to_str().unwrap();
    client.trust_project(project).unwrap();
    let thread = client.create_thread("", project).unwrap();
    let ClientError::Api { status, .. } = client.git_status(&thread.id).unwrap_err() else {
        panic!("expected an API error");
    };
    assert_eq!(status, 404, "no worktree before the agent starts");

    let mut events = client.subscribe().unwrap();
    // A missing event fails the test instead of hanging it.
    events
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let session = client
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap();
    let worktree = std::path::PathBuf::from(&session.worktree_path);
    let prompt = client.prompt(&session.id, "wait").unwrap();
    let started = checkpoint(&mut events, false);
    assert_eq!(
        (started.thread_id.as_str(), started.turn),
        (thread.id.as_str(), 1)
    );
    std::fs::write(worktree.join("agent.rs"), "fn agent() {}\n").unwrap();
    let ClientError::Api { status, code, .. } = client.revert_turn(&thread.id, 1).unwrap_err()
    else {
        panic!("expected an API error");
    };
    assert_eq!((status, code.as_str()), (409, "busy"));
    client.cancel_turn(&session.id).unwrap();
    let ended = checkpoint(&mut events, true);

    assert_eq!(
        client.turns(&thread.id).unwrap(),
        std::slice::from_ref(&ended)
    );
    let diff = client
        .diff(&thread.id, &DiffTarget::LatestTurn, false)
        .unwrap();
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].path, "agent.rs");
    assert_eq!(diff.files[0].change, FileChange::Added);
    assert_eq!(diff.files[0].hunks[0].lines[0].text, "fn agent() {}");
    let summary = client
        .diff(&thread.id, &DiffTarget::Turn { turn: 1 }, true)
        .unwrap();
    assert!(summary.files[0].hunks.is_empty());
    assert_eq!(summary.additions, 1);
    assert_eq!(client.git_status(&thread.id).unwrap().changed_files, 1);

    let status = client.revert_turn(&thread.id, 1).unwrap();
    assert_eq!(status.changed_files, 0);
    assert!(!worktree.join("agent.rs").exists());
    assert!(client.turns(&thread.id).unwrap().is_empty());
    assert!(client.messages(&thread.id).unwrap().is_empty());
    assert!(client.sessions().unwrap().is_empty());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(
            Instant::now() < deadline,
            "no MessageDeleted event for the prompt"
        );
        if let ServerEvent::MessageDeleted {
            thread_id,
            message_id,
        } = events.next_event().unwrap()
            && thread_id == thread.id
            && message_id == prompt.id
        {
            break;
        }
    }
    let ClientError::Api { status, code, .. } = client.commit(&thread.id, "empty").unwrap_err()
    else {
        panic!("expected an API error");
    };
    assert_eq!((status, code.as_str()), (409, "nothing_to_commit"));

    std::fs::write(worktree.join("feature.rs"), "pub fn f() {}\n").unwrap();
    let commit = client.commit(&thread.id, "Add feature").unwrap();
    assert_eq!(client.commits(&thread.id).unwrap()[0].id, commit.id);
    let branch = client.diff(&thread.id, &DiffTarget::Branch, false).unwrap();
    assert_eq!(branch.files[0].path, "feature.rs");
    let shown = client
        .diff(
            &thread.id,
            &DiffTarget::Commit {
                id: commit.id.clone(),
            },
            false,
        )
        .unwrap();
    assert_eq!(shown.to.as_deref(), Some(commit.id.as_str()));
    let status = client.git_status(&thread.id).unwrap();
    assert_eq!(status.ahead_of_base, 1);
    assert_eq!(status.branch, Some(format!("naftx/{}", thread.id)));

    if have_git() {
        let ClientError::Api { code, .. } = client.push(&thread.id).unwrap_err() else {
            panic!("expected an API error");
        };
        assert_eq!(code, "no_remote");
        let origin = tempfile::tempdir().unwrap();
        git2::Repository::init_bare(origin.path()).unwrap();
        git2::Repository::open(daemon.project.path())
            .unwrap()
            .remote("origin", origin.path().to_str().unwrap())
            .unwrap();
        let pushed = client.push(&thread.id).unwrap();
        assert_eq!(pushed.branch, format!("naftx/{}", thread.id));
        let status = client.git_status(&thread.id).unwrap();
        assert_eq!(status.upstream, Some(format!("origin/naftx/{}", thread.id)));
    }

    client.delete_thread(&thread.id).unwrap();
    let repo = git2::Repository::open(daemon.project.path()).unwrap();
    let left = repo
        .references_glob(&format!("refs/naftx/checkpoints/{}/*", thread.id))
        .unwrap()
        .count();
    assert_eq!(left, 0);
}
