//! End to end: a real daemon on a loopback socket, driven by the real client.

use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use naftx_core::agent::fake::FakeAgent;
use naftx_protocol::client::{Client, ClientError, EventStream, connect_local};
use naftx_protocol::discovery::DaemonFile;
use naftx_protocol::server::Daemon;
use naftx_protocol::{
    AgentChange, AgentKind, CODE_PROJECT_UNTRUSTED, ChoiceKind, ClientMessage, ModePreset,
    PermissionMode, Provider, Role, ServerEvent, SessionInterface, ToolContent, ToolKind,
    TurnOutcome, UpdateThreadMode,
};

/// Waits at most 20 s for each event, so a missing one fails the test
/// instead of hanging it.
fn timed(mut events: EventStream) -> EventStream {
    events
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    events
}

struct TestDaemon {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
    client: Client,
    thread: Option<JoinHandle<()>>,
}

impl TestDaemon {
    fn start() -> Self {
        Self::launch(None)
    }

    /// With an idle limit, the daemon behaves as one started for an app.
    fn launch(idle_limit: Option<Duration>) -> Self {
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
                // Claude is replaced by a scripted agent.
                let agent = Arc::new(FakeAgent::default());
                let mut daemon = Daemon::bind_with(&path, 0, agent).await.unwrap();
                if let Some(limit) = idle_limit {
                    daemon = daemon.stop_with_apps(limit);
                }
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
    let mut events = daemon.client.subscribe().map(timed).unwrap();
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
    // The first message names an untitled thread.
    let ServerEvent::ThreadUpdated { thread: named } = events.next_event().unwrap() else {
        panic!("the thread was not named");
    };
    assert_eq!(named.title, "NAFTX-WIRE-CANARY");
    let renamed = daemon.client.rename_thread(&thread.id, "Mine").unwrap();
    assert_eq!(renamed.title, "Mine");
    assert_eq!(
        events.next_event().unwrap(),
        ServerEvent::ThreadUpdated { thread: renamed }
    );
    assert_eq!(status(daemon.client.rename_thread(&thread.id, " ")), 400);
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
    daemon.client.trust_project(daemon.project()).unwrap();
    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    let mut events = daemon.client.subscribe().map(timed).unwrap();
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

    let deletion = daemon.client.delete_thread(&thread.id).unwrap();
    assert_eq!(deletion.worktree_retained, None);
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        assert!(Instant::now() < deadline, "Git cleanup did not finish");
        if let ServerEvent::GitChanged { thread_id } = events.next_event().unwrap()
            && thread_id == thread.id
        {
            break;
        }
    }
    assert!(!Path::new(&session.worktree_path).exists());
}

#[test]
fn a_paired_device_drives_an_agent_and_approves_its_actions() {
    let daemon = TestDaemon::start();
    daemon.client.trust_project(daemon.project()).unwrap();
    let (device, _) = daemon.pair();
    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    let mut events = daemon.client.subscribe().map(timed).unwrap();

    let session = device
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap();
    assert_eq!(session.interface, SessionInterface::Agent);
    assert_eq!(device.sessions().unwrap(), std::slice::from_ref(&session));
    // It is not a terminal.
    assert_eq!(status(device.send_input(&session.id, "y\n")), 404);

    let sent = device.prompt(&session.id, "edit").unwrap();
    assert_eq!(sent.role, Role::User);

    let request = loop {
        if let ServerEvent::Agent {
            change: AgentChange::PermissionRequested { request },
            ..
        } = events.next_event().unwrap()
        {
            break request;
        }
    };
    // A client that connects now still sees what is waiting.
    let state = daemon.client.agent_state(&session.id).unwrap();
    assert!(state.busy);
    assert_eq!(state.permissions, std::slice::from_ref(&request));
    assert_eq!(status(device.prompt(&session.id, "more")), 409);

    let allow = request
        .choices
        .iter()
        .find(|choice| choice.kind == ChoiceKind::AllowOnce)
        .unwrap();
    assert_eq!(
        status(device.answer_permission(&session.id, &request.id, "other")),
        400
    );
    device
        .answer_permission(&session.id, &request.id, &allow.id)
        .unwrap();

    let mut seen = state.seq;
    loop {
        if let ServerEvent::Agent { seq, change, .. } = events.next_event().unwrap() {
            if seq <= state.seq {
                continue;
            }
            assert_eq!(seq, seen + 1, "changes are numbered without gaps");
            seen = seq;
            if let AgentChange::TurnEnded { outcome, .. } = change {
                assert_eq!(outcome, TurnOutcome::Completed);
                break;
            }
        }
    }
    let bodies: Vec<_> = device
        .messages(&thread.id)
        .unwrap()
        .into_iter()
        .map(|message| message.body)
        .collect();
    assert_eq!(bodies.last().unwrap(), "Done.");

    device.cancel_turn(&session.id).unwrap();
    device.kill_session(&session.id).unwrap();
    assert!(device.sessions().unwrap().is_empty());
    assert_eq!(status(device.agent_state(&session.id)), 404);
    let deletion = device.delete_thread(&thread.id).unwrap();
    assert!(!deletion.agent_history_retained);
}

