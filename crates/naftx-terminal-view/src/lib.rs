//! GPUI terminal view.

mod grid;
mod keys;
mod theme;

pub use theme::TerminalTheme;

/// Subscribe once per session, before mounting the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// UTF-8 bytes for SessionInput.data, including VT query responses.
    Input(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// None restores the session's default title.
    Title(Option<String>),
    Bell,
}
