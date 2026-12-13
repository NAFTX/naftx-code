//! Launch the bundled Claude adapter or the installed Codex CLI. Each agent handles its own login.

use std::env::consts::EXE_SUFFIX;
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

use super::AgentKind;
use crate::{CoreError, Result};

/// Points at a Claude adapter executable other than the bundled one.
pub const ADAPTER_ENV: &str = "NAFTX_CLAUDE_ADAPTER";
/// The Claude adapter's own variable for choosing which `claude` it runs.
const CLAUDE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";
/// How long the adapter has to exit by itself before its processes are killed.
const EXIT_GRACE: Duration = Duration::from_secs(3);
const STDERR_TAIL: usize = 4096;

/// Markers a surrounding agent session leaves in the environment. A daemon
/// started from inside one must not pass them on, or the new session would
/// believe it is nested. Settings the user chose themselves are left alone.
const SESSION_MARKERS: &[&str] = &[
    "CODEX_THREAD_ID",
    "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
    "CODEX_CI",
    "CLAUDECODE",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
];

/// A way to reach an agent over stdio.
pub trait AgentBackend: Send + Sync {
    /// Called from inside the session's tokio runtime.
    fn connect(&self, agent: AgentKind, cwd: &Path) -> Result<AgentConnection>;
}

pub struct AgentConnection {
    /// Written to by the daemon.
    pub input: Box<dyn AsyncWrite + Send + Unpin>,
    /// Read by the daemon.
    pub output: Box<dyn AsyncRead + Send + Unpin>,
    pub process: Box<dyn AgentProcess>,
}

pub trait AgentProcess: Send {
    /// Ends the agent and everything it started. Call after closing its input.
    /// Returns the last of its error output, for the daemon's own log.
    fn shutdown(self: Box<Self>) -> Pin<Box<dyn Future<Output = String> + Send>>;
}

/// Production agent processes.
#[derive(Debug, Default)]
pub struct BundledAdapters;

impl AgentBackend for BundledAdapters {
    fn connect(&self, agent: AgentKind, cwd: &Path) -> Result<AgentConnection> {
        let program = match agent {
            AgentKind::Claude => find_adapter()?,
            AgentKind::Codex => {
                let file = format!("codex{EXE_SUFFIX}");
                let paths = on_path(&file);
                // npm installations on Windows may only expose the command shim.
                #[cfg(windows)]
                let paths = paths.chain(on_path("codex.cmd"));
                find_codex(paths)?
            }
        };
        let claude = (agent == AgentKind::Claude).then(find_claude).transpose()?;
        let command = CommandWrap::with_new(&program, |command| {
            command
                .current_dir(cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(claude) = &claude {
                command.env(CLAUDE_ENV, claude);
            } else {
                command.arg("app-server");
            }
            for (key, _) in std::env::vars_os() {
                if key
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("NAFTX_")
                {
                    command.env_remove(key);
                }
            }
            for marker in SESSION_MARKERS {
                command.env_remove(marker);
            }
        });
        spawn_tree(command)
    }
}

/// Spawns a process whose descendants can all be ended together: a job object on
/// Windows, a process group elsewhere. Without this, shell commands the agent
/// started would outlive it.
fn spawn_tree(mut command: CommandWrap) -> Result<AgentConnection> {
    command.wrap(KillOnDrop);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command
            .wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW))
            .wrap(process_wrap::tokio::JobObject);
    }
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());

    let mut child = command
        .spawn()
        .map_err(|err| CoreError::Agent(format!("could not start the agent: {err}")))?;
    let (Some(input), Some(output), Some(mut errors)) = (
        child.stdin().take(),
        child.stdout().take(),
        child.stderr().take(),
    ) else {
        return Err(CoreError::Agent("could not talk to the agent".to_owned()));
    };

    // Drained continuously so that a chatty agent can never block on it.
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = tail.clone();
    tokio::spawn(async move {
        let mut buffer = [0; 1024];
        while let Ok(read @ 1..) = errors.read(&mut buffer).await {
            let mut tail = sink.lock().unwrap_or_else(PoisonError::into_inner);
            tail.extend_from_slice(&buffer[..read]);
            let excess = tail.len().saturating_sub(STDERR_TAIL);
            tail.drain(..excess);
        }
    });

    Ok(AgentConnection {
        input: Box::new(input),
        output: Box::new(output),
        process: Box::new(ProcessTree { child, tail }),
    })
}

struct ProcessTree {
    child: Box<dyn ChildWrapper>,
    tail: Arc<Mutex<Vec<u8>>>,
}

