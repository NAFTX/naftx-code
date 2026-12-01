//! The `naftx-night` theme.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, rgb};

pub const BASE: u32 = 0x08080a;
pub const PANEL: u32 = 0x111116;
pub const BORDER: u32 = 0x1f1f28;
pub const ACCENT: u32 = 0xec4899;
pub const ACCENT_HOVER: u32 = 0xf472b6;
pub const TEXT: u32 = 0xececf1;
pub const MUTED: u32 = 0x9a9aa8;

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Installs the palette into the component library.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.background = color(BASE);
        theme.foreground = color(TEXT);
        theme.border = color(BORDER);
        theme.window_border = color(BORDER);
        theme.input = color(BORDER);
        theme.ring = color(ACCENT);
        theme.caret = color(ACCENT);
        theme.selection = color(ACCENT).opacity(0.35);

        theme.primary = color(ACCENT);
        theme.primary_hover = color(ACCENT_HOVER);
        theme.primary_active = color(ACCENT_HOVER);
        theme.primary_foreground = color(BASE);
        theme.button_primary = color(ACCENT);
        theme.button_primary_hover = color(ACCENT_HOVER);
        theme.button_primary_active = color(ACCENT_HOVER);
        theme.button_primary_foreground = color(BASE);

        theme.button = color(PANEL);
        theme.button_hover = color(BORDER);
        theme.button_active = color(BORDER);
        theme.button_foreground = color(TEXT);

        theme.secondary = color(PANEL);
        theme.secondary_hover = color(BORDER);
        theme.secondary_active = color(BORDER);
        theme.secondary_foreground = color(TEXT);
        theme.accent = color(BORDER);
        theme.accent_foreground = color(TEXT);
        theme.muted = color(PANEL);
        theme.muted_foreground = color(MUTED);
        theme.popover = color(PANEL);
        theme.popover_foreground = color(TEXT);

        theme.sidebar = color(PANEL);
        theme.sidebar_border = color(BORDER);
        theme.sidebar_foreground = color(TEXT);
        theme.title_bar = color(PANEL);
        theme.title_bar_border = color(BORDER);
        theme.link = color(ACCENT);
        theme.link_hover = color(ACCENT_HOVER);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_the_specification() {
        assert_eq!(BASE, 0x08080a);
        assert_eq!(PANEL, 0x111116);
        assert_eq!(BORDER, 0x1f1f28);
        assert_eq!(ACCENT, 0xec4899);
        assert_eq!(ACCENT_HOVER, 0xf472b6);
    }
}
