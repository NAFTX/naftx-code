//! Left pane: threads.

use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::app::Shell;
use crate::state::Connection;
use crate::theme;
use crate::ui::button::Button;

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let selected = shell.state.selected.as_deref();
    let rows = shell.state.threads.iter().map(|thread| {
        let active = selected == Some(thread.id.as_str());
        let waiting = shell.state.needs_approval(&thread.id).then(|| {
            super::label("Waiting for your approval").text_color(theme::color(theme::ACCENT_HOVER))
        });
        let id = thread.id.clone();
        div()
            .id(gpui::SharedString::from(thread.id.clone()))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(theme::color(if active {
                theme::ACCENT
            } else {
                theme::PANEL
            }))
            .cursor_pointer()
            .hover(|style| style.bg(theme::color(theme::BORDER)))
            .child(div().text_sm().truncate().child(thread.title.clone()))
            .child(super::label(thread.project_path.clone()).truncate())
            .children(waiting)
            .on_click(cx.listener(move |this, _, window, cx| this.select_thread(&id, window, cx)))
    });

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
            div()
                .text_lg()
                .text_color(theme::color(theme::ACCENT))
                .child("NAFTX Code"),
        )
        .child(
            Button::new("new-thread")
                .label("New thread")
                .primary()
                .disabled(
                    shell.state.connection != Connection::Online
                        || shell.state.needs_privacy_prompt(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.new_thread(window, cx))),
        )
        .child(super::label("Threads"))
        .child(
            div()
                .id("threads")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_1()
                .overflow_y_scroll()
                .children(rows),
        )
}