impl AgentProcess for ProcessTree {
    fn shutdown(mut self: Box<Self>) -> Pin<Box<dyn Future<Output = String> + Send>> {
        Box::pin(async move {
            // Waiting covers the whole tree, so this times out if anything the
            // agent started is still running.
            let _ = tokio::time::timeout(EXIT_GRACE, self.child.wait()).await;
            // Fails harmlessly when everything has already exited.
            let _ = self.child.start_kill();
            // Keep the session registered until the OS confirms the tree is gone.
            // The manager owns the caller's stop deadline. Returning here on
            // timeout would falsely signal that a replacement is safe to start.
            if !matches!(
                tokio::time::timeout(EXIT_GRACE, self.child.wait()).await,
                Ok(Ok(_))
            ) {
                eprintln!("naftxd: agent process tree did not confirm shutdown, still waiting");
                while self.child.wait().await.is_err() {
                    tokio::time::sleep(EXIT_GRACE).await;
                }
            }
            let tail = self.tail.lock().unwrap_or_else(PoisonError::into_inner);
            String::from_utf8_lossy(&tail).into_owned()
        })
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

fn find_codex(paths: impl Iterator<Item = PathBuf>) -> Result<PathBuf> {
    paths
        .filter(|path| path.is_absolute())
        .find(|path| path.is_file())
        .ok_or_else(|| {
            CoreError::Agent(
                "Codex was not found on PATH. Install the Codex CLI and run `codex login`.".into(),
            )
        })
}

fn find_adapter() -> Result<PathBuf> {
    let (name, variable, script) = ("claude-agent-acp", ADAPTER_ENV, "fetch-claude-adapter.sh");
    let file = format!("{name}{EXE_SUFFIX}");
    if let Some(chosen) = std::env::var_os(variable).filter(|value| !value.is_empty()) {
        let chosen = PathBuf::from(chosen);
        return if chosen.is_file() {
            Ok(chosen)
        } else {
            Err(CoreError::Agent(format!(
                "{variable} does not point to a file"
            )))
        };
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));
    beside
        .map(|dir| dir.join(&file))
        .into_iter()
        .chain(on_path(&file))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            CoreError::Agent(format!(
                "{} support is missing: {file} was not found next to naftxd. \
                 In a source checkout, run scripts/{script}.",
                AgentKind::Claude.name()
            ))
        })
}

fn find_claude() -> Result<OsString> {
    if let Some(chosen) = std::env::var_os(CLAUDE_ENV).filter(|value| !value.is_empty()) {
        return Ok(chosen);
    }
    let file = format!("claude{EXE_SUFFIX}");
    // The native installer's location, which a daemon's `PATH` may not include.
    let installed = std::env::home_dir().map(|home| home.join(".local").join("bin").join(&file));
    on_path(&file)
        .chain(installed)
        .find(|candidate| candidate.is_file())
        .map(PathBuf::into_os_string)
        .ok_or_else(|| {
            CoreError::Agent(
                "Claude Code is not installed. Install it, run `claude auth login`, \
                 then start Claude again."
                    .to_owned(),
            )
        })
}

fn on_path(file: &str) -> impl Iterator<Item = PathBuf> {
    let search = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&search).collect();
    let file = file.to_owned();
    dirs.into_iter().map(move |dir| dir.join(&file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_codex_explains_installation() {
        let err = find_codex(std::iter::empty()).unwrap_err().to_string();
        assert!(err.contains("Install") && err.contains("codex login"));
    }

    #[test]
    fn shutdown_ends_processes_the_agent_started() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // A shell that starts a long-running child and waits for it.
            let command =
                CommandWrap::with_new(if cfg!(windows) { "cmd.exe" } else { "sh" }, |command| {
                    if cfg!(windows) {
                        command.args(["/C", "echo ready& ping -n 60 127.0.0.1"]);
                    } else {
                        command.args(["-c", "echo ready; sleep 60; true"]);
                    }
                    command
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                });
            let AgentConnection {
                input,
                mut output,
                process,
            } = spawn_tree(command).unwrap();
            let mut first = [0; 5];
            output.read_exact(&mut first).await.unwrap();
            assert_eq!(&first, b"ready");

            drop(input);
            process.shutdown().await;

            // The child inherited the pipe, so it only closes once that has
            // exited too.
            let mut rest = Vec::new();
            tokio::time::timeout(Duration::from_secs(10), output.read_to_end(&mut rest))
                .await
                .expect("a descendant outlived shutdown")
                .unwrap();
        });
    }
}
