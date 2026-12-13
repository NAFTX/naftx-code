//! The few widgets the app needs, drawn in the `naftx-night` palette.

pub mod button;
pub mod list;
pub mod text_input;

use gpui::{App, KeyBinding, actions};

actions!(ui, [FocusNext, FocusPrev]);

/// Call once at startup, before opening a window.
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, Some("!Terminal")),
        KeyBinding::new("shift-tab", FocusPrev, Some("!Terminal")),
    ]);
}
