//! Desktop keybindings and actions, kept in one place so a later task can
//! load user overrides from `keybindings.json`.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

actions!(
    desktop,
    [
        ToggleSidebar,
        ToggleDiffPanel,
        ToggleTerminalDrawer,
        FocusNext,
        FocusPrev,
    ]
);

/// Installs the desktop and widget keybindings. Call once at startup.
pub fn bind_keys(cx: &mut App) {
    crate::ui::text_input::bind_keys(cx);
    cx.bind_keys([
        // Window layout toggles: `secondary` is Cmd on macOS and Ctrl elsewhere.
        // Bound without a context restriction so terminal focus cannot swallow them.
        load("secondary-b", ToggleSidebar, None, cx),
        load("secondary-d", ToggleDiffPanel, None, cx),
        load("secondary-j", ToggleTerminalDrawer, None, cx),
        // Focus cycling everywhere except inside a live terminal.
        load("tab", FocusNext, Some("!Terminal"), cx),
        load("shift-tab", FocusPrev, Some("!Terminal"), cx),
    ]);
}

fn load(keys: &str, action: impl Action, context: Option<&str>, cx: &App) -> KeyBinding {
    let context = context
        .and_then(|expr| KeyBindingContextPredicate::parse(expr).ok())
        .map(Rc::new);
    KeyBinding::load(keys, Box::new(action), context, false, None, cx)
        .expect("desktop keybindings are valid")
}
