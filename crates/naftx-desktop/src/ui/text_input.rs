//! A text box: wrapping, multi-line, with the cursor, selection, input
//! methods, the clipboard and undo. Enter submits; Shift+Enter starts a new
//! line. Based on GPUI's `examples/input.rs`.

mod buffer;
mod element;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Action, App, Bounds, ClipboardItem, Context, CursorStyle, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyBinding,
    KeyBindingContextPredicate, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    OperatingSystem, ParentElement as _, Pixels, Point, RenderOnce, SharedString, Styled as _,
    UTF16Selection, Window, actions, div, px,
};

use self::buffer::Buffer;
use self::element::{Layout, TextElement};
use crate::theme;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        Undo,
        Redo,
        Submit,
        Newline,
        ShowCharacterPalette,
    ]
);

const CONTEXT: &str = "TextInput";

/// Installs the keyboard shortcuts. Call once at startup.
pub fn bind_keys(cx: &mut App) {
    let mut bindings = vec![
        binding("backspace", Backspace, cx),
        binding("delete", Delete, cx),
        binding("left", Left, cx),
        binding("right", Right, cx),
        binding("up", Up, cx),
        binding("down", Down, cx),
        binding("shift-left", SelectLeft, cx),
        binding("shift-right", SelectRight, cx),
        binding("shift-up", SelectUp, cx),
        binding("shift-down", SelectDown, cx),
        binding("secondary-a", SelectAll, cx),
        binding("home", Home, cx),
        binding("end", End, cx),
        binding("secondary-v", Paste, cx),
        binding("secondary-x", Cut, cx),
        binding("secondary-c", Copy, cx),
        binding("secondary-z", Undo, cx),
        binding("secondary-shift-z", Redo, cx),
        binding("enter", Submit, cx),
        binding("shift-enter", Newline, cx),
    ];
    if cx.platform_info().os == OperatingSystem::Mac {
        bindings.push(binding("ctrl-cmd-space", ShowCharacterPalette, cx));
    } else {
        bindings.push(binding("ctrl-y", Redo, cx));
    }
    cx.bind_keys(bindings);
}

/// A shortcut active in inputs. `secondary` is Cmd on macOS and Ctrl elsewhere.
fn binding(keys: &str, action: impl Action, cx: &App) -> KeyBinding {
    let context = KeyBindingContextPredicate::parse(CONTEXT).ok().map(Rc::new);
    KeyBinding::load(keys, Box::new(action), context, false, None, cx).expect("shortcuts are valid")
}

pub enum TextInputEvent {
    /// Enter was pressed.
    Submit,
}

/// The text and editing state of one input. Draw it with [`TextInput`].
pub struct TextInputState {
    focus_handle: FocusHandle,
    buffer: Buffer,
    placeholder: SharedString,
    /// The last painted frame's layout.
    layout: Option<Layout>,
    scroll: Pixels,
    /// A mouse button is held down to select.
    selecting: bool,
}

impl EventEmitter<TextInputEvent> for TextInputState {}

