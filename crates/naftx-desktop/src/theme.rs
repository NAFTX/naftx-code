//! The `naftx-night` palette.

use gpui::{Hsla, rgb};

pub const BASE: u32 = 0x08080a;
pub const PANEL: u32 = 0x111116;
pub const BORDER: u32 = 0x1f1f28;
pub const ACCENT: u32 = 0xec4899;
pub const ACCENT_HOVER: u32 = 0xf472b6;
pub const TEXT: u32 = 0xececf1;
pub const MUTED: u32 = 0x9a9aa8;
pub const DIFF_ADD: u32 = 0x4ade80;
pub const DIFF_DEL: u32 = 0xf87171;

pub fn color(hex: u32) -> Hsla {
    rgb(hex).into()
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
