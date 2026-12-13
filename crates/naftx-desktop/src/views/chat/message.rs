//! Chat transcript message rows: markdown for agent replies, plain bubbles for
//! user messages, and quiet inline notes for system events.

use gpui::{AnyElement, IntoElement as _, ParentElement as _, Styled as _, div};
use naftx_protocol::{Message, Provider, Role};

use super::provider_name;
use crate::app::Shell;
use crate::theme;

/// Renders a single persisted [`Message`] in the conversation list.
pub fn row(shell: &Shell, message: &Message) -> AnyElement {
    match message.role {
        Role::System => div()
            .px_2()
            .py_1()
            .text_xs()
            .text_color(theme::color(theme::MUTED))
            .child(message.body.clone())
            .into_any_element(),
        Role::User => div()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(theme::color(theme::PANEL))
            .border_1()
            .border_color(theme::color(theme::ACCENT))
            .child(crate::views::label("You"))
            .child(div().text_sm().child(message.body.clone()))
            .into_any_element(),
        Role::Agent => {
            let provider = message.provider.unwrap_or(Provider::Claude);
            let author_row = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::color(theme::TEXT))
                        .child(provider_name(provider)),
                )
                .children(
                    message
                        .model
                        .as_deref()
                        .filter(|m| !m.is_empty())
                        .map(|model| {
                            div()
                                .text_xs()
                                .text_color(theme::color(theme::MUTED))
                                .child(model.to_owned())
                        }),
                );

            let body = if let Some(markdown) = shell.chat.message_view(&message.id) {
                div().child(markdown.clone()).into_any_element()
            } else {
                div()
                    .text_sm()
                    .child(message.body.clone())
                    .into_any_element()
            };

            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_md()
                .bg(theme::color(theme::PANEL))
                .border_1()
                .border_color(theme::color(theme::BORDER))
                .child(author_row)
                .child(body)
                .into_any_element()
        }
    }
}
