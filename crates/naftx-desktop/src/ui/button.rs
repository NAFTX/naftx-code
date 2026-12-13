//! A text button in the `naftx-night` palette.

use gpui::{
    App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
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

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (background, foreground, border) = match self.variant {
            Variant::Primary => (theme::ACCENT, theme::BASE, theme::ACCENT),
            Variant::Ghost => (theme::PANEL, theme::TEXT, theme::BORDER),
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
            .border_color(theme::color(border))
            .bg(theme::color(background))
            .text_sm()
            .text_color(theme::color(foreground))
            .child(self.label);
        let button = if self.full_width {
            button.w_full()
        } else {
            button
        };
        if self.disabled {
            return button.opacity(0.5);
        }
        let variant = self.variant;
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
