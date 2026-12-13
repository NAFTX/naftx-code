//! Lays out, wraps and paints an input's text, selection and cursor.

use std::ops::Range;

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, Font,
    GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, Point, Style, TextAlign, TextRun,
    UnderlineStyle, Window, WrappedLine, fill, point, px, relative, size,
};

use super::TextInputState;
use crate::theme;

/// The input grows with its text up to this many rows, then scrolls.
const MAX_ROWS: usize = 8;

/// The shaped text of one painted frame, kept to map between offsets and
/// positions until the next one.
pub struct Layout {
    lines: Vec<Line>,
    line_height: Pixels,
    /// The element's bounds on screen.
    pub bounds: Bounds<Pixels>,
    /// How far the text is scrolled up inside the bounds.
    pub scroll: Pixels,
    /// Shows the placeholder, so every position maps to offset 0.
    placeholder: bool,
}

/// A line of the text, between newlines, soft-wrapped into rows.
struct Line {
    start: usize,
    top: Pixels,
    wrapped: WrappedLine,
}

impl Layout {
    fn height(&self) -> Pixels {
        self.lines.last().map_or(self.line_height, |line| {
            line.top + line.wrapped.size(self.line_height).height
        })
    }

    /// The top-left of the row holding `offset`, relative to the text's origin.
    pub fn position_for_offset(&self, offset: usize) -> Point<Pixels> {
        if self.placeholder {
            return point(px(0.), px(0.));
        }
        let line = self
            .lines
            .iter()
            .find(|line| offset <= line.start + line.wrapped.len())
            .or(self.lines.last());
        let Some(line) = line else {
            return point(px(0.), px(0.));
        };
        let local = offset.saturating_sub(line.start).min(line.wrapped.len());
        let position = line
            .wrapped
            .position_for_index(local, self.line_height)
            .unwrap_or_default();
        point(position.x, position.y + line.top)
    }

    /// The offset closest to `position`, relative to the text's origin.
    pub fn offset_for_position(&self, position: Point<Pixels>) -> usize {
        if self.placeholder || position.y < px(0.) {
            return 0;
        }
        let height = |line: &Line| line.wrapped.size(self.line_height).height;
        let line = self
            .lines
            .iter()
            .find(|line| position.y < line.top + height(line))
            .or(self.lines.last());
        let Some(line) = line else {
            return 0;
        };
        let y = (position.y - line.top).clamp(px(0.), height(line) - px(1.));
        let local = match line
            .wrapped
            .closest_index_for_position(point(position.x, y), self.line_height)
        {
            Ok(index) | Err(index) => index,
        };
        line.start + local
    }

    /// The offset on the row above (`rows < 0`) or below the one holding
    /// `offset`, nearest the same horizontal position.
    pub fn offset_rows_away(&self, offset: usize, rows: f32) -> Option<usize> {
        let position = self.position_for_offset(offset);
        let y = position.y + self.line_height * (rows + 0.5);
        (y >= px(0.) && y < self.height()).then(|| self.offset_for_position(point(position.x, y)))
    }

    /// The screen bounds of the text in `range`, on the row of its start.
    pub fn bounds_for_range(&self, range: Range<usize>) -> Bounds<Pixels> {
        let start = self.position_for_offset(range.start);
        let end = self.position_for_offset(range.end);
        let end_x = if end.y == start.y { end.x } else { start.x };
        let origin = self.screen(start);
        Bounds::from_corners(
            origin,
            point(origin.x + (end_x - start.x), origin.y + self.line_height),
        )
    }

    /// From a position relative to the text's origin to one on screen.
    fn screen(&self, position: Point<Pixels>) -> Point<Pixels> {
        point(
            self.bounds.left() + position.x,
            self.bounds.top() + position.y - self.scroll,
        )
    }

    /// From a position on screen to one relative to the text's origin.
    pub fn local(&self, position: Point<Pixels>) -> Point<Pixels> {
        point(
            position.x - self.bounds.left(),
            position.y - self.bounds.top() + self.scroll,
        )
    }

    /// Rectangles covering `range`, one per row it spans, on screen.
    fn selection_rects(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        let start = self.position_for_offset(range.start);
        let end = self.position_for_offset(range.end);
        let row = |top: Pixels, left: Pixels, right: Pixels| {
            Bounds::from_corners(
                self.screen(point(left, top)),
                self.screen(point(right, top + self.line_height)),
            )
        };
        if start.y == end.y {
            return vec![row(start.y, start.x, end.x)];
        }
        let width = self.bounds.size.width;
        let mut rects = vec![row(start.y, start.x, width)];
        let mut top = start.y + self.line_height;
        while top < end.y {
            rects.push(row(top, px(0.), width));
            top += self.line_height;
        }
        rects.push(row(end.y, px(0.), end.x));
        rects
    }
}

/// The text style the element was laid out with.
#[derive(Clone)]
pub struct TextParams {
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    color: Hsla,
}

