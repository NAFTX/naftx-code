//! The engine's git features for a thread's worktree: checkpoints around agent
//! turns, diffs, rewinding a turn, committing, pushing and pull requests.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use git2::{Oid, Repository};
use tokio::sync::broadcast;

use super::{Engine, EngineEvent, MAX_BODY_BYTES, MAX_TITLE_BYTES, now_ms, require_text};
use crate::agent::{AgentChange, AgentEvent};
use crate::db::{Db, ThreadRecord, TurnRecord};
use crate::git::{self, BranchStatus, CommitInfo, Diff, PullRequest, PushOutcome};
use crate::{CoreError, Result, worktree};

/// What to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffTarget {
    /// The files on disk against `HEAD`.
    Uncommitted,
    /// The thread's most recent agent turn.
    LatestTurn,
    Turn(u32),
    /// A commit against its first parent.
    Commit(String),
    /// The branch's commits since it left its base.
    Branch,
}

/// Takes checkpoints when agent turns start and end.
pub(super) struct TurnCheckpoints {
    worktrees: PathBuf,
    db: Arc<Db>,
    events: broadcast::Sender<EngineEvent>,
}

impl TurnCheckpoints {
    pub(super) fn new(home: &Path, db: Arc<Db>, events: broadcast::Sender<EngineEvent>) -> Self {
        Self {
            worktrees: home.join("worktrees"),
            db,
            events,
        }
    }

    fn worktree(&self, thread_id: &str) -> Option<PathBuf> {
        let path = self.worktrees.join(thread_id);
        path.is_dir().then_some(path)
    }

    fn announce(&self, turn: TurnRecord) {
        let thread_id = turn.thread_id.clone();
        let _ = self.events.send(EngineEvent::GitCheckpoint(turn));
        let _ = self.events.send(EngineEvent::GitChanged { thread_id });
    }

    /// Called as a turn is accepted, before the agent sees the prompt.
    /// A failure is logged: it must not stop the person from prompting.
    pub(super) fn begin(&self, thread_id: &str, started_at_ms: i64) {
        if let Err(err) = self.try_begin(thread_id, started_at_ms) {
            eprintln!("naftxd: no checkpoint at the start of a turn: {err}");
        }
    }

    fn try_begin(&self, thread_id: &str, started_at_ms: i64) -> Result<()> {
        let Some(worktree) = self.worktree(thread_id) else {
            return Ok(());
        };
        let turn = self.db.next_turn(thread_id)?;
        let name = git::checkpoint_ref(thread_id, turn, "start");
        let checkpoint = git::snapshot(&worktree, &name, &format!("turn {turn} start"))?;
        let record = TurnRecord {
            thread_id: thread_id.to_owned(),
            turn,
            start_commit: checkpoint.commit,
            end_commit: None,
            started_at_ms,
            ended_at_ms: None,
        };
        self.db.insert_turn(&record)?;
        self.announce(record);
        Ok(())
    }

    /// Ends the thread's open turn, if `event` says an agent turn ended.
    pub(super) fn observe(&self, event: &AgentEvent) {
        let AgentEvent::Update(update) = event else {
            return;
        };
        if !matches!(update.change, AgentChange::TurnEnded { .. }) {
            return;
        }
        if let Err(err) = self.end(&update.thread_id) {
            eprintln!("naftxd: no checkpoint at the end of a turn: {err}");
        }
    }

    fn end(&self, thread_id: &str) -> Result<()> {
        let (Some(worktree), Some(mut record)) =
            (self.worktree(thread_id), self.db.open_turn(thread_id)?)
        else {
            return Ok(());
        };
        let name = git::checkpoint_ref(thread_id, record.turn, "end");
        let message = format!("turn {} end", record.turn);
        let checkpoint = git::snapshot(&worktree, &name, &message)?;
        let ended = now_ms();
        self.db
            .end_turn(thread_id, record.turn, &checkpoint.commit, ended)?;
        record.end_commit = Some(checkpoint.commit);
        record.ended_at_ms = Some(ended);
        self.announce(record);
        Ok(())
    }
}

fn tree_of<'r>(repo: &'r Repository, commit: &str) -> Result<git2::Tree<'r>> {
    Ok(repo
        .find_commit(Oid::from_str(commit).map_err(git::GitError::from)?)
        .and_then(|commit| commit.tree())
        .map_err(git::GitError::from)?)
}

