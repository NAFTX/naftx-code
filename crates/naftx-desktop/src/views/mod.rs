//! The three panes and the privacy modal.

mod agent;
pub mod chat;
pub mod conversation;
pub mod inspector;
pub mod privacy;
pub mod sidebar;

use gpui::{Div, ParentElement as _, SharedString, Styled as _, div};

use crate::theme;

/// A small muted section label.
pub fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .text_color(theme::color(theme::MUTED))
        .child(text.into())
}
