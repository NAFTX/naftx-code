//! Center pane: the selected thread's messages, its agent and the composer.

use gpui::{AnyElement, Context, IntoElement, ParentElement as _, Styled as _, div};

use super::agent;
use super::chat::{composer_bar, header, message};
use crate::app::Shell;
use crate::state::Connection;
use crate::theme;
use crate::ui::button::Button;
use crate::ui::text_input::TextInput;

/// The messages, in a virtual list that stays at the newest one.
fn transcript(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let view = cx.entity();
    shell
        .scroller
        .render(move |index, _, cx| {
            let shell = view.read(cx);
            match shell.state.messages.get(index) {
                Some(msg) => message::row(shell, msg),
                // The row after the messages is the agent's turn in progress.
                None => agent::turn(&view, cx),
            }
        })
        .into_any_element()
}

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let thread = shell.state.selected_thread();
    let ready = thread.is_some()
        && shell.state.connection == Connection::Online
        && !shell.state.needs_privacy_prompt();
    let hint = if thread.is_some() {
        "No messages yet."
    } else {
        "Create a thread, or run `naftx .` inside a project."
    };
    let replying = shell.state.live_turn().is_some_and(|turn| turn.busy);
    let header_bar = header::bar(shell, ready, cx);
    let controls = composer_bar::section(shell, ready, cx);
    let empty = shell.state.messages.is_empty() && shell.state.live_turn().is_none();
    let messages = if empty {
        div().p_4().child(super::label(hint)).into_any_element()
    } else {
        transcript(shell, cx)
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(header_bar)
        .child(div().flex_1().min_h_0().child(messages))
        .children(shell.notice.as_ref().map(|notice| {
            div()
                .px_4()
                .py_2()
                .text_sm()
                .text_color(theme::color(theme::ACCENT_HOVER))
                .child(notice.clone())
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(theme::color(theme::BORDER))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .child(TextInput::new(shell.draft()).disabled(!ready)),
                        )
                        .child(if replying {
                            Button::new("cancel-reply")
                                .label("Stop")
                                .ghost()
                                .disabled(!ready)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.cancel_reply(window, cx)
                                    }),
                                )
                        } else {
                            Button::new("send")
                                .label("Send")
                                .primary()
                                .disabled(!ready || shell.busy || shell.starting.is_some())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.send_message(window, cx)
                                    }),
                                )
                        }),
                )
                .child(controls),
        )
}
