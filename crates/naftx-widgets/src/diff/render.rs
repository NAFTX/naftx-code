//! Virtualised diff. Rows share a fixed height so gpui's list only builds the
//! ones inside the viewport, plus a little overdraw.

use std::collections::VecDeque;

use gpui::{
    AnyElement, ClickEvent, Context, EventEmitter, FocusHandle, HighlightStyle, IntoElement,
    ListAlignment, ListState, ParentElement, Render, Stateful, Styled, StyledText, WeakEntity, div,
    list, prelude::*, px,
};

use super::model::{
    Diff, DiffLine, FileStatus, LineKind, display_number, line_counts, line_numbers,
};
use super::select::{self, CommentOnLines, LineSelection, SelectableLine};
use crate::highlight::{self, ColorSpan, Highlighter};
use crate::theme::Theme;

const ROW_HEIGHT: f32 = 22.0;

/// Unified hunks, or old and new lines in two columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffMode {
    #[default]
    Unified,
    SideBySide,
}

/// A diff pane. Collapse state, display mode, and the line selection live
/// here; the diff itself is plain data the desktop can replace.
pub struct DiffView {
    diff: Diff,
    theme: Theme,
    mode: DiffMode,
    collapsed: Vec<bool>,
    list: ListState,
    rows: Vec<Row>,
    selectable: Vec<SelectableLine>,
    locations: Vec<LineLoc>,
    selection: Option<LineSelection>,
    rendered: Vec<usize>,
    dirty: bool,
    focus: FocusHandle,
}

struct LineLoc {
    file: usize,
    hunk: usize,
    line: usize,
}

enum Row {
    File(usize),
    Hunk {
        file: usize,
        hunk: usize,
    },
    Unified {
        selectable: usize,
    },
    Split {
        left: Option<usize>,
        right: Option<usize>,
    },
}

impl EventEmitter<CommentOnLines> for DiffView {}

