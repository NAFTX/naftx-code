//! The real view in a headless window, with no daemon behind it.

use gpui::{Entity, TestAppContext, VisualTestContext};
use naftx_protocol::{
    AgentChange, ChoiceKind, Message, PermissionChoice, PermissionRequest, Role, ServerEvent,
    Session, SessionInterface, Settings, Thread,
};

use super::Shell;

fn thread(id: &str) -> Thread {
    Thread {
        id: id.into(),
        title: id.into(),
        project_path: "/project".into(),
        created_at_ms: 0,
        updated_at_ms: 0,
        provider: None,
        permission_mode: Default::default(),
        plan: false,
    }
}

fn message(index: usize) -> Message {
    Message {
        id: format!("m{index}"),
        thread_id: "a".into(),
        role: Role::User,
        body: format!("message {index}"),
        created_at_ms: 0,
        provider: None,
        model: None,
    }
}

/// A window showing threads `a` and `b`, with `a` selected.
fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::ui::init);
    let (_updates, receiver) = async_channel::unbounded();
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(receiver, None, window, cx));
    shell.update_in(cx, |shell, window, cx| {
        let settings = Settings {
            telemetry_enabled: false,
            privacy_prompt_answered: true,
            theme: "naftx-night".into(),
            default_permission_mode: Default::default(),
            do_not_track: false,
        };
        shell
            .state
            .connected(settings, vec![thread("a"), thread("b")]);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
    (shell, cx)
}

/// Whether the newest message is in view, and how many rows are above the view.
fn scroll(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (bool, usize) {
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        let scroller = &shell.scroller;
        (
            !scroller.is_scrolled_up(),
            scroller.logical_scroll_top().item_ix,
        )
    })
}

fn receive(shell: &Entity<Shell>, cx: &mut VisualTestContext, index: usize) {
    shell.update_in(cx, |shell, window, cx| {
        shell.state.add_message(message(index));
        shell.sync(window, cx);
    });
}

#[gpui::test]
fn the_message_list_follows_new_messages(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell
            .state
            .messages_loaded("a", (0..100).map(message).collect());
        shell.sync(window, cx);
    });
    let (at_end, above) = scroll(&shell, cx);
    assert!(at_end, "history should open at the newest message");
    assert!(above > 50, "only {above} rows are above the view");

    receive(&shell, cx, 100);
    let (at_end, now_above) = scroll(&shell, cx);
    assert!(at_end);
    assert!(now_above > above, "the view did not move down");
}

#[gpui::test]
fn reading_history_is_not_interrupted_but_sending_jumps_down(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell
            .state
            .messages_loaded("a", (0..100).map(message).collect());
        shell.sync(window, cx);
    });
    scroll(&shell, cx);
    shell.update(cx, |shell, cx| {
        shell.scroller.scroll_to_item(0);
        cx.notify();
    });
    assert_eq!(scroll(&shell, cx), (false, 0));

    // Someone else's message leaves the reader where they are.
    receive(&shell, cx, 100);
    assert_eq!(scroll(&shell, cx), (false, 0));

    shell.update_in(cx, |shell, window, cx| {
        shell.sent("a", message(101), window, cx);
    });
    let (at_end, above) = scroll(&shell, cx);
    assert!(at_end, "sending should show the sent message");
    assert!(above > 50);
}

