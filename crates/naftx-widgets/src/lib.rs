//! Rendering widgets for the NAFTX Code desktop chat and diff panes.
//!
//! This crate is a renderer. It depends on official `gpui` 0.3 and takes plain
//! owned data: a markdown string, a [`Diff`], a tool-call title. It does not
//! open URLs, touch git, read the keychain, or talk to `naftxd`.
//!
//! # What the desktop wires up
//!
//! * Build a [`MarkdownView`] for each assistant message. On each streamed
//!   token call [`MarkdownView::append`]; completed blocks stay cached and only
//!   the tail is reparsed. Subscribe to [`OpenUrl`] and open the URL there —
//!   a click never navigates by itself.
//! * Convert protocol diffs into [`Diff`] (the serde field names are stable)
//!   and put them in a [`DiffView`]. Subscribe to [`CommentOnLines`] to start
//!   an inline review comment. [`DiffView::set_mode`] switches unified and
//!   side-by-side; the view also has its own toggle.
//! * Wrap a tool call in [`ToolCallCard`], passing a [`MarkdownView`] or
//!   [`DiffView`] as the body. The card does not own expand state: keep a
//!   bool and pass it to [`ToolCallCard::expanded`], and flip it from
//!   [`ToolCallCard::on_toggle`].
//!
//! Colours default to `naftx-night` via [`Theme::default`]. Pass the desktop
//! theme through [`MarkdownView::set_theme`] and [`DiffView::set_theme`] when
//! it changes.

mod diff;
mod highlight;
mod markdown;
mod theme;
mod tool;

pub use diff::{
    CommentOnLines, Diff, DiffFile, DiffLine, DiffMode, DiffView, FileStatus, Hunk, LineKind,
    LineSelection, SelectableLine, display_number, line_counts, line_numbers, sample_diff,
};
pub use highlight::{ColorSpan, HighlightedLine, Highlighter, language_from_path};
pub use markdown::{
    Block, ColumnAlign, Inline, ListItem, MarkdownDocument, MarkdownView, OpenUrl, parse_markdown,
};
pub use theme::Theme;
pub use tool::{ToolCallCard, ToolKind, ToolStatus};
