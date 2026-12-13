//! Agent plan checklist for the live turn.

use gpui::{AnyElement, IntoElement as _, ParentElement as _, Styled as _, div, rgb};
use naftx_protocol::{PlanEntry, PlanStatus};

use crate::theme;

const COMPLETED_COLOR: u32 = 0x86efac;

/// Renders the agent's current plan entries as a compact checklist.
pub fn checklist(entries: &[PlanEntry]) -> Option<AnyElement> {
    if entries.is_empty() {
        return None;
    }
    let done = entries
        .iter()
        .filter(|entry| entry.status == PlanStatus::Completed)
        .count();
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child("Plan"),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme::color(theme::MUTED))
                .child(format!("{done}/{}", entries.len())),
        );

    let rows = entries.iter().map(|entry| {
        let (mark, mark_color, text_color) = match entry.status {
            PlanStatus::Pending => ("○", theme::color(theme::MUTED), theme::color(theme::TEXT)),
            PlanStatus::InProgress => ("◉", theme::color(theme::ACCENT), theme::color(theme::TEXT)),
            PlanStatus::Completed => ("✓", rgb(COMPLETED_COLOR).into(), theme::color(theme::MUTED)),
        };
        div()
            .flex()
            .items_start()
            .gap_2()
            .text_xs()
            .child(div().flex_none().text_color(mark_color).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(text_color)
                    .child(entry.content.clone()),
            )
    });

    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(theme::color(theme::PANEL))
            .border_1()
            .border_color(theme::color(theme::BORDER))
            .child(header)
            .children(rows)
            .into_any_element(),
    )
}
