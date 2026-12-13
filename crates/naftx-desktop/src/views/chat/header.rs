//! Chat header: thread title with inline rename, jump-to-latest, and agent
//! start/stop controls.

use gpui::{
    Context, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};

use crate::app::Shell;
use crate::theme;
use crate::ui::button::Button;
use crate::ui::text_input::TextInput;
use crate::views::agent;

pub fn bar(shell: &Shell, ready: bool, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let thread = shell.state.selected_thread();
    let title = thread
        .map(|t| t.title.clone())
        .unwrap_or_else(|| "No thread selected".to_owned());
    let has_rows = !shell.state.messages.is_empty() || shell.state.live_turn().is_some();
    let control = agent::control(shell, ready, cx);

    let is_renaming = thread.is_some_and(|t| {
        shell
            .chat
            .renaming
            .as_ref()
            .is_some_and(|r| r.thread_id == t.id)
    });

    let title_area = if is_renaming {
        let input = shell.chat.renaming.as_ref().unwrap().input.clone();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancel_rename(cx);
                }
            }))
            .child(div().flex_1().min_w_0().child(TextInput::new(&input)))
            .child(
                Button::new("rename-save")
                    .label("Save")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.commit_rename(window, cx))),
            )
            .child(
                Button::new("rename-cancel")
                    .label("Cancel")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_rename(cx))),
            )
            .into_any_element()
    } else {
        let title_el = div()
            .id("thread-title")
            .flex_1()
            .min_w_0()
            .truncate()
            .cursor_pointer()
            .child(title)
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if ready && event.click_count() >= 2 {
                        this.begin_rename(window, cx);
                    }
                }),
            );

        let rename_btn = ready.then(|| {
            Button::new("rename-thread")
                .label("Rename")
                .ghost()
                .on_click(cx.listener(|this, _, window, cx| this.begin_rename(window, cx)))
        });

        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(title_el)
            .children(rename_btn)
            .into_any_element()
    };

    let jump_btn = has_rows.then(|| {
        Button::new("jump-to-latest")
            .label("Latest ↓")
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.scroller.scroll_to_end();
                cx.notify();
            }))
    });

    div()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme::color(theme::BORDER))
        .child(title_area)
        .children(jump_btn)
        .children(control)
}