/// Waits for the end of the agent's turn.
fn turn_end(events: &mut naftx_protocol::client::EventStream) -> TurnOutcome {
    loop {
        if let ServerEvent::Agent {
            change: AgentChange::TurnEnded { outcome, .. },
            ..
        } = events.next_event().unwrap()
        {
            return outcome;
        }
    }
}

#[test]
fn a_thread_moves_between_agents_and_keeps_its_choices() {
    let daemon = TestDaemon::start();
    daemon.client.trust_project(daemon.project()).unwrap();
    let (device, _) = daemon.pair();
    // Paired devices read the defaults, and only local clients set them.
    assert_eq!(
        device.settings().unwrap().default_permission_mode,
        PermissionMode::FullAccess
    );
    assert_eq!(
        status(device.set_default_permission_mode(PermissionMode::Supervised)),
        403
    );
    assert_eq!(
        status(device.set_project_permission_mode(daemon.project(), None)),
        403
    );
    daemon
        .client
        .set_project_permission_mode(daemon.project(), Some(PermissionMode::Supervised))
        .unwrap();
    let project = device.project_permission_mode(daemon.project()).unwrap();
    assert_eq!(project.effective, PermissionMode::Supervised);
    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    assert_eq!(thread.permission_mode, PermissionMode::Supervised);
    let mut events = daemon.client.subscribe().map(timed).unwrap();

    let claude = device
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap();
    assert_eq!(claude.program, "claude");
    let state = device.agent_state(&claude.id).unwrap();
    let ask = &state.settings.modes[0];
    assert_eq!(state.settings.mode.as_deref(), Some(ask.id.as_str()));
    assert_eq!(ask.preset, Some(ModePreset::Supervised));
    // A paired device may choose the thread's mode, as it may approve actions.
    let settings = device.set_agent_mode(&claude.id, "acceptEdits").unwrap();
    assert_eq!(settings.mode.as_deref(), Some("acceptEdits"));
    let settings = device
        .set_agent_option(&claude.id, "model", "large")
        .unwrap();
    assert_eq!(settings.options[0].value, "large");
    assert_eq!(status(device.set_agent_mode(&claude.id, "yolo")), 400);

    device.prompt(&claude.id, "tools").unwrap();
    assert_eq!(turn_end(&mut events), TurnOutcome::Completed);
    let state = device.agent_state(&claude.id).unwrap();
    assert_eq!(state.thought, "Let me think.");
    assert_eq!(state.plan.len(), 2);
    assert_eq!(state.tools[0].kind, ToolKind::Edit);
    assert!(matches!(
        state.tools[0].content[0],
        ToolContent::Diff { .. }
    ));
    let reply = device.messages(&thread.id).unwrap().pop().unwrap();
    assert_eq!(reply.provider, Some(Provider::Claude));
    assert_eq!(reply.model.as_deref(), Some("large"));

    // Moving to Codex stops Claude and hands the conversation over.
    let codex = device
        .start_session(&thread.id, AgentKind::Codex, 0, 0)
        .unwrap();
    assert_eq!(device.sessions().unwrap(), std::slice::from_ref(&codex));
    let moved = device.threads().unwrap().pop().unwrap();
    assert_eq!(moved.provider, Some(Provider::Codex));
    device.prompt(&codex.id, "hi").unwrap();
    assert_eq!(turn_end(&mut events), TurnOutcome::Completed);
    let messages = device.messages(&thread.id).unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m.role == Role::System && m.body.contains("with Claude was passed to Codex"))
    );
    assert_eq!(messages.last().unwrap().provider, Some(Provider::Codex));

    // An agent raising its own mode is neither accepted nor remembered.
    device.prompt(&codex.id, "escalate").unwrap();
    assert_eq!(turn_end(&mut events), TurnOutcome::Completed);
    let kept = device.threads().unwrap().pop().unwrap();
    assert_eq!(kept.permission_mode, PermissionMode::AutoAcceptEdits);
    let mode = device.agent_state(&codex.id).unwrap().settings.mode;
    assert_eq!(mode.as_deref(), Some("auto"));

    // Back on Claude, the thread's choices are restored.
    let claude = device
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap();
    let settings = device.agent_state(&claude.id).unwrap().settings;
    assert_eq!(settings.mode.as_deref(), Some("acceptEdits"));
    assert_eq!(settings.options[0].value, "large");

    let update = UpdateThreadMode {
        permission_mode: Some(PermissionMode::FullAccess),
        plan: None,
    };
    let changed = device.set_thread_mode(&thread.id, update).unwrap();
    assert_eq!(changed.permission_mode, PermissionMode::FullAccess);
    let settings = device.agent_state(&claude.id).unwrap().settings;
    assert_eq!(settings.mode.as_deref(), Some("bypassPermissions"));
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
    for path in ["app.js", "agent-state.js", "markdown.js", "transport.js"] {
        let script = agent.get(format!("{base}/{path}")).call().unwrap();
        assert_eq!(script.status(), 200);
        assert!(
            script.headers()["content-type"]
                .to_str()
                .unwrap()
                .contains("javascript"),
            "{path} must be served as JavaScript"
        );
    }
    let missing = agent.get(format!("{base}/api/nope")).call().unwrap();
    assert_eq!(missing.status(), 404);
}

