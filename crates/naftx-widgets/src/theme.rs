//! `naftx-night` colours for the widgets.
//!
//! The desktop can pass its own [`Theme`]. [`Theme::default`] is the palette
//! from `AGENTS.md`, plus muted diff colours chosen to stay readable on
//! `#08080a`.

use gpui::{Hsla, Rgba, rgb};

/// Colours a widget paints with. Every field is a solid or translucent RGBA
/// value; gpui converts them when a style wants HSLA.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub background: Rgba,
    pub panel: Rgba,
    pub border: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub code_background: Rgba,
    /// Row wash for added diff lines.
    pub added_background: Rgba,
    /// Row wash for removed diff lines.
    pub removed_background: Rgba,
    pub added_foreground: Rgba,
    pub removed_foreground: Rgba,
    /// Solid wash for a selected diff row or a markdown text selection.
    pub selection: Rgba,
}

impl Theme {
    /// The `naftx-night` palette.
    pub fn naftx_night() -> Self {
        Self {
            background: rgb(0x08080a),
            panel: rgb(0x111116),
            border: rgb(0x1f1f28),
            accent: rgb(0xec4899),
            accent_hover: rgb(0xf472b6),
            text: rgb(0xececf1),
            muted: rgb(0x9a9aa8),
            code_background: rgb(0x16161e),
            // Dark enough that syntax colours and the gutter still read.
            added_background: rgb(0x10241a),
            removed_background: rgb(0x2a1418),
            added_foreground: rgb(0x86efac),
            removed_foreground: rgb(0xfca5a5),
            selection: rgb(0x3a2433),
        }
    }

    pub fn text_hsla(self) -> Hsla {
        self.text.into()
    }

    pub fn muted_hsla(self) -> Hsla {
        self.muted.into()
    }

    pub fn accent_hsla(self) -> Hsla {
        self.accent.into()
    }

    pub fn selection_hsla(self) -> Hsla {
        self.selection.into()
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::naftx_night()
    }
}

/// Accent colour as HSLA for text runs and underlines.
pub fn accent_color(theme: &Theme) -> Hsla {
    theme.accent.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_matches_naftx_night() {
        let theme = Theme::default();
        assert_eq!(theme.background, rgb(0x08080a));
        assert_eq!(theme.panel, rgb(0x111116));
        assert_eq!(theme.border, rgb(0x1f1f28));
        assert_eq!(theme.accent, rgb(0xec4899));
        assert_eq!(theme.accent_hover, rgb(0xf472b6));
        assert_ne!(theme.added_background, theme.removed_background);
        assert!(theme.added_foreground.g > theme.added_foreground.r);
        assert!(theme.removed_foreground.r > theme.removed_foreground.g);
    }
}
