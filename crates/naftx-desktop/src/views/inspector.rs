//! Right pane: daemon, project and privacy details.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::{Context, Div, IntoElement, ParentElement as _, Styled as _, div, px};

use crate::app::Shell;
use crate::state::Connection;
use crate::theme;

fn section(title: &'static str) -> Div {
    div().flex().flex_col().gap_1().child(super::label(title))
}

pub fn pane(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement + use<> {
    let (status, detail) = match &shell.state.connection {
        Connection::Connecting => ("Connecting…", None),
        Connection::Online => ("Connected", None),
        Connection::Offline(reason) => ("Offline, retrying", Some(reason.clone())),
    };
    let project = shell
        .state
        .selected_thread()
        .map(|thread| thread.project_path.clone());

    // Hidden until the first-boot choice is made, so it cannot preempt the modal.
    let privacy =
        shell
            .state
            .settings
            .as_ref()
            .filter(|settings| settings.privacy_prompt_answered)
            .map(|settings| {
                let enabled = settings.telemetry_enabled;
                let summary = match (enabled, settings.do_not_track) {
                    (true, false) => "Anonymous diagnostics: on",
                    (true, true) => "On, but blocked by DO_NOT_TRACK",
                    (false, _) => "Anonymous diagnostics: off",
                };
                section("Privacy")
                    .child(div().text_sm().child(summary))
                    .child(
                        Button::new("toggle-diagnostics")
                            .label(if enabled { "Turn off" } else { "Turn on" })
                            .outline()
                            .disabled(shell.busy || shell.state.connection != Connection::Online)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose_diagnostics(!enabled, cx)
                            })),
                    )
            });

    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(280.))
        .h_full()
        .gap_4()
        .p_3()
        .bg(theme::color(theme::PANEL))
        .border_l_1()
        .border_color(theme::color(theme::BORDER))
        .child(
            section("Daemon")
                .child(div().text_sm().child(status))
                .children(detail.map(super::label)),
        )
        .child(
            section("Project").child(
                div()
                    .text_sm()
                    .child(project.unwrap_or_else(|| "None".to_owned())),
            ),
        )
        .children(privacy)
}
