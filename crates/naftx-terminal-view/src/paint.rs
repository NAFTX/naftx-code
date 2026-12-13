use crate::{TerminalView, view::HEIGHT};
use alacritty_terminal::{
    term::cell::Flags,
    vte::ansi::{CursorShape, NamedColor},
};
use gpui::{
    App, BorderStyle, Bounds, FontStyle, FontWeight, Pixels, TextAlign, TextRun, Window, fill,
    font, outline, point, px, rgb, size,
};

const FONT: &str = if cfg!(windows) {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "monospace"
};
const SIZE: Pixels = px(14.);

impl TerminalView {
    pub(crate) fn cell_width(window: &Window) -> Pixels {
        let text = window.text_system();
        text.em_advance(text.resolve_font(&font(FONT)), SIZE)
            .unwrap_or(px(8.))
            .max(px(1.))
    }

    pub(crate) fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let content = self.grid.term.renderable_content();
        let cursor = content.cursor;
        let theme = &self.theme;
        let accent = theme.indexed(NamedColor::Cursor as usize, content.colors);
        let background = theme.indexed(NamedColor::Background as usize, content.colors);
        if background != theme.background {
            window.paint_quad(fill(bounds, rgb(background)));
        }
        for indexed in content.display_iter {
            let cell = indexed.cell;
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let row = indexed.point.line.0 + content.display_offset as i32;
            let origin = bounds.origin
                + point(
                    self.width * indexed.point.column.0 as f32,
                    HEIGHT * row as f32,
                );
            let width = if flags.contains(Flags::WIDE_CHAR) {
                self.width * 2.
            } else {
                self.width
            };
            let rect = Bounds::new(origin, size(width, HEIGHT));
            let (mut fg, mut bg) = (
                theme.resolve(cell.fg, content.colors),
                theme.resolve(cell.bg, content.colors),
            );
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if content
                .selection
                .is_some_and(|s| s.contains_cell(&indexed, cursor.point, cursor.shape))
            {
                fg = theme.background;
                bg = theme.selection;
            }
            let shape = if cursor.point != indexed.point || cursor.shape == CursorShape::Hidden {
                CursorShape::Hidden
            } else if self.grid.term.is_focused {
                cursor.shape
            } else {
                CursorShape::HollowBlock
            };
            if shape == CursorShape::Block {
                fg = theme.background;
                bg = accent;
            }
            if bg != background {
                window.paint_quad(fill(rect, rgb(bg)));
            }
            if !flags.contains(Flags::HIDDEN) {
                if cell.c != ' ' || cell.zerowidth().is_some() {
                    // Position each cluster independently so fallback glyphs cannot shift later columns.
                    let mut text = cell.c.to_string();
                    if let Some(extra) = cell.zerowidth() {
                        text.extend(extra);
                    }
                    let mut face = font(FONT);
                    if flags.contains(Flags::BOLD) {
                        face.weight = FontWeight::BOLD;
                    }
                    if flags.contains(Flags::ITALIC) {
                        face.style = FontStyle::Italic;
                    }
                    let run = TextRun {
                        len: text.len(),
                        font: face,
                        color: rgb(fg).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window
                        .text_system()
                        .shape_line(text.into(), SIZE, &[run], None);
                    let _ = line.paint(origin, HEIGHT, TextAlign::Left, None, window, cx);
                }
                if flags.intersects(Flags::ALL_UNDERLINES) {
                    window.paint_quad(fill(
                        Bounds::new(point(origin.x, rect.bottom() - px(2.)), size(width, px(1.))),
                        rgb(fg),
                    ));
                }
            }
            match shape {
                CursorShape::HollowBlock => {
                    window.paint_quad(outline(rect, rgb(accent), BorderStyle::Solid))
                }
                CursorShape::Beam => {
                    window.paint_quad(fill(Bounds::new(origin, size(px(2.), HEIGHT)), rgb(accent)))
                }
                CursorShape::Underline => window.paint_quad(fill(
                    Bounds::new(point(origin.x, rect.bottom() - px(2.)), size(width, px(2.))),
                    rgb(accent),
                )),
                _ => {}
            }
        }
    }
}
