//! The chat's scrolling list of messages: a virtual list that follows its
//! newest row, with a scrollbar and the platform's bounce at its ends.
//!
//! It began as gpui-component 0.13's `MessageScroller` (Apache-2.0), cut to
//! what the chat uses, and differs in one way: a trackpad fling that has run
//! into an end stops there, as in macOS's own scroll views. gpui-base's
//! bounce keeps scrolling with the rest of such a fling, so older messages
//! that load above the top meanwhile would carry it on through them.

use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Context, DispatchPhase, ElementId, Entity, FollowMode, HitboxBehavior, InteractiveElement as _,
    IntoElement, ListAlignment, ListOffset, ListState, ParentElement as _, RenderOnce, Role, ScrollEvent,
    StatefulInteractiveElement as _, StyleRefinement, Styled, TouchPhase, WeakEntity, Window, canvas, div, list,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{StyledExt as _, scroll::ScrollableElement as _};

/// How far past the view rows are measured: a row is laid out once, the
/// first time it comes this close, and keeps its height after. As tall as a
/// tall view, so the rows within a view's height above it are always
/// measured ([`ScrollerState::needs_more_above`]).
const OVERDRAW: gpui::Pixels = px(2000.);

/// The height a row that hasn't been laid out yet counts as: about a short
/// message's.
const ROW_ESTIMATE: gpui::Pixels = px(56.);

/// A pause without packets that ends a scroll stream: momentum comes once
/// a frame. gpui-base's bounce waits as long.
const STREAM_GAP: Duration = Duration::from_millis(250);

/// The reader scrolled the list (a wheel, a trackpad, its bounce), as
/// opposed to it moving for rows that came in or a jump asked for in code.
pub struct Scrolled;

/// The list's scrolling state; the rows themselves stay with the caller,
/// who renders them by index.
pub struct ScrollerState {
    list: ListState,
    fling: Rc<Cell<Fling>>,
    /// Rows came in: observers hear again once they're laid out, as what
    /// depends on their heights ([`Self::needs_more_above`]) changes then.
    unsettled: Rc<Cell<bool>>,
    /// The first row drawn in the last frame.
    first_drawn: Rc<Cell<Option<usize>>>,
}

/// The row at the top of the view: the one scrolled to, or at the end,
/// which the list keeps no row for, the first it drew.
fn top_row(list: &ListState, first_drawn: &Cell<Option<usize>>) -> usize {
    let (asked, count) = (list.logical_scroll_top().item_ix, list.item_count());
    if asked < count { asked } else { first_drawn.get().unwrap_or_default().min(count.saturating_sub(1)) }
}

impl gpui::EventEmitter<Scrolled> for ScrollerState {}

impl ScrollerState {
    /// A list of `item_count` rows that follows its newest one. Rows too few
    /// to fill the view stand at its foot.
    pub fn new(item_count: usize, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(item_count, ListAlignment::Bottom, OVERDRAW);
        list.set_follow_mode(FollowMode::Tail);
        let state = cx.weak_entity();
        // Notified after the list lets go of its state, which it holds
        // while it calls this.
        list.set_scroll_handler(move |_, _, cx| {
            let state = state.clone();
            cx.defer(move |cx| {
                state.update(cx, Self::scrolled).ok();
            });
        });
        Self { list, fling: Rc::default(), unsettled: Rc::default(), first_drawn: Rc::default() }
    }

    fn scrolled(&mut self, cx: &mut Context<Self>) {
        cx.emit(Scrolled);
        cx.notify();
    }

    /// Whether the reader has scrolled away from the newest rows.
    pub fn is_scrolled_up(&self) -> bool {
        self.list.max_offset_for_scrollbar().y > px(0.)
            && !self.list.is_following_tail()
            && !self.list.is_scrolled_to_end().unwrap_or(false)
    }

