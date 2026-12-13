//! A compact card for one agent tool call. The desktop supplies the body,
//! usually a [`crate::MarkdownView`] or [`crate::DiffView`].

use gpui::{
    AnyElement, ClickEvent, ElementId, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, Window, div, prelude::*, px,
};

use crate::theme::Theme;

/// What the tool was doing. The label is shown next to a small mark; there is
/// no icon font, so the mark is a single character.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Edit,
    Search,
    Shell,
    Other(SharedString),
}

impl ToolKind {
    pub fn label(&self) -> &str {
        match self {
            Self::Read => "Read",
            Self::Edit => "Edit",
            Self::Search => "Search",
            Self::Shell => "Shell",
            Self::Other(label) => label.as_ref(),
        }
    }

    fn mark(&self) -> &'static str {
        match self {
            Self::Read => "R",
            Self::Edit => "E",
            Self::Search => "?",
            Self::Shell => "$",
            Self::Other(_) => "·",
        }
    }
}

/// Matches the protocol's tool states so a client can copy them across.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

impl ToolStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
        }
    }
}

type ToggleHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static>;

/// Header plus an optional body. `expanded` is owned by the caller; a click
/// on the header invokes `on_toggle` and does not change it here.
#[derive(IntoElement)]
pub struct ToolCallCard {
    id: ElementId,
    title: SharedString,
    kind: ToolKind,
    status: ToolStatus,
    expanded: bool,
    theme: Theme,
    on_toggle: Option<ToggleHandler>,
    body: Option<AnyElement>,
}

impl ToolCallCard {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        kind: ToolKind,
        status: ToolStatus,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind,
            status,
            expanded: false,
            theme: Theme::default(),
            on_toggle: None,
            body: None,
        }
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    pub fn theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    pub fn on_toggle(
        mut self,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Box::new(on_toggle));
        self
    }

    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }
}

impl RenderOnce for ToolCallCard {
    fn render(self, _window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        let theme = self.theme;
        let expanded = self.expanded;
        let status_color = match self.status {
            ToolStatus::Pending => theme.muted,
            ToolStatus::Running => theme.accent,
            ToolStatus::Completed => theme.added_foreground,
            ToolStatus::Failed => theme.removed_foreground,
        };
        let mark = self.kind.mark();
        let kind = self.kind.label().to_string();
        let status = self.status.label();
        let chevron = if expanded { "▾" } else { "▸" };
        div()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .bg(theme.panel)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(self.id)
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.border))
                    .when_some(self.on_toggle, |row, on_toggle| row.on_click(on_toggle))
                    .child(div().text_color(theme.muted).text_xs().child(chevron))
                    .child(
                        div()
                            .size(px(18.))
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme.background)
                            .text_color(theme.accent)
                            .text_xs()
                            .child(mark),
                    )
                    .child(div().text_xs().text_color(theme.muted).child(kind))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_sm()
                            .child(self.title),
                    )
                    .child(div().text_xs().text_color(status_color).child(status)),
            )
            .when(expanded, |card| {
                card.when_some(self.body, |card, body| {
                    card.child(
                        div()
                            .border_t_1()
                            .border_color(theme.border)
                            .p_2()
                            .bg(theme.background)
                            .child(body),
                    )
                })
            })
    }
}
