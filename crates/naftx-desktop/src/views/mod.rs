//! The panes (sidebar, conversation, diff, terminal drawer) and modals.

mod agent;
pub mod chat;
pub mod conversation;
pub mod diff;
pub mod privacy;
pub mod sidebar;
pub mod terminal_drawer;
pub mod trust;

use gpui::{Div, ParentElement as _, SharedString, Styled as _, div};

use crate::theme;

/// A small muted section label.
pub fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .text_color(theme::color(theme::MUTED))
        .child(text.into())
}
