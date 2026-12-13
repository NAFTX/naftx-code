//! The few widgets the app needs, drawn in the `naftx-night` palette.

pub mod button;
pub mod list;
pub mod text_input;

use gpui::App;

/// Call once at startup, before opening a window.
pub fn init(cx: &mut App) {
    crate::keymap::bind_keys(cx);
}
