//! Left pane: projects -> threads, thread lifecycle, project trust menu, and daemon footer.

use std::path::Path;

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use naftx_protocol::Thread;

use crate::app::Shell;
use crate::state::Connection;
use crate::theme;
use crate::ui::button::Button;

fn project_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map_or_else(|| path.to_owned(), str::to_owned)
}

fn thread_row(shell: &Shell, thread: &Thread, cx: &mut Context<Shell>) -> AnyElement {
    let active = shell.state.selected.as_deref() == Some(thread.id.as_str());
    let has_agent = shell.state.agent_session(&thread.id).is_some();
    let is_busy = shell.state.agent_busy(&thread.id);
    let approvals = shell.state.pending_approvals(&thread.id);
    let confirming = shell.confirm_delete_thread.as_deref() == Some(thread.id.as_str());
    let deleting = shell.deleting.contains(&thread.id);
    let disabled =
        shell.state.connection != Connection::Online || shell.state.needs_privacy_prompt();

    let mut badges: Vec<AnyElement> = Vec::new();
    if is_busy {
        badges.push(
            div()
                .px_1()
                .rounded_sm()
                .bg(theme::color(theme::ACCENT).opacity(0.2))
                .text_xs()
                .text_color(theme::color(theme::ACCENT_HOVER))
                .child("Busy")
                .into_any_element(),
        );
    } else if has_agent {
        badges.push(
            div()
                .px_1()
                .rounded_sm()
                .bg(theme::color(theme::BORDER))
                .text_xs()
                .text_color(theme::color(theme::TEXT))
                .child("Live")
                .into_any_element(),
        );
    }
    if approvals > 0 {
        let label = if approvals == 1 {
            "1 approval".to_owned()
        } else {
            format!("{approvals} approvals")
        };
        badges.push(
            div()
                .px_1()
                .rounded_sm()
                .bg(theme::color(theme::ACCENT))
                .text_xs()
                .text_color(theme::color(theme::BASE))
                .child(label)
                .into_any_element(),
        );
    }

    let select_id = thread.id.clone();
    let delete_id = thread.id.clone();
    let row = div()
        .id(SharedString::from(format!("thread-{}", thread.id)))
        .flex()
        .flex_col()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme::color(if active {
            theme::ACCENT
        } else {
            theme::PANEL
        }))
        .bg(theme::color(if active {
            theme::BASE
        } else {
            theme::PANEL
        }))
        .cursor_pointer()
        .hover(|style| style.bg(theme::color(theme::BORDER)))
        .on_click(
            cx.listener(move |this, _, window, cx| this.select_thread(&select_id, window, cx)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .truncate()
                        .child(thread.title.clone()),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("delete-btn-{}", thread.id)))
                        .px_1()
                        .rounded_sm()
                        .text_xs()
                        .text_color(theme::color(theme::MUTED))
                        .hover(|style| {
                            style
                                .text_color(theme::color(theme::ACCENT_HOVER))
                                .bg(theme::color(theme::BASE))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !disabled && !deleting {
                                this.request_delete_thread(&delete_id, cx);
                            }
                        }))
                        .child("×"),
                ),
        )
        .children((!badges.is_empty()).then(|| div().flex().flex_wrap().gap_1().children(badges)));

    if !confirming {
        return row.into_any_element();
    }

    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(row)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .rounded_md()
                .bg(theme::color(theme::BASE))
                .border_1()
                .border_color(theme::color(theme::ACCENT))
                .child(super::label("Delete thread permanently?"))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!("confirm-del-{}", thread.id)))
                                .label(if deleting { "Deleting…" } else { "Delete" })
                                .primary()
                                .disabled(disabled || deleting)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_delete_thread_now(window, cx)
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("cancel-del-{}", thread.id)))
                                .label("Cancel")
                                .ghost()
                                .disabled(deleting)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_delete_thread(cx)),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn project_group(
    shell: &Shell,
    index: usize,
    project_path: &str,
    threads: &[&Thread],
    cx: &mut Context<Shell>,
) -> AnyElement {
    let online =
        shell.state.connection == Connection::Online && !shell.state.needs_privacy_prompt();
    let trusted = shell.state.is_project_trusted(project_path);
    let menu_open = shell.project_menu.as_deref() == Some(project_path);

    let add_path = project_path.to_owned();
    let menu_path_click = project_path.to_owned();
    let menu_path_right = project_path.to_owned();
    let menu_new_path = project_path.to_owned();
    let revoke_path = project_path.to_owned();

    let header = div()
        .id(SharedString::from(format!("project-hdr-{index}")))
        .flex()
        .items_center()
        .gap_1()
        .px_1()
        .py_1()
        .rounded_sm()
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| {
                this.toggle_project_menu(&menu_path_right, cx);
            }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .truncate()
                .child(project_name(project_path)),
        )
        .child(
            div()
                .id(SharedString::from(format!("project-add-{index}")))
                .px_1()
                .rounded_sm()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .cursor_pointer()
                .hover(|style| {
                    style
                        .text_color(theme::color(theme::TEXT))
                        .bg(theme::color(theme::BORDER))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if online {
                        this.new_thread_in(add_path.clone(), window, cx);
                    }
                }))
                .child("+"),
        )
        .child(
            div()
                .id(SharedString::from(format!("project-menu-{index}")))
                .px_1()
                .rounded_sm()
                .text_xs()
                .text_color(theme::color(if menu_open {
                    theme::ACCENT_HOVER
                } else {
                    theme::MUTED
                }))
                .cursor_pointer()
                .hover(|style| {
                    style
                        .text_color(theme::color(theme::TEXT))
                        .bg(theme::color(theme::BORDER))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_project_menu(&menu_path_click, cx);
                }))
                .child("⋯"),
        );

    let menu = menu_open.then(|| {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(super::label(project_path.to_owned()).truncate())
            .child(
                Button::new(SharedString::from(format!("menu-new-{index}")))
                    .label("New thread")
                    .ghost()
                    .full_width()
                    .disabled(!online)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.new_thread_in(menu_new_path.clone(), window, cx);
                    })),
            )
            .child(if trusted {
                Button::new(SharedString::from(format!("menu-revoke-{index}")))
                    .label("Revoke trust")
                    .ghost()
                    .full_width()
                    .disabled(!online)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.revoke_project_trust(revoke_path.clone(), window, cx);
                    }))
                    .into_any_element()
            } else {
                super::label("Project not yet trusted").into_any_element()
            })
    });

    let rows: Vec<AnyElement> = threads
        .iter()
        .map(|thread| thread_row(shell, thread, cx))
        .collect();

    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(header)
        .children(menu)
        .children(rows)
        .into_any_element()
}