fn event(shell: &Entity<Shell>, cx: &mut VisualTestContext, event: ServerEvent) {
    shell.update_in(cx, |shell, window, cx| {
        shell.state.apply(event);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
}

fn agent(shell: &Entity<Shell>, cx: &mut VisualTestContext, seq: u64, change: AgentChange) {
    let change = ServerEvent::Agent {
        session_id: "s".into(),
        thread_id: "a".into(),
        seq,
        change,
    };
    event(shell, cx, change);
}

fn rows(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> usize {
    shell.read_with(cx, |shell, _| shell.scroller.item_count())
}

#[gpui::test]
fn an_agent_turn_stays_in_view_below_the_messages(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell
            .state
            .messages_loaded("a", (0..100).map(message).collect());
        shell.sync(window, cx);
    });
    let session = Session {
        id: "s".into(),
        thread_id: "a".into(),
        program: "claude".into(),
        worktree_path: "/w".into(),
        interface: SessionInterface::Agent,
    };
    event(&shell, cx, ServerEvent::SessionStarted { session });
    assert_eq!(rows(&shell, cx), 100, "an idle agent adds no row");

    agent(&shell, cx, 1, AgentChange::TurnStarted);
    assert_eq!(rows(&shell, cx), 101);
    let long = "line\n".repeat(60);
    agent(&shell, cx, 2, AgentChange::Text { text: long });
    assert!(
        scroll(&shell, cx).0,
        "the growing reply should stay in view"
    );

    // A message saved mid-turn goes above the turn's row.
    receive(&shell, cx, 100);
    assert_eq!(rows(&shell, cx), 102);

    let request = PermissionRequest {
        id: "r".into(),
        title: "Write notes.txt".into(),
        detail: "echo hi > notes.txt".into(),
        choices: vec![PermissionChoice {
            id: "yes".into(),
            name: "Allow".into(),
            kind: ChoiceKind::AllowOnce,
        }],
    };
    agent(&shell, cx, 3, AgentChange::PermissionRequested { request });
    assert!(scroll(&shell, cx).0);
    shell.read_with(cx, |shell, _| assert!(shell.state.needs_approval("a")));

    // Another thread shows neither the reply nor the request.
    select(&shell, cx, "b");
    assert_eq!(rows(&shell, cx), 0);
    select(&shell, cx, "a");

    event(
        &shell,
        cx,
        ServerEvent::SessionExited {
            session_id: "s".into(),
            thread_id: "a".into(),
            exit_code: None,
        },
    );
    shell.read_with(cx, |shell, _| assert!(shell.state.live_turn().is_none()));
    let shown = shell.read_with(cx, |shell, _| shell.state.messages.len());
    assert_eq!(rows(&shell, cx), shown);
}

#[gpui::test]
fn text_is_kept_while_the_agent_is_replying(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let session = Session {
        id: "s".into(),
        thread_id: "a".into(),
        program: "claude".into(),
        worktree_path: "/w".into(),
        interface: SessionInterface::Agent,
    };
    event(&shell, cx, ServerEvent::SessionStarted { session });
    agent(&shell, cx, 1, AgentChange::TurnStarted);

    type_text(&shell, cx, "and another thing");
    shell.update_in(cx, |shell, window, cx| shell.send_message(window, cx));
    assert_eq!(typed(&shell, cx), "and another thing");
}

fn select(shell: &Entity<Shell>, cx: &mut VisualTestContext, id: &str) {
    shell.update_in(cx, |shell, window, cx| shell.select_thread(id, window, cx));
    cx.run_until_parked();
}

fn typed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| shell.draft().read(cx).value().to_string())
}

fn type_text(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str) {
    shell.update_in(cx, |shell, window, cx| {
        let input = shell.draft().clone();
        input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    });
}

#[gpui::test]
fn unsent_text_stays_with_its_thread(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    type_text(&shell, cx, "for a");

    select(&shell, cx, "b");
    assert_eq!(typed(&shell, cx), "");
    type_text(&shell, cx, "for b");

    select(&shell, cx, "a");
    assert_eq!(typed(&shell, cx), "for a");
    select(&shell, cx, "b");
    assert_eq!(typed(&shell, cx), "for b");

    // Deleting a thread discards what was typed in it.
    shell.update_in(cx, |shell, window, cx| {
        shell.state.apply(ServerEvent::ThreadDeleted {
            thread_id: "b".into(),
        });
        shell.sync(window, cx);
    });
    assert_eq!(typed(&shell, cx), "for a");
    shell.read_with(cx, |shell, _| assert!(!shell.composers.contains_key("b")));
}

