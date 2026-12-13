//! Streaming markdown rendered as gpui elements.
//!
//! Links emit [`OpenUrl`]. Nothing in this module opens a URL itself.

mod parse;
mod render;

pub use parse::{Block, ColumnAlign, Inline, ListItem, MarkdownDocument, parse_markdown};
pub use render::{MarkdownView, OpenUrl};
