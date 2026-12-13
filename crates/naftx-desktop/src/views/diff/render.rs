//! Swappable unified diff renderer.
//!
//! Kept behind a small module boundary (`diff_files`) so a richer `naftx-widgets`
//! crate can replace it later without touching the diff panel's state or actions.

use gpui::{AnyElement, IntoElement as _, ParentElement as _, Styled as _, div, px};
use naftx_protocol::{DiffHunk, DiffLine, DiffLineKind, FileDiff};

use crate::theme;

fn line_number(num: Option<u32>) -> String {
    num.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"))
}

fn render_line(line: &DiffLine) -> AnyElement {
    let (prefix, fg, bg) = match line.kind {
        DiffLineKind::Added => (
            "+",
            theme::color(theme::DIFF_ADD),
            Some(theme::color(theme::DIFF_ADD).opacity(0.10)),
        ),
        DiffLineKind::Removed => (
            "-",
            theme::color(theme::DIFF_DEL),
            Some(theme::color(theme::DIFF_DEL).opacity(0.10)),
        ),
        DiffLineKind::Context => (" ", theme::color(theme::TEXT), None),
    };

    let row = div()
        .flex()
        .w_full()
        .gap_2()
        .px_2()
        .text_xs()
        .child(
            div()
                .flex_none()
                .w(px(34.))
                .text_color(theme::color(theme::MUTED))
                .child(line_number(line.old_line)),
        )
        .child(
            div()
                .flex_none()
                .w(px(34.))
                .text_color(theme::color(theme::MUTED))
                .child(line_number(line.new_line)),
        )
        .child(div().flex_none().w(px(10.)).text_color(fg).child(prefix))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(fg)
                .child(line.text.clone()),
        );

    match bg {
        Some(bg) => row.bg(bg).into_any_element(),
        None => row.into_any_element(),
    }
}

fn render_hunk(hunk: &DiffHunk) -> AnyElement {
    let lines: Vec<AnyElement> = hunk.lines.iter().map(render_line).collect();
    div()
        .flex()
        .flex_col()
        .w_full()
        .child(
            div()
                .px_2()
                .py_1()
                .bg(theme::color(theme::PANEL))
                .border_y_1()
                .border_color(theme::color(theme::BORDER))
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child(hunk.header.clone()),
        )
        .children(lines)
        .into_any_element()
}

fn render_file(file: &FileDiff) -> AnyElement {
    let header_path = match &file.old_path {
        Some(old) => format!("{old} -> {}", file.path),
        None => file.path.clone(),
    };
    let body: Vec<AnyElement> = if file.binary {
        vec![
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child("Binary file changed.")
                .into_any_element(),
        ]
    } else if file.hunks.is_empty() {
        vec![
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child(if file.truncated {
                    "Diff hunks omitted to keep response small."
                } else {
                    "No textual changes."
                })
                .into_any_element(),
        ]
    } else {
        file.hunks.iter().map(render_hunk).collect()
    };

    div()
        .flex()
        .flex_col()
        .w_full()
        .rounded_md()
        .border_1()
        .border_color(theme::color(theme::BORDER))
        .bg(theme::color(theme::BASE))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .bg(theme::color(theme::PANEL))
                .border_b_1()
                .border_color(theme::color(theme::BORDER))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .truncate()
                        .child(header_path),
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .text_xs()
                        .child(
                            div()
                                .text_color(theme::color(theme::DIFF_ADD))
                                .child(format!("+{}", file.additions)),
                        )
                        .child(
                            div()
                                .text_color(theme::color(theme::DIFF_DEL))
                                .child(format!("-{}", file.deletions)),
                        ),
                ),
        )
        .children(body)
        .children(file.truncated.then(|| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child("Some hunks or long lines were truncated.")
        }))
        .into_any_element()
}

/// Renders unified diff hunks for `files` (filtered to `selected_file` if set).
pub fn diff_files(files: &[FileDiff], selected_file: Option<&str>) -> AnyElement {
    let shown: Vec<AnyElement> = files
        .iter()
        .filter(|file| selected_file.is_none_or(|path| path == file.path))
        .map(render_file)
        .collect();

    if shown.is_empty() {
        return div()
            .p_3()
            .text_xs()
            .text_color(theme::color(theme::MUTED))
            .child("No changes for this target.")
            .into_any_element();
    }

    div()
        .flex()
        .flex_col()
        .gap_3()
        .w_full()
        .children(shown)
        .into_any_element()
}
