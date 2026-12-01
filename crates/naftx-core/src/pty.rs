//! Agent process runner: PTY-backed child processes inside thread worktrees.
//!
//! PTY reads block, so each session uses a reader thread and a waiter thread.
//! Events are handed to a sink, which the engine forwards onto a tokio channel.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::{CoreError, Result};

/// How long to wait for trailing output after the child has exited.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const KILL_TIMEOUT: Duration = Duration::from_secs(5);
/// ConPTY sends this cursor position query on startup and waits for the answer.
const CURSOR_QUERY: &str = "\x1b[6n";
const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl AgentCommand {
    pub fn new(program: impl Into<String>, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub rows: u16,
    pub cols: u16,
}

impl TerminalSize {
    /// Replaces zero or absurd dimensions with usable ones.
    pub fn clamped(rows: u16, cols: u16) -> Self {
        let pick = |value: u16, default: u16| match value {
            0 => default,
            v => v.min(1000),
        };
        Self {
            rows: pick(rows, 24),
            cols: pick(cols, 80),
        }
    }

    fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

/// How a session is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionInterface {
    /// A program in a pseudo terminal: raw output and typed input.
    Terminal,
    /// An agent spoken to over ACP: prompts, replies and approvals.
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub thread_id: String,
    pub program: String,
    pub worktree_path: String,
    pub interface: SessionInterface,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    Started(SessionInfo),
    Output {
        session_id: String,
        data: String,
    },
    Exited {
        session_id: String,
        thread_id: String,
        exit_code: Option<u32>,
    },
}

type Shared<T> = Arc<Mutex<Option<T>>>;
type Sink = Arc<dyn Fn(SessionEvent) + Send + Sync>;

struct Session {
    info: SessionInfo,
    master: Shared<Box<dyn MasterPty + Send>>,
    writer: Shared<Box<dyn Write + Send>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

pub struct SessionManager {
    sessions: Arc<Mutex<HashMap<String, Session>>>,
    sink: Sink,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pty_error(err: impl std::fmt::Display) -> CoreError {
    CoreError::Pty(err.to_string())
}

impl SessionManager {
    pub fn new(sink: impl Fn(SessionEvent) + Send + Sync + 'static) -> Self {
        Self {
            sessions: Arc::default(),
            sink: Arc::new(sink),
        }
    }

    pub fn spawn(
        &self,
        thread_id: &str,
        command: &AgentCommand,
        cwd: &Path,
        size: TerminalSize,
    ) -> Result<SessionInfo> {
        let pair = native_pty_system().openpty(size.pty()).map_err(pty_error)?;
        let mut builder = CommandBuilder::new(resolve_program(&command.program));
        builder.args(&command.args);
        builder.cwd(cwd);

        let mut reader = pair.master.try_clone_reader().map_err(pty_error)?;
        let writer = pair.master.take_writer().map_err(pty_error)?;
        let mut child = pair.slave.spawn_command(builder).map_err(pty_error)?;
        drop(pair.slave);

        let info = SessionInfo {
            id: uuid::Uuid::new_v4().to_string(),
            thread_id: thread_id.to_owned(),
            program: command.program.clone(),
            worktree_path: cwd.display().to_string(),
            interface: SessionInterface::Terminal,
        };
        let writer: Shared<Box<dyn Write + Send>> = Arc::new(Mutex::new(Some(writer)));
        let master: Shared<Box<dyn MasterPty + Send>> = Arc::new(Mutex::new(Some(pair.master)));
        lock(&self.sessions).insert(
            info.id.clone(),
            Session {
                info: info.clone(),
                master: master.clone(),
                writer: writer.clone(),
                killer: child.clone_killer(),
            },
        );
        (self.sink)(SessionEvent::Started(info.clone()));

        let (drained_tx, drained_rx) = mpsc::channel();
        let sink = self.sink.clone();
        let session_id = info.id.clone();
        let reply_to = writer.clone();
        std::thread::spawn(move || {
            let mut decoder = Utf8Decoder::default();
            let mut buf = [0; 4096];
            let mut query_pending = cfg!(windows);
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                let mut data = decoder.push(&buf[..n]);
                if query_pending && let Some(at) = data.find(CURSOR_QUERY) {
                    query_pending = false;
                    data.replace_range(at..at + CURSOR_QUERY.len(), "");
                    if let Some(writer) = lock(&reply_to).as_mut() {
                        let _ = writer.write_all(CURSOR_REPLY).and_then(|()| writer.flush());
                    }
                }
                if !data.is_empty() {
                    sink(SessionEvent::Output {
                        session_id: session_id.clone(),
                        data,
                    });
                }
            }
            let _ = drained_tx.send(());
        });

        let sink = self.sink.clone();
        let sessions = self.sessions.clone();
        let exited = info.clone();
        std::thread::spawn(move || {
            let exit_code = child.wait().ok().map(|status| status.exit_code());
            // ConPTY only signals end of output once the console is closed.
            let console = lock(&master).take();
            drop(console);
            let _ = drained_rx.recv_timeout(DRAIN_TIMEOUT);
            lock(&writer).take();
            lock(&sessions).remove(&exited.id);
            sink(SessionEvent::Exited {
                session_id: exited.id,
                thread_id: exited.thread_id,
                exit_code,
            });
        });

        Ok(info)
    }

    /// Running sessions.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut list: Vec<_> = lock(&self.sessions)
            .values()
            .map(|session| session.info.clone())
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn write(&self, id: &str, data: &[u8]) -> Result<()> {
        // Clone the handle so a blocked write never holds the session table.
        let writer = lock(&self.sessions)
            .get(id)
            .map(|session| session.writer.clone())
            .ok_or(CoreError::NotFound("session"))?;
        let mut guard = lock(&writer);
        let writer = guard.as_mut().ok_or(CoreError::NotFound("session"))?;
        writer
            .write_all(data)
            .and_then(|()| writer.flush())
            .map_err(pty_error)
    }

    pub fn resize(&self, id: &str, size: TerminalSize) -> Result<()> {
        let master = lock(&self.sessions)
            .get(id)
            .map(|session| session.master.clone())
            .ok_or(CoreError::NotFound("session"))?;
        let guard = lock(&master);
        let master = guard.as_ref().ok_or(CoreError::NotFound("session"))?;
        master.resize(size.pty()).map_err(pty_error)
    }

    pub fn kill(&self, id: &str) -> Result<()> {
        let mut sessions = lock(&self.sessions);
        let session = sessions.get_mut(id).ok_or(CoreError::NotFound("session"))?;
        // portable-pty 0.9 reports success and failure inverted on Windows, so
        // the result is ignored; the waiter thread observes the actual exit.
        let _ = session.killer.kill();
        Ok(())
    }

    /// Kills every session of a thread and waits for them to exit.
    pub fn kill_thread(&self, thread_id: &str) {
        self.kill_matching(|info| info.thread_id == thread_id);
    }

    pub fn kill_all(&self) {
        self.kill_matching(|_| true);
    }

    fn kill_matching(&self, matches: impl Fn(&SessionInfo) -> bool) {
        for session in lock(&self.sessions).values_mut() {
            if matches(&session.info) {
                let _ = session.killer.kill();
            }
        }
        let deadline = Instant::now() + KILL_TIMEOUT;
        while Instant::now() < deadline && lock(&self.sessions).values().any(|s| matches(&s.info)) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// Windows needs the extension to launch shims such as `claude.cmd`;
/// portable-pty would otherwise pick an extensionless shell script first.
#[cfg(windows)]
fn resolve_program(program: &str) -> std::ffi::OsString {
    let path = Path::new(program);
    if path.extension().is_none() && path.components().count() == 1 {
        let search = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&search) {
            for extension in ["exe", "cmd", "bat"] {
                let candidate = dir.join(program).with_extension(extension);
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
    }
    program.into()
}

#[cfg(not(windows))]
fn resolve_program(program: &str) -> std::ffi::OsString {
    program.into()
}

/// Decodes a byte stream, holding back a character split across two reads.
#[derive(Default)]
struct Utf8Decoder {
    carry: Vec<u8>,
}

impl Utf8Decoder {
    fn push(&mut self, chunk: &[u8]) -> String {
        self.carry.extend_from_slice(chunk);
        let mut out = String::new();
        let mut consumed = 0;
        for part in self.carry.utf8_chunks() {
            out.push_str(part.valid());
            consumed += part.valid().len();
            let invalid = part.invalid();
            if invalid.is_empty() {
                continue;
            }
            let at_end = consumed + invalid.len() == self.carry.len();
            let incomplete =
                std::str::from_utf8(invalid).is_err_and(|err| err.error_len().is_none());
            if at_end && incomplete {
                break;
            }
            out.push(char::REPLACEMENT_CHARACTER);
            consumed += invalid.len();
        }
        self.carry.drain(..consumed);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    fn manager() -> (SessionManager, Receiver<SessionEvent>) {
        let (tx, rx) = mpsc::channel();
        let manager = SessionManager::new(move |event| {
            let _ = tx.send(event);
        });
        (manager, rx)
    }

    fn shell(script: &str) -> AgentCommand {
        let (program, flag) = if cfg!(windows) {
            ("cmd.exe", "/C")
        } else {
            ("sh", "-c")
        };
        AgentCommand::new(program, [flag.to_owned(), script.to_owned()])
    }

    /// Collects output until the session exits.
    fn run_to_exit(events: &Receiver<SessionEvent>) -> (String, Option<u32>) {
        let mut output = String::new();
        loop {
            match events
                .recv_timeout(Duration::from_secs(20))
                .expect("session stalled")
            {
                SessionEvent::Output { data, .. } => output.push_str(&data),
                SessionEvent::Exited { exit_code, .. } => return (output, exit_code),
                SessionEvent::Started(_) => {}
            }
        }
    }

    #[test]
    fn runs_a_command_and_reports_output_and_exit() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, events) = manager();
        manager
            .spawn(
                "t",
                &shell("echo naftx-pty-ok"),
                dir.path(),
                TerminalSize::clamped(0, 0),
            )
            .unwrap();
        let (output, code) = run_to_exit(&events);
        assert!(output.contains("naftx-pty-ok"), "output was {output:?}");
        assert_eq!(code, Some(0));
        assert!(manager.list().is_empty());
    }

    #[test]
    fn kill_thread_ends_long_running_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let (manager, events) = manager();
        let script = if cfg!(windows) {
            "ping -n 60 127.0.0.1"
        } else {
            "sleep 60"
        };
        manager
            .spawn(
                "t",
                &shell(script),
                dir.path(),
                TerminalSize::clamped(24, 80),
            )
            .unwrap();
        assert_eq!(manager.list().len(), 1);

        let started = Instant::now();
        manager.kill_thread("t");
        run_to_exit(&events);
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(manager.list().is_empty());
    }

    #[test]
    fn decoder_reassembles_split_characters() {
        let mut decoder = Utf8Decoder::default();
        let bytes = "a€b".as_bytes();
        let mut out = decoder.push(&bytes[..2]);
        out.push_str(&decoder.push(&bytes[2..]));
        assert_eq!(out, "a€b");
        assert_eq!(decoder.push(b"x\xffy"), "x\u{fffd}y");
    }
}
