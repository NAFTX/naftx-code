//! End to end: a real daemon on a loopback socket, driven by the real client.

use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use naftx_protocol::client::{Client, ClientError, connect_local};
use naftx_protocol::discovery::DaemonFile;
use naftx_protocol::server::Daemon;
use naftx_protocol::{AgentKind, ClientMessage, Role, ServerEvent};

struct TestDaemon {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
    client: Client,
    thread: Option<JoinHandle<()>>,
}

impl TestDaemon {
    fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(project.path()).unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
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
                let daemon = Daemon::bind(&path, 0).await.unwrap();
                assert!(daemon.local_addr().ip().is_loopback());
                ready_tx.send(()).unwrap();
                daemon.run(std::future::pending()).await.unwrap();
            });
        });
        ready_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        let client = connect_local(home.path()).unwrap();
        Self {
            home,
            project,
            client,
            thread: Some(thread),
        }
    }

    fn project(&self) -> &str {
        self.project.path().to_str().unwrap()
    }

    fn pair(&self) -> (Client, String) {
        let code = self.client.start_pairing().unwrap().code;
        let (client, paired) = Client::pair(self.client.base_url(), &code, "phone").unwrap();
        (client, paired.device_id)
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.client.shutdown().unwrap();
            thread.join().unwrap();
        }
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if !thread::panicking() {
            self.stop();
        }
    }
}

fn status<T: std::fmt::Debug>(result: Result<T, ClientError>) -> u16 {
    match result {
        Err(ClientError::Api { status, .. }) => status,
        other => panic!("expected an API error, got {other:?}"),
    }
}

#[test]
fn api_requires_a_token() {
    let daemon = TestDaemon::start();
    let anonymous = Client::new(daemon.client.base_url(), "not-a-token").unwrap();
    assert_eq!(anonymous.health().unwrap().service, "naftxd");
    assert_eq!(status(anonymous.threads()), 401);
    assert_eq!(status(anonymous.settings()), 401);
    assert_eq!(status(anonymous.start_pairing()), 401);
    assert_eq!(status(anonymous.shutdown()), 401);
    assert!(matches!(
        anonymous.subscribe(),
        Err(ClientError::Api { status: 401, .. })
    ));
}

#[test]
fn paired_devices_have_limited_rights_and_can_be_revoked() {
    let daemon = TestDaemon::start();
    let code = daemon.client.start_pairing().unwrap().code;
    let (device, paired) = Client::pair(daemon.client.base_url(), &code, "phone").unwrap();
    // Single use.
    assert_eq!(
        status(Client::pair(daemon.client.base_url(), &code, "thief")),
        401
    );

    let thread = daemon.client.create_thread("t", daemon.project()).unwrap();
    assert_eq!(device.threads().unwrap(), std::slice::from_ref(&thread));

    assert_eq!(status(device.set_telemetry(true)), 403);
    assert_eq!(status(device.start_pairing()), 403);
    assert_eq!(status(device.devices()), 403);
    assert_eq!(status(device.shutdown()), 403);
    let custom = AgentKind::Custom {
        program: "anything".into(),
        args: vec![],
    };
    assert_eq!(
        status(device.start_session(&thread.id, custom, 24, 80)),
        403
    );

    // The token itself is never stored.
    let database = std::fs::read(daemon.home.path().join("naftx.db")).unwrap();
    let token = paired.token.as_bytes();
    assert!(!database.windows(token.len()).any(|w| w == token));

    let mut events = device.subscribe().unwrap();
    daemon.client.revoke_device(&paired.device_id).unwrap();
    assert!(events.next_event().is_err(), "socket stayed open");
    assert_eq!(status(device.threads()), 401);
}

#[test]
fn privacy_choice_is_persisted_by_the_daemon() {
    let daemon = TestDaemon::start();
    let before = daemon.client.settings().unwrap();
    assert!(!before.telemetry_enabled);
    assert!(!before.privacy_prompt_answered);
    assert_eq!(before.theme, "naftx-night");

    let after = daemon.client.set_telemetry(false).unwrap();
    assert!(after.privacy_prompt_answered);
    let saved = std::fs::read_to_string(daemon.home.path().join("config.toml")).unwrap();
    assert!(saved.contains("privacy_prompt_answered = true"));
    assert!(saved.contains("telemetry_enabled = false"));
}