impl DiffView {
    pub fn new(diff: Diff, theme: Theme, cx: &mut Context<Self>) -> Self {
        Self {
            diff,
            theme,
            mode: DiffMode::Unified,
            collapsed: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(ROW_HEIGHT * 2.0))
                .with_uniform_item_height(px(ROW_HEIGHT)),
            rows: Vec::new(),
            selectable: Vec::new(),
            locations: Vec::new(),
            selection: None,
            rendered: Vec::new(),
            dirty: true,
            focus: cx.focus_handle(),
        }
    }

    pub fn diff(&self) -> &Diff {
        &self.diff
    }

    pub fn mode(&self) -> DiffMode {
        self.mode
    }

    pub fn set_diff(&mut self, diff: Diff, cx: &mut Context<Self>) {
        self.diff = diff;
        self.collapsed.clear();
        self.selection = None;
        self.dirty = true;
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.selection = None;
        self.dirty = true;
        cx.notify();
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    #[cfg(test)]
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Distinct rows the list materialised on the last frame.
    #[cfg(test)]
    fn rendered_count(&self) -> usize {
        let mut seen = self.rendered.clone();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        self.selectable.clear();
        self.locations.clear();
        self.collapsed.resize(self.diff.files.len(), false);
        for file_index in 0..self.diff.files.len() {
            self.rows.push(Row::File(file_index));
            if self.collapsed[file_index] || self.diff.files[file_index].binary {
                continue;
            }
            let hunks = self.diff.files[file_index].hunks.len();
            for hunk_index in 0..hunks {
                self.rows.push(Row::Hunk {
                    file: file_index,
                    hunk: hunk_index,
                });
                match self.mode {
                    DiffMode::Unified => self.push_unified(file_index, hunk_index),
                    DiffMode::SideBySide => self.push_split(file_index, hunk_index),
                }
            }
        }
        self.list
            .reset_with_uniform_height(self.rows.len(), px(ROW_HEIGHT));
        self.dirty = false;
    }

    fn push_unified(&mut self, file_index: usize, hunk_index: usize) {
        let count = self.diff.files[file_index].hunks[hunk_index].lines.len();
        for line_index in 0..count {
            if let Some(selectable) = self.push_selectable(file_index, hunk_index, line_index) {
                self.rows.push(Row::Unified { selectable });
            }
        }
    }

    fn push_split(&mut self, file_index: usize, hunk_index: usize) {
        let lines = self.diff.files[file_index].hunks[hunk_index].lines.clone();
        for pair in pair_lines(&lines) {
            let left = pair
                .left
                .and_then(|line_index| self.push_selectable(file_index, hunk_index, line_index));
            let right = match pair.right {
                Some(_) if pair.left == pair.right => left,
                Some(line_index) => self.push_selectable(file_index, hunk_index, line_index),
                None => None,
            };
            self.rows.push(Row::Split { left, right });
        }
    }

    fn push_selectable(&mut self, file: usize, hunk: usize, line: usize) -> Option<usize> {
        let file_ref = &self.diff.files[file];
        let hunk_ref = &file_ref.hunks[hunk];
        let numbers = line_numbers(hunk_ref);
        let (old, new) = numbers.get(line).copied().unwrap_or((None, None));
        let number = display_number(old, new)?;
        let text = hunk_ref.lines.get(line)?.text.clone();
        let index = self.selectable.len();
        self.selectable.push(SelectableLine {
            path: file_ref.path.clone(),
            number,
            text,
        });
        self.locations.push(LineLoc { file, hunk, line });
        Some(index)
    }

    fn toggle_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(collapsed) = self.collapsed.get_mut(index) {
            *collapsed = !*collapsed;
        }
        self.selection = None;
        self.dirty = true;
        cx.notify();
    }

    fn select_line(&mut self, index: usize, shift: bool, cx: &mut Context<Self>) {
        if let Some(event) =
            select::apply_line_click(&self.selectable, &mut self.selection, index, shift)
        {
            cx.emit(event);
        }
        cx.notify();
    }

    fn line_selected(&self, index: usize) -> bool {
        let Some(selection) = self.selection else {
            return false;
        };
        let Some(anchor) = self.selectable.get(selection.anchor) else {
            return false;
        };
        let Some(head) = self.selectable.get(selection.head) else {
            return false;
        };
        if anchor.path != head.path {
            return index == selection.head;
        }
        let (start, end) = if selection.anchor <= selection.head {
            (selection.anchor, selection.head)
        } else {
            (selection.head, selection.anchor)
        };
        (start..=end).contains(&index)
    }

    fn render_row(&self, index: usize, view: WeakEntity<Self>) -> AnyElement {
        match self.rows.get(index) {
            Some(Row::File(file)) => self.file_row(*file, view),
            Some(Row::Hunk { file, hunk }) => self.hunk_row(*file, *hunk),
            Some(Row::Unified { selectable }) => self.line_row(*selectable, view),
            Some(Row::Split { left, right }) => self.split_row(*left, *right, view),
            None => div().h(px(ROW_HEIGHT)).into_any_element(),
        }
    }

    fn file_row(&self, index: usize, view: WeakEntity<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(file) = self.diff.files.get(index) else {
            return div().h(px(ROW_HEIGHT)).into_any_element();
        };
        let (added, removed) = line_counts(file);
        let collapsed = self.collapsed.get(index).copied().unwrap_or(false);
        let title = match (&file.status, &file.old_path) {
            (FileStatus::Renamed, Some(old)) => format!("{old} → {}", file.path),
            _ => file.path.clone(),
        };
        let status = status_label(file.status);
        div()
            .id(("diff-file", index))
            .h(px(ROW_HEIGHT))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .bg(theme.panel)
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(move |style| style.bg(theme.border))
            .on_click(move |_, _, cx| {
                view.update(cx, |this, cx| this.toggle_file(index, cx)).ok();
            })
            .child(
                div()
                    .text_color(theme.muted)
                    .child(if collapsed { "▸" } else { "▾" }),
            )
            .child(div().text_xs().text_color(theme.muted).child(status))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_sm()
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .text_color(theme.added_foreground)
                            .child(format!("+{added}")),
                    )
                    .child(
                        div()
                            .text_color(theme.removed_foreground)
                            .child(format!("−{removed}")),
                    ),
            )
            .into_any_element()
    }

    fn hunk_row(&self, file: usize, hunk: usize) -> AnyElement {
        let theme = self.theme;
        let label = self
            .diff
            .files
            .get(file)
            .and_then(|file| file.hunks.get(hunk))
            .map(|hunk| {
                format!(
                    "@@ -{},{} +{},{} @@",
                    hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
                )
            });
        div()
            .h(px(ROW_HEIGHT))
            .px_2()
            .flex()
            .items_center()
            .text_xs()
            .text_color(theme.muted)
            .child(label.unwrap_or_default())
            .into_any_element()
    }

    fn split_row(
        &self,
        left: Option<usize>,
        right: Option<usize>,
        view: WeakEntity<Self>,
    ) -> AnyElement {
        div()
            .h(px(ROW_HEIGHT))
            .flex()
            .child(self.split_cell(left, view.clone()))
            .child(div().w(px(1.)).h(px(ROW_HEIGHT)).bg(self.theme.border))
            .child(self.split_cell(right, view))
            .into_any_element()
    }

    fn split_cell(&self, selectable: Option<usize>, view: WeakEntity<Self>) -> AnyElement {
        match selectable {
            Some(index) => div()
                .flex_1()
                .min_w(px(0.))
                .h(px(ROW_HEIGHT))
                .overflow_hidden()
                .child(self.line_row(index, view))
                .into_any_element(),
            None => div()
                .flex_1()
                .h(px(ROW_HEIGHT))
                .bg(self.theme.background)
                .into_any_element(),
        }
    }

    fn line_row(&self, selectable: usize, view: WeakEntity<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(loc) = self.locations.get(selectable) else {
            return div().h(px(ROW_HEIGHT)).into_any_element();
        };
        let Some(line) = self.diff.files.get(loc.file).and_then(|file| {
            file.hunks
                .get(loc.hunk)
                .and_then(|hunk| hunk.lines.get(loc.line))
        }) else {
            return div().h(px(ROW_HEIGHT)).into_any_element();
        };
        let path = self.diff.files[loc.file].path.as_str();
        let number = self
            .selectable
            .get(selectable)
            .map(|line| line.number)
            .unwrap_or(0);
        let selected = self.line_selected(selectable);
        let (background, foreground, marker) = match line.kind {
            LineKind::Added => (theme.added_background, theme.added_foreground, "+"),
            LineKind::Removed => (theme.removed_background, theme.removed_foreground, "−"),
            LineKind::Context => (theme.background, theme.text, " "),
        };
        let spans =
            Highlighter::shared().highlight_line(highlight::language_from_path(path), &line.text);
        let text = line.text.clone();
        div()
            .id(("diff-line", selectable))
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .bg(if selected {
                theme.selection
            } else {
                background
            })
            .border_l_2()
            .border_color(if selected { theme.accent } else { background })
            .on_click(move |event: &ClickEvent, _, cx| {
                let shift = event.modifiers().shift;
                view.update(cx, |this, cx| this.select_line(selectable, shift, cx))
                    .ok();
            })
            .child(
                div()
                    .w(px(48.))
                    .pr_2()
                    .text_xs()
                    .text_right()
                    .text_color(theme.muted)
                    .child(number.to_string()),
            )
            .child(div().w(px(16.)).text_color(foreground).child(marker))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(foreground)
                    .child(painted_line(&text, &spans)),
            )
            .into_any_element()
    }
}

