//! Bottom terminal drawer: multi-tab terminal sessions per thread.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::app::{Shell, TerminalTab};
use crate::keymap::ToggleTerminalDrawer;
use crate::state::Connection;
use crate::theme;
use crate::ui::button::Button;

pub fn default_shell() -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        ("powershell.exe".to_owned(), vec!["-NoLogo".to_owned()])
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
        (shell, Vec::new())
    }
}

fn tab_chip(tab: &TerminalTab, active: bool, cx: &mut Context<Shell>) -> AnyElement {
    let label = match (&tab.title, tab.exited) {
        (Some(title), true) => format!("{title} (exited)"),
        (Some(title), false) => title.clone(),
        (None, true) => format!("{} (exited)", tab.default_title),
        (None, false) => tab.default_title.clone(),
    };
    let select_id = tab.session_id.clone();
    let close_id = tab.session_id.clone();

    div()
        .id(SharedString::from(format!("term-tab-{}", tab.session_id)))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(theme::color(if active {
            theme::ACCENT
        } else {
            theme::BORDER
        }))
        .bg(theme::color(if active {
            theme::BASE
        } else {
            theme::PANEL
        }))
        .text_xs()
        .cursor_pointer()
        .on_click(
            cx.listener(move |this, _, window, cx| {
                this.select_terminal_tab(&select_id, window, cx)
            }),
        )
        .child(div().max_w(px(160.)).truncate().child(label))
        .child(
            div()
                .id(SharedString::from(format!("term-close-{}", tab.session_id)))
                .px_1()
                .rounded_sm()
                .text_color(theme::color(theme::MUTED))
                .hover(|style| style.text_color(theme::color(theme::ACCENT_HOVER)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_terminal_tab(&close_id, window, cx);
                }))
                .child("×"),
        )
        .into_any_element()
}

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let thread_id = shell.state.selected.as_deref();
    let tabs = shell.thread_terminals(thread_id);
    let active_id = shell.active_terminal_id(thread_id);
    let active_view = active_id.and_then(|id| shell.terminals.get(id).map(|tab| tab.view.clone()));
    let can_open = thread_id.is_some()
        && shell.state.connection == Connection::Online
        && !shell.state.needs_privacy_prompt();

    let tab_chips: Vec<AnyElement> = tabs
        .iter()
        .map(|tab| tab_chip(tab, active_id == Some(tab.session_id.as_str()), cx))
        .collect();

    let body: AnyElement = match active_view {
        Some(view) => div()
            .flex_1()
            .min_h_0()
            .w_full()
            .p_1()
            .bg(theme::color(theme::BASE))
            .child(view)
            .into_any_element(),
        None => div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::color(theme::BASE))
            .child(super::label(if thread_id.is_none() {
                "Select a thread to open a terminal."
            } else if shell.starting_terminal {
                "Starting terminal…"
            } else {
                "No terminal open for this thread. Click + to start one."
            }))
            .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .flex_none()
        .h(px(260.))
        .w_full()
        .bg(theme::color(theme::PANEL))
        .border_t_1()
        .border_color(theme::color(theme::BORDER))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(theme::color(theme::BORDER))
                .child(super::label("Terminal"))
                .child(
                    div()
                        .id("terminal-tabs")
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_1()
                        .overflow_x_scroll()
                        .children(tab_chips),
                )
                .child(
                    Button::new("new-terminal-tab")
                        .label("+")
                        .ghost()
                        .disabled(!can_open || shell.starting_terminal)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_terminal_tab(window, cx)),
                        ),
                )
                .child(
                    Button::new("hide-terminal-drawer")
                        .label("Hide")
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_terminal_drawer(&ToggleTerminalDrawer, window, cx)
                        })),
                ),
        )
        .child(body)
        .into_any_element()
}