fn footer(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let status = match &shell.state.connection {
        Connection::Connecting => "Connecting…",
        Connection::Online => "Daemon connected",
        Connection::Offline(_) => "Offline, retrying…",
    };
    let privacy = shell
        .state
        .settings
        .as_ref()
        .filter(|settings| settings.privacy_prompt_answered)
        .map(|settings| {
            let enabled = settings.telemetry_enabled;
            let label = match (enabled, settings.do_not_track) {
                (true, false) => "Diagnostics: on",
                (true, true) => "Diagnostics: DNT",
                (false, _) => "Diagnostics: off",
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(super::label(label))
                .child(
                    Button::new("toggle-diagnostics")
                        .label(if enabled { "Off" } else { "On" })
                        .ghost()
                        .disabled(shell.busy || shell.state.connection != Connection::Online)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_diagnostics(!enabled, window, cx)
                        })),
                )
        });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .pt_2()
        .border_t_1()
        .border_color(theme::color(theme::BORDER))
        .child(super::label(status))
        .children(privacy)
        .into_any_element()
}

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let groups: Vec<AnyElement> = shell
        .state
        .project_groups()
        .into_iter()
        .enumerate()
        .map(|(index, (path, threads))| project_group(shell, index, path, &threads, cx))
        .collect();

    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(260.))
        .h_full()
        .gap_3()
        .p_3()
        .bg(theme::color(theme::PANEL))
        .border_r_1()
        .border_color(theme::color(theme::BORDER))
        .child(
            div().flex().items_center().justify_between().child(
                div()
                    .text_lg()
                    .text_color(theme::color(theme::ACCENT))
                    .child("NAFTX Code"),
            ),
        )
        .child(
            Button::new("new-thread")
                .label("New thread")
                .primary()
                .full_width()
                .disabled(
                    shell.state.connection != Connection::Online
                        || shell.state.needs_privacy_prompt(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.new_thread(window, cx))),
        )
        .child(
            div()
                .id("threads")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_3()
                .overflow_y_scroll()
                .children(groups),
        )
        .child(footer(shell, cx))
}