fn head_commit(repo: &Repository) -> Option<git2::Commit<'_>> {
    repo.head().ok()?.peel_to_commit().ok()
}

fn is_commit_id(id: &str) -> bool {
    (4..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Engine {
    pub(super) fn schedule_git_cleanup(&self, thread: ThreadRecord) -> std::io::Result<()> {
        let worktrees = self.worktrees_dir();
        let events = self.events.clone();
        let mut cleanups = self
            .git_cleanups
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        cleanups.retain(|cleanup| !cleanup.is_finished());
        let cleanup = std::thread::Builder::new()
            .name("naftx-git-cleanup".into())
            .spawn(move || {
                let project = PathBuf::from(thread.project_path);
                let project = worktree::source_project(&project).unwrap_or(project);
                if let Err(err) = cleanup_thread_git(&project, &worktrees, &thread.id) {
                    eprintln!(
                        "naftxd: Git cleanup for deleted thread {} failed: {err}",
                        thread.id
                    );
                }
                let _ = events.send(EngineEvent::GitChanged {
                    thread_id: thread.id,
                });
            })?;
        cleanups.push(cleanup);
        Ok(())
    }

    /// The thread's worktree, which must already exist.
    fn existing_worktree(&self, thread_id: &str) -> Result<(String, PathBuf)> {
        let thread = self.db.thread(thread_id)?;
        let path = self.worktrees_dir().join(&thread.id);
        if !path.is_dir() {
            return Err(CoreError::NotFound("worktree"));
        }
        Ok((thread.id, path))
    }

    fn git_changed(&self, thread_id: &str) {
        self.emit(EngineEvent::GitChanged {
            thread_id: thread_id.to_owned(),
        });
    }

    /// The agent turns the thread has had, oldest first.
    pub fn turns(&self, thread_id: &str) -> Result<Vec<TurnRecord>> {
        self.db.thread(thread_id)?;
        self.db.turns(thread_id)
    }

    pub fn git_status(&self, thread_id: &str) -> Result<BranchStatus> {
        let (_, worktree) = self.existing_worktree(thread_id)?;
        Ok(git::status(&worktree)?)
    }

    /// Commits on the thread's branch since its base, newest first.
    pub fn git_commits(&self, thread_id: &str) -> Result<Vec<CommitInfo>> {
        let (_, worktree) = self.existing_worktree(thread_id)?;
        Ok(git::commits_since_base(&worktree)?)
    }

    /// A structured diff; without `hunks`, only files and their line counts.
    pub fn git_diff(&self, thread_id: &str, target: &DiffTarget, hunks: bool) -> Result<Diff> {
        let (thread_id, worktree) = self.existing_worktree(thread_id)?;
        let repo = Repository::open(&worktree).map_err(git::GitError::from)?;
        let diff = match target {
            DiffTarget::Uncommitted => {
                let head = head_commit(&repo);
                let tree = head.as_ref().map(|c| c.tree()).transpose();
                let tree = tree.map_err(git::GitError::from)?;
                let mut diff = git::diff::to_workdir(&repo, tree.as_ref(), hunks)?;
                diff.from = head.map(|c| c.id().to_string());
                diff
            }
            DiffTarget::LatestTurn | DiffTarget::Turn(_) => {
                let turn = match target {
                    DiffTarget::Turn(turn) => self.db.turn(&thread_id, *turn)?,
                    _ => self
                        .db
                        .turns(&thread_id)?
                        .pop()
                        .ok_or(CoreError::NotFound("turn"))?,
                };
                self.turn_diff(&repo, &turn, hunks)?
            }
            DiffTarget::Commit(id) => {
                if !is_commit_id(id) {
                    return Err(CoreError::Invalid("not a commit id".into()));
                }
                let object = repo.revparse_single(id).map_err(git::GitError::from)?;
                let commit = object.peel_to_commit().map_err(git::GitError::from)?;
                let parent = commit.parent(0).ok();
                let old = parent.as_ref().map(|p| p.tree()).transpose();
                let old = old.map_err(git::GitError::from)?;
                let new = commit.tree().map_err(git::GitError::from)?;
                let mut diff = git::diff::between(&repo, old.as_ref(), Some(&new), hunks)?;
                diff.from = parent.map(|p| p.id().to_string());
                diff.to = Some(commit.id().to_string());
                diff
            }
            DiffTarget::Branch => {
                let head = head_commit(&repo).ok_or(CoreError::NotFound("commit"))?;
                let branch = git::ops::current_branch(&repo).ok_or(git::GitError::NoBase)?;
                let base = git::ops::base(&repo, &branch)?;
                let fork = repo
                    .merge_base(head.id(), base.tip)
                    .map_err(git::GitError::from)?;
                let old = tree_of(&repo, &fork.to_string())?;
                let new = head.tree().map_err(git::GitError::from)?;
                let mut diff = git::diff::between(&repo, Some(&old), Some(&new), hunks)?;
                diff.from = Some(fork.to_string());
                diff.to = Some(head.id().to_string());
                diff
            }
        };
        Ok(diff)
    }

    /// A turn's start checkpoint to its end; to the next turn's start if the
    /// turn was never ended; to the files on disk if it is still going.
    fn turn_diff(&self, repo: &Repository, turn: &TurnRecord, hunks: bool) -> Result<Diff> {
        let old = tree_of(repo, &turn.start_commit)?;
        let next = || -> Result<Option<String>> {
            let next = self.db.turn(&turn.thread_id, turn.turn + 1);
            match next {
                Ok(next) => Ok(Some(next.start_commit)),
                Err(CoreError::NotFound(_)) => Ok(None),
                Err(err) => Err(err),
            }
        };
        let end = match &turn.end_commit {
            Some(end) => Some(end.clone()),
            None => next()?,
        };
        let mut diff = match &end {
            Some(end) => git::diff::between(repo, Some(&old), Some(&tree_of(repo, end)?), hunks)?,
            None => {
                let live = git::checkpoint::snapshot_tree(repo)?;
                let live = repo.find_tree(live).map_err(git::GitError::from)?;
                git::diff::between(repo, Some(&old), Some(&live), hunks)?
            }
        };
        diff.from = Some(turn.start_commit.clone());
        diff.to = end;
        Ok(diff)
    }

    fn require_idle(&self, thread_id: &str) -> Result<()> {
        for session in self.agents.list() {
            if session.thread_id == thread_id {
                match self.agents.state(&session.id) {
                    Ok(state) if state.busy => return Err(CoreError::Busy),
                    Ok(_) | Err(CoreError::NotFound("session")) => {}
                    Err(err) => return Err(err),
                }
            }
        }
        Ok(())
    }

    /// Rewinds to before turn `turn` and drops its subsequent history. Refused
    /// while the thread's agent is working.
    pub fn revert_turn(&self, thread_id: &str, turn: u32) -> Result<BranchStatus> {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (thread_id, worktree) = self.existing_worktree(thread_id)?;
        self.require_idle(&thread_id)?;
        let record = self.db.turn(&thread_id, turn)?;
        self.agents.stop_thread(&thread_id);
        if self
            .agents
            .list()
            .iter()
            .any(|session| session.thread_id == thread_id)
        {
            return Err(CoreError::Busy);
        }
        git::restore(&worktree, &record.start_commit)?;
        let status = git::status(&worktree)?;
        // The agents' transcripts hold the turns being dropped. Ask them to
        // forget those sessions; the next one gets the remaining history.
        let history = self.db.agent_sessions(&thread_id)?;
        if !history.is_empty()
            && let Err(err) = self.agents.delete_history(&self.home, &history)
        {
            eprintln!("naftxd: agent history was kept after a rewind: {err}");
        }
        git::checkpoint::delete_turn_refs(&worktree, &thread_id, turn)?;
        for id in self.db.rewind_turn(&record)? {
            self.emit(EngineEvent::MessageDeleted {
                thread_id: thread_id.clone(),
                id,
            });
        }
        self.git_changed(&thread_id);
        Ok(status)
    }

    /// Stages everything in the worktree and commits it.
    pub fn git_commit(&self, thread_id: &str, message: &str) -> Result<CommitInfo> {
        require_text("commit message", message, MAX_BODY_BYTES)?;
        let (thread_id, worktree) = self.existing_worktree(thread_id)?;
        let commit = git::commit_all(&worktree, message)?;
        self.git_changed(&thread_id);
        Ok(commit)
    }

    fn branch_of(worktree: &Path) -> Result<String> {
        let repo = Repository::open(worktree).map_err(git::GitError::from)?;
        git::ops::current_branch(&repo)
            .ok_or_else(|| CoreError::Invalid("the worktree is not on a branch".into()))
    }

    /// Pushes the thread's branch to `origin` with the user's own `git`.
    pub fn git_push(&self, thread_id: &str) -> Result<PushOutcome> {
        let (thread_id, worktree) = self.existing_worktree(thread_id)?;
        let branch = Self::branch_of(&worktree)?;
        let pushed = git::remote::push(&worktree, &branch)?;
        self.git_changed(&thread_id);
        Ok(pushed)
    }

    /// The pull request `gh` finds for the thread's branch, if any. Asks GitHub.
    pub fn pull_request(&self, thread_id: &str) -> Result<Option<PullRequest>> {
        let (_, worktree) = self.existing_worktree(thread_id)?;
        let branch = Self::branch_of(&worktree)?;
        Ok(git::remote::find_pull_request(&worktree, &branch)?)
    }

    /// Opens a pull request for the thread's branch into its base with `gh`.
    pub fn create_pull_request(
        &self,
        thread_id: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest> {
        require_text("title", title, MAX_TITLE_BYTES)?;
        if body.len() > MAX_BODY_BYTES {
            return Err(CoreError::Invalid(format!(
                "body exceeds {MAX_BODY_BYTES} bytes"
            )));
        }
        let (thread_id, worktree) = self.existing_worktree(thread_id)?;
        let branch = Self::branch_of(&worktree)?;
        let repo = Repository::open(&worktree).map_err(git::GitError::from)?;
        let base = git::ops::base(&repo, &branch)
            .ok()
            .and_then(|base| base.name);
        // A base known only by its remote name is the same branch on GitHub.
        let base = base.map(|name| name.strip_prefix("origin/").unwrap_or(&name).to_owned());
        let created =
            git::remote::create_pull_request(&worktree, &branch, base.as_deref(), title, body)?;
        self.git_changed(&thread_id);
        Ok(created)
    }
}

fn cleanup_thread_git(project: &Path, worktrees: &Path, thread_id: &str) -> Result<()> {
    let repo = match Repository::discover(project) {
        Ok(repo) => repo,
        Err(err) if err.code() == git2::ErrorCode::NotFound => {
            return worktree::remove_thread(None, worktrees, thread_id);
        }
        Err(err) => return Err(err.into()),
    };
    if let Err(err) = worktree::remove_thread(Some(&repo), worktrees, thread_id) {
        eprintln!("naftxd: worktree or branch of deleted thread {thread_id} was kept: {err}");
    }
    if let Err(err) = git::delete_thread_refs(project, thread_id) {
        eprintln!("naftxd: checkpoints of deleted thread {thread_id} were kept: {err}");
    }
    git::remote::prune_unreachable(repo.workdir().unwrap_or(project))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::agent::AgentKind;
    use crate::agent::fake::{Behaviour, FakeAgent};
    use crate::worktree::tests::init_repo;

    fn checkpoint(events: &mut broadcast::Receiver<EngineEvent>, ended: bool) -> TurnRecord {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match events.try_recv() {
                Ok(EngineEvent::GitCheckpoint(turn)) if turn.end_commit.is_some() == ended => {
                    return turn;
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => {
                    assert!(Instant::now() < deadline, "no checkpoint");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("{err}"),
            }
        }
    }

    fn paths(diff: &Diff) -> Vec<&str> {
        let mut paths: Vec<_> = diff.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort_unstable();
        paths
    }

    #[test]
    fn turns_are_checkpointed_diffed_reverted_and_committed() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let mut config = Repository::open(project.path()).unwrap().config().unwrap();
        config.set_str("user.name", "Test").unwrap();
        config
            .set_str("user.email", "test@example.invalid")
            .unwrap();
        let engine =
            Engine::open_with(home.path(), Arc::new(FakeAgent::new(Behaviour::Normal))).unwrap();
        engine.trust_project(project.path()).unwrap();
        let mut events = engine.subscribe();
        let thread = engine.create_thread("t", project.path()).unwrap().id;
        assert!(matches!(
            engine.git_status(&thread),
            Err(CoreError::NotFound("worktree"))
        ));
        let session = engine.start_agent(&thread, AgentKind::Claude).unwrap();
        let worktree = PathBuf::from(&session.worktree_path);

        engine.prompt_agent(&session.id, "wait").unwrap();
        let started = checkpoint(&mut events, false);
        assert_eq!(started.turn, 1);
        std::fs::write(worktree.join("agent.txt"), "from the agent\n").unwrap();
        std::fs::write(worktree.join("README.md"), "hello\nagain\n").unwrap();
        // While the turn runs its diff reaches the files on disk.
        let live = engine
            .git_diff(&thread, &DiffTarget::LatestTurn, true)
            .unwrap();
        assert_eq!(paths(&live), ["README.md", "agent.txt"]);
        assert_eq!(live.to, None);
        assert!(matches!(
            engine.revert_turn(&thread, 1),
            Err(CoreError::Busy)
        ));
        engine.cancel_turn(&session.id).unwrap();
        let ended = checkpoint(&mut events, true);
        assert_eq!(ended.turn, 1);

        let turns = engine.turns(&thread).unwrap();
        assert_eq!(turns, std::slice::from_ref(&ended));
        let diff = engine
            .git_diff(&thread, &DiffTarget::Turn(1), true)
            .unwrap();
        assert_eq!(paths(&diff), ["README.md", "agent.txt"]);
        assert_eq!(diff.from.as_deref(), Some(ended.start_commit.as_str()));
        assert_eq!(diff.to, ended.end_commit);
        let uncommitted = engine.git_diff(&thread, &DiffTarget::Uncommitted, false);
        assert_eq!(paths(&uncommitted.unwrap()), ["README.md", "agent.txt"]);
        assert_eq!(engine.git_status(&thread).unwrap().changed_files, 2);

        engine.revert_turn(&thread, 1).unwrap();
        assert!(!worktree.join("agent.txt").exists());
        assert_eq!(engine.git_status(&thread).unwrap().changed_files, 0);

        std::fs::write(worktree.join("feature.rs"), "pub fn f() {}\n").unwrap();
        let commit = engine.git_commit(&thread, "Add feature").unwrap();
        let shown = engine.git_diff(&thread, &DiffTarget::Commit(commit.id.clone()), true);
        assert_eq!(paths(&shown.unwrap()), ["feature.rs"]);
        let branch = engine.git_diff(&thread, &DiffTarget::Branch, true).unwrap();
        assert_eq!(paths(&branch), ["feature.rs"]);
        assert_eq!(engine.git_commits(&thread).unwrap()[0].id, commit.id);
        assert!(
            engine
                .git_diff(&thread, &DiffTarget::Commit("HEAD~1".into()), true)
                .is_err()
        );
    }

    #[test]
    fn rewinding_drops_turns_messages_and_the_agent_session() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let fake = Arc::new(FakeAgent::default());
        let engine = Engine::open_with(home.path(), fake.clone()).unwrap();
        engine.trust_project(project.path()).unwrap();
        let mut events = engine.subscribe();
        let thread = engine.create_thread("t", project.path()).unwrap().id;
        let session = engine.start_agent(&thread, AgentKind::Claude).unwrap();
        let worktree = PathBuf::from(&session.worktree_path);

        engine.prompt_agent(&session.id, "keep this turn").unwrap();
        let first = checkpoint(&mut events, true);
        let kept = engine.messages(&thread).unwrap();
        // The cutoff includes all messages with the same millisecond timestamp.
        while now_ms() <= kept.last().unwrap().created_at_ms {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::fs::write(worktree.join("edit.txt"), "before turn two").unwrap();
        let prompt = engine.prompt_agent(&session.id, "drop this turn").unwrap();
        let second = checkpoint(&mut events, true);
        assert_eq!(second.started_at_ms, prompt.created_at_ms);
        std::fs::write(worktree.join("edit.txt"), "before turn three").unwrap();
        engine
            .prompt_agent(&session.id, "drop this turn too")
            .unwrap();
        let third = checkpoint(&mut events, true);
        std::fs::remove_file(worktree.join("edit.txt")).unwrap();
        let dropped: std::collections::BTreeSet<_> = engine
            .messages(&thread)
            .unwrap()
            .into_iter()
            .filter(|message| message.created_at_ms >= second.started_at_ms)
            .map(|message| message.id)
            .collect();
        assert!(dropped.contains(&prompt.id));

        engine.revert_turn(&thread, second.turn).unwrap();
        assert_eq!(
            std::fs::read(worktree.join("edit.txt")).unwrap(),
            b"before turn two"
        );
        assert_eq!(engine.turns(&thread).unwrap(), std::slice::from_ref(&first));
        assert_eq!(engine.messages(&thread).unwrap(), kept);
        assert!(engine.list_sessions().is_empty());
        let mut deleted = std::collections::BTreeSet::new();
        while let Ok(event) = events.try_recv() {
            if let EngineEvent::MessageDeleted { thread_id, id } = event {
                assert_eq!(thread_id, thread);
                assert!(deleted.insert(id));
            }
        }
        assert_eq!(deleted, dropped);
        let repo = Repository::open(project.path()).unwrap();
        for phase in ["start", "end"] {
            assert!(
                repo.find_reference(&git::checkpoint_ref(&thread, first.turn, phase))
                    .is_ok()
            );
            for turn in [second.turn, third.turn] {
                assert!(
                    repo.find_reference(&git::checkpoint_ref(&thread, turn, phase))
                        .is_err()
                );
            }
        }
        let fresh = engine.start_agent(&thread, AgentKind::Claude).unwrap();
        assert_ne!(fresh.id, session.id);
        assert_eq!(fake.received("session/new").len(), 2);
        assert!(fake.received("session/load").is_empty());
    }

    #[test]
    fn deleting_a_thread_purges_its_dirty_worktree_branch_checkpoints_and_rows() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        init_repo(project.path());
        let repo = Repository::open(project.path()).unwrap();
        let mut config = repo.config().unwrap();
        config.set_str("user.name", "Test").unwrap();
        config
            .set_str("user.email", "test@example.invalid")
            .unwrap();
        let engine = Engine::open_with(home.path(), Arc::new(FakeAgent::default())).unwrap();
        engine.trust_project(project.path()).unwrap();
        let mut events = engine.subscribe();
        let thread = engine.create_thread("t", project.path()).unwrap().id;
        let session = engine.start_agent(&thread, AgentKind::Claude).unwrap();
        let worktree = PathBuf::from(&session.worktree_path);
        std::fs::write(worktree.join("committed.txt"), "own commit").unwrap();
        let branch_commit = engine.git_commit(&thread, "Thread commit").unwrap();
        std::fs::write(worktree.join("uncommitted.txt"), "dirty worktree").unwrap();
        engine.prompt_agent(&session.id, "finish").unwrap();
        let checkpoint = checkpoint(&mut events, true);
        assert!(!engine.db.messages(&thread).unwrap().is_empty());
        assert!(!engine.db.agent_sessions(&thread).unwrap().is_empty());

        assert_eq!(
            engine.delete_thread(&thread).unwrap().worktree_retained,
            None
        );
        assert!(matches!(
            engine.db.thread(&thread),
            Err(CoreError::NotFound("thread"))
        ));
        assert!(engine.db.messages(&thread).unwrap().is_empty());
        assert!(engine.db.turns(&thread).unwrap().is_empty());
        assert!(engine.db.agent_sessions(&thread).unwrap().is_empty());
        assert!(engine.list_sessions().is_empty());
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut thread_deleted = false;
        loop {
            match events.try_recv() {
                Ok(EngineEvent::ThreadDeleted { thread_id }) if thread_id == thread => {
                    thread_deleted = true;
                }
                Ok(EngineEvent::GitChanged { thread_id })
                    if thread_id == thread && thread_deleted =>
                {
                    break;
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => {
                    assert!(Instant::now() < deadline, "Git cleanup did not finish");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("{err}"),
            }
        }
        assert!(!worktree.exists());
        let repo = Repository::open(project.path()).unwrap();
        assert!(repo.find_worktree(&format!("naftx-{thread}")).is_err());
        assert!(
            repo.find_reference(&format!("refs/heads/naftx/{thread}"))
                .is_err()
        );
        assert_eq!(
            repo.references_glob(&format!("refs/naftx/checkpoints/{thread}/*"))
                .unwrap()
                .count(),
            0
        );
        if git::remote::have("git") {
            for commit in [
                branch_commit.id,
                checkpoint.start_commit,
                checkpoint.end_commit.unwrap(),
            ] {
                assert!(repo.find_commit(Oid::from_str(&commit).unwrap()).is_err());
            }
            assert!(repo.head().unwrap().peel_to_commit().is_ok());
        }
    }
}