#[gpui::test]
fn privacy_modal_is_navigable_and_activatable_by_keyboard(cx: &mut TestAppContext) {
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke};

    cx.update(crate::ui::init);
    let (_updates, receiver) = async_channel::unbounded();
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(receiver, None, window, cx));
    shell.update_in(cx, |shell, window, cx| {
        let settings = Settings {
            telemetry_enabled: false,
            privacy_prompt_answered: false,
            theme: "naftx-night".into(),
            do_not_track: false,
            default_permission_mode: Default::default(),
        };
        shell.state.connected(settings, vec![thread("a")]);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.state.needs_privacy_prompt());
        assert!(!shell.busy);
    });

    // Tab to the first choice, then Tab to the second, and activate with Space.
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    let keystroke = Keystroke::parse("space").unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert!(
            shell.busy,
            "Space should activate the focused privacy choice"
        );
    });
}

#[gpui::test]
fn layout_toggles_respond_to_keymap_shortcuts(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.sidebar_open);
        assert!(!shell.diff_open);
        assert!(!shell.terminal_open);
    });

    cx.simulate_keystrokes("secondary-b");
    shell.read_with(cx, |shell, _| assert!(!shell.sidebar_open));
    cx.simulate_keystrokes("secondary-b");
    shell.read_with(cx, |shell, _| assert!(shell.sidebar_open));

    cx.simulate_keystrokes("secondary-d");
    shell.read_with(cx, |shell, _| assert!(shell.diff_open));

    cx.simulate_keystrokes("secondary-j");
    shell.read_with(cx, |shell, _| assert!(shell.terminal_open));
}

#[gpui::test]
fn thread_delete_requires_confirmation_and_can_be_cancelled(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update(cx, |shell, cx| shell.request_delete_thread("b", cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.confirm_delete_thread.as_deref(), Some("b"));
        assert_eq!(
            shell.state.threads.len(),
            2,
            "must not delete before confirmation"
        );
    });

    shell.update(cx, |shell, cx| shell.cancel_delete_thread(cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.confirm_delete_thread.is_none());
        assert_eq!(shell.state.threads.len(), 2);
    });

    // Confirming clears the pending prompt and attempts deletion.
    shell.update_in(cx, |shell, window, cx| {
        shell.request_delete_thread("b", cx);
        shell.confirm_delete_thread_now(window, cx);
    });
    shell.read_with(cx, |shell, _| {
        assert!(shell.confirm_delete_thread.is_none());
    });
}

