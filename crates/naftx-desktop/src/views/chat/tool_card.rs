//! Tool call cards for the live turn: kind, title, status, locations, input,
//! and rich bodies (diffs via `DiffView`, text via `MarkdownView`, terminal as
//! monospace).

use gpui::{
    AnyElement, App, AppContext as _, Entity, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, div, px,
};
use naftx_protocol::{
    ToolActivity, ToolContent, ToolKind as ProtoToolKind, ToolLocation,
    ToolStatus as ProtoToolStatus,
};
use naftx_widgets::{
    Diff, DiffFile, DiffLine, DiffView, FileStatus, Hunk, LineKind, Theme, ToolCallCard,
    ToolKind as WidgetToolKind, ToolStatus as WidgetToolStatus,
};

use crate::app::Shell;
use crate::theme;

const DIFF_ROW_HEIGHT: f32 = 22.0;

pub fn map_kind(kind: ProtoToolKind) -> WidgetToolKind {
    match kind {
        ProtoToolKind::Read => WidgetToolKind::Read,
        ProtoToolKind::Edit | ProtoToolKind::Delete | ProtoToolKind::Move => WidgetToolKind::Edit,
        ProtoToolKind::Search => WidgetToolKind::Search,
        ProtoToolKind::Execute => WidgetToolKind::Shell,
        ProtoToolKind::Think => WidgetToolKind::Other("Think".into()),
        ProtoToolKind::Fetch => WidgetToolKind::Other("Fetch".into()),
        ProtoToolKind::SwitchMode => WidgetToolKind::Other("Mode".into()),
        ProtoToolKind::Other => WidgetToolKind::Other("Tool".into()),
    }
}

pub fn map_status(status: ProtoToolStatus) -> WidgetToolStatus {
    match status {
        ProtoToolStatus::Pending => WidgetToolStatus::Pending,
        ProtoToolStatus::Running => WidgetToolStatus::Running,
        ProtoToolStatus::Completed => WidgetToolStatus::Completed,
        ProtoToolStatus::Failed => WidgetToolStatus::Failed,
    }
}

pub fn format_location(location: &ToolLocation) -> String {
    match location.line {
        Some(line) => format!("{}:{line}", location.path),
        None => location.path.clone(),
    }
}

/// Converts a protocol tool diff (`old_text` -> `new_text`) into a widget
/// [`Diff`] and returns it together with its rendered row count.
pub fn build_diff(path: &str, old_text: Option<&str>, new_text: &str) -> (Diff, usize) {
    let new_lines: Vec<&str> = split_lines(new_text);
    let (status, hunks) = match old_text {
        None => {
            let lines: Vec<DiffLine> = new_lines
                .iter()
                .map(|line| DiffLine {
                    kind: LineKind::Added,
                    old_no: None,
                    new_no: None,
                    text: (*line).to_owned(),
                })
                .collect();
            let hunk = Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: if lines.is_empty() { 0 } else { 1 },
                new_lines: lines.len() as u32,
                lines,
            };
            (FileStatus::Added, vec![hunk])
        }
        Some(old) => {
            let old_lines: Vec<&str> = split_lines(old);
            let lines = diff_lines(&old_lines, &new_lines);
            let hunk = Hunk {
                old_start: if old_lines.is_empty() { 0 } else { 1 },
                old_lines: old_lines.len() as u32,
                new_start: if new_lines.is_empty() { 0 } else { 1 },
                new_lines: new_lines.len() as u32,
                lines,
            };
            (FileStatus::Modified, vec![hunk])
        }
    };

    let line_count: usize = hunks.iter().map(|h| 1 + h.lines.len()).sum();
    let rows = 1 + line_count;
    let diff = Diff {
        files: vec![DiffFile {
            path: path.to_owned(),
            old_path: None,
            status,
            binary: false,
            hunks,
        }],
    };
    (diff, rows)
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.lines().collect()
    }
}

/// Computes a clean line diff using common prefix/suffix trimming plus LCS for
/// medium inputs.
fn diff_lines(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let max_suffix = (old.len() - prefix).min(new.len() - prefix);
    let suffix = (0..max_suffix)
        .take_while(|i| old[old.len() - 1 - i] == new[new.len() - 1 - i])
        .count();

    let mut out = Vec::with_capacity(old.len() + new.len());
    for line in &old[..prefix] {
        out.push(context(line));
    }

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    // Cap the DP table so huge tool diffs stay instant.
    if old_mid.len().saturating_mul(new_mid.len()) <= 40_000 {
        lcs_diff(old_mid, new_mid, &mut out);
    } else {
        for line in old_mid {
            out.push(removed(line));
        }
        for line in new_mid {
            out.push(added(line));
        }
    }

    for line in &old[old.len() - suffix..] {
        out.push(context(line));
    }
    out
}