    /// Where the list is scrolled to: the row at the top of the view, and how
    /// far into it. At the end its row is the row count: see
    /// [`Self::top_row`].
    pub fn logical_scroll_top(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    /// The row at the top of the view, at the end too.
    pub fn top_row(&self) -> usize {
        top_row(&self.list, &self.first_drawn)
    }

    /// Whether less than the view's height of rows is above it, by the rows'
    /// measured heights: time to load older ones. Not before the list has
    /// been laid out, nor while rows that came in wait for their layout.
    pub fn needs_more_above(&self) -> bool {
        let view = self.list.viewport_bounds().size.height;
        !self.unsettled.get() && view > px(0.) && -self.list.scroll_px_offset_for_scrollbar().y < view
    }

    /// Start over with `item_count` rows, following the newest.
    pub fn reset(&mut self, item_count: usize, cx: &mut Context<Self>) {
        self.list.reset(item_count);
        self.list.set_follow_mode(FollowMode::Tail);
        self.unsettled.set(true);
        cx.notify();
    }

    /// Replace the rows in `old_range` with `count` new ones; a range past
    /// the end changes nothing. The row at the top of the view stays put.
    pub fn splice(&mut self, old_range: Range<usize>, count: usize, cx: &mut Context<Self>) {
        if !self.valid(&old_range) {
            return;
        }
        let neighbor = old_range.start.checked_sub(1);
        let touches_start = old_range.start == 0;
        let added = count > old_range.len();
        self.list.splice(old_range, count);
        if added {
            self.unsettled.set(true);
        }
        // New rows are laid out only in the next frame; until then they'd
        // count as nothing, and a scroll in between (or a jump back to
        // where the reader was, under rows that just came in) would cross
        // them all at once. They count at an estimate instead; rows laid
        // out before keep their height. At the followed end new rows show
        // at once, so there it needs none.
        if added && !self.list.is_following_tail() {
            let _ = self.list.clone().with_uniform_item_height(ROW_ESTIMATE);
        }
        // The first and the last rows carry the list's padding, so a row
        // that became or stopped being one of them changed height.
        if let Some(last) = self.list.item_count().checked_sub(1) {
            self.list.remeasure_items(last..last + 1);
            if let Some(neighbor) = neighbor.filter(|neighbor| *neighbor != last) {
                self.list.remeasure_items(neighbor..neighbor + 1);
            }
        }
        if touches_start {
            for index in [0, count] {
                if index < self.list.item_count() {
                    self.list.remeasure_items(index..index + 1);
                }
            }
        }
        cx.notify();
    }

    /// Measure the rows in `range` again, keeping the reader's row in place.
    pub fn remeasure_items(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if self.valid(&range) {
            self.list.remeasure_items(range);
            cx.notify();
        }
    }

    /// Put the top of row `index` at the top of the view, if it exists.
    pub fn scroll_to_item(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroll_to_offset(ListOffset { item_ix: index, offset_in_item: px(0.) }, cx);
    }

    /// Scroll back to a position [`Self::logical_scroll_top`] gave, to the
    /// pixel, if its row exists.
    pub fn scroll_to_offset(&mut self, offset: ListOffset, cx: &mut Context<Self>) {
        if offset.item_ix < self.list.item_count() {
            self.list.scroll_to(offset);
            cx.notify();
        }
    }

    /// Go to the newest row and follow it again.
    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    fn valid(&self, range: &Range<usize>) -> bool {
        range.start <= range.end && range.end <= self.list.item_count()
    }
}

/// Where a trackpad scroll stream is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Fling {
    /// The fingers lifted: what follows is momentum.
    lifted: bool,
    /// The momentum ran into an end; the rest of it is dropped.
    spent: bool,
    /// When the last packet came: a pause starts a new stream.
    last: Option<Instant>,
}

impl Fling {
    /// The next packet of the stream, `dy` toward the top when positive, at
    /// `edge` when the list can't move that way. Returns the new state, and
    /// whether the packet goes on to the list: the packet that reaches the
    /// end does, to bounce it, the momentum after it doesn't. A wheel has no
    /// fingers to lift, so it always goes on.
    fn packet(self, phase: TouchPhase, dy: f32, edge: bool, now: Instant) -> (Self, bool) {
        let going = self.last.is_some_and(|at| now.saturating_duration_since(at) < STREAM_GAP);
        let stream = Self { last: Some(now), ..if going { self } else { Self::default() } };
        match phase {
            TouchPhase::Started => (Self { last: Some(now), ..Self::default() }, true),
            TouchPhase::Ended | TouchPhase::Cancelled => (Self { lifted: true, spent: false, ..stream }, true),
            TouchPhase::Moved if !stream.lifted || dy == 0. => (stream, true),
            TouchPhase::Moved if stream.spent => (stream, false),
            TouchPhase::Moved => (Self { spent: edge, ..stream }, true),
        }
    }
}