impl Focusable for TextInputState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInputState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            buffer: Buffer::default(),
            placeholder: SharedString::default(),
            layout: None,
            scroll: px(0.),
            selecting: false,
        }
    }

    /// Shown, muted, while the input is empty.
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub fn value(&self) -> &str {
        self.buffer.text()
    }

    /// Replaces the text, as a step that can be undone.
    pub fn set_value(
        &mut self,
        text: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.set_text(text.into());
        self.changed(window, cx);
    }

    /// Clears the text and resets undo history after sending a message.
    pub fn clear_for_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.clear_and_reset_history();
        self.changed(window, cx);
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.move_to(offset);
        self.selection_changed(window, cx);
    }

    fn select_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_to(offset);
        self.selection_changed(window, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.buffer.selection();
        let offset = if selection.is_empty() {
            self.buffer.previous_boundary(selection.start)
        } else {
            selection.start
        };
        self.move_to(offset, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.buffer.selection();
        let offset = if selection.is_empty() {
            self.buffer.next_boundary(selection.end)
        } else {
            selection.end
        };
        self.move_to(offset, window, cx);
    }

    /// The offset `rows` rows from the cursor; past the first or last row,
    /// the start or end of the text.
    fn vertical(&self, rows: f32) -> usize {
        let cursor = self.buffer.cursor();
        let moved = self
            .layout
            .as_ref()
            .and_then(|layout| layout.offset_rows_away(cursor, rows));
        match moved {
            Some(offset) => offset,
            None if rows < 0. => 0,
            None => self.buffer.text().len(),
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.vertical(-1.), window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.vertical(1.), window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.buffer.previous_boundary(self.buffer.cursor());
        self.select_to(offset, window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.buffer.next_boundary(self.buffer.cursor());
        self.select_to(offset, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical(-1.), window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical(1.), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.selection_changed(window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.buffer.line_start(self.buffer.cursor());
        self.move_to(offset, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let offset = self.buffer.line_end(self.buffer.cursor());
        self.move_to(offset, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.snap_selection_to_graphemes();
        if self.buffer.selection().is_empty() {
            let cursor = self.buffer.cursor();
            let previous = self.buffer.previous_boundary(cursor);
            if previous == cursor {
                return;
            }
            self.buffer.select_to(previous);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.snap_selection_to_graphemes();
        if self.buffer.selection().is_empty() {
            let cursor = self.buffer.cursor();
            let next = self.buffer.next_boundary(cursor);
            if next == cursor {
                return;
            }
            self.buffer.select_to(next);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            self.buffer.paste(&text);
            self.changed(window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.buffer.selected_text();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.snap_selection_to_graphemes();
        let selected = self.buffer.selected_text();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            self.changed(window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            self.changed(window, cx);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Submit);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.snap_selection_to_graphemes();
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn offset_for_mouse(&self, position: Point<Pixels>) -> usize {
        self.layout.as_ref().map_or(0, |layout| {
            layout.offset_for_position(layout.local(position))
        })
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        self.selecting = true;
        let offset = self.offset_for_mouse(event.position);
        if event.modifiers.shift {
            self.select_to(offset, window, cx);
        } else {
            self.move_to(offset, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selecting {
            let offset = self.offset_for_mouse(event.position);
            self.select_to(offset, window, cx);
        }
    }
}

impl EntityInputHandler for TextInputState {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        actual_range.replace(self.buffer.range_to_utf16(&range));
        self.buffer.text().get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selection()),
            reversed: self.buffer.is_reversed(),
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.buffer.range_from_utf16(&range_utf16);
        self.buffer.set_selection(range, false);
        self.selection_changed(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.utf8_to_utf16(self.buffer.text().len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked()
            .map(|range| self.buffer.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.buffer.range_from_utf16(&range));
        self.buffer.replace(range, text);
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.buffer.range_from_utf16(&range));
        self.buffer
            .replace_and_mark(range, new_text, new_selected_range_utf16);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        self.buffer.text().get(range.clone())?;
        Some(self.layout.as_ref()?.bounds_for_range(range))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let offset = layout.offset_for_position(layout.local(point));
        self.buffer.checked_utf8_to_utf16(offset)
    }
}

/// Draws a [`TextInputState`].
#[derive(IntoElement)]
pub struct TextInput {
    state: Entity<TextInputState>,
    disabled: bool,
}

impl TextInput {
    pub fn new(state: &Entity<TextInputState>) -> Self {
        Self {
            state: state.clone(),
            disabled: false,
        }
    }

    /// A disabled input keeps its text but cannot be edited or submitted.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for TextInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = self.state.read(cx).focus_handle.clone();
        let focused = !self.disabled && focus.is_focused(window);
        let field = div()
            .key_context(CONTEXT)
            .track_focus(&focus)
            .w_full()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(theme::color(if focused {
                theme::ACCENT
            } else {
                theme::BORDER
            }))
            .bg(theme::color(theme::BASE))
            .text_sm()
            .text_color(theme::color(theme::TEXT))
            .child(TextElement {
                input: self.state.clone(),
                disabled: self.disabled,
            });
        if self.disabled {
            return field.opacity(0.6);
        }
        let state = &self.state;
        field
            .cursor(CursorStyle::IBeam)
            .on_action(window.listener_for(state, TextInputState::backspace))
            .on_action(window.listener_for(state, TextInputState::delete))
            .on_action(window.listener_for(state, TextInputState::left))
            .on_action(window.listener_for(state, TextInputState::right))
            .on_action(window.listener_for(state, TextInputState::up))
            .on_action(window.listener_for(state, TextInputState::down))
            .on_action(window.listener_for(state, TextInputState::select_left))
            .on_action(window.listener_for(state, TextInputState::select_right))
            .on_action(window.listener_for(state, TextInputState::select_up))
            .on_action(window.listener_for(state, TextInputState::select_down))
            .on_action(window.listener_for(state, TextInputState::select_all))
            .on_action(window.listener_for(state, TextInputState::home))
            .on_action(window.listener_for(state, TextInputState::end))
            .on_action(window.listener_for(state, TextInputState::paste))
            .on_action(window.listener_for(state, TextInputState::cut))
            .on_action(window.listener_for(state, TextInputState::copy))
            .on_action(window.listener_for(state, TextInputState::undo))
            .on_action(window.listener_for(state, TextInputState::redo))
            .on_action(window.listener_for(state, TextInputState::submit))
            .on_action(window.listener_for(state, TextInputState::newline))
            .on_action(window.listener_for(state, TextInputState::show_character_palette))
            .on_mouse_down(
                MouseButton::Left,
                window.listener_for(state, TextInputState::on_mouse_down),
            )
            .on_mouse_up(
                MouseButton::Left,
                window.listener_for(state, TextInputState::on_mouse_up),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                window.listener_for(state, TextInputState::on_mouse_up),
            )
            .on_mouse_move(window.listener_for(state, TextInputState::on_mouse_move))
    }
}