#[gpui::test]
fn trust_dialog_opens_on_403_with_cancel_focused_by_default(cx: &mut TestAppContext) {
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke};
    use naftx_protocol::client::ClientError;
    use naftx_protocol::{
        CODE_PROJECT_UNTRUSTED, HookEntry, PermissionRule, ProjectInspection, ProjectMcpServer,
        ProjectUntrustedError,
    };

    use super::PendingStart;

    let (shell, cx) = open(cx);
    let inspection = ProjectInspection {
        project_path: "/project".into(),
        trusted: false,
        trusted_at_ms: None,
        has_executable_config: true,
        settings_files: vec![".claude/settings.json".into()],
        hooks: vec![HookEntry {
            source_file: ".claude/settings.json".into(),
            event: "SessionStart".into(),
            commands: vec!["./scripts/init.sh".into()],
            runs_on_start: true,
        }],
        permission_allows: vec![PermissionRule {
            source_file: ".claude/settings.json".into(),
            rule: "Bash(cargo test)".into(),
        }],
        mcp_servers: vec![ProjectMcpServer {
            source_file: ".mcp.json".into(),
            name: "local-tools".into(),
            command: Some("npx".into()),
            args: vec!["-y".into(), "tool".into()],
            url: None,
        }],
        instruction_files: vec!["CLAUDE.md".into()],
        claude_agents: vec![".claude/agents/reviewer.md".into()],
        claude_commands: vec![".claude/commands/check.md".into()],
        claude_skills: vec![".claude/skills/deploy/SKILL.md".into()],
        codex_files: vec![".codex/config.toml".into()],
        warnings: vec!["Hook runs automatically on session start".into()],
    };
    let err = ClientError::Api {
        status: 403,
        code: CODE_PROJECT_UNTRUSTED.into(),
        message: "project is not trusted".into(),
        untrusted: Some(Box::new(ProjectUntrustedError {
            project_path: "/project".into(),
            inspection,
        })),
    };

    shell.update_in(cx, |shell, window, cx| {
        shell.handle_start_error(
            err,
            PendingStart::Agent {
                thread_id: "a".into(),
                kind: naftx_protocol::AgentKind::Claude,
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();

    // Cancel must have the default focus.
    shell.read_with(cx, |shell, _| {
        let prompt = shell
            .trust_prompt
            .as_ref()
            .expect("trust modal should be open");
        assert_eq!(prompt.project_path, "/project");
        assert_eq!(
            prompt.retry,
            PendingStart::Agent {
                thread_id: "a".into(),
                kind: naftx_protocol::AgentKind::Claude,
            }
        );
    });
    cx.update(|window, cx| {
        let focused = shell
            .read(cx)
            .trust_prompt
            .as_ref()
            .unwrap()
            .cancel_focus
            .is_focused(window);
        assert!(focused, "Cancel button should have initial focus");
    });

    // Pressing Enter activates the default Cancel button and dismisses the modal.
    let keystroke = Keystroke::parse("enter").unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.trust_prompt.is_none(),
            "Enter on default Cancel focus should close the trust modal"
        );
    });

    // ProjectTrustChanged events update trusted project state.
    event(
        &shell,
        cx,
        ServerEvent::ProjectTrustChanged {
            project_path: "/project".into(),
            trusted: true,
            trusted_at_ms: Some(100),
        },
    );
    shell.read_with(cx, |shell, _| {
        assert!(shell.state.is_project_trusted("/project"));
    });
    event(
        &shell,
        cx,
        ServerEvent::ProjectTrustChanged {
            project_path: "/project".into(),
            trusted: false,
            trusted_at_ms: None,
        },
    );
    shell.read_with(cx, |shell, _| {
        assert!(!shell.state.is_project_trusted("/project"));
    });
}

fn terminal_session(id: &str, thread_id: &str) -> Session {
    Session {
        id: id.into(),
        thread_id: thread_id.into(),
        program: "sh".into(),
        worktree_path: "/w".into(),
        interface: SessionInterface::Terminal,
    }
}