/// Stops momentum that ran into an end. Its listener must come before the
/// bounce's, which takes every packet: it is painted before the list.
fn fling_stop(list: ListState, fling: Rc<Cell<Fling>>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (list, fling) = (list.clone(), fling.clone());
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                    return;
                }
                let dy = event.delta.pixel_delta(window.line_height()).y.as_f32();
                let offset = list.scroll_px_offset_for_scrollbar().y;
                let edge = if dy > 0. { offset >= px(0.) } else { offset <= -list.max_offset_for_scrollbar().y };
                let (state, passes) = fling.get().packet(event.touch_phase, dy, edge, Instant::now());
                fling.set(state);
                if !passes {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Renders the row at an index.
type RenderRow = Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement>;

/// Tells the state's observers once the rows that came in are laid out, and
/// when layout moved the top row off `asked_top`, the one it had before
/// (a jump near the end is clamped to it, the followed end snaps to its
/// newest row), so what they show of [`ScrollerState::top_row`] is never
/// left behind. It comes after the list, so the list has laid out
/// by its turn.
fn settled(
    state: WeakEntity<ScrollerState>,
    list: ListState,
    asked_top: usize,
    unsettled: Rc<Cell<bool>>,
    first_drawn: Rc<Cell<Option<usize>>>,
) -> impl IntoElement {
    canvas(
        move |_, window, cx| {
            let moved = top_row(&list, &first_drawn) != asked_top;
            if unsettled.replace(false) | moved {
                window.defer(cx, move |_, cx| {
                    state.update(cx, |_, cx| cx.notify()).ok();
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
}

/// The list, its scrollbar and its bounce; each row from `renderer`.
#[derive(IntoElement)]
pub struct Scroller {
    id: ElementId,
    state: Entity<ScrollerState>,
    renderer: RenderRow,
    style: StyleRefinement,
}

impl Scroller {
    pub fn new<E: IntoElement>(
        id: impl Into<ElementId>,
        state: Entity<ScrollerState>,
        mut renderer: impl FnMut(usize, &mut Window, &mut App) -> E + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            state,
            renderer: Box::new(move |index, window, cx| renderer(index, window, cx).into_any_element()),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for Scroller {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Scroller {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (list_state, fling, unsettled, first_drawn) = {
            let state = self.state.read(cx);
            (state.list.clone(), state.fling.clone(), state.unsettled.clone(), state.first_drawn.clone())
        };
        let asked_top = top_row(&list_state, &first_drawn);
        // The rows in view are placed from the top down.
        first_drawn.set(None);
        let first = first_drawn.clone();
        let mut renderer = self.renderer;
        // The padding at the ends goes on the first and the last rows: a
        // list measures how far it scrolls by its rows alone.
        let item_count = list_state.item_count();
        let rows = list(list_state.clone(), move |index, window, cx| {
            div()
                .w_full()
                .min_w_0()
                .when(index == 0, |this| this.pt_2())
                .when(index + 1 == item_count, |this| this.pb_2())
                .child(renderer(index, window, cx))
                .on_children_prepainted({
                    let first = first.clone();
                    move |_, _, _| first.set(first.get().or(Some(index)))
                })
                .into_any_element()
        })
        .size_full()
        .min_h_0();

        let viewport = div()
            .id((self.id.clone(), "viewport"))
            .role(Role::Log)
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(fling_stop(list_state.clone(), fling))
            .child(
                // The bounce scrolls the list itself, past the list's own
                // scroll handler; tell the state, as that handler would.
                gpui_base::ScrollBounce::new((self.id.clone(), "bounce"), &list_state, rows).on_scroll({
                    let state = self.state.downgrade();
                    move |_, cx| {
                        state.update(cx, ScrollerState::scrolled).ok();
                    }
                }),
            )
            .vertical_scrollbar(&list_state)
            .child(settled(self.state.downgrade(), list_state.clone(), asked_top, unsettled, first_drawn));

        div().id(self.id).relative().size_full().min_h_0().overflow_hidden().child(viewport).refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Render, TestAppContext};

    use super::*;

    /// 50 rows, 40 px each.
    struct Rows(Entity<ScrollerState>);

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Scroller::new("rows", self.0.clone(), |ix, _, _| {
                div().h(px(40.)).debug_selector(move || format!("row-{ix}"))
            })
            .size_full()
        }
    }

    /// A chat opening: its rows come in, and before they are first drawn,
    /// it jumps to one of them (the oldest unread message). It stays there.
    #[gpui::test]
    fn a_jump_before_the_first_layout_stays(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let state = cx.new(|cx| ScrollerState::new(0, cx));
        let (_, cx) = cx.add_window_view(|_, _| Rows(state.clone()));
        cx.run_until_parked();

        state.update(cx, |state, cx| {
            state.reset(50, cx);
            state.scroll_to_item(10, cx);
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }

        assert_eq!(state.read_with(cx, |state, _| state.logical_scroll_top().item_ix), 10);
    }

    /// A jump to a row near the end can't put it on top: layout clamps the
    /// list to its end instead. Observers hear of the top it was clamped to.
    #[gpui::test]
    fn observers_hear_where_layout_put_the_top(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let state = cx.new(|cx| ScrollerState::new(50, cx));
        let (_, cx) = cx.add_window_view(|_, _| Rows(state.clone()));
        cx.run_until_parked();
        let seen = Rc::new(Cell::new(None));
        cx.update(|_, cx| {
            let seen = seen.clone();
            cx.observe(&state, move |state, cx| seen.set(Some(state.read(cx).top_row()))).detach();
        });

        state.update(cx, |state, cx| state.scroll_to_item(49, cx));
        cx.run_until_parked();

        let top = state.read_with(cx, |state, _| state.top_row());
        assert!(top < 49, "clamped to the end");
        assert_eq!(seen.get(), Some(top));
    }

    /// Too few rows to fill the view stand at its foot, by the composer; one
    /// that comes in pushes them up.
    #[gpui::test]
    fn a_short_chat_stands_at_the_bottom(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let state = cx.new(|cx| ScrollerState::new(2, cx));
        let (_, cx) = cx.add_window_view(|_, _| Rows(state.clone()));
        cx.run_until_parked();
        let view = state.read_with(cx, |state, _| state.list.viewport_bounds());
        // The last row ends at the foot, less the padding there.
        let foot = view.bottom() - px(8.);
        assert_eq!(cx.debug_bounds("row-1").unwrap().bottom(), foot);
        assert_eq!(cx.debug_bounds("row-0").unwrap().bottom(), foot - px(40.));
        state.read_with(cx, |state, _| assert!(!state.is_scrolled_up() && state.top_row() == 0));

        state.update(cx, |state, cx| state.splice(2..2, 1, cx));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("row-2").unwrap().bottom(), foot);
        assert_eq!(cx.debug_bounds("row-0").unwrap().bottom(), foot - px(80.));
    }

    /// At the end of a long chat, the row on top is the first one in view,
    /// for the date over it.
    #[gpui::test]
    fn the_end_knows_its_top_row(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let state = cx.new(|cx| ScrollerState::new(50, cx));
        let (_, cx) = cx.add_window_view(|_, _| Rows(state.clone()));
        cx.run_until_parked();
        let view = state.read_with(cx, |state, _| state.list.viewport_bounds().size.height);
        let in_view = ((view - px(8.)) / px(40.)).ceil() as usize;
        assert_eq!(state.read_with(cx, |state, _| state.top_row()), 50 - in_view);

        // Scrolled up and back down again: the same.
        state.update(cx, |state, cx| state.scroll_to_item(10, cx));
        cx.run_until_parked();
        assert_eq!(state.read_with(cx, |state, _| (state.top_row(), state.is_scrolled_up())), (10, true));
        state.update(cx, |state, cx| state.scroll_to_end(cx));
        cx.run_until_parked();
        assert_eq!(state.read_with(cx, |state, _| (state.top_row(), state.is_scrolled_up())), (50 - in_view, false));
    }

    /// A fling's momentum stops at the end it ran into; the next gesture,
    /// a pause, and a wheel, scroll as usual.
    #[test]
    fn a_fling_stops_at_the_end_it_ran_into() {
        let start = Instant::now();
        let at = |frame: u64| start + Duration::from_millis(8 * frame);
        let fling = Fling::default();
        let (fling, passes) = fling.packet(TouchPhase::Started, 0., false, at(0));
        assert!(passes);
        let (fling, passes) = fling.packet(TouchPhase::Moved, 30., false, at(1));
        assert!(passes && !fling.lifted);
        // At the top with the fingers down: the drag stretches the edge.
        let (fling, passes) = fling.packet(TouchPhase::Moved, 30., true, at(2));
        assert!(passes && !fling.spent);
        let (fling, passes) = fling.packet(TouchPhase::Ended, 0., false, at(3));
        assert!(passes && fling.lifted);
        // Momentum scrolls until it reaches the top; that packet bounces it.
        let (fling, passes) = fling.packet(TouchPhase::Moved, 40., false, at(4));
        assert!(passes && !fling.spent);
        let (fling, passes) = fling.packet(TouchPhase::Moved, 35., true, at(5));
        assert!(passes && fling.spent);
        // The rest is dropped, even once older rows make room above.
        let (spent, passes) = fling.packet(TouchPhase::Moved, 30., false, at(6));
        assert!(!passes);
        // A new gesture scrolls again, and so does anything after a pause.
        assert!(spent.packet(TouchPhase::Started, 0., false, at(7)).1);
        assert!(spent.packet(TouchPhase::Moved, 5., false, at(7) + STREAM_GAP).1);

        // A wheel never lifts: at the top or not, it goes on.
        let (wheel, passes) = Fling::default().packet(TouchPhase::Moved, 20., true, at(0));
        assert!(passes && !wheel.lifted && !wheel.spent);
    }
}
