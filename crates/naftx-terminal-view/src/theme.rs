use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{Color, NamedColor, Rgb},
};

/// Opaque sRGB colors encoded as 0xRRGGBB.
#[derive(Clone, Debug)]
pub struct TerminalTheme {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    /// Normal black through white, followed by their bright counterparts.
    pub ansi: [u32; 16],
}

impl Default for TerminalTheme {
    fn default() -> Self {
        Self {
            background: 0x08080a,
            foreground: 0xe4e4eb,
            cursor: 0xec4899,
            selection: 0xec4899,
            ansi: [
                0x111116, 0xf87171, 0x4ade80, 0xfacc15, 0x60a5fa, 0xec4899, 0x22d3ee, 0xd4d4d8,
                0x71717a, 0xfca5a5, 0x86efac, 0xfde047, 0x93c5fd, 0xf472b6, 0x67e8f9, 0xffffff,
            ],
        }
    }
}

fn packed(Rgb { r, g, b }: Rgb) -> u32 {
    u32::from_be_bytes([0, r, g, b])
}

impl TerminalTheme {
    pub(crate) fn resolve(&self, color: Color, colors: &Colors) -> u32 {
        match color {
            Color::Spec(rgb) => packed(rgb),
            Color::Named(name) => self.indexed(name as usize, colors),
            Color::Indexed(index) => self.indexed(index.into(), colors),
        }
    }

    pub(crate) fn indexed(&self, index: usize, colors: &Colors) -> u32 {
        if let Some(rgb) = colors[index] {
            return packed(rgb);
        }
        match index {
            0..=15 => self.ansi[index],
            16..=231 => {
                let n = index - 16;
                let level = |i: usize| [0, 95, 135, 175, 215, 255][i % 6];
                u32::from_be_bytes([0, level(n / 36), level(n / 6), level(n)])
            }
            232..=255 => (8 + 10 * (index as u32 - 232)) * 0x010101,
            i if i == NamedColor::Background as usize => self.background,
            i if i == NamedColor::Cursor as usize => self.cursor,
            259..=266 => self.ansi[index - 259],
            _ => self.foreground,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn palette() {
        let theme = TerminalTheme::default();
        let colors = Colors::default();
        assert_eq!(theme.indexed(13, &colors), 0xf472b6);
        assert_eq!(theme.indexed(196, &colors), 0xff0000);
        assert_eq!(theme.indexed(255, &colors), 0xeeeeee);
        assert_eq!(
            theme.resolve(Color::Spec(Rgb { r: 1, g: 2, b: 3 }), &colors),
            0x010203
        );
    }
}
