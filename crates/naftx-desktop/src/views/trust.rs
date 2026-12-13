//! Modal dialog shown when starting an agent or terminal in an untrusted project.
//! Lists everything the agent would load from the project and defaults focus to Cancel.

use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use naftx_protocol::{HookEntry, ProjectInspection};

use crate::app::{Shell, TrustPrompt};
use crate::theme;
use crate::ui::button::Button;

fn section(title: &str, items: Vec<AnyElement>) -> Option<Div> {
    if items.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(super::label(title.to_owned()))
            .children(items),
    )
}

fn hook_block(hook: &HookEntry, prominent: bool) -> AnyElement {
    let commands: Vec<AnyElement> = hook
        .commands
        .iter()
        .map(|cmd| {
            div()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(theme::color(theme::PANEL))
                .text_xs()
                .text_color(theme::color(if prominent {
                    theme::ACCENT_HOVER
                } else {
                    theme::TEXT
                }))
                .child(cmd.clone())
                .into_any_element()
        })
        .collect();

    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .children(prominent.then(|| {
            div()
                .px_1()
                .rounded_sm()
                .bg(theme::color(theme::ACCENT))
                .text_xs()
                .text_color(theme::color(theme::BASE))
                .child("RUNS ON START")
        }))
        .child(div().text_sm().child(hook.event.clone()))
        .child(super::label(hook.source_file.clone()));

    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .bg(theme::color(theme::BASE))
        .border_1()
        .border_color(theme::color(if prominent {
            theme::ACCENT
        } else {
            theme::BORDER
        }))
        .child(header)
        .children(commands)
        .into_any_element()
}

fn string_rows(values: &[String]) -> Vec<AnyElement> {
    values
        .iter()
        .map(|v| div().text_xs().child(v.clone()).into_any_element())
        .collect()
}

fn details(inspection: &ProjectInspection) -> Vec<AnyElement> {
    if inspection.is_empty() {
        return vec![
            super::label(
                "No project-local agent configuration files were found in this directory.",
            )
            .into_any_element(),
        ];
    }

    let mut blocks: Vec<AnyElement> = Vec::new();

    // Flag hooks that execute automatically on start prominently at the top.
    let start_hooks: Vec<AnyElement> = inspection
        .hooks
        .iter()
        .filter(|h| h.runs_on_start)
        .map(|h| hook_block(h, true))
        .collect();
    if !start_hooks.is_empty() {
        blocks.push(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    super::label("Hooks that run automatically on start")
                        .text_color(theme::color(theme::ACCENT_HOVER)),
                )
                .children(start_hooks)
                .into_any_element(),
        );
    }

    let other_hooks: Vec<AnyElement> = inspection
        .hooks
        .iter()
        .filter(|h| !h.runs_on_start)
        .map(|h| hook_block(h, false))
        .collect();
    if let Some(sec) = section("Other hooks", other_hooks) {
        blocks.push(sec.into_any_element());
    }

    let allows: Vec<AnyElement> = inspection
        .permission_allows
        .iter()
        .map(|p| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().text_xs().child(p.rule.clone()))
                .child(super::label(p.source_file.clone()))
                .into_any_element()
        })
        .collect();
    if let Some(sec) = section("Permission allows", allows) {
        blocks.push(sec.into_any_element());
    }

    let mcps: Vec<AnyElement> = inspection
        .mcp_servers
        .iter()
        .map(|m| {
            let target = match (&m.command, &m.url) {
                (Some(cmd), _) => {
                    if m.args.is_empty() {
                        cmd.clone()
                    } else {
                        format!("{cmd} {}", m.args.join(" "))
                    }
                }
                (None, Some(url)) => url.clone(),
                (None, None) => "(no command)".to_owned(),
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_xs().child(m.name.clone()))
                        .child(super::label(m.source_file.clone())),
                )
                .child(super::label(target))
                .into_any_element()
        })
        .collect();
    if let Some(sec) = section("MCP servers", mcps) {
        blocks.push(sec.into_any_element());
    }

    if let Some(sec) = section("Settings files", string_rows(&inspection.settings_files)) {
        blocks.push(sec.into_any_element());
    }
    if let Some(sec) = section(
        "Instruction files",
        string_rows(&inspection.instruction_files),
    ) {
        blocks.push(sec.into_any_element());
    }
    if let Some(sec) = section("Claude agents", string_rows(&inspection.claude_agents)) {
        blocks.push(sec.into_any_element());
    }
    if let Some(sec) = section("Claude commands", string_rows(&inspection.claude_commands)) {
        blocks.push(sec.into_any_element());
    }
    if let Some(sec) = section("Claude skills", string_rows(&inspection.claude_skills)) {
        blocks.push(sec.into_any_element());
    }
    if let Some(sec) = section("Codex files", string_rows(&inspection.codex_files)) {
        blocks.push(sec.into_any_element());
    }

    let warnings: Vec<AnyElement> = inspection
        .warnings
        .iter()
        .map(|w| {
            div()
                .text_xs()
                .text_color(theme::color(theme::ACCENT_HOVER))
                .child(w.clone())
                .into_any_element()
        })
        .collect();
    if let Some(sec) = section("Warnings", warnings) {
        blocks.push(sec.into_any_element());
    }

    blocks
}

pub fn modal(prompt: &TrustPrompt, notice: Option<&str>, cx: &mut Context<Shell>) -> AnyElement {
    let cancel = Button::new("trust-cancel")
        .label("Cancel")
        .ghost()
        .focus_handle(prompt.cancel_focus.clone())
        .disabled(prompt.trusting)
        .on_click(cx.listener(|this, _, _, cx| this.dismiss_trust_prompt(cx)));

    let trust = Button::new("trust-confirm")
        .label(if prompt.trusting {
            "Trusting…"
        } else {
            "Trust and start"
        })
        .primary()
        .disabled(prompt.trusting)
        .on_click(cx.listener(|this, _, window, cx| this.confirm_trust_and_start(window, cx)));

    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::color(theme::BASE).opacity(0.8))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .w(px(620.))
                .max_h(px(640.))
                .p_5()
                .rounded_lg()
                .bg(theme::color(theme::PANEL))
                .border_1()
                .border_color(theme::color(theme::BORDER))
                .child(div().text_lg().child("Trust this project?"))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::color(theme::MUTED))
                        .child(prompt.project_path.clone()),
                )
                .child(div().text_sm().child(if prompt.inspection.has_executable_config {
                    "This project defines executable hooks, permissions, or MCP servers that will load when sessions run."
                } else {
                    "Confirm that you trust this project before starting an agent or terminal in it."
                }))
                .child(
                    div()
                        .id("trust-inspection-list")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .gap_2()
                        .overflow_y_scroll()
                        .children(details(&prompt.inspection)),
                )
                .children(notice.map(|msg| {
                    div()
                        .text_sm()
                        .text_color(theme::color(theme::ACCENT_HOVER))
                        .child(msg.to_owned())
                }))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(cancel)
                        .child(trust),
                ),
        )
        .into_any_element()
}
