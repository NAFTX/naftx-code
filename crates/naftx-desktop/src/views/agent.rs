//! The agent's controls: starting it, its turn in progress, and approvals.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use naftx_protocol::{ChoiceKind, PermissionRequest, ToolStatus};

use crate::app::Shell;
use crate::theme;

/// The header button that starts or ends the selected thread's agent.
pub fn control(shell: &Shell, ready: bool, cx: &mut Context<Shell>) -> Option<Button> {
    let thread = shell.state.selected.as_ref()?;
    Some(if let Some(session) = shell.state.selected_agent() {
        let stopping = shell.stopping.contains(&session.id);
        Button::new("stop-agent")
            .label(if stopping {
                "Stopping…"
            } else {
                "Stop Claude"
            })
            .outline()
            .disabled(!ready || stopping)
            .on_click(cx.listener(|this, _, window, cx| this.stop_agent(window, cx)))
    } else {
        let starting = shell.starting.as_ref() == Some(thread);
        Button::new("start-agent")
            .label(if starting {
                "Starting Claude…"
            } else {
                "Start Claude"
            })
            .primary()
            .disabled(!ready || shell.starting.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.start_agent(window, cx)))
    })
}

fn approval(view: &Entity<Shell>, request: &PermissionRequest, answering: bool) -> AnyElement {
    let buttons = request.choices.iter().enumerate().map(|(index, choice)| {
        let view = view.clone();
        let (request_id, choice_id) = (request.id.clone(), choice.id.clone());
        let button = Button::new(SharedString::from(format!("{}-{index}", request.id)))
            .label(choice.name.clone())
            .disabled(answering)
            .on_click(move |_, window, cx| {
                view.update(cx, |shell, cx| {
                    shell.answer_permission(&request_id, &choice_id, window, cx)
                });
            });
        // Only allowing this one action is highlighted, never a lasting grant.
        match choice.kind {
            ChoiceKind::AllowOnce => button.primary(),
            _ => button.outline(),
        }
    });
    let detail = (!request.detail.is_empty()).then(|| {
        div()
            .id(SharedString::from(format!("detail-{}", request.id)))
            .max_h(px(200.))
            .overflow_y_scroll()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .text_xs()
            .child(request.detail.clone())
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .bg(theme::color(theme::PANEL))
        .border_1()
        .border_color(theme::color(theme::ACCENT))
        .child(super::label("Claude wants permission"))
        .child(div().text_sm().child(request.title.clone()))
        .children(detail)
        .child(div().flex().flex_wrap().gap_2().children(buttons))
        .into_any_element()
}

/// The reply being written, the tools in use and anything awaiting approval.
pub fn turn(view: &Entity<Shell>, cx: &mut App) -> AnyElement {
    let shell = view.read(cx);
    let Some(state) = shell.state.live_turn() else {
        return div().into_any_element();
    };
    let reply = (!state.text.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(theme::color(theme::PANEL))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(super::label("Claude"))
            .child(div().text_sm().child(state.text.clone()))
    });
    // Finished calls are already in the transcript.
    let running: Vec<_> = state
        .tools
        .iter()
        .filter(|tool| matches!(tool.status, ToolStatus::Pending | ToolStatus::Running))
        .map(|tool| super::label(format!("… {}", tool.title)))
        .collect();
    let approvals: Vec<_> = state
        .permissions
        .iter()
        .map(|request| approval(view, request, shell.answering.contains(&request.id)))
        .collect();
    let working = (state.busy && approvals.is_empty()).then(|| super::label("Claude is working…"));
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(reply)
        .children(running)
        .children(approvals)
        .children(working)
        .into_any_element()
}
