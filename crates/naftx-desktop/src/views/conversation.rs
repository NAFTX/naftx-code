//! Center pane: the selected thread's messages and the composer.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement as _, StyleRefinement, Styled as _, div,
};
use naftx_protocol::{Message, Role};

use crate::app::Shell;
use crate::state::Connection;
use crate::theme;

fn bubble(message: &Message) -> impl IntoElement + use<> {
    let (author, outline) = match message.role {
        Role::User => ("You", theme::ACCENT),
        Role::Agent => ("Agent", theme::BORDER),
        Role::System => ("System", theme::BORDER),
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .bg(theme::color(theme::PANEL))
        .border_1()
        .border_color(theme::color(outline))
        .child(super::label(author))
        .child(div().text_sm().child(message.body.clone()))
}

/// The messages, in a virtual list that stays at the newest one.
fn transcript(shell: &Shell, cx: &mut Context<Shell>) -> AnyElement {
    let view = cx.entity();
    MessageScroller::new(
        "messages",
        shell.scroller.clone(),
        move |index, _, cx| match view.read(cx).state.messages.get(index) {
            Some(message) => bubble(message).into_any_element(),
            None => div().into_any_element(),
        },
    )
    .with_list_style(StyleRefinement::default().py_3())
    .with_row_style(StyleRefinement::default().px_4().pb_2())
    .into_any_element()
}

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let thread = shell.state.selected_thread();
    let title = thread.map_or("No thread selected", |thread| thread.title.as_str());
    let ready = thread.is_some()
        && shell.state.connection == Connection::Online
        && !shell.state.needs_privacy_prompt();
    let hint = if thread.is_some() {
        "No messages yet."
    } else {
        "Create a thread, or run `naftx .` inside a project."
    };
    let title = title.to_owned();
    let messages = if shell.state.messages.is_empty() {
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
        .child(
            div()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(theme::color(theme::BORDER))
                .truncate()
                .child(title),
        )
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
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(theme::color(theme::BORDER))
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(shell.draft()).disabled(!ready)),
                )
                .child(
                    Button::new("send")
                        .label("Send")
                        .primary()
                        .disabled(!ready || shell.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.send_message(window, cx))),
                ),
        )
}
