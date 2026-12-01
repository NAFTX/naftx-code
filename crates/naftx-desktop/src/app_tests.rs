//! The real view in a headless window, with no daemon behind it.

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use naftx_protocol::{Message, Role, ServerEvent, Settings, Thread};

use super::Shell;

fn thread(id: &str) -> Thread {
    Thread {
        id: id.into(),
        title: id.into(),
        project_path: "/project".into(),
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

fn message(index: usize) -> Message {
    Message {
        id: format!("m{index}"),
        thread_id: "a".into(),
        role: Role::User,
        body: format!("message {index}"),
        created_at_ms: 0,
    }
}

/// A window showing threads `a` and `b`, with `a` selected.
fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply(cx);
    });
    let (_updates, receiver) = async_channel::unbounded();
    let mut shell = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Shell::new(receiver, None, window, cx));
        shell = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let shell = shell.expect("the window built its view");
    shell.update_in(cx, |shell, window, cx| {
        let settings = Settings {
            telemetry_enabled: false,
            privacy_prompt_answered: true,
            theme: "naftx-night".into(),
            do_not_track: false,
        };
        shell
            .state
            .connected(settings, vec![thread("a"), thread("b")]);
        shell.sync(window, cx);
    });
    cx.run_until_parked();
    (shell, cx)
}

/// Whether the newest message is in view, and how many rows are above the view.
fn scroll(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (bool, usize) {
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let scroller = shell.scroller.read(cx);
        (
            !scroller.is_scrolled_up(),
            scroller.logical_scroll_top().item_ix,
        )
    })
}

fn receive(shell: &Entity<Shell>, cx: &mut VisualTestContext, index: usize) {
    shell.update_in(cx, |shell, window, cx| {
        shell.state.add_message(message(index));
        shell.sync(window, cx);
    });
}

#[gpui_kit::test]
fn the_message_list_follows_new_messages(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell
            .state
            .messages_loaded("a", (0..100).map(message).collect());
        shell.sync(window, cx);
    });
    let (at_end, above) = scroll(&shell, cx);
    assert!(at_end, "history should open at the newest message");
    assert!(above > 50, "only {above} rows are above the view");

    receive(&shell, cx, 100);
    let (at_end, now_above) = scroll(&shell, cx);
    assert!(at_end);
    assert!(now_above > above, "the view did not move down");
}

#[gpui_kit::test]
fn reading_history_is_not_interrupted_but_sending_jumps_down(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |shell, window, cx| {
        shell
            .state
            .messages_loaded("a", (0..100).map(message).collect());
        shell.sync(window, cx);
    });
    scroll(&shell, cx);
    shell.update_in(cx, |shell, _, cx| {
        shell
            .scroller
            .update(cx, |scroller, cx| scroller.scroll_to_item(0, cx));
    });
    assert_eq!(scroll(&shell, cx), (false, 0));

    // Someone else's message leaves the reader where they are.
    receive(&shell, cx, 100);
    assert_eq!(scroll(&shell, cx), (false, 0));

    shell.update_in(cx, |shell, window, cx| {
        shell.sent("a", message(101), window, cx);
    });
    let (at_end, above) = scroll(&shell, cx);
    assert!(at_end, "sending should show the sent message");
    assert!(above > 50);
}

fn select(shell: &Entity<Shell>, cx: &mut VisualTestContext, id: &str) {
    shell.update_in(cx, |shell, window, cx| shell.select_thread(id, window, cx));
    cx.run_until_parked();
}

fn typed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| shell.draft().read(cx).value().to_string())
}

fn type_text(shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str) {
    shell.update_in(cx, |shell, window, cx| {
        let input = shell.draft().clone();
        input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    });
}

#[gpui_kit::test]
fn unsent_text_stays_with_its_thread(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    type_text(&shell, cx, "for a");

    select(&shell, cx, "b");
    assert_eq!(typed(&shell, cx), "");
    type_text(&shell, cx, "for b");

    select(&shell, cx, "a");
    assert_eq!(typed(&shell, cx), "for a");
    select(&shell, cx, "b");
    assert_eq!(typed(&shell, cx), "for b");

    // Deleting a thread discards what was typed in it.
    shell.update_in(cx, |shell, window, cx| {
        shell.state.apply(ServerEvent::ThreadDeleted {
            thread_id: "b".into(),
        });
        shell.sync(window, cx);
    });
    assert_eq!(typed(&shell, cx), "for a");
    shell.read_with(cx, |shell, _| assert!(!shell.composers.contains_key("b")));
}
