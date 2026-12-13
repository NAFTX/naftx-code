//! Headless GPUI tests for the chat pane: streaming markdown, tool diff cards,
//! permission cards, mode/plan/model pickers, busy agent switch, and inline rename.

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use naftx_protocol::{
    AgentChange, AgentKind, AgentMode, AgentOption, AgentSettings, ChoiceKind, Message, ModePreset,
    OptionCategory, OptionValue, PermissionChoice, PermissionRequest, PlanEntry, PlanPriority,
    PlanStatus, Provider, Role, ServerEvent, Session, SessionInterface, Settings, Thread,
    ToolActivity, ToolContent, ToolKind, ToolLocation, ToolStatus,
};
use naftx_widgets::{FileStatus, LineKind};

use super::approval::choice_label;
use super::tool_card::build_diff;
use super::{OpenPicker, PendingSwitch};
use crate::app::{RecordedCall, Shell};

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

fn claude_session(id: &str, thread_id: &str) -> Session {
    Session {
        id: id.into(),
        thread_id: thread_id.into(),
        program: "claude".into(),
        worktree_path: "/w".into(),
        interface: SessionInterface::Agent,
    }
}

fn sample_settings(current_mode: &str) -> AgentSettings {
    AgentSettings {
        modes: vec![
            AgentMode {
                id: "supervised".into(),
                name: "Supervised".into(),
                description: None,
                preset: Some(ModePreset::Supervised),
            },
            AgentMode {
                id: "auto".into(),
                name: "Auto-accept edits".into(),
                description: None,
                preset: Some(ModePreset::AutoAcceptEdits),
            },
            AgentMode {
                id: "full".into(),
                name: "Full access".into(),
                description: None,
                preset: Some(ModePreset::FullAccess),
            },
            AgentMode {
                id: "plan".into(),
                name: "Plan".into(),
                description: None,
                preset: Some(ModePreset::Plan),
            },
        ],
        mode: Some(current_mode.into()),
        options: vec![
            AgentOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: OptionCategory::Model,
                value: "sonnet".into(),
                values: vec![
                    OptionValue {
                        id: "sonnet".into(),
                        name: "Claude Sonnet".into(),
                        description: None,
                        group: Some("Claude".into()),
                    },
                    OptionValue {
                        id: "opus".into(),
                        name: "Claude Opus".into(),
                        description: None,
                        group: Some("Claude".into()),
                    },
                ],
            },
            AgentOption {
                id: "thought".into(),
                name: "Reasoning".into(),
                description: None,
                category: OptionCategory::ThoughtLevel,
                value: "medium".into(),
                values: vec![
                    OptionValue {
                        id: "low".into(),
                        name: "Low".into(),
                        description: None,
                        group: None,
                    },
                    OptionValue {
                        id: "medium".into(),
                        name: "Medium".into(),
                        description: None,
                        group: None,
                    },
                    OptionValue {
                        id: "high".into(),
                        name: "High".into(),
                        description: None,
                        group: None,
                    },
                ],
            },
        ],
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::ui::init);
    let (_updates, receiver) = async_channel::unbounded();
    let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(receiver, None, window, cx));
    shell.update_in(cx, |shell, window, cx| {
        let settings = Settings {
            telemetry_enabled: false,
            privacy_prompt_answered: true,
            theme: "naftx-night".into(),
            do_not_track: false,
            default_permission_mode: Default::default(),
        };
        shell
            .state
            .connected(settings, vec![thread("a"), thread("b")]);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
    (shell, cx)
}

fn apply(shell: &Entity<Shell>, cx: &mut VisualTestContext, event: ServerEvent) {
    shell.update_in(cx, |shell, window, cx| {
        shell.state.apply(event);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
}

fn agent(shell: &Entity<Shell>, cx: &mut VisualTestContext, seq: u64, change: AgentChange) {
    apply(
        shell,
        cx,
        ServerEvent::Agent {
            session_id: "s".into(),
            thread_id: "a".into(),
            seq,
            change,
        },
    );
}

#[gpui::test]
fn streaming_append_renders_incrementally_and_follows_bottom(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    // Load enough persisted markdown agent messages to make the list scrollable.
    shell.update_in(cx, |shell, window, cx| {
        let msgs: Vec<Message> = (0..30)
            .map(|i| Message {
                id: format!("m{i}"),
                thread_id: "a".into(),
                role: if i % 2 == 0 { Role::User } else { Role::Agent },
                body: format!("**Message {i}**\n\nLine 1\nLine 2"),
                created_at_ms: i as i64,
                provider: Some(Provider::Claude),
                model: Some("claude-sonnet-4".into()),
            })
            .collect();
        shell.state.messages_loaded("a", msgs);
        shell.sync(window, cx);
    });
    cx.run_until_parked();

    // Persisted agent messages get cached MarkdownViews.
    let cached_msg_id = shell.read_with(cx, |shell, _| {
        shell.chat.message_view("m1").map(|v| v.entity_id())
    });
    assert!(cached_msg_id.is_some(), "agent message should be cached");

    apply(
        &shell,
        cx,
        ServerEvent::SessionStarted {
            session: claude_session("s", "a"),
        },
    );
    agent(&shell, cx, 1, AgentChange::TurnStarted);
    agent(
        &shell,
        cx,
        2,
        AgentChange::Text {
            text: "# Heading\n\nFirst paragraph.\n\n".into(),
        },
    );

    let (first_entity_id, first_source, first_blocks) = shell.read_with(cx, |shell, cx| {
        let view = shell.chat.live_view().expect("live markdown view exists");
        let doc = view.read(cx).document();
        (
            view.entity_id(),
            doc.source().to_owned(),
            doc.blocks().len(),
        )
    });
    assert_eq!(first_source, "# Heading\n\nFirst paragraph.\n\n");
    assert!(first_blocks >= 2);

    // Append more markdown; the same MarkdownView entity must be updated incrementally.
    agent(
        &shell,
        cx,
        3,
        AgentChange::Text {
            text: "Second paragraph.\n\n```rust\nlet x = 1;\n```\n".into(),
        },
    );

    let (second_entity_id, second_source, second_blocks, at_end) =
        shell.read_with(cx, |shell, cx| {
            let view = shell.chat.live_view().expect("live markdown view exists");
            let doc = view.read(cx).document();
            (
                view.entity_id(),
                doc.source().to_owned(),
                doc.blocks().len(),
                !shell.scroller.is_scrolled_up(),
            )
        });
    assert_eq!(
        first_entity_id, second_entity_id,
        "streaming append should reuse the cached MarkdownView"
    );
    assert!(second_source.contains("let x = 1;"));
    assert!(second_blocks > first_blocks);
    assert!(at_end, "variable-height markdown streaming stays at bottom");
}

#[gpui::test]
fn tool_card_shows_diff_body_thinking_and_plan(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    apply(
        &shell,
        cx,
        ServerEvent::SessionStarted {
            session: claude_session("s", "a"),
        },
    );
    agent(&shell, cx, 1, AgentChange::TurnStarted);
    agent(
        &shell,
        cx,
        2,
        AgentChange::Thought {
            text: "Checking the diff widget integration.".into(),
        },
    );
    agent(
        &shell,
        cx,
        3,
        AgentChange::Plan {
            entries: vec![
                PlanEntry {
                    content: "Inspect code".into(),
                    priority: PlanPriority::High,
                    status: PlanStatus::Completed,
                },
                PlanEntry {
                    content: "Apply patch".into(),
                    priority: PlanPriority::High,
                    status: PlanStatus::InProgress,
                },
                PlanEntry {
                    content: "Run tests".into(),
                    priority: PlanPriority::Medium,
                    status: PlanStatus::Pending,
                },
            ],
        },
    );

    let tool = ToolActivity {
        id: "tool-1".into(),
        title: "Edit src/lib.rs".into(),
        status: ToolStatus::Completed,
        kind: ToolKind::Edit,
        locations: vec![ToolLocation {
            path: "src/lib.rs".into(),
            line: Some(12),
        }],
        input: Some("replace greeting".into()),
        content: vec![ToolContent::Diff {
            path: "src/lib.rs".into(),
            old_text: Some("fn hi() {\n    println!(\"old\");\n}".into()),
            new_text: "fn hi() {\n    println!(\"new\");\n}".into(),
        }],
    };
    agent(&shell, cx, 4, AgentChange::Tool { tool });

    // Verify diff widget was created and populated accurately.
    shell.read_with(cx, |shell, cx| {
        let (diff_view, rows) = shell
            .chat
            .tool_diff_view("tool-1", 0)
            .expect("diff view should be cached for tool");
        assert!(rows >= 4);
        let diff = diff_view.read(cx).diff();
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "src/lib.rs");
        assert_eq!(diff.files[0].status, FileStatus::Modified);
        let lines = &diff.files[0].hunks[0].lines;
        assert!(lines.iter().any(|l| l.kind == LineKind::Removed));
        assert!(lines.iter().any(|l| l.kind == LineKind::Added));
    });

    // Expanding both Thinking and the tool card renders cleanly and remeasures.
    shell.update(cx, |shell, cx| {
        shell.chat.thought_expanded = true;
        shell.chat.toggle_tool("tool-1");
        let live_row = shell.state.messages.len();
        shell.scroller.remeasure_items(live_row..live_row + 1);
        cx.notify();
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.chat.is_tool_expanded("tool-1"));
    });

    // Also verify build_diff for a newly created file (`old_text: None`).
    let (added_diff, _) = build_diff("src/new.rs", None, "pub fn x() {}\n");
    assert_eq!(added_diff.files[0].status, FileStatus::Added);
    assert_eq!(added_diff.files[0].hunks[0].lines[0].kind, LineKind::Added);
}

#[gpui::test]
fn permission_card_buttons_call_answer_with_right_ids_and_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    apply(
        &shell,
        cx,
        ServerEvent::SessionStarted {
            session: claude_session("s", "a"),
        },
    );
    agent(&shell, cx, 1, AgentChange::TurnStarted);

    let request = PermissionRequest {
        id: "req-42".into(),
        title: "Run cargo test".into(),
        detail: "cargo test --workspace".into(),
        choices: vec![
            PermissionChoice {
                id: "allow-once".into(),
                name: "Allow".into(),
                kind: ChoiceKind::AllowOnce,
            },
            PermissionChoice {
                id: "allow-always".into(),
                name: "Allow".into(),
                kind: ChoiceKind::AllowAlways,
            },
            PermissionChoice {
                id: "reject".into(),
                name: "Reject".into(),
                kind: ChoiceKind::RejectOnce,
            },
        ],
    };
    assert_eq!(choice_label(&request.choices[0]), "Allow once");
    assert_eq!(choice_label(&request.choices[1]), "Allow (Always allow)");
    assert_eq!(choice_label(&request.choices[2]), "Reject");

    agent(
        &shell,
        cx,
        2,
        AgentChange::PermissionRequested {
            request: request.clone(),
        },
    );

    // Must never auto-answer on arrival.
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.recorded_calls.is_empty(),
            "approvals must never be auto-answered"
        );
    });

    // Focus the "Allow once" button and press Enter (keyboard accessibility).
    let focus = shell.read_with(cx, |shell, _| {
        shell
            .chat
            .approval_focus("req-42", "allow-once")
            .expect("approval choice should have a focus handle")
    });
    cx.update(|window, cx| focus.focus(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.recorded_calls,
            vec![RecordedCall::AnswerPermission {
                session_id: "s".into(),
                request_id: "req-42".into(),
                choice_id: "allow-once".into(),
            }]
        );
    });
}

