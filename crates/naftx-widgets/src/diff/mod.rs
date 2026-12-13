//! Unified and side-by-side diff rendering.
//!
//! Line clicks emit [`CommentOnLines`]. The widget does not file the comment.

mod model;
mod render;
mod select;

pub use model::{
    Diff, DiffFile, DiffLine, FileStatus, Hunk, LineKind, display_number, line_counts,
    line_numbers, sample_diff,
};
pub use render::{DiffMode, DiffView};
pub use select::{CommentOnLines, LineSelection, SelectableLine};
