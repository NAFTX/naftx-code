//! First-boot privacy choice. Both answers are given the same visual weight and
//! there is no preselected default, close button or click-away dismissal.

use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div, px,
};

use crate::app::Shell;
use crate::theme;
use crate::ui::button::Button;

/// Must describe exactly what `naftx-core`'s telemetry report contains.
const EXPLANATION: &str = "If you share diagnostics, NAFTX Code may report that it started, \
with its version, your operating system and CPU architecture, and a random identifier that \
changes every day. Never your code, prompts, file paths or credentials.";

/// The one definition of a choice button, so the two cannot drift apart.
fn choice(id: &'static str, text: &'static str, busy: bool) -> Button {
    Button::new(id)
        .label(text)
        .ghost()
        .full_width()
        .disabled(busy)
}

pub fn modal(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let blocked = shell
        .state
        .settings
        .as_ref()
        .is_some_and(|settings| settings.do_not_track);
    let share = choice("share", "Share Anonymous Diagnostics", shell.busy)
        .on_click(cx.listener(|this, _, window, cx| this.choose_diagnostics(true, window, cx)));
    let keep = choice("keep-disabled", "Keep Disabled", shell.busy)
        .on_click(cx.listener(|this, _, window, cx| this.choose_diagnostics(false, window, cx)));

    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::color(theme::BASE).opacity(0.75))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .w(px(520.))
                .p_5()
                .rounded_lg()
                .bg(theme::color(theme::PANEL))
                .border_1()
                .border_color(theme::color(theme::BORDER))
                .child(div().text_lg().child("Your privacy"))
                .child(div().text_sm().child(EXPLANATION))
                .child(super::label(if blocked {
                    "DO_NOT_TRACK is set, so nothing will be sent either way."
                } else {
                    "Diagnostics are off now. You can change this at any time."
                }))
                .children(shell.notice.as_ref().map(|notice| {
                    div()
                        .text_sm()
                        .text_color(theme::color(theme::ACCENT_HOVER))
                        .child(notice.clone())
                }))
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(div().flex_1().child(share))
                        .child(div().flex_1().child(keep)),
                ),
        )
}
