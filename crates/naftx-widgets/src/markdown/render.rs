//! gpui presentation of a [`MarkdownDocument`](super::MarkdownDocument).
//!
//! Text is selectable with a drag. A click that does not drag, on a link,
//! emits [`OpenUrl`] and does not navigate. Ctrl/Cmd+C copies the selection
//! once the view is focused (a drag focuses it).

use std::ops::Range;

use gpui::{
    AnyElement, ClipboardItem, Context, EventEmitter, FocusHandle, FontWeight, HighlightStyle,
    Hsla, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Render, SharedString, Styled, StyledText, TextLayout, UnderlineStyle, Window,
    div, prelude::*, px,
};

use super::parse::{Block, ColumnAlign, Inline, ListItem};
use crate::highlight::{self, Highlighter};
use crate::theme::{Theme, accent_color};

/// A link the user clicked. The desktop decides whether to open it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenUrl {
    pub url: String,
}

/// Renders [`super::MarkdownDocument`] and emits [`OpenUrl`] for link clicks.
pub struct MarkdownView {
    document: super::MarkdownDocument,
    theme: Theme,
    focus: FocusHandle,
    slots: Vec<TextSlot>,
    selection: Option<TextSelection>,
    dragging: bool,
    copied_block: Option<usize>,
}

struct TextSlot {
    plain: String,
}

struct TextSelection {
    slot: usize,
    anchor: usize,
    head: usize,
}

impl EventEmitter<OpenUrl> for MarkdownView {}