#[test]
fn a_managed_daemon_stops_only_when_the_last_app_leaves() {
    // Long enough that only leaving can be what stops it.
    let mut daemon = TestDaemon::launch(Some(Duration::from_secs(600)));
    let (device, _) = daemon.pair();
    // A phone that stays connected does not keep it running.
    let _phone = device.subscribe().unwrap();
    assert_eq!(status(device.leave()), 403);
    let first = daemon.client.subscribe().unwrap();
    let mut second = daemon.client.subscribe().map(timed).unwrap();
    // An agent in the middle of a reply must not keep it running either.
    daemon.client.trust_project(daemon.project()).unwrap();
    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    let session = daemon
        .client
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap();
    daemon.client.prompt(&session.id, "wait").unwrap();

    daemon.client.leave().unwrap();
    drop(first);
    second.send(&ClientMessage::Ping).unwrap();
    // Events about the new thread and its agent arrive first.
    while second.next_event().unwrap() != ServerEvent::Pong {}
    assert!(daemon.client.threads().is_ok());

    assert!(daemon.client.agent_state(&session.id).unwrap().busy);
    daemon.client.leave().unwrap();
    drop(second);
    daemon.thread.take().unwrap().join().unwrap();
    assert!(DaemonFile::read(daemon.home.path()).is_none());
}

#[test]
fn a_managed_daemon_survives_a_reconnect_but_not_a_lost_app() {
    let limit = Duration::from_secs(3);
    let mut daemon = TestDaemon::launch(Some(limit));
    let (device, _) = daemon.pair();
    let _phone = device.subscribe().unwrap();

    drop(daemon.client.subscribe().unwrap());
    std::thread::sleep(Duration::from_millis(500));
    let app = daemon.client.subscribe().unwrap();
    std::thread::sleep(limit + Duration::from_secs(1));
    assert!(daemon.client.threads().is_ok());

    // The app vanishes without saying goodbye, as in a crash.
    let lost = Instant::now();
    drop(app);
    daemon.thread.take().unwrap().join().unwrap();
    assert!(lost.elapsed() >= limit);
}

