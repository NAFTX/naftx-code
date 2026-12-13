//! A virtual list of rows of any height that stays at the newest row unless
//! the reader has scrolled up to read older ones.

use std::ops::Range;

use gpui::{
    AnyElement, App, Div, FollowMode, IntoElement as _, ListAlignment, ListScrollEvent, ListState,
    ParentElement as _, Styled as _, Window, div, list, px,
};

use crate::theme;

/// The rows' scroll position and heights. Tell it about every change to the
/// rows with [`reset`](Self::reset) or [`splice`](Self::splice).
#[derive(Clone)]
pub struct MessageList {
    state: ListState,
}

impl MessageList {
    pub fn new(rows: usize) -> Self {
        let state = ListState::new(rows, ListAlignment::Top, px(600.));
        state.set_follow_mode(FollowMode::Tail);
        Self { state }
    }

    /// Replaces every row and shows the last one.
    pub fn reset(&self, rows: usize) {
        self.state.reset(rows);
        self.state.set_follow_mode(FollowMode::Tail);
    }

    /// Replaces the rows in `old` with `rows` new ones.
    pub fn splice(&self, old: Range<usize>, rows: usize) {
        self.state.splice(old, rows);
    }

    pub fn append(&self, rows: usize) {
        let end = self.item_count();
        self.splice(end..end, rows);
    }

    /// Measures the rows in `range` again, for rows whose content grew.
    pub fn remeasure_items(&self, range: Range<usize>) {
        self.state.remeasure_items(range);
    }

    /// Shows the last row, and follows new rows again.
    pub fn scroll_to_end(&self) {
        self.state.set_follow_mode(FollowMode::Tail);
    }

    /// Registers a callback invoked whenever the list's scroll offset changes.
    pub fn set_scroll_handler(
        &self,
        handler: impl FnMut(&ListScrollEvent, &mut Window, &mut App) + 'static,
    ) {
        self.state.set_scroll_handler(handler);
    }

    /// Whether the reader has moved away from the newest row.
    pub fn is_scrolled_up(&self) -> bool {
        !self.state.is_following_tail()
    }

    #[cfg(test)]
    /// Whether the list content is taller than its viewport.
    pub fn has_scrollbar(&self) -> bool {
        self.state.max_offset_for_scrollbar().y > px(0.)
            && self.state.viewport_bounds().size.height > px(0.)
    }

    #[cfg(test)]
    /// Shows the top of row `index`, which stops following new rows.
    pub fn scroll_to_item(&self, index: usize) {
        self.state.scroll_to(gpui::ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
    }

    #[cfg(test)]
    pub fn logical_scroll_top(&self) -> gpui::ListOffset {
        self.state.logical_scroll_top()
    }

    pub fn item_count(&self) -> usize {
        self.state.item_count()
    }

    /// The list element with a vertical scrollbar overlay, drawing each row with `row`.
    pub fn render(
        &self,
        mut row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Div {
        let items = list(self.state.clone(), move |index, window, cx| {
            div()
                .px_4()
                .pb_2()
                .child(row(index, window, cx))
                .into_any_element()
        })
        .size_full()
        .py_3();

        let scrollbar = self.scrollbar();
        div()
            .relative()
            .size_full()
            .child(items)
            .children(scrollbar)
    }

    fn scrollbar(&self) -> Option<Div> {
        let max_scroll = self.state.max_offset_for_scrollbar().y;
        let viewport = self.state.viewport_bounds().size.height;
        if max_scroll <= px(0.) || viewport <= px(0.) {
            return None;
        }
        let scroll_y = self
            .state
            .scroll_px_offset_for_scrollbar()
            .y
            .abs()
            .clamp(px(0.), max_scroll);
        let total = viewport + max_scroll;
        let track_h = (viewport - px(8.)).max(px(1.));
        let thumb_h = (track_h * (f32::from(viewport) / f32::from(total)))
            .max(px(28.))
            .min(track_h);
        let ratio = (f32::from(scroll_y) / f32::from(max_scroll)).clamp(0., 1.);
        let thumb_top = px(4.) + (track_h - thumb_h) * ratio;

        Some(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(2.))
                .w(px(6.))
                .child(
                    div()
                        .absolute()
                        .top(thumb_top)
                        .left_0()
                        .right_0()
                        .h(thumb_h)
                        .rounded_full()
                        .bg(theme::color(theme::MUTED).opacity(0.45)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        AnyElement, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px,
    };

    use super::MessageList;

    struct Host {
        list: MessageList,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows = self.list.render(|index, _, _| -> AnyElement {
                div()
                    .h(px(40.))
                    .child(format!("row {index}"))
                    .into_any_element()
            });
            div().size_full().child(rows)
        }
    }

    fn open(cx: &mut TestAppContext, rows: usize) -> (Entity<Host>, &mut VisualTestContext) {
        let (host, cx) = cx.add_window_view(|_, _| Host {
            list: MessageList::new(rows),
        });
        cx.run_until_parked();
        (host, cx)
    }

    /// Changes the list, draws it, and says whether it shows the last row and
    /// which row is at the top.
    fn after(
        host: &Entity<Host>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&MessageList),
    ) -> (bool, usize) {
        host.update(cx, |host, cx| {
            change(&host.list);
            cx.notify();
        });
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            let list = &host.list;
            (!list.is_scrolled_up(), list.logical_scroll_top().item_ix)
        })
    }

    #[gpui::test]
    fn the_list_follows_the_bottom_until_the_reader_scrolls_up(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, 0);
        let (at_end, top) = after(&host, cx, |list| list.reset(200));
        assert!(at_end, "a new list opens at its last row");
        assert!(top > 100, "row {top} is at the top");

        let (at_end, next_top) = after(&host, cx, |list| list.append(5));
        assert!(at_end);
        assert_eq!(next_top, top + 5, "new rows scroll into view");

        assert_eq!(after(&host, cx, |list| list.scroll_to_item(3)), (false, 3));
        assert_eq!(
            after(&host, cx, |list| list.append(5)),
            (false, 3),
            "new rows do not move a reader who scrolled up"
        );
        assert!(!after(&host, cx, |list| list.splice(0..1, 0)).0);

        let (at_end, top) = after(&host, cx, MessageList::scroll_to_end);
        assert!(at_end);
        assert!(top > 100);
        assert_eq!(host.read_with(cx, |host, _| host.list.item_count()), 209);
        assert!(
            host.read_with(cx, |host, _| host.list.has_scrollbar()),
            "a tall list should expose a scrollbar"
        );
    }
}