impl Render for DiffView {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dirty {
            self.rebuild();
        }
        self.rendered.clear();
        let theme = self.theme;
        let mode = self.mode;
        let view = cx.entity().downgrade();
        div()
            .id("diff-view")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.text)
            .font_family(highlight::monospace_family())
            .text_sm()
            .child(toolbar(mode, theme, cx))
            .child(
                div().flex_1().min_h(px(0.)).child(
                    list(
                        self.list.clone(),
                        cx.processor(move |this, index, _, _| {
                            this.rendered.push(index);
                            this.render_row(index, view.clone())
                        }),
                    )
                    .size_full(),
                ),
            )
    }
}

fn toolbar(mode: DiffMode, theme: Theme, cx: &mut Context<DiffView>) -> impl IntoElement {
    div()
        .h(px(ROW_HEIGHT + 6.0))
        .px_2()
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.panel)
        .font_family(".SystemUIFont")
        .child("Diff")
        .child(
            div()
                .flex()
                .gap_1()
                .child(mode_button(
                    "unified",
                    "Unified",
                    mode == DiffMode::Unified,
                    theme,
                    cx.listener(|this, _, _, cx| this.set_mode(DiffMode::Unified, cx)),
                ))
                .child(mode_button(
                    "split",
                    "Side by side",
                    mode == DiffMode::SideBySide,
                    theme,
                    cx.listener(|this, _, _, cx| this.set_mode(DiffMode::SideBySide, cx)),
                )),
        )
}