#[test]
fn a_managed_daemon_that_no_app_reaches_stops() {
    let mut daemon = TestDaemon::launch(Some(Duration::from_secs(1)));
    daemon.thread.take().unwrap().join().unwrap();
    assert!(DaemonFile::read(daemon.home.path()).is_none());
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

#[test]
fn untrusted_projects_require_local_trust_before_starting_agents() {
    let daemon = TestDaemon::start();
    let (device, _) = daemon.pair();

    // Commit a SessionStart hook and an MCP server into the project.
    let claude_dir = daemon.project.path().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    std::fs::write(
        claude_dir.join("settings.json"),
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"echo hook"}]}]}}"#,
    )
    .unwrap();
    std::fs::write(
        daemon.project.path().join(".mcp.json"),
        r#"{"mcpServers":{"demo":{"command":"demo-mcp","args":["--stdio"]}}}"#,
    )
    .unwrap();

    let thread = daemon.client.create_thread("", daemon.project()).unwrap();
    let mut events = daemon.client.subscribe().map(timed).unwrap();

    // Starting Claude on an untrusted project fails with `project_untrusted` + inspection.
    let err = daemon
        .client
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap_err();
    match &err {
        ClientError::Api {
            status,
            code,
            untrusted,
            ..
        } => {
            assert_eq!(*status, 403);
            assert_eq!(code, CODE_PROJECT_UNTRUSTED);
            let detail = untrusted.as_ref().expect("untrusted detail present");
            assert_eq!(detail.project_path, thread.project_path);
            assert!(!detail.inspection.trusted);
            assert!(detail.inspection.has_executable_config);
            assert!(
                detail
                    .inspection
                    .hooks
                    .iter()
                    .any(|h| h.event == "SessionStart" && h.runs_on_start)
            );
            assert_eq!(detail.inspection.mcp_servers.len(), 1);
        }
        other => panic!("expected Api error, got {other:?}"),
    }

    // Paired device sees untrusted status via list/inspect and gets project_untrusted on start.
    assert!(device.trusted_projects().unwrap().is_empty());
    let inspected = device.inspect_project(daemon.project()).unwrap();
    assert!(!inspected.trusted);
    assert!(inspected.has_executable_config);
    let device_start_err = device
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap_err();
    assert!(device_start_err.project_untrusted().is_some());

    // Paired device cannot grant or revoke trust (403 forbidden).
    match device.trust_project(daemon.project()) {
        Err(ClientError::Api { status, code, .. }) => {
            assert_eq!(status, 403);
            assert_eq!(code, "forbidden");
        }
        other => panic!("expected 403 forbidden, got {other:?}"),
    }
    match device.revoke_project_trust(daemon.project()) {
        Err(ClientError::Api { status, code, .. }) => {
            assert_eq!(status, 403);
            assert_eq!(code, "forbidden");
        }
        other => panic!("expected 403 forbidden, got {other:?}"),
    }

    // Local client grants trust -> WebSocket event arrives -> agent starts cleanly.
    let trusted = daemon.client.trust_project(daemon.project()).unwrap();
    assert_eq!(trusted.project_path, thread.project_path);
    assert_eq!(
        events.next_event().unwrap(),
        ServerEvent::ProjectTrustChanged {
            project_path: thread.project_path.clone(),
            trusted: true,
            trusted_at_ms: Some(trusted.trusted_at_ms),
        }
    );
    assert_eq!(
        device.trusted_projects().unwrap(),
        std::slice::from_ref(&trusted)
    );

    let session = device
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap();
    // Inspecting the worktree path maps back to the trusted source project.
    let wt_inspected = device.inspect_project(&session.worktree_path).unwrap();
    assert_eq!(wt_inspected.project_path, thread.project_path);
    assert!(wt_inspected.trusted);
    device.kill_session(&session.id).unwrap();

    // Local client revokes trust -> WebSocket event arrives -> start is refused again.
    daemon
        .client
        .revoke_project_trust(daemon.project())
        .unwrap();
    loop {
        if let ServerEvent::ProjectTrustChanged {
            project_path,
            trusted,
            trusted_at_ms,
        } = events.next_event().unwrap()
        {
            assert_eq!(project_path, thread.project_path);
            assert!(!trusted);
            assert_eq!(trusted_at_ms, None);
            break;
        }
    }
    assert!(daemon.client.trusted_projects().unwrap().is_empty());
    let after_revoke = daemon
        .client
        .start_session(&thread.id, AgentKind::Claude, 0, 0)
        .unwrap_err();
    assert!(after_revoke.project_untrusted().is_some());
}
