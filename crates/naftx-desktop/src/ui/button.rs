//! A text button in the `naftx-night` palette.

use gpui::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div,
};

use crate::theme;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    /// Filled with the accent: the action the screen is about.
    Primary,
    /// Outlined and quiet.
    Ghost,
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    variant: Variant,
    disabled: bool,
    full_width: bool,
    focus_handle: Option<FocusHandle>,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: SharedString::default(),
            variant: Variant::Ghost,
            disabled: false,
            full_width: false,
            focus_handle: None,
            on_click: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn primary(mut self) -> Self {
        self.variant = Variant::Primary;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.variant = Variant::Ghost;
        self
    }

    /// A disabled button looks dimmed and ignores clicks.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Fills the width of its container.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Uses a caller-owned focus handle (for example, to give a dialog button
    /// initial focus).
    #[allow(dead_code)]
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (background, foreground, border) = match self.variant {
            Variant::Primary => (theme::ACCENT, theme::BASE, theme::ACCENT),
            Variant::Ghost => (theme::PANEL, theme::TEXT, theme::BORDER),
        };
        let focus = (!self.disabled).then(|| match self.focus_handle {
            Some(handle) => handle.tab_stop(true),
            None => window
                .use_keyed_state(self.id.clone(), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone(),
        });
        let focused = focus
            .as_ref()
            .is_some_and(|handle| handle.is_focused(window));

        let border_color = if focused {
            match self.variant {
                Variant::Primary => theme::TEXT,
                Variant::Ghost => theme::ACCENT_HOVER,
            }
        } else {
            border
        };

        let button = div()
            .id(self.id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::color(border_color))
            .bg(theme::color(background))
            .text_sm()
            .text_color(theme::color(foreground))
            .child(self.label);
        let button = if focused { button.border_2() } else { button };
        let button = if self.full_width {
            button.w_full()
        } else {
            button
        };
        if self.disabled {
            return button.opacity(0.5);
        }
        let variant = self.variant;
        let button = if let Some(handle) = focus {
            button.track_focus(&handle)
        } else {
            button
        };
        let button = button.cursor_pointer().hover(move |style| match variant {
            Variant::Primary => style
                .bg(theme::color(theme::ACCENT_HOVER))
                .border_color(theme::color(theme::ACCENT_HOVER)),
            Variant::Ghost => style
                .border_color(theme::color(theme::ACCENT_HOVER))
                .text_color(theme::color(theme::ACCENT_HOVER)),
        });
        match self.on_click {
            Some(handler) => button.on_click(move |event, window, cx| handler(event, window, cx)),
            None => button,
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent,
        Keystroke, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext,
        Window, div,
    };

    use super::Button;
    use crate::keymap::{FocusNext, FocusPrev};

    struct Host {
        root: FocusHandle,
        clicks: Vec<&'static str>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .key_context("Workspace")
                .track_focus(&self.root)
                .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
                .on_action(|_: &FocusPrev, window, cx| window.focus_prev(cx))
                .child(
                    Button::new("first")
                        .label("First")
                        .on_click(cx.listener(|this, _, _, _| this.clicks.push("first"))),
                )
                .child(
                    Button::new("second")
                        .label("Second")
                        .on_click(cx.listener(|this, _, _, _| this.clicks.push("second"))),
                )
        }
    }

    fn press_and_release(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn buttons_are_focusable_tab_stops_activated_by_enter_and_space(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        let (host, cx) = cx.add_window_view(|window, cx| {
            let root = cx.focus_handle();
            window.focus(&root, cx);
            Host {
                root,
                clicks: Vec::new(),
            }
        });
        cx.run_until_parked();

        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        press_and_release(cx, "enter");

        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        press_and_release(cx, "space");

        host.read_with(cx, |host, _| {
            assert_eq!(host.clicks, ["first", "second"]);
        });
    }
}