fn lcs_diff(old: &[&str], new: &[&str], out: &mut Vec<DiffLine>) {
    let m = old.len();
    let n = new.len();
    let mut dp = vec![vec![0u32; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old[i] == new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old[i] == new[j] {
            out.push(context(old[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(removed(old[i]));
            i += 1;
        } else {
            out.push(added(new[j]));
            j += 1;
        }
    }
    while i < m {
        out.push(removed(old[i]));
        i += 1;
    }
    while j < n {
        out.push(added(new[j]));
        j += 1;
    }
}

fn context(text: &str) -> DiffLine {
    DiffLine {
        kind: LineKind::Context,
        old_no: None,
        new_no: None,
        text: text.to_owned(),
    }
}

fn removed(text: &str) -> DiffLine {
    DiffLine {
        kind: LineKind::Removed,
        old_no: None,
        new_no: None,
        text: text.to_owned(),
    }
}

fn added(text: &str) -> DiffLine {
    DiffLine {
        kind: LineKind::Added,
        old_no: None,
        new_no: None,
        text: text.to_owned(),
    }
}

/// Renders one tool call as a collapsible [`ToolCallCard`].
pub fn card(view: &Entity<Shell>, tool: &ToolActivity, cx: &App) -> AnyElement {
    let shell = view.read(cx);
    let expanded = shell.chat.is_tool_expanded(&tool.id);
    let has_body = !tool.locations.is_empty()
        || tool.input.as_deref().is_some_and(|s| !s.trim().is_empty())
        || !tool.content.is_empty();

    let body = has_body.then(|| render_body(shell, tool));

    let toggle_view = view.clone();
    let toggle_id = tool.id.clone();
    let mut widget = ToolCallCard::new(
        SharedString::from(format!("tool-card-{}", tool.id)),
        tool.title.clone(),
        map_kind(tool.kind),
        map_status(tool.status),
    )
    .expanded(expanded)
    .theme(Theme::default())
    .on_toggle(move |_, _window, cx| {
        toggle_view.update(cx, |shell, cx| {
            shell.chat.toggle_tool(&toggle_id);
            let live_row = shell.state.messages.len();
            if shell.state.live_turn().is_some() {
                shell.scroller.remeasure_items(live_row..live_row + 1);
            }
            cx.notify();
        });
    });

    if let Some(body) = body {
        widget = widget.body(body);
    }

    widget.into_any_element()
}

fn render_body(shell: &Shell, tool: &ToolActivity) -> AnyElement {
    let locations = (!tool.locations.is_empty()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(tool.locations.iter().map(|loc| {
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(theme::color(theme::PANEL))
                    .border_1()
                    .border_color(theme::color(theme::BORDER))
                    .text_xs()
                    .text_color(theme::color(theme::MUTED))
                    .child(format_location(loc))
            }))
    });

    let input = tool
        .input
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|summary| {
            div()
                .p_2()
                .rounded_sm()
                .bg(theme::color(theme::PANEL))
                .border_1()
                .border_color(theme::color(theme::BORDER))
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child(summary.to_owned())
        });

    let contents = tool
        .content
        .iter()
        .enumerate()
        .map(|(index, content)| match content {
            ToolContent::Diff { .. } => {
                if let Some((diff_view, rows)) = shell.chat.tool_diff_view(&tool.id, index) {
                    let height = (rows as f32 * DIFF_ROW_HEIGHT + 24.0).clamp(88.0, 320.0);
                    div()
                        .h(px(height))
                        .w_full()
                        .rounded_sm()
                        .overflow_hidden()
                        .border_1()
                        .border_color(theme::color(theme::BORDER))
                        .child(diff_view.clone())
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            ToolContent::Text { text } => {
                if let Some(md_view) = shell.chat.tool_text_view(&tool.id, index) {
                    div().child(md_view.clone()).into_any_element()
                } else {
                    div()
                        .text_xs()
                        .text_color(theme::color(theme::TEXT))
                        .child(text.clone())
                        .into_any_element()
                }
            }
            ToolContent::Terminal { terminal_id } => div()
                .p_2()
                .rounded_sm()
                .bg(theme::color(theme::PANEL))
                .border_1()
                .border_color(theme::color(theme::BORDER))
                .text_xs()
                .font_family("monospace")
                .text_color(theme::color(theme::MUTED))
                .child(format!("terminal: {terminal_id}"))
                .into_any_element(),
        });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(locations)
        .children(input)
        .children(contents)
        .into_any_element()
}

/// Creates a [`DiffView`] entity for a tool diff.
pub fn new_diff_view(
    path: &str,
    old_text: Option<&str>,
    new_text: &str,
    cx: &mut gpui::Context<Shell>,
) -> (Entity<DiffView>, usize) {
    let (diff, rows) = build_diff(path, old_text, new_text);
    let view = cx.new(|cx| DiffView::new(diff, Theme::default(), cx));
    (view, rows)
}