#[gpui::test]
fn mode_picker_calls_set_agent_mode_and_plan_toggle_restores_previous(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    apply(
        &shell,
        cx,
        ServerEvent::SessionStarted {
            session: claude_session("s", "a"),
        },
    );
    agent(
        &shell,
        cx,
        1,
        AgentChange::Settings {
            settings: sample_settings("supervised"),
        },
    );

    // Choose Auto-accept edits.
    shell.update_in(cx, |shell, window, cx| {
        shell.choose_permission_mode("auto".into(), window, cx);
    });
    // Simulate daemon confirming the new mode.
    agent(
        &shell,
        cx,
        2,
        AgentChange::Settings {
            settings: sample_settings("auto"),
        },
    );

    // Toggle Plan ON -> should remember "auto" and switch to "plan".
    shell.update_in(cx, |shell, window, cx| {
        shell.toggle_plan_mode(window, cx);
    });
    agent(
        &shell,
        cx,
        3,
        AgentChange::Settings {
            settings: sample_settings("plan"),
        },
    );

    // Toggle Plan OFF -> should restore "auto".
    shell.update_in(cx, |shell, window, cx| {
        shell.toggle_plan_mode(window, cx);
    });
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.recorded_calls,
            vec![
                RecordedCall::SetAgentMode {
                    session_id: "s".into(),
                    mode_id: "auto".into(),
                },
                RecordedCall::SetAgentMode {
                    session_id: "s".into(),
                    mode_id: "plan".into(),
                },
                RecordedCall::SetAgentMode {
                    session_id: "s".into(),
                    mode_id: "auto".into(),
                },
            ]
        );
    });
}

