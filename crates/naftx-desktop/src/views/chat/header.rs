//! Chat header: thread title with inline rename, jump-to-latest, and agent
//! start/stop controls.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};

use crate::app::Shell;
use crate::theme;
use crate::ui::button::Button;
use crate::ui::text_input::TextInput;
use crate::views::agent;

/// `leading` goes before the title (the sidebar toggle); `trailing` after the
/// agent controls (the panel toggles).
pub fn bar(
    shell: &Shell,
    ready: bool,
    leading: AnyElement,
    trailing: Vec<AnyElement>,
    cx: &mut Context<Shell>,
) -> impl IntoElement + use<> {
    let thread = shell.state.selected_thread();
    let title = thread
        .map(|t| t.title.clone())
        .unwrap_or_else(|| "No thread selected".to_owned());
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

    div()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme::color(theme::BORDER))
        .child(leading)
        .child(title_area)
        .children(control)
        .children(trailing)
}