impl MarkdownView {
    pub fn new(markdown: impl Into<String>, theme: Theme, cx: &mut Context<Self>) -> Self {
        Self {
            document: super::MarkdownDocument::from_markdown(markdown),
            theme,
            focus: cx.focus_handle(),
            slots: Vec::new(),
            selection: None,
            dragging: false,
            copied_block: None,
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn document(&self) -> &super::MarkdownDocument {
        &self.document
    }

    /// Appends markdown, keeping the cached stable blocks.
    pub fn append(&mut self, chunk: &str, cx: &mut Context<Self>) {
        self.copied_block = None;
        self.document.append(chunk);
        cx.notify();
    }

    /// Replaces the document. Extending the current source keeps the cache.
    pub fn set_text(&mut self, markdown: impl Into<String>, cx: &mut Context<Self>) {
        self.selection = None;
        self.dragging = false;
        self.copied_block = None;
        self.document.set_text(markdown);
        cx.notify();
    }

    /// The selected characters, if the drag covered more than a caret.
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection.as_ref()?;
        let slot = self.slots.get(selection.slot)?;
        let (start, end) = ordered(selection.anchor, selection.head);
        let start = floor_boundary(&slot.plain, start);
        let end = floor_boundary(&slot.plain, end.min(slot.plain.len()));
        if start >= end {
            return None;
        }
        Some(slot.plain[start..end].to_string())
    }

    fn render_block(
        &mut self,
        block: &Block,
        code_index: &mut usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        match block {
            Block::Heading { level, inlines } => heading(*level)
                .child(self.inline_text(inlines, cx))
                .into_any_element(),
            Block::Paragraph { inlines } => self.inline_text(inlines, cx),
            Block::Quote { blocks } => div()
                .border_l_2()
                .border_color(theme.accent)
                .pl_3()
                .text_color(theme.muted)
                .flex()
                .flex_col()
                .gap_2()
                .children(self.render_children(blocks, code_index, cx))
                .into_any_element(),
            Block::List {
                ordered,
                start,
                items,
            } => self.render_list(*ordered, *start, items, code_index, cx),
            Block::Code { language, text } => {
                self.render_code(*code_index, language.as_deref(), text, cx)
            }
            Block::Table {
                alignments,
                headers,
                rows,
            } => self.render_table(alignments, headers, rows, cx),
            Block::Rule => div().h(px(1.)).w_full().bg(theme.border).into_any_element(),
        }
    }

    fn render_children(
        &mut self,
        blocks: &[Block],
        code_index: &mut usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        blocks
            .iter()
            .map(|block| {
                let element = self.render_block(block, code_index, cx);
                if matches!(block, Block::Code { .. }) {
                    *code_index += 1;
                }
                element
            })
            .collect()
    }

    fn render_list(
        &mut self,
        ordered: bool,
        start: u64,
        items: &[ListItem],
        code_index: &mut usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let marker = match item.checked {
                Some(true) => "☑".to_string(),
                Some(false) => "☐".to_string(),
                None if ordered => format!("{}.", start + index as u64),
                None => "•".to_string(),
            };
            rows.push(
                div()
                    .flex()
                    .gap_2()
                    .items_start()
                    .child(div().w(px(28.)).text_color(self.theme.muted).child(marker))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(self.render_children(&item.blocks, code_index, cx)),
                    )
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pl_2()
            .children(rows)
            .into_any_element()
    }

    fn render_code(
        &mut self,
        index: usize,
        language: Option<&str>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let highlighted = Highlighter::shared().highlight_block(language, text);
        let (plain, spans) = join_highlighted(&highlighted);
        let highlights = spans
            .into_iter()
            .map(|(range, color)| (range, color_style(color)))
            .collect();
        let label = if self.copied_block == Some(index) {
            "Copied"
        } else {
            "Copy"
        };
        let code = text.to_string();
        div()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.code_background)
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted)
                    .child(language.unwrap_or("text").to_string())
                    .child(
                        div()
                            .id(("md-copy", index))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(theme.accent)
                            .hover(move |style| style.text_color(theme.accent_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                                this.copied_block = Some(index);
                                cx.notify();
                            }))
                            .child(label),
                    ),
            )
            .child(
                div()
                    .id(("md-code-scroll", index))
                    .overflow_x_scroll()
                    .px_2()
                    .py_2()
                    .font_family(highlight::monospace_family())
                    .text_sm()
                    .whitespace_nowrap()
                    .child(self.selectable(plain, highlights, Vec::new(), Vec::new(), cx)),
            )
            .into_any_element()
    }

    fn render_table(
        &mut self,
        alignments: &[ColumnAlign],
        headers: &[Vec<Inline>],
        rows: &[Vec<Vec<Inline>>],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let header = self.table_row(headers, alignments, true, cx);
        let body: Vec<_> = rows
            .iter()
            .map(|row| self.table_row(row, alignments, false, cx))
            .collect();
        div()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .children(body)
            .into_any_element()
    }

    fn table_row(
        &mut self,
        cells: &[Vec<Inline>],
        alignments: &[ColumnAlign],
        header: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let rendered = cells
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                let align = alignments.get(index).copied().unwrap_or(ColumnAlign::None);
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .px_2()
                    .py_1()
                    .border_r_1()
                    .border_color(theme.border)
                    .when(header, |cell| {
                        cell.font_weight(FontWeight::BOLD).bg(theme.panel)
                    })
                    .when(align == ColumnAlign::Center, |cell| cell.text_center())
                    .when(align == ColumnAlign::Right, |cell| cell.text_right())
                    .child(self.inline_text(cell, cx))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .border_b_1()
            .border_color(theme.border)
            .children(rendered)
            .into_any_element()
    }

    fn inline_text(&mut self, inlines: &[Inline], cx: &mut Context<Self>) -> AnyElement {
        let flat = flatten(inlines, &self.theme);
        self.selectable(flat.text, flat.highlights, flat.links, flat.code_ranges, cx)
    }

    fn selectable(
        &mut self,
        plain: String,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        links: Vec<(Range<usize>, String)>,
        code_ranges: Vec<Range<usize>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selection = self.selection.as_ref().and_then(|selection| {
            if selection.slot != self.slots.len() {
                return None;
            }
            let (start, end) = ordered(selection.anchor, selection.head);
            let start = floor_boundary(&plain, start.min(plain.len()));
            let end = floor_boundary(&plain, end.min(plain.len()));
            (start < end).then_some(start..end)
        });
        let highlights = with_selection(
            plain.len(),
            highlights,
            selection,
            self.theme.selection_hsla(),
        );
        let mono = SharedString::from(highlight::monospace_family());
        let styled = StyledText::new(plain.clone())
            .with_highlights(highlights)
            .with_font_family_overrides(code_ranges.into_iter().map(|range| (range, mono.clone())));
        let layout = styled.layout().clone();
        let slot = self.slots.len();
        self.slots.push(TextSlot { plain });
        let layout_down = layout.clone();
        let layout_move = layout.clone();
        let links_up = links;
        div()
            .id(("md-text", slot))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    let index = hit_index(&layout_down, event.position);
                    this.dragging = true;
                    this.selection = Some(TextSelection {
                        slot,
                        anchor: index,
                        head: index,
                    });
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if !this.dragging {
                    return;
                }
                let Some(selection) = this.selection.as_mut() else {
                    return;
                };
                if selection.slot != slot {
                    return;
                }
                selection.head = hit_index(&layout_move, event.position);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                    this.finish_drag(slot, hit_index(&layout, event.position), &links_up, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    if this.dragging {
                        this.dragging = false;
                        cx.notify();
                    }
                }),
            )
            .child(styled)
            .into_any_element()
    }

    fn finish_drag(
        &mut self,
        slot: usize,
        index: usize,
        links: &[(Range<usize>, String)],
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.selection.as_mut() else {
            self.dragging = false;
            return;
        };
        if selection.slot == slot {
            selection.head = index;
        }
        let caret = selection.anchor == selection.head;
        let at = selection.head;
        self.dragging = false;
        if caret && let Some((_, url)) = links.iter().find(|(range, _)| range.contains(&at)) {
            cx.emit(OpenUrl { url: url.clone() });
        }
        cx.notify();
    }
}