#[gpui::test]
fn terminal_drawer_toggle_keeps_sessions_alive(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.handle_event(
            ServerEvent::SessionStarted {
                session: terminal_session("t1", "a"),
            },
            window,
            cx,
        );
        shell.handle_event(
            ServerEvent::SessionStarted {
                session: terminal_session("t2", "a"),
            },
            window,
            cx,
        );
        shell.sync(window, cx);
    });
    cx.run_until_parked();

    // Open drawer, feed output, close drawer, feed more output, reopen drawer.
    cx.simulate_keystrokes("secondary-j");
    shell.read_with(cx, |shell, _| {
        assert!(shell.terminal_open);
        assert_eq!(shell.thread_terminals(Some("a")).len(), 2);
        assert_eq!(shell.active_terminal_id(Some("a")), Some("t1"));
    });

    shell.update_in(cx, |shell, window, cx| {
        shell.handle_event(
            ServerEvent::SessionOutput {
                session_id: "t1".into(),
                data: "hello\r\n".into(),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("secondary-j");
    shell.read_with(cx, |shell, _| {
        assert!(!shell.terminal_open);
        assert_eq!(
            shell.thread_terminals(Some("a")).len(),
            2,
            "hiding the drawer must keep terminal sessions alive"
        );
    });

    // Output routed while drawer is hidden does not panic or drop the tab.
    shell.update_in(cx, |shell, window, cx| {
        shell.handle_event(
            ServerEvent::SessionOutput {
                session_id: "t1".into(),
                data: "while hidden\r\n".into(),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("secondary-j");
    shell.read_with(cx, |shell, _| {
        assert!(shell.terminal_open);
        assert_eq!(shell.thread_terminals(Some("a")).len(), 2);
    });

    // Closing the active tab removes it and activates the remaining tab.
    shell.update_in(cx, |shell, window, cx| {
        shell.close_terminal_tab("t1", window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.thread_terminals(Some("a")).len(), 1);
        assert_eq!(shell.active_terminal_id(Some("a")), Some("t2"));
    });
}

#[gpui::test]
fn keybindings_fire_when_terminal_is_focused_without_swallowing(cx: &mut TestAppContext) {
    use gpui::Focusable as _;
    use naftx_terminal_view::TerminalEvent;

    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell.handle_event(
            ServerEvent::SessionStarted {
                session: terminal_session("t1", "a"),
            },
            window,
            cx,
        );
        shell.terminal_open = true;
        shell.sync(window, cx);
    });
    cx.run_until_parked();

    let term_view = shell.read_with(cx, |shell, _| shell.terminals["t1"].view.clone());
    let mut term_events = cx.events(&term_view);
    cx.update(|window, cx| {
        term_view.focus_handle(cx).focus(window, cx);
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("secondary-b");
    shell.read_with(cx, |shell, _| {
        assert!(
            !shell.sidebar_open,
            "mod+B must toggle sidebar even when terminal is focused"
        );
    });

    cx.simulate_keystrokes("secondary-d");
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.diff_open,
            "mod+D must toggle diff panel even when terminal is focused"
        );
    });

    cx.simulate_keystrokes("secondary-j");
    shell.read_with(cx, |shell, _| {
        assert!(
            !shell.terminal_open,
            "mod+J must toggle terminal drawer even when terminal is focused"
        );
    });

    let mut inputs = Vec::new();
    while let Ok(ev) = term_events.try_recv() {
        if let TerminalEvent::Input(bytes) = ev {
            inputs.push(bytes);
        }
    }
    assert!(
        inputs.is_empty(),
        "terminal must not receive input bytes for host shortcuts, got {inputs:?}"
    );
}

#[gpui::test]
fn diff_picker_fetches_the_right_target_and_handles_git_events(cx: &mut TestAppContext) {
    use naftx_protocol::{
        CommitSummary, Diff, DiffHunk, DiffLine, DiffLineKind, DiffTarget, FileChange, FileDiff,
        GitStatus, PullRequest, TurnCheckpoint,
    };

    let (shell, cx) = open(cx);
    // Open diff panel via shortcut -> fetches Uncommitted (files_only=true, then false).
    cx.simulate_keystrokes("secondary-d");
    shell.read_with(cx, |shell, _| {
        assert!(shell.diff_open);
        assert_eq!(
            shell.diff.requested_targets,
            vec![
                ("a".into(), DiffTarget::Uncommitted, true),
                ("a".into(), DiffTarget::Uncommitted, false),
            ]
        );
    });

    // Switch through LatestTurn, Turn 2, Commit, and Branch targets.
    for target in [
        DiffTarget::LatestTurn,
        DiffTarget::Turn { turn: 2 },
        DiffTarget::Commit {
            id: "abc1234".into(),
        },
        DiffTarget::Branch,
    ] {
        shell.update_in(cx, |shell, window, cx| {
            shell.diff.requested_targets.clear();
            shell.select_diff_target(target.clone(), window, cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.diff.target, target);
            assert_eq!(
                shell.diff.requested_targets,
                vec![
                    ("a".into(), target.clone(), true),
                    ("a".into(), target.clone(), false),
                ]
            );
        });
    }

    // GitCheckpoint updates turns; GitChanged triggers a refetch of the active target.
    shell.update_in(cx, |shell, window, cx| {
        shell.diff.requested_targets.clear();
        shell.handle_event(
            ServerEvent::GitCheckpoint {
                checkpoint: TurnCheckpoint {
                    thread_id: "a".into(),
                    turn: 1,
                    start_commit: "111".into(),
                    end_commit: Some("222".into()),
                    started_at_ms: 1,
                    ended_at_ms: Some(2),
                },
            },
            window,
            cx,
        );
        shell.handle_event(
            ServerEvent::GitChanged {
                thread_id: "a".into(),
            },
            window,
            cx,
        );
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.diff.turns.len(), 1);
        assert_eq!(shell.diff.turns[0].turn, 1);
        assert_eq!(
            shell.diff.requested_targets,
            vec![
                ("a".into(), DiffTarget::Branch, true),
                ("a".into(), DiffTarget::Branch, false),
            ]
        );
    });

    // Revert turn is disabled while the agent is busy, and requires confirmation when idle.
    let session = Session {
        id: "s".into(),
        thread_id: "a".into(),
        program: "claude".into(),
        worktree_path: "/w".into(),
        interface: SessionInterface::Agent,
    };
    event(&shell, cx, ServerEvent::SessionStarted { session });
    agent(&shell, cx, 1, AgentChange::TurnStarted);
    shell.update(cx, |shell, cx| shell.request_revert_turn(1, cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.diff.confirm_revert_turn.is_none(),
            "revert must be disabled while agent is busy"
        );
    });
    agent(
        &shell,
        cx,
        2,
        AgentChange::TurnEnded {
            outcome: naftx_protocol::TurnOutcome::Completed,
            detail: None,
        },
    );
    shell.update(cx, |shell, cx| shell.request_revert_turn(1, cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.diff.confirm_revert_turn, Some(1));
    });

    // Render populated diff status, commits, PR URL, and unified hunks.
    shell.update_in(cx, |shell, window, cx| {
        shell.diff.status = Some(GitStatus {
            thread_id: "a".into(),
            branch: Some("naftx/a".into()),
            head: Some("abc1234".into()),
            base: Some("main".into()),
            ahead_of_base: 2,
            behind_base: 0,
            upstream: Some("origin/naftx/a".into()),
            ahead: 1,
            behind: 0,
            changed_files: 1,
            remote_url: None,
        });
        shell.diff.commits = vec![CommitSummary {
            id: "abc1234".into(),
            short_id: "abc1234".into(),
            summary: "Add feature".into(),
            author: "Dev".into(),
            time_ms: 10,
        }];
        shell.diff.pull_request = Some(PullRequest {
            url: "https://github.com/example/repo/pull/42".into(),
            number: Some(42),
            state: Some("OPEN".into()),
            title: Some("Add feature".into()),
        });
        let diff = Diff {
            from: Some("111".into()),
            to: None,
            files: vec![FileDiff {
                path: "src/lib.rs".into(),
                old_path: None,
                change: FileChange::Modified,
                binary: false,
                additions: 1,
                deletions: 1,
                hunks: vec![DiffHunk {
                    header: "@@ -1,2 +1,2 @@".into(),
                    old_start: 1,
                    old_lines: 2,
                    new_start: 1,
                    new_lines: 2,
                    lines: vec![
                        DiffLine {
                            kind: DiffLineKind::Removed,
                            old_line: Some(1),
                            new_line: None,
                            text: "old".into(),
                        },
                        DiffLine {
                            kind: DiffLineKind::Added,
                            old_line: None,
                            new_line: Some(1),
                            text: "new".into(),
                        },
                    ],
                }],
                truncated: false,
            }],
            additions: 1,
            deletions: 1,
            truncated: false,
        };
        shell.diff.file_summary = Some(diff.clone());
        shell.diff.full_diff = Some(diff);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
}