#[gpui::test]
fn model_and_thought_pickers_call_set_agent_option(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    apply(
        &shell,
        cx,
        ServerEvent::SessionStarted {
            session: claude_session("s", "a"),
        },
    );
    agent(
        &shell,
        cx,
        1,
        AgentChange::Settings {
            settings: sample_settings("supervised"),
        },
    );

    // Open the model dropdown to verify it renders cleanly, then choose Opus and High reasoning.
    shell.update(cx, |shell, cx| {
        shell.chat.toggle_picker(OpenPicker::Model);
        cx.notify();
    });
    cx.run_until_parked();

    shell.update_in(cx, |shell, window, cx| {
        shell.set_agent_option("model".into(), "opus".into(), window, cx);
        shell.set_agent_option("thought".into(), "high".into(), window, cx);
    });
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.recorded_calls,
            vec![
                RecordedCall::SetAgentOption {
                    session_id: "s".into(),
                    option_id: "model".into(),
                    value: "opus".into(),
                },
                RecordedCall::SetAgentOption {
                    session_id: "s".into(),
                    option_id: "thought".into(),
                    value: "high".into(),
                },
            ]
        );
    });
}

#[gpui::test]
fn agent_switch_confirms_when_busy_and_switches_directly_when_idle(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    apply(
        &shell,
        cx,
        ServerEvent::SessionStarted {
            session: claude_session("s", "a"),
        },
    );

    // Idle session switches immediately.
    shell.update_in(cx, |shell, window, cx| {
        shell.request_switch_agent(Provider::Codex, window, cx);
    });
    shell.read_with(cx, |shell, _| {
        assert!(shell.chat.pending_switch.is_none());
        assert_eq!(
            shell.recorded_calls,
            vec![RecordedCall::StartSession {
                thread_id: "a".into(),
                agent: AgentKind::Codex,
            }]
        );
    });

    // Now start a busy turn on Claude and request switching to Codex -> asks confirmation.
    shell.update(cx, |shell, _| shell.recorded_calls.clear());
    agent(&shell, cx, 1, AgentChange::TurnStarted);

    shell.update_in(cx, |shell, window, cx| {
        shell.request_switch_agent(Provider::Codex, window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.recorded_calls.is_empty());
        assert_eq!(
            shell.chat.pending_switch,
            Some(PendingSwitch {
                thread_id: "a".into(),
                target: Provider::Codex,
            })
        );
    });

    // Cancelling leaves the session untouched.
    shell.update(cx, |shell, cx| shell.cancel_switch_agent(cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.chat.pending_switch.is_none());
        assert!(shell.recorded_calls.is_empty());
    });

    // Requesting again and confirming starts Codex.
    shell.update_in(cx, |shell, window, cx| {
        shell.request_switch_agent(Provider::Codex, window, cx);
        shell.confirm_switch_agent(window, cx);
    });
    shell.read_with(cx, |shell, _| {
        assert!(shell.chat.pending_switch.is_none());
        assert_eq!(
            shell.recorded_calls,
            vec![RecordedCall::StartSession {
                thread_id: "a".into(),
                agent: AgentKind::Codex,
            }]
        );
    });
}

#[gpui::test]
fn inline_rename_calls_rename_thread_and_updates_on_thread_updated(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);

    shell.update_in(cx, |shell, window, cx| {
        shell.begin_rename(window, cx);
    });
    cx.run_until_parked();

    shell.update_in(cx, |shell, window, cx| {
        let input = shell
            .chat
            .renaming
            .as_ref()
            .expect("rename state active")
            .input
            .clone();
        input.update(cx, |state, cx| {
            state.set_value("New chat title", window, cx);
            assert!(state.focus_handle(cx).is_focused(window));
        });
        shell.commit_rename(window, cx);
    });
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert!(shell.chat.renaming.is_none());
        assert_eq!(
            shell.recorded_calls,
            vec![RecordedCall::RenameThread {
                thread_id: "a".into(),
                title: "New chat title".into(),
            }]
        );
    });

    // Daemon broadcasts ThreadUpdated -> header reflects the new title.
    let mut updated = thread("a");
    updated.title = "New chat title".into();
    apply(&shell, cx, ServerEvent::ThreadUpdated { thread: updated });
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.state.selected_thread().unwrap().title,
            "New chat title"
        );
    });
}
