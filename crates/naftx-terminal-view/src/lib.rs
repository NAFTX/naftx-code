//! A GPUI terminal surface for a daemon-owned session.
//!
//! Create one [`TerminalView`] per session, subscribe to [`TerminalEvent`] before
//! mounting it and give it a pane with a definite size. Route output by session ID
//! even when the pane is hidden. Forward input and resize events in order to the
//! session's input and resize endpoints. Bind drawer shortcuts in the host keymap
//! so they take precedence over terminal control characters.

mod grid;
mod keys;
mod paint;
mod theme;
mod view;

pub use theme::TerminalTheme;
pub use view::TerminalView;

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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Focusable, MouseButton, TestAppContext, point, px};

    #[gpui::test]
    fn terminal_window(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(TerminalView::new);
        let mut events = cx.events(&view);
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.focus_handle(cx).focus(window, cx);
                v.feed(b"\x1b[1;4;31mhello\x1b[0m\x1b[?1h\x07");
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("up ctrl-c");
        let width = cx.update(|_, cx| view.read(cx).width);
        let start = point(px(1.), px(5.));
        let end = point(width * 4.9, px(5.));
        cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
        cx.simulate_keystrokes("secondary-c");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("hello")
            );
            view.update(cx, |v, _| v.feed(b"\x1b[?2004h"));
        });
        cx.simulate_keystrokes("secondary-v");
        let mut received = Vec::new();
        while let Ok(event) = events.try_recv() {
            received.push(event);
        }
        assert!(received.contains(&TerminalEvent::Bell));
        assert!(received.contains(&TerminalEvent::Input(b"\x1bOA".to_vec())));
        assert!(received.contains(&TerminalEvent::Input(vec![3])));
        assert!(received.contains(&TerminalEvent::Input(b"\x1b[200~hello\x1b[201~".to_vec())));
    }
}