#[test]
fn messages_are_streamed_then_hard_deleted() {
    let daemon = TestDaemon::start();
    let mut events = daemon.client.subscribe().unwrap();
    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    let message = daemon
        .client
        .post_message(&thread.id, "NAFTX-WIRE-CANARY")
        .unwrap();
    assert_eq!(message.role, Role::User);

    assert_eq!(
        events.next_event().unwrap(),
        ServerEvent::ThreadCreated {
            thread: thread.clone()
        }
    );
    assert_eq!(
        events.next_event().unwrap(),
        ServerEvent::MessageAdded {
            message: message.clone()
        }
    );
    events.send(&ClientMessage::Ping).unwrap();
    assert_eq!(events.next_event().unwrap(), ServerEvent::Pong);

    let deletion = daemon.client.delete_thread(&thread.id).unwrap();
    assert_eq!(deletion.worktree_retained, None);
    assert_eq!(status(daemon.client.messages(&thread.id)), 404);
    let database = std::fs::read(daemon.home.path().join("naftx.db")).unwrap();
    assert!(!database.windows(17).any(|w| w == b"NAFTX-WIRE-CANARY"));
}

#[test]
fn runs_an_agent_in_an_isolated_worktree() {
    let daemon = TestDaemon::start();
    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    let mut events = daemon.client.subscribe().unwrap();
    let (program, args) = if cfg!(windows) {
        (
            "cmd.exe",
            ["/C", "echo naftx-session-ok> marker.txt& type marker.txt"],
        )
    } else {
        (
            "sh",
            ["-c", "echo naftx-session-ok > marker.txt; cat marker.txt"],
        )
    };
    let agent = AgentKind::Custom {
        program: program.into(),
        args: args.map(str::to_owned).into(),
    };
    let session = daemon
        .client
        .start_session(&thread.id, agent, 24, 80)
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut output = String::new();
    loop {
        assert!(Instant::now() < deadline, "session stalled: {output:?}");
        match events.next_event().unwrap() {
            ServerEvent::SessionOutput { data, .. } => output.push_str(&data),
            ServerEvent::SessionExited { session_id, .. } => {
                assert_eq!(session_id, session.id);
                break;
            }
            _ => {}
        }
    }
    assert!(output.contains("naftx-session-ok"), "{output:?}");
    assert!(
        Path::new(&session.worktree_path)
            .join("marker.txt")
            .is_file()
    );
    assert!(!daemon.project.path().join("marker.txt").exists());

    // The agent left uncommitted work, so deletion keeps the worktree.
    let deletion = daemon.client.delete_thread(&thread.id).unwrap();
    assert!(deletion.worktree_retained.is_some());
}

#[test]
fn serves_the_pwa_with_a_strict_policy() {
    let daemon = TestDaemon::start();
    let base = daemon.client.base_url();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into();

    for path in ["/", "/some/client/route"] {
        let mut response = agent.get(format!("{base}{path}")).call().unwrap();
        assert_eq!(response.status(), 200);
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(policy.contains("default-src 'self'"));
        let body = response.body_mut().read_to_string().unwrap();
        assert!(body.contains("<title>NAFTX Code</title>"));
    }
    let script = agent.get(format!("{base}/app.js")).call().unwrap();
    assert!(
        script.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    let missing = agent.get(format!("{base}/api/nope")).call().unwrap();
    assert_eq!(missing.status(), 404);
}

#[test]
fn shutdown_removes_the_discovery_file() {
    let mut daemon = TestDaemon::start();
    let (device, _) = daemon.pair();
    let _events = device.subscribe().unwrap();
    assert!(DaemonFile::read(daemon.home.path()).is_some());
    daemon.stop();
    assert!(DaemonFile::read(daemon.home.path()).is_none());
}
