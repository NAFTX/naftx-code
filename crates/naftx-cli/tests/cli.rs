//! The real `naftx` binary, including daemon auto-start.

use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// Runs `naftx` with captured output, failing if the pipes are not closed.
fn naftx(home: &Path, port: u16, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_naftx"));
    command
        .args(args)
        .env("NAFTX_HOME", home)
        .env("NAFTX_PORT", port.to_string());
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || done_tx.send(command.output()));
    done_rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| panic!("`naftx {args:?}` did not release its output"))
        .unwrap()
}

/// Stops the daemon even if an assertion fails.
struct StopOnDrop<'a>(&'a Path, u16);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_naftx"));
        let _ = command
            .args(["daemon", "stop"])
            .env("NAFTX_HOME", self.0)
            .env("NAFTX_PORT", self.1.to_string())
            .status();
    }
}

#[test]
fn auto_started_daemon_does_not_hold_the_callers_output() {
    let home = tempfile::tempdir().unwrap();
    let port = free_port();
    let _stop = StopOnDrop(home.path(), port);

    let paired = naftx(home.path(), port, &["pair"]);
    assert!(paired.status.success(), "{paired:?}");
    let text = String::from_utf8_lossy(&paired.stdout);
    assert!(text.contains(&format!("http://127.0.0.1:{port}/#pair=")));

    // The daemon outlives the command that started it.
    let status = naftx(home.path(), port, &["daemon", "status"]);
    assert!(status.status.success(), "{status:?}");
}

#[test]
fn pairing_refuses_a_cleartext_public_address() {
    let home = tempfile::tempdir().unwrap();
    let port = free_port();
    let _stop = StopOnDrop(home.path(), port);

    let result = naftx(home.path(), port, &["pair", "--url", "http://example.com"]);
    assert!(!result.status.success());
    assert!(!String::from_utf8_lossy(&result.stdout).contains("#pair="));
}
