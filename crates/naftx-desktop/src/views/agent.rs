//! The agent's controls: starting/stopping it, its live turn (thinking, plan,
//! tool calls, streaming markdown reply, approvals, working timer), and cancel.

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};

use super::chat::{
    approval, composer_bar, format_elapsed, plan, provider_name, provider_to_kind,
    session_provider, tool_card,
};
use crate::app::Shell;
use crate::theme;
use crate::ui::button::Button;

/// The header button that starts or ends the selected thread's agent.
pub fn control(shell: &Shell, ready: bool, cx: &mut Context<Shell>) -> Option<Button> {
    let thread = shell.state.selected.as_ref()?;
    Some(if let Some(session) = shell.state.selected_agent() {
        let provider = session_provider(session);
        let name = provider_name(provider);
        let stopping = shell.stopping.contains(&session.id);
        Button::new("stop-agent")
            .label(if stopping {
                "Stopping…".to_owned()
            } else {
                format!("Stop {name}")
            })
            .ghost()
            .disabled(!ready || stopping)
            .on_click(cx.listener(|this, _, window, cx| this.stop_agent(window, cx)))
    } else {
        let provider = shell.chat.selected_provider(&shell.state);
        let name = provider_name(provider);
        let starting = shell.starting.as_ref() == Some(thread);
        Button::new("start-agent")
            .label(if starting {
                format!("Starting {name}…")
            } else {
                format!("Start {name}")
            })
            .primary()
            .disabled(!ready || shell.starting.is_some())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.start_agent_kind(provider_to_kind(provider), window, cx);
            }))
    })
}

/// The reply being written, reasoning, plan, tool calls, approvals, and working
/// indicator with elapsed time.
pub fn turn(view: &Entity<Shell>, cx: &mut App) -> AnyElement {
    let shell = view.read(cx);
    let Some(state) = shell.state.live_turn() else {
        return div().into_any_element();
    };
    let provider = shell
        .state
        .selected_agent()
        .map(session_provider)
        .unwrap_or_else(|| shell.chat.selected_provider(&shell.state));
    let name = provider_name(provider);
    let current_model = composer_bar::model_option(&state.settings.options).and_then(|opt| {
        opt.values
            .iter()
            .find(|v| v.id == opt.value)
            .map(|v| v.name.clone())
    });

    // Collapsible "Thinking" section.
    let thinking = (!state.thought.is_empty()).then(|| {
        let expanded = shell.chat.thought_expanded;
        let chevron = if expanded { "▾" } else { "▸" };
        let toggle_view = view.clone();
        let mut card = div()
            .flex()
            .flex_col()
            .rounded_md()
            .bg(theme::color(theme::PANEL))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .overflow_hidden()
            .child(
                div()
                    .id("thinking-toggle")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::color(theme::BORDER)))
                    .on_click(move |_, _window, cx| {
                        toggle_view.update(cx, |shell, cx| {
                            shell.chat.thought_expanded = !shell.chat.thought_expanded;
                            let live_row = shell.state.messages.len();
                            if shell.state.live_turn().is_some() {
                                shell.scroller.remeasure_items(live_row..live_row + 1);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::color(theme::MUTED))
                            .child(chevron),
                    )
                    .child(super::label("Thinking")),
            );
        if expanded {
            card = card.child(
                div()
                    .border_t_1()
                    .border_color(theme::color(theme::BORDER))
                    .p_3()
                    .bg(theme::color(theme::BASE))
                    .text_xs()
                    .text_color(theme::color(theme::MUTED))
                    .child(state.thought.clone()),
            );
        }
        card
    });

    // Plan checklist.
    let plan_view = plan::checklist(&state.plan);

    // Tool calls in order.
    let tools: Vec<AnyElement> = state
        .tools
        .iter()
        .map(|tool| tool_card::card(view, tool, cx))
        .collect();

    // Streaming markdown reply.
    let reply = (!state.text.is_empty()).then(|| {
        let body = if let Some(markdown) = shell.chat.live_view() {
            div().child(markdown.clone()).into_any_element()
        } else {
            div().text_sm().child(state.text.clone()).into_any_element()
        };
        let author = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::color(theme::TEXT))
                    .child(name),
            )
            .children(current_model.map(|model| {
                div()
                    .text_xs()
                    .text_color(theme::color(theme::MUTED))
                    .child(model)
            }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .bg(theme::color(theme::PANEL))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(author)
            .child(body)
    });

    // Inline approval cards.
    let approvals: Vec<AnyElement> = state
        .permissions
        .iter()
        .map(|request| {
            approval::card(
                view,
                provider,
                request,
                shell.answering.contains(&request.id),
                cx,
            )
        })
        .collect();

    // Working indicator with elapsed time and Stop button.
    let working = state.busy.then(|| {
        let elapsed = format_elapsed(shell.chat.elapsed_secs(&state.session_id));
        let stop_view = view.clone();
        let status_text = if approvals.is_empty() {
            format!("{name} is working… {elapsed}")
        } else {
            format!("{name} is waiting for approval… {elapsed}")
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .child(super::label(status_text))
            .child(
                Button::new("live-stop-turn")
                    .label("Stop")
                    .ghost()
                    .on_click(move |_, window, cx| {
                        stop_view.update(cx, |shell, cx| shell.cancel_reply(window, cx));
                    }),
            )
    });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(thinking)
        .children(plan_view)
        .children(tools)
        .children(reply)
        .children(approvals)
        .children(working)
        .into_any_element()
}