impl Render for MarkdownView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.slots.clear();
        let theme = self.theme;
        let blocks: Vec<Block> = self.document.blocks().into_iter().cloned().collect();
        let mut code_index = 0;
        let mut children = Vec::new();
        for block in &blocks {
            let is_code = matches!(block, Block::Code { .. });
            children.push(self.render_block(block, &mut code_index, cx));
            if is_code {
                code_index += 1;
            }
        }
        div()
            .id("markdown-body")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .text_color(theme.text)
            .font_family(".SystemUIFont")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let copy = event.keystroke.key.eq_ignore_ascii_case("c")
                    && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform);
                if copy && let Some(text) = this.selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }))
            .children(children)
    }
}

struct Flat {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
    code_ranges: Vec<Range<usize>>,
}

fn flatten(inlines: &[Inline], theme: &Theme) -> Flat {
    let mut flat = Flat {
        text: String::new(),
        highlights: Vec::new(),
        links: Vec::new(),
        code_ranges: Vec::new(),
    };
    flatten_into(inlines, theme, StyleBits::default(), &mut flat);
    flat
}

#[derive(Clone, Copy, Default)]
struct StyleBits {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

fn flatten_into(inlines: &[Inline], theme: &Theme, bits: StyleBits, flat: &mut Flat) {
    for inline in inlines {
        match inline {
            Inline::Text(text) => push_run(flat, text, bits, theme),
            Inline::SoftBreak | Inline::HardBreak => push_run(flat, "\n", bits, theme),
            Inline::Code(text) => {
                let mut bits = bits;
                bits.code = true;
                push_run(flat, text, bits, theme);
            }
            Inline::Emphasis(children) => {
                let mut bits = bits;
                bits.italic = true;
                flatten_into(children, theme, bits, flat);
            }
            Inline::Strong(children) => {
                let mut bits = bits;
                bits.bold = true;
                flatten_into(children, theme, bits, flat);
            }
            Inline::Strike(children) => {
                let mut bits = bits;
                bits.strike = true;
                flatten_into(children, theme, bits, flat);
            }
            Inline::Link {
                destination,
                children,
            } => {
                let start = flat.text.len();
                let mut bits = bits;
                bits.link = true;
                flatten_into(children, theme, bits, flat);
                if flat.text.len() > start {
                    flat.links
                        .push((start..flat.text.len(), destination.clone()));
                }
            }
        }
    }
}

fn push_run(flat: &mut Flat, text: &str, bits: StyleBits, theme: &Theme) {
    if text.is_empty() {
        return;
    }
    let start = flat.text.len();
    flat.text.push_str(text);
    let range = start..flat.text.len();
    if let Some(style) = style_for(bits, theme) {
        flat.highlights.push((range.clone(), style));
    }
    if bits.code {
        flat.code_ranges.push(range);
    }
}

fn style_for(bits: StyleBits, theme: &Theme) -> Option<HighlightStyle> {
    if !bits.bold && !bits.italic && !bits.strike && !bits.code && !bits.link {
        return None;
    }
    Some(HighlightStyle {
        color: bits.link.then(|| accent_color(theme)),
        font_weight: bits.bold.then_some(FontWeight::BOLD),
        font_style: bits.italic.then_some(gpui::FontStyle::Italic),
        background_color: bits.code.then(|| theme.code_background.into()),
        underline: bits.link.then(|| UnderlineStyle {
            thickness: px(1.),
            color: Some(accent_color(theme)),
            wavy: false,
        }),
        strikethrough: bits.strike.then(|| gpui::StrikethroughStyle {
            thickness: px(1.),
            color: Some(theme.muted_hsla()),
        }),
        fade_out: None,
    })
}

fn color_style(color: Hsla) -> HighlightStyle {
    HighlightStyle {
        color: Some(color),
        ..Default::default()
    }
}

fn with_selection(
    len: usize,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    selection: Option<Range<usize>>,
    fill: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(selection) = selection.filter(|range| range.start < range.end) else {
        return highlights;
    };
    let mut output = Vec::new();
    let mut cursor = 0usize;
    for (range, style) in highlights {
        if range.start > cursor {
            push_gap(&mut output, cursor..range.start, &selection, fill);
        }
        push_styled(&mut output, range.clone(), style, &selection, fill);
        cursor = range.end;
    }
    if cursor < len {
        push_gap(&mut output, cursor..len, &selection, fill);
    }
    output
}

fn push_gap(
    output: &mut Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
    selection: &Range<usize>,
    fill: Hsla,
) {
    if let Some(overlap) = intersection(&range, selection) {
        output.push((
            overlap,
            HighlightStyle {
                background_color: Some(fill),
                ..Default::default()
            },
        ));
    }
}

fn push_styled(
    output: &mut Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
    style: HighlightStyle,
    selection: &Range<usize>,
    fill: Hsla,
) {
    let Some(overlap) = intersection(&range, selection) else {
        output.push((range, style));
        return;
    };
    if range.start < overlap.start {
        output.push((range.start..overlap.start, style));
    }
    let mut selected = style;
    selected.background_color = Some(fill);
    output.push((overlap.clone(), selected));
    if overlap.end < range.end {
        output.push((overlap.end..range.end, style));
    }
}

fn intersection(range: &Range<usize>, selection: &Range<usize>) -> Option<Range<usize>> {
    let start = range.start.max(selection.start);
    let end = range.end.min(selection.end);
    (start < end).then_some(start..end)
}

fn join_highlighted(lines: &[highlight::HighlightedLine]) -> (String, Vec<(Range<usize>, Hsla)>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let base = text.len();
        text.push_str(&line.text);
        for span in &line.spans {
            spans.push((base + span.range.start..base + span.range.end, span.color));
        }
    }
    (text, spans)
}

fn hit_index(layout: &TextLayout, position: gpui::Point<gpui::Pixels>) -> usize {
    match layout.index_for_position(position) {
        Ok(index) | Err(index) => index,
    }
}

fn ordered(anchor: usize, head: usize) -> (usize, usize) {
    if anchor <= head {
        (anchor, head)
    } else {
        (head, anchor)
    }
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    if index > text.len() {
        index = text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn heading(level: u8) -> gpui::Div {
    let row = div().font_weight(if level <= 2 {
        FontWeight::BOLD
    } else {
        FontWeight::SEMIBOLD
    });
    match level {
        1 => row.text_xl(),
        2 => row.text_lg(),
        _ => row.text_base(),
    }
}
