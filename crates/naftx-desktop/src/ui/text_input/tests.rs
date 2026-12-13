//! The input in a headless window, driven by simulated keystrokes.

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, Focusable as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, TestAppContext, VisualTestContext,
    Window, div,
};

use super::{TextInput, TextInputEvent, TextInputState};

struct Host {
    input: Entity<TextInputState>,
    disabled: bool,
    submitted: Vec<String>,
    _on_submit: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(TextInput::new(&self.input).disabled(self.disabled))
    }
}

/// A focused, empty input.
fn open(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
    cx.update(super::bind_keys);
    let (host, cx) = cx.add_window_view(|window, cx| {
        let input = cx.new(|cx| TextInputState::new(cx).placeholder("Say something"));
        let on_submit =
            cx.subscribe_in(
                &input,
                window,
                |host: &mut Host, input, event, _, cx| match event {
                    TextInputEvent::Submit => {
                        let text = input.read(cx).value().to_owned();
                        host.submitted.push(text);
                    }
                },
            );
        Host {
            input,
            disabled: false,
            submitted: Vec::new(),
            _on_submit: on_submit,
        }
    });
    host.update_in(cx, |host, window, cx| {
        window.focus(&host.input.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    (host, cx)
}

fn value(host: &Entity<Host>, cx: &mut VisualTestContext) -> String {
    host.read_with(cx, |host, cx| host.input.read(cx).value().to_owned())
}

#[gpui::test]
fn typing_edits_the_text(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    cx.simulate_input("helo");
    cx.simulate_keystrokes("left");
    cx.simulate_input("l");
    assert_eq!(value(&host, cx), "hello");

    cx.simulate_keystrokes("end backspace backspace");
    assert_eq!(value(&host, cx), "hel");
    cx.simulate_keystrokes("home delete");
    assert_eq!(value(&host, cx), "el");
}

#[gpui::test]
fn enter_submits_and_shift_enter_starts_a_line(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    cx.simulate_input("first");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("second");
    assert_eq!(value(&host, cx), "first\nsecond");
    host.read_with(cx, |host, _| assert!(host.submitted.is_empty()));

    cx.simulate_keystrokes("enter");
    host.read_with(cx, |host, _| {
        assert_eq!(host.submitted, ["first\nsecond"]);
    });
    // Submitting leaves clearing the text to the listener.
    assert_eq!(value(&host, cx), "first\nsecond");
}

#[gpui::test]
fn the_clipboard_and_undo(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    cx.simulate_input("hello world");
    cx.simulate_keystrokes("secondary-a secondary-x");
    assert_eq!(value(&host, cx), "");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("hello world".to_owned())
    );

    cx.simulate_keystrokes("secondary-z");
    assert_eq!(value(&host, cx), "hello world");
    cx.simulate_keystrokes("secondary-shift-z");
    assert_eq!(value(&host, cx), "");

    cx.write_to_clipboard(ClipboardItem::new_string("one\r\ntwo".to_owned()));
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(value(&host, cx), "one\ntwo");
}

#[gpui::test]
fn a_disabled_input_keeps_its_text_and_ignores_keys(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    cx.simulate_input("kept");
    host.update(cx, |host, cx| {
        host.disabled = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_input("x");
    cx.simulate_keystrokes("backspace enter");
    assert_eq!(value(&host, cx), "kept");
    host.read_with(cx, |host, _| assert!(host.submitted.is_empty()));
}

#[gpui::test]
fn stale_layout_is_invalidated_on_text_change(cx: &mut TestAppContext) {
    use gpui::{Bounds, EntityInputHandler as _, point, px, size};

    let (host, cx) = open(cx);
    cx.simulate_input("hello world");
    cx.run_until_parked();

    // Mutate the text without repainting; native queries must return None rather than panic.
    host.update_in(cx, |host, window, cx| {
        host.input.update(cx, |input, cx| {
            input.set_value("a", window, cx);
            assert!(
                input
                    .character_index_for_point(point(px(20.), px(5.)), window, cx)
                    .is_none()
            );
            assert!(
                input
                    .bounds_for_range(
                        0..1,
                        Bounds::new(point(px(0.), px(0.)), size(px(100.), px(20.))),
                        window,
                        cx,
                    )
                    .is_none()
            );
        });
    });
}

#[gpui::test]
fn backspace_snaps_mid_grapheme_caret_without_splitting(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;

    let (host, cx) = open(cx);
    // "e" + combining acute accent (U+0301) = 1 grapheme, 2 UTF-16 code units.
    cx.simulate_input("e\u{0301}");
    // Simulate an IME placing the caret between the base char and combining mark.
    host.update_in(cx, |host, window, cx| {
        host.input.update(cx, |input, cx| {
            input.set_selected_text_range(1..1, window, cx);
            // IME range is kept as given.
            assert_eq!(
                input.selected_text_range(false, window, cx).unwrap().range,
                1..1
            );
        });
    });
    cx.simulate_keystrokes("backspace");
    assert_eq!(value(&host, cx), "");
}

#[gpui::test]
fn clear_for_send_resets_undo_history(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    cx.simulate_input("hello world");
    host.update_in(cx, |host, window, cx| {
        host.input
            .update(cx, |input, cx| input.clear_for_send(window, cx));
    });
    assert_eq!(value(&host, cx), "");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(value(&host, cx), "");
}

#[gpui::test]
fn paste_creates_a_separate_undo_step(cx: &mut TestAppContext) {
    let (host, cx) = open(cx);
    cx.simulate_input("hello");
    cx.write_to_clipboard(ClipboardItem::new_string("world".to_owned()));
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(value(&host, cx), "helloworld");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(value(&host, cx), "hello");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(value(&host, cx), "");
}
