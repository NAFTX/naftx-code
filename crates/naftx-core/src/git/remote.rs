//! Pushing and pull requests, done by the user's own `git` and `gh` so that
//! their credential helpers, SSH agent and GitHub login apply unchanged.
//!
//! These are the only parts of this module that reach the network, and they
//! run only when a person asks.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use git2::Repository;
use serde::Deserialize;

use super::{GitError, Result};

const REMOTE: &str = "origin";
const PUSH_TIMEOUT: Duration = Duration::from_secs(300);
const GH_TIMEOUT: Duration = Duration::from_secs(120);
const GC_TIMEOUT: Duration = Duration::from_secs(30);
/// Error output kept for the person to read.
const MAX_MESSAGE_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    pub remote: String,
    pub branch: String,
    /// What `git push` reported.
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PullRequest {
    pub url: String,
    #[serde(default)]
    pub number: Option<u64>,
    /// `OPEN`, `CLOSED` or `MERGED`, as `gh` reports it.
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

struct Output {
    stdout: String,
    stderr: String,
}

fn tail(text: &str) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(MAX_MESSAGE_CHARS);
    text.chars().skip(skip).collect()
}

fn drain(stream: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Runs `program` without a console window or interactive prompts, stopping it
/// after `timeout`.
fn run(program: &'static str, args: &[&str], cwd: &Path, timeout: Duration) -> Result<Output> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Fail instead of waiting for input nobody can give.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        // No extra network request to check for gh releases.
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => GitError::ToolMissing(program),
        _ => GitError::Io {
            path: cwd.to_owned(),
            source: err,
        },
    })?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        let waited = child.try_wait().map_err(|source| GitError::Io {
            path: cwd.to_owned(),
            source,
        })?;
        if let Some(status) = waited {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GitError::TimedOut(program));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let output = Output {
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    };
    if !status.success() {
        let message = match output.stderr.trim() {
            "" => tail(&output.stdout),
            stderr => tail(stderr),
        };
        return Err(GitError::CommandFailed { program, message });
    }
    Ok(output)
}

/// Prunes only unreachable objects. Commits reachable through other refs or
/// reflogs remain, and this invocation leaves reflog expiry to normal Git GC.
pub(crate) fn prune_unreachable(project: &Path) -> Result<()> {
    run(
        "git",
        &[
            "-c",
            "gc.reflogExpire=never",
            "-c",
            "gc.reflogExpireUnreachable=never",
            "gc",
            "--prune=now",
            "--no-detach",
        ],
        project,
        GC_TIMEOUT,
    )?;
    Ok(())
}

/// `git push -u origin <branch>` in the worktree.
pub fn push(worktree: &Path, branch: &str) -> Result<PushOutcome> {
    let repo = Repository::open(worktree)?;
    if repo.find_remote(REMOTE).is_err() {
        return Err(GitError::NoRemote(REMOTE.to_owned()));
    }
    let output = run(
        "git",
        &["push", "-u", REMOTE, branch],
        worktree,
        PUSH_TIMEOUT,
    )?;
    // git reports progress and results on stderr.
    let report = format!("{}\n{}", output.stdout.trim(), output.stderr.trim());
    Ok(PushOutcome {
        remote: REMOTE.to_owned(),
        branch: branch.to_owned(),
        output: tail(&report),
    })
}

/// `gh pr create` for `branch`, into `base` when given (otherwise the
/// repository's default branch).
pub fn create_pull_request(
    worktree: &Path,
    branch: &str,
    base: Option<&str>,
    title: &str,
    body: &str,
) -> Result<PullRequest> {
    let head = format!("--head={branch}");
    let title = format!("--title={title}");
    let body = format!("--body={body}");
    let mut args = vec!["pr", "create", head.as_str(), title.as_str(), body.as_str()];
    let base = base.map(|base| format!("--base={base}"));
    if let Some(base) = &base {
        args.push(base);
    }
    let output = run("gh", &args, worktree, GH_TIMEOUT)?;
    let url = output
        .stdout
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("https://") || line.starts_with("http://"))
        .ok_or_else(|| GitError::CommandFailed {
            program: "gh",
            message: format!(
                "no pull request URL in its output: {}",
                tail(&output.stdout)
            ),
        })?;
    Ok(PullRequest {
        url: url.to_owned(),
        number: url.rsplit('/').next().and_then(|n| n.parse().ok()),
        state: Some("OPEN".to_owned()),
        title: None,
    })
}

/// The pull request `gh` finds for `branch`, if there is one.
pub fn find_pull_request(worktree: &Path, branch: &str) -> Result<Option<PullRequest>> {
    let args = ["pr", "view", branch, "--json", "url,number,state,title"];
    match run("gh", &args, worktree, GH_TIMEOUT) {
        Ok(output) => serde_json::from_str(output.stdout.trim())
            .map(Some)
            .map_err(|err| GitError::CommandFailed {
                program: "gh",
                message: format!("unexpected output: {err}"),
            }),
        Err(GitError::CommandFailed { message, .. })
            if message
                .to_ascii_lowercase()
                .contains("no pull requests found") =>
        {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
pub(crate) fn have(program: &'static str) -> bool {
    run(program, &["--version"], Path::new("."), GH_TIMEOUT).is_ok()
}