/// Shapes the input's text, or its placeholder, wrapped at `wrap_width`.
fn shape(
    input: &TextInputState,
    params: &TextParams,
    disabled: bool,
    wrap_width: Option<Pixels>,
    window: &Window,
) -> (Vec<Line>, bool) {
    let content = input.buffer.text();
    let placeholder = content.is_empty();
    let (text, color) = if placeholder {
        (input.placeholder.clone(), theme::color(theme::MUTED))
    } else if disabled {
        (content.to_owned().into(), theme::color(theme::MUTED))
    } else {
        (content.to_owned().into(), params.color)
    };
    let run = |len: usize, underline: bool| TextRun {
        len,
        font: params.font.clone(),
        color,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            color: Some(color),
            thickness: px(1.),
            wavy: false,
        }),
        strikethrough: None,
    };
    let runs = match input.buffer.marked().filter(|_| !placeholder) {
        Some(marked) => vec![
            run(marked.start, false),
            run(marked.len(), true),
            run(text.len() - marked.end, false),
        ],
        None => vec![run(text.len(), false)],
    };
    let wrapped = window
        .text_system()
        .shape_text(text, params.font_size, &runs, wrap_width, None)
        .unwrap_or_default();
    let mut lines = Vec::with_capacity(wrapped.len());
    let (mut start, mut top) = (0, px(0.));
    for wrapped in wrapped {
        let height = wrapped.size(params.line_height).height;
        let len = wrapped.len();
        lines.push(Line {
            start,
            top,
            wrapped,
        });
        start += len + 1;
        top += height;
    }
    (lines, placeholder)
}

pub struct TextElement {
    pub input: Entity<TextInputState>,
    pub disabled: bool,
}

pub struct Prepaint {
    layout: Option<Layout>,
    cursor: Option<Bounds<Pixels>>,
    selection: Vec<Bounds<Pixels>>,
}

impl Element for TextElement {
    type RequestLayoutState = TextParams;
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = window.text_style();
        let params = TextParams {
            font: style.font(),
            font_size: style.font_size.to_pixels(window.rem_size()),
            line_height: window.line_height(),
            color: style.color,
        };
        let mut layout_style = Style::default();
        layout_style.size.width = relative(1.).into();
        let (input, disabled, measured) = (self.input.clone(), self.disabled, params.clone());
        let id =
            window.request_measured_layout(layout_style, move |known, available, window, cx| {
                let width = known.width.or(match available.width {
                    gpui::AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let (lines, _) = shape(input.read(cx), &measured, disabled, width, window);
                let rows: usize = lines
                    .iter()
                    .map(|line| line.wrapped.wrap_boundaries().len() + 1)
                    .sum();
                size(
                    width.unwrap_or_default(),
                    measured.line_height * rows.clamp(1, MAX_ROWS) as f32,
                )
            });
        (id, params)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        params: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let (lines, placeholder) = shape(
            input,
            params,
            self.disabled,
            Some(bounds.size.width),
            window,
        );
        let mut layout = Layout {
            lines,
            line_height: params.line_height,
            bounds,
            scroll: input.scroll,
            placeholder,
        };
        // Scrolled just enough to show the cursor.
        let cursor = layout.position_for_offset(input.buffer.cursor());
        let max_scroll = (layout.height() - bounds.size.height).max(px(0.));
        let scroll = layout
            .scroll
            .min(cursor.y)
            .max(cursor.y + layout.line_height - bounds.size.height)
            .clamp(px(0.), max_scroll);
        layout.scroll = scroll;

        let focused = input.focus_handle.is_focused(window) && !self.disabled;
        let selection = input.buffer.selection();
        let (cursor, selection) = if !focused {
            (None, Vec::new())
        } else if selection.is_empty() {
            let origin = layout.screen(cursor);
            let cursor = Bounds::new(origin, size(px(2.), layout.line_height));
            (Some(cursor), Vec::new())
        } else {
            (None, layout.selection_rects(selection))
        };
        Prepaint {
            layout: Some(layout),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        if !self.disabled {
            window.handle_input(
                &focus_handle,
                ElementInputHandler::new(bounds, self.input.clone()),
                cx,
            );
        }
        let Some(layout) = prepaint.layout.take() else {
            return;
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for rect in prepaint.selection.drain(..) {
                window.paint_quad(fill(rect, theme::color(theme::ACCENT).opacity(0.35)));
            }
            for line in &layout.lines {
                let origin = layout.screen(point(px(0.), line.top));
                let _ = line.wrapped.paint(
                    origin,
                    layout.line_height,
                    TextAlign::Left,
                    Some(bounds),
                    window,
                    cx,
                );
            }
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(fill(cursor, theme::color(theme::ACCENT)));
            }
        });

        self.input.update(cx, |input, _| {
            input.scroll = layout.scroll;
            input.layout = Some(layout);
        });
    }
}