fn mode_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .bg(if active {
            theme.accent
        } else {
            theme.background
        })
        .text_color(if active { theme.background } else { theme.text })
        .hover(move |style| {
            if active {
                style.bg(theme.accent_hover)
            } else {
                style.bg(theme.border)
            }
        })
        .on_click(on_click)
        .child(label)
}

fn status_label(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "added",
        FileStatus::Modified => "modified",
        FileStatus::Deleted => "deleted",
        FileStatus::Renamed => "renamed",
    }
}

fn painted_line(text: &str, spans: &[ColorSpan]) -> AnyElement {
    if spans.is_empty() {
        return div().child(text.to_string()).into_any_element();
    }
    let highlights = spans.iter().filter_map(|span| {
        if span.range.end > text.len()
            || !text.is_char_boundary(span.range.start)
            || !text.is_char_boundary(span.range.end)
        {
            return None;
        }
        Some((
            span.range.clone(),
            HighlightStyle {
                color: Some(span.color),
                ..Default::default()
            },
        ))
    });
    StyledText::new(text.to_string())
        .with_highlights(highlights)
        .into_any_element()
}

fn pair_lines(lines: &[DiffLine]) -> Vec<Pair> {
    let mut pairs = Vec::new();
    let mut removed = VecDeque::new();
    for (index, line) in lines.iter().enumerate() {
        match line.kind {
            LineKind::Removed => removed.push_back(index),
            LineKind::Added => pairs.push(Pair {
                left: removed.pop_front(),
                right: Some(index),
            }),
            LineKind::Context => {
                while let Some(left) = removed.pop_front() {
                    pairs.push(Pair {
                        left: Some(left),
                        right: None,
                    });
                }
                pairs.push(Pair {
                    left: Some(index),
                    right: Some(index),
                });
            }
        }
    }
    while let Some(left) = removed.pop_front() {
        pairs.push(Pair {
            left: Some(left),
            right: None,
        });
    }
    pairs
}

struct Pair {
    left: Option<usize>,
    right: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::model::{Diff, DiffFile, DiffLine, FileStatus, Hunk, LineKind};
    use crate::theme::Theme;
    use gpui::{TestAppContext, point, px, size};

    fn large_diff(lines: usize) -> Diff {
        let mut body = Vec::with_capacity(lines);
        for index in 0..lines {
            let kind = if index % 11 == 0 {
                LineKind::Added
            } else if index % 13 == 0 {
                LineKind::Removed
            } else {
                LineKind::Context
            };
            body.push(DiffLine {
                kind,
                old_no: None,
                new_no: None,
                text: format!("let value_{index} = {index};"),
            });
        }
        Diff {
            files: vec![DiffFile {
                path: "src/generated.rs".into(),
                old_path: None,
                status: FileStatus::Modified,
                binary: false,
                hunks: vec![Hunk {
                    old_start: 1,
                    old_lines: lines as u32,
                    new_start: 1,
                    new_lines: lines as u32,
                    lines: body,
                }],
            }],
        }
    }

    #[gpui::test]
    fn large_diff_virtualises(cx: &mut TestAppContext) {
        let view = cx.new(|cx| DiffView::new(large_diff(400), Theme::default(), cx));
        let cx = cx.add_empty_window();
        cx.draw(point(px(0.), px(0.)), size(px(640.), px(140.)), |_, _| {
            view.clone().into_any_element()
        });
        let (rendered, rows) =
            view.read_with(cx, |view, _| (view.rendered_count(), view.row_count()));
        assert!(rows > 200, "built {rows} rows");
        assert!(rendered > 0, "the list rendered nothing");
        assert!(
            rendered < 40,
            "rendered {rendered} of {rows}; the list was not virtualised"
        );
    }
}
