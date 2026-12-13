use crate::{TerminalEvent, TerminalTheme, grid::Grid, keys};
use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Point as CellPoint, Side},
    selection::{Selection, SelectionType},
    term::TermMode,
};
use gpui::{
    App, Bounds, ClipboardItem, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, Window, canvas, div,
    prelude::*, px, rgb,
};

/// One terminal session. Keep the entity alive when hiding its tab.
pub struct TerminalView {
    pub(crate) grid: Grid,
    pub(crate) theme: TerminalTheme,
    focus: FocusHandle,
    origin: Point<Pixels>,
    pub(crate) width: Pixels,
    dragging: bool,
    wheel: f32,
    wake: async_channel::Sender<()>,
}
impl EventEmitter<TerminalEvent> for TerminalView {}
impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(crate) const HEIGHT: Pixels = px(19.);

impl TerminalView {
    /// Start with the naftx-night theme and 10,000 history lines.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_options(TerminalTheme::default(), 10_000, window, cx)
    }

    /// Set the palette and history limit in lines. Zero disables history.
    pub fn with_options(
        theme: TerminalTheme,
        scrollback: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.on_focus(&focus, window, Self::focus_changed).detach();
        cx.on_blur(&focus, window, Self::focus_changed).detach();
        cx.observe_window_activation(window, Self::focus_changed)
            .detach();

        // Coalesce bursts into one invalidation. Even hidden tabs must answer VT queries.
        let (wake, rx) = async_channel::bounded(1);
        cx.spawn(async move |view, cx| {
            while rx.recv().await.is_ok() {
                if view
                    .update(cx, |view, cx| {
                        for event in view.grid.events(
                            &view.theme,
                            f32::from(view.width).round() as u16,
                            f32::from(HEIGHT) as u16,
                        ) {
                            cx.emit(event);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            grid: Grid::new(scrollback),
            focus,
            theme,
            origin: Point::default(),
            width: px(8.),
            dragging: false,
            wheel: 0.,
            wake,
        }
    }

    /// Pass `data.as_bytes()` from the matching `ServerEvent::SessionOutput` in order.
    /// The daemon has already decoded UTF-8. There is no base64 layer. Parsing is
    /// synchronous, while GPUI delivers events and redraws on the foreground executor.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.grid.feed(bytes);
        let _ = self.wake.try_send(());
    }

    fn focus_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        let term = &mut self.grid.term;
        if term.is_focused != focused {
            term.is_focused = focused;
            if term.mode().contains(TermMode::FOCUS_IN_OUT) {
                cx.emit(TerminalEvent::Input(
                    if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec(),
                ));
            }
        }
        if !focused {
            self.dragging = false;
        }
        cx.notify();
    }

    fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.grid.term.selection = None;
        self.grid.term.scroll_display(Scroll::Bottom);
        cx.emit(TerminalEvent::Input(bytes));
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let mods = stroke.modifiers;
        let shortcut = mods.secondary(cx) && !mods.alt;
        if shortcut
            && stroke.key == "c"
            && let Some(text) = self
                .grid
                .term
                .selection_to_string()
                .filter(|s| !s.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        } else if shortcut && stroke.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.input(
                    keys::paste(
                        &text,
                        self.grid.term.mode().contains(TermMode::BRACKETED_PASTE),
                    ),
                    cx,
                );
            }
        } else if let Some(bytes) =
            keys::encode(stroke, self.grid.term.mode().contains(TermMode::APP_CURSOR))
        {
            self.input(bytes, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn hit(&self, pos: Point<Pixels>) -> (CellPoint, Side) {
        let term = &self.grid.term;
        let x = ((pos.x - self.origin.x) / self.width).clamp(0., term.columns() as f32 - 0.01);
        let y = ((pos.y - self.origin.y) / HEIGHT).clamp(0., term.screen_lines() as f32 - 1.);
        let line = y as i32 - term.grid().display_offset() as i32;
        (
            CellPoint::new(line.into(), (x as usize).into()),
            if x.fract() < 0.5 {
                Side::Left
            } else {
                Side::Right
            },
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let (point, side) = self.hit(event.position);
        self.dragging = true;
        self.grid.term.selection = Some(Selection::new(
            match event.click_count {
                2 => SelectionType::Semantic,
                3.. => SelectionType::Lines,
                _ => SelectionType::Simple,
            },
            point,
            side,
        ));
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging && event.pressed_button == Some(MouseButton::Left) {
            let (point, side) = self.hit(event.position);
            if let Some(selection) = &mut self.grid.term.selection {
                selection.update(point, side);
                cx.notify();
            }
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.dragging = false;
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.wheel += event.delta.pixel_delta(HEIGHT).y / HEIGHT;
        let lines = self.wheel.trunc() as i32;
        self.wheel = self.wheel.fract();
        if lines == 0 {
            return;
        }
        let mode = *self.grid.term.mode();
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow = match (mode.contains(TermMode::APP_CURSOR), lines > 0) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1bOB",
                (false, true) => b"\x1b[A",
                (false, false) => b"\x1b[B",
            };
            self.input(arrow.repeat(lines.unsigned_abs().min(100) as usize), cx);
        } else {
            self.grid.term.scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.origin = bounds.origin;
        self.width = Self::cell_width(window);
        let cols = (bounds.size.width / self.width) as u16;
        let rows = (bounds.size.height / HEIGHT) as u16;
        if cols >= 2
            && rows > 0
            && let Some(event) = self.grid.resize(cols, rows)
        {
            cx.emit(event);
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let paint = view.clone();
        div()
            .size_full()
            .overflow_hidden()
            .bg(rgb(self.theme.background))
            .cursor_text()
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::scroll))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        view.update(cx, |view, cx| view.layout(bounds, window, cx))
                    },
                    move |bounds, (), window, cx| {
                        paint.update(cx, |view, cx| view.paint(bounds, window, cx))
                    },
                )
                .size_full(),
            )
    }
}
