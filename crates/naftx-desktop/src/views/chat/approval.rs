//! Inline permission approval cards, keyboard accessible and never auto-answered.

use gpui::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use naftx_protocol::{ChoiceKind, PermissionChoice, PermissionRequest, Provider};

use super::provider_name;
use crate::app::Shell;
use crate::theme;

/// Formats a choice label so its [`ChoiceKind`] is always clear.
pub fn choice_label(choice: &PermissionChoice) -> String {
    let trimmed = choice.name.trim();
    let kind_label = match choice.kind {
        ChoiceKind::AllowOnce => "Allow once",
        ChoiceKind::AllowAlways => "Always allow",
        ChoiceKind::RejectOnce => "Reject",
        ChoiceKind::RejectAlways => "Always reject",
    };
    if trimmed.is_empty() {
        return kind_label.to_owned();
    }
    let lower = trimmed.to_lowercase();
    match choice.kind {
        ChoiceKind::AllowOnce => {
            if lower == "allow" || lower == "allow once" {
                "Allow once".to_owned()
            } else {
                format!("{trimmed} (Allow once)")
            }
        }
        ChoiceKind::AllowAlways => {
            if lower.contains("always") {
                trimmed.to_owned()
            } else {
                format!("{trimmed} (Always allow)")
            }
        }
        ChoiceKind::RejectOnce => {
            if lower == "reject" || lower == "deny" {
                "Reject".to_owned()
            } else {
                format!("{trimmed} (Reject)")
            }
        }
        ChoiceKind::RejectAlways => {
            if lower.contains("always") {
                trimmed.to_owned()
            } else {
                format!("{trimmed} (Always reject)")
            }
        }
    }
}

/// Renders one pending [`PermissionRequest`] as an inline card.
pub fn card(
    view: &Entity<Shell>,
    provider: Provider,
    request: &PermissionRequest,
    answering: bool,
    cx: &App,
) -> AnyElement {
    let shell = view.read(cx);
    let buttons = request.choices.iter().enumerate().map(|(index, choice)| {
        let label = choice_label(choice);
        let focus = shell.chat.approval_focus(&request.id, &choice.id);
        let allows = choice.kind.allows();
        let is_once = matches!(choice.kind, ChoiceKind::AllowOnce);

        let (bg, fg, border) = if is_once {
            (theme::ACCENT, theme::BASE, theme::ACCENT)
        } else if allows {
            (theme::PANEL, theme::ACCENT_HOVER, theme::ACCENT)
        } else {
            (theme::PANEL, theme::TEXT, theme::BORDER)
        };

        let mut button = div()
            .id(SharedString::from(format!(
                "approval-{}-{index}",
                request.id
            )))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::color(border))
            .bg(theme::color(bg))
            .text_sm()
            .text_color(theme::color(fg))
            .child(label);

        if let Some(handle) = focus {
            button = button
                .track_focus(&handle)
                .tab_stop(true)
                .focus(|style| style.border_color(theme::color(theme::ACCENT_HOVER)));
        }

        if answering {
            return button.opacity(0.5);
        }

        let click_view = view.clone();
        let click_req = request.id.clone();
        let click_choice = choice.id.clone();

        let key_view = view.clone();
        let key_req = request.id.clone();
        let key_choice = choice.id.clone();

        button
            .cursor_pointer()
            .hover(move |style| {
                if is_once {
                    style
                        .bg(theme::color(theme::ACCENT_HOVER))
                        .border_color(theme::color(theme::ACCENT_HOVER))
                } else {
                    style
                        .border_color(theme::color(theme::ACCENT_HOVER))
                        .text_color(theme::color(theme::ACCENT_HOVER))
                }
            })
            .on_click(move |_, window, cx| {
                click_view.update(cx, |shell, cx| {
                    shell.answer_permission(&click_req, &click_choice, window, cx);
                });
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    key_view.update(cx, |shell, cx| {
                        shell.answer_permission(&key_req, &key_choice, window, cx);
                    });
                }
            })
    });

    let detail = (!request.detail.is_empty()).then(|| {
        div()
            .id(SharedString::from(format!("detail-{}", request.id)))
            .max_h(px(200.))
            .overflow_y_scroll()
            .p_2()
            .rounded_md()
            .bg(theme::color(theme::BASE))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .text_xs()
            .font_family("monospace")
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
        .child(crate::views::label(format!(
            "{} wants permission",
            provider_name(provider)
        )))
        .child(div().text_sm().child(request.title.clone()))
        .children(detail)
        .child(div().flex().flex_wrap().gap_2().children(buttons))
        .into_any_element()
}
