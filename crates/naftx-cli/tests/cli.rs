//! The real `naftx` binary, including daemon auto-start.

use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use naftx_protocol::client::connect_local;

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

    // Listing devices starts the daemon if need be.
    let listed = naftx(home.path(), port, &["pair", "list"]);
    assert!(listed.status.success(), "{listed:?}");

    // The daemon outlives the command that started it.
    assert!(running(home.path(), port));
}

#[test]
fn pairing_needs_a_daemon_that_is_already_running() {
    let home = tempfile::tempdir().unwrap();
    let port = free_port();
    let _stop = StopOnDrop(home.path(), port);

    let refused = naftx(home.path(), port, &["pair"]);
    assert!(!refused.status.success());
    let reason = String::from_utf8_lossy(&refused.stderr);
    assert!(reason.contains("naftx daemon"), "{reason}");
    assert!(!running(home.path(), port));

    assert!(naftx(home.path(), port, &["pair", "list"]).status.success());
    let paired = naftx(home.path(), port, &["pair"]);
    assert!(paired.status.success(), "{paired:?}");
    let text = String::from_utf8_lossy(&paired.stdout);
    assert!(text.contains(&format!("http://127.0.0.1:{port}/#pair=")));
}

/// Does what a desktop app does between opening and closing.
fn open_and_close_an_app(home: &Path) {
    let client = connect_local(home).unwrap();
    let events = client.subscribe().unwrap();
    client.leave().unwrap();
    drop(events);
}

fn running(home: &Path, port: u16) -> bool {
    naftx(home, port, &["daemon", "status"]).status.success()
}

#[test]
fn an_auto_started_daemon_stops_when_the_app_closes() {
    let home = tempfile::tempdir().unwrap();
    let port = free_port();
    let _stop = StopOnDrop(home.path(), port);
    assert!(naftx(home.path(), port, &["pair", "list"]).status.success());

    open_and_close_an_app(home.path());

    let deadline = Instant::now() + Duration::from_secs(20);
    while running(home.path(), port) {
        assert!(Instant::now() < deadline, "the daemon kept running");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_daemon_run_from_a_terminal_outlives_the_app() {
    let home = tempfile::tempdir().unwrap();
    let port = free_port();
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_naftx"))
        .args(["daemon"])
        .env("NAFTX_HOME", home.path())
        .env("NAFTX_PORT", port.to_string())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    {
        let _stop = StopOnDrop(home.path(), port);
        let deadline = Instant::now() + Duration::from_secs(20);
        while connect_local(home.path()).is_err() {
            assert!(Instant::now() < deadline, "the daemon did not start");
            std::thread::sleep(Duration::from_millis(100));
        }

        open_and_close_an_app(home.path());

        // Long enough for a daemon that was going to stop to have done so.
        std::thread::sleep(Duration::from_secs(1));
        assert!(running(home.path(), port));
    }
    assert!(daemon.wait().unwrap().success());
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

#[test]
fn trust_cli_inspects_grants_lists_and_revokes_projects() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let claude = project.path().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("settings.json"),
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo cli-hook"}]}]}}"#,
    )
    .unwrap();
    let project_str = project.path().to_str().unwrap();

    let port = free_port();
    let _stop = StopOnDrop(home.path(), port);

    // Non-TTY `naftx <path>` on an untrusted project prints inspection and refuses.
    let open_refused = naftx(home.path(), port, &[project_str]);
    assert!(!open_refused.status.success());
    let open_stdout = String::from_utf8_lossy(&open_refused.stdout);
    assert!(open_stdout.contains("[RUNS ON START]"), "{open_stdout}");
    assert!(open_stdout.contains("echo cli-hook"), "{open_stdout}");

    // Non-TTY `naftx trust <path>` without `--yes` prints inspection and refuses.
    let trust_refused = naftx(home.path(), port, &["trust", project_str]);
    assert!(!trust_refused.status.success());
    let trust_stderr = String::from_utf8_lossy(&trust_refused.stderr);
    assert!(trust_stderr.contains("--yes"), "{trust_stderr}");

    // `naftx trust <path> --yes` grants trust.
    let granted = naftx(home.path(), port, &["trust", project_str, "--yes"]);
    assert!(granted.status.success(), "{granted:?}");
    let granted_stdout = String::from_utf8_lossy(&granted.stdout);
    assert!(granted_stdout.contains("Trusted "), "{granted_stdout}");

    // `naftx trust list` shows the trusted project.
    let listed = naftx(home.path(), port, &["trust", "list"]);
    assert!(listed.status.success(), "{listed:?}");
    let listed_stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(
        !listed_stdout.contains("No trusted projects."),
        "{listed_stdout}"
    );

    // `naftx trust revoke <path>` removes trust.
    let revoked = naftx(home.path(), port, &["trust", "revoke", project_str]);
    assert!(revoked.status.success(), "{revoked:?}");
    let listed_after = naftx(home.path(), port, &["trust", "list"]);
    assert!(listed_after.status.success(), "{listed_after:?}");
    assert!(String::from_utf8_lossy(&listed_after.stdout).contains("No trusted projects."));
}
