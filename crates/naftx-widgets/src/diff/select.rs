//! Click and shift-click selection of diff lines, and the review event that
//! selection produces. The view paints the result; the rules live here so
//! tests do not need a window.

/// Emitted when a click or shift-click changes the selected line range.
///
/// `start` and `end` are inclusive gutter numbers (new-file numbers, or the
/// old number for a deletion). `text` is the selected lines joined by `\n`.
/// The desktop turns this into an inline review comment; the widget does not
/// submit one itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentOnLines {
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub text: String,
}

/// One line the diff view can include in a review comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectableLine {
    pub path: String,
    /// Gutter number: new-file number, or the old number for a removal.
    pub number: u32,
    pub text: String,
}

/// Anchor and head of a line selection. Indices point into the selectable
/// lines of the current diff, in file order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineSelection {
    pub anchor: usize,
    pub head: usize,
}

/// Applies a click. Shift extends from the anchor when it is in the same
/// file; otherwise the click starts a new selection. Returns the comment
/// event for the resulting range.
pub fn apply_line_click(
    lines: &[SelectableLine],
    selection: &mut Option<LineSelection>,
    index: usize,
    shift: bool,
) -> Option<CommentOnLines> {
    if index >= lines.len() {
        return None;
    }
    let same_file = shift
        && selection.is_some_and(|current| {
            lines.get(current.anchor).map(|line| line.path.as_str())
                == Some(lines[index].path.as_str())
        });
    let anchor = if same_file {
        selection.map(|current| current.anchor).unwrap_or(index)
    } else {
        index
    };
    *selection = Some(LineSelection {
        anchor,
        head: index,
    });
    comment_for_selection(lines, selection.unwrap())
}

/// The inclusive line-number range and the joined line text.
pub fn comment_for_selection(
    lines: &[SelectableLine],
    selection: LineSelection,
) -> Option<CommentOnLines> {
    let anchor = lines.get(selection.anchor)?;
    let head = lines.get(selection.head)?;
    if anchor.path != head.path {
        return Some(single(head));
    }
    let (start_index, end_index) = if selection.anchor <= selection.head {
        (selection.anchor, selection.head)
    } else {
        (selection.head, selection.anchor)
    };
    let slice = &lines[start_index..=end_index];
    let start = slice.iter().map(|line| line.number).min()?;
    let end = slice.iter().map(|line| line.number).max()?;
    let text = slice
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Some(CommentOnLines {
        path: anchor.path.clone(),
        start,
        end,
        text,
    })
}

fn single(line: &SelectableLine) -> CommentOnLines {
    CommentOnLines {
        path: line.path.clone(),
        start: line.number,
        end: line.number,
        text: line.text.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<SelectableLine> {
        vec![
            SelectableLine {
                path: "a.rs".into(),
                number: 10,
                text: "alpha".into(),
            },
            SelectableLine {
                path: "a.rs".into(),
                number: 11,
                text: "beta".into(),
            },
            SelectableLine {
                path: "a.rs".into(),
                number: 14,
                text: "gamma".into(),
            },
            SelectableLine {
                path: "b.rs".into(),
                number: 1,
                text: "other".into(),
            },
        ]
    }

    #[test]
    fn click_selects_one_line_and_emits_it() {
        let mut selection = None;
        let event = apply_line_click(&lines(), &mut selection, 1, false).unwrap();
        assert_eq!(
            event,
            CommentOnLines {
                path: "a.rs".into(),
                start: 11,
                end: 11,
                text: "beta".into(),
            }
        );
    }

    #[test]
    fn shift_click_selects_the_inclusive_range() {
        let mut selection = None;
        apply_line_click(&lines(), &mut selection, 0, false).unwrap();
        let event = apply_line_click(&lines(), &mut selection, 2, true).unwrap();
        assert_eq!(
            event,
            CommentOnLines {
                path: "a.rs".into(),
                start: 10,
                end: 14,
                text: "alpha\nbeta\ngamma".into(),
            }
        );
    }

    #[test]
    fn shift_click_upward_keeps_the_anchor() {
        let mut selection = None;
        apply_line_click(&lines(), &mut selection, 2, false).unwrap();
        let event = apply_line_click(&lines(), &mut selection, 0, true).unwrap();
        assert_eq!(event.start, 10);
        assert_eq!(event.end, 14);
        assert_eq!(event.text, "alpha\nbeta\ngamma");
    }

    #[test]
    fn shift_click_into_another_file_starts_over() {
        let mut selection = None;
        apply_line_click(&lines(), &mut selection, 0, false).unwrap();
        let event = apply_line_click(&lines(), &mut selection, 3, true).unwrap();
        assert_eq!(event.path, "b.rs");
        assert_eq!(event.text, "other");
        assert_eq!(selection, Some(LineSelection { anchor: 3, head: 3 }));
    }
}
