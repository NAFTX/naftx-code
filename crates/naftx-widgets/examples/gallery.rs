//! Markdown (with a streaming append) and a sample diff.
//!
//! ```text
//! cargo run -p naftx-widgets --example gallery
//! ```

use gpui::{
    App, Bounds, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use gpui_platform::application;
use naftx_widgets::{
    CommentOnLines, DiffView, MarkdownView, OpenUrl, Theme, ToolCallCard, ToolKind, ToolStatus,
    sample_diff,
};

const INITIAL: &str = "\
# Chat markdown

Paragraph with **bold**, *italic*, `inline code`, and [a link](https://example.test/docs).

- item
  - nested
- [x] done
- [ ] not yet

> A quoted note

| col | val |
| --- | ---: |
| a | 1 |

---

```rust
fn cached() {}
```

## Live

Tokens arrive";

const CHUNKS: &[&str] = &[
    " one token at a time",
    ", including `code`",
    ".\n\n```rust\nfn stream() {\n",
    "    let x = 1;\n",
    "}\n```\n\n- [ ] still streaming\n- [x] the prefix stayed cached\n",
];

struct Gallery {
    markdown: Entity<MarkdownView>,
    tool_markdown: Entity<MarkdownView>,
    diff: Entity<DiffView>,
    tool_open: bool,
    note: SharedString,
    next_chunk: usize,
    _subscriptions: Vec<Subscription>,
}

impl Gallery {
    fn new(cx: &mut Context<Self>) -> Self {
        let theme = Theme::default();
        let markdown = cx.new(|cx| MarkdownView::new(INITIAL, theme, cx));
        let tool_markdown =
            cx.new(|cx| MarkdownView::new("Replaced the accent with `#ec4899`.", theme, cx));
        let diff = cx.new(|cx| DiffView::new(sample_diff(), theme, cx));
        let markdown_sub = cx.subscribe(&markdown, |this, _, event: &OpenUrl, cx| {
            this.note = format!("Open URL (not opened here): {}", event.url).into();
            cx.notify();
        });
        let diff_sub = cx.subscribe(&diff, |this, _, event: &CommentOnLines, cx| {
            this.note = format!(
                "Comment {}:{}-{} ({})",
                event.path,
                event.start,
                event.end,
                event.text.lines().next().unwrap_or("")
            )
            .into();
            cx.notify();
        });
        Self {
            markdown,
            tool_markdown,
            diff,
            tool_open: true,
            note: "Click a link or a diff line. URLs stay in this bar.".into(),
            next_chunk: 0,
            _subscriptions: vec![markdown_sub, diff_sub],
        }
    }

    fn stream(&mut self, cx: &mut Context<Self>) {
        let Some(chunk) = CHUNKS.get(self.next_chunk) else {
            return;
        };
        self.next_chunk += 1;
        self.markdown
            .update(cx, |markdown, cx| markdown.append(chunk, cx));
        let cached = self.markdown.read(cx).document().cached_block_count();
        self.note = format!(
            "Appended chunk {} of {}. Cached blocks: {cached}.",
            self.next_chunk,
            CHUNKS.len()
        )
        .into();
    }
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::default();
        let stream_label: SharedString = if self.next_chunk >= CHUNKS.len() {
            "Streamed".into()
        } else {
            format!("Append token ({}/{})", self.next_chunk + 1, CHUNKS.len()).into()
        };
        let tool_open = self.tool_open;
        let markdown = self.markdown.clone();
        let tool_markdown = self.tool_markdown.clone();
        let diff = self.diff.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.text)
            .font_family(".SystemUIFont")
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.panel)
                    .child(div().text_sm().child(self.note.clone()))
                    .child(
                        div()
                            .id("stream")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(theme.accent)
                            .text_color(theme.background)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.accent_hover))
                            .on_click(cx.listener(|this, _, _, cx| this.stream(cx)))
                            .child(stream_label),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .id("markdown-scroll")
                                    .flex_1()
                                    .min_h(px(0.))
                                    .overflow_y_scroll()
                                    .p_3()
                                    .child(markdown.clone()),
                            )
                            .child(
                                div().px_3().pb_3().child(
                                    ToolCallCard::new(
                                        "tool-edit",
                                        "theme.rs",
                                        ToolKind::Edit,
                                        ToolStatus::Completed,
                                    )
                                    .expanded(tool_open)
                                    .on_toggle(cx.listener(|this, _, _, cx| {
                                        this.tool_open = !this.tool_open;
                                        cx.notify();
                                    }))
                                    .body(tool_markdown),
                                ),
                            ),
                    )
                    .child(div().flex_1().min_w(px(0.)).h_full().child(diff)),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_window, cx| cx.new(Gallery::new),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
