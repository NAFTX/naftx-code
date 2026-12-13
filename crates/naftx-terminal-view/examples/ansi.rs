use gpui::{Focusable, WindowOptions, prelude::*};
use naftx_terminal_view::TerminalView;

fn main() {
    gpui_platform::application().run(|cx| {
        cx.open_window(WindowOptions::default(), |window, cx| {
            cx.new(|cx| {
                let mut view = TerminalView::new(window, cx);
                view.feed(b"\x1b[1;95mNAFTX\x1b[0m  /  Terminal preview\r\n\r\n");
                for base in [0, 8] {
                    for index in base..base + 8 {
                        view.feed(format!("\x1b[48;5;{index}m     \x1b[0m ").as_bytes());
                    }
                    view.feed(b"\r\n");
                }
                view.feed(b"\r\n\x1b[1mBold\x1b[0m  \x1b[3mItalic\x1b[0m  ");
                view.feed(b"\x1b[4mUnderline\x1b[0m  \x1b[7mInverse\x1b[0m\r\n");
                view.feed(b"\x1b[38;5;81mIndexed\x1b[0m  ");
                view.feed(b"\x1b[38;2;236;72;153mTrue color\x1b[0m\r\n\r\n$ ");
                view.focus_handle(cx).focus(window, cx);
                view
            })
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
