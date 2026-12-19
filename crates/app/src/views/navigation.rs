//! A stack of pages, as on a phone: a page pushed slides in from the right
//! over the one under it, which drifts a little to the left and darkens; a
//! page taken off slides back out. A two-finger swipe to the right pulls
//! the top page aside, showing the one under it, and the mouse's back
//! button goes back too.
//!
//! The owner says what the stack holds ([`Navigation::set_pages`]), every
//! frame if it likes; the stack tells from the change whether pages were
//! pushed, taken off, or the top one replaced (which fades in), and moves
//! them. Going back is the owner's to do: the stack only asks, with
//! [`Back`], and slides the page out once the owner has taken it off.

use std::{cell::Cell, rc::Rc, time::Instant};

use gpui::{
    AnyElement, AnyView, BoxShadow, Context, DispatchPhase, EntityId, EventEmitter, HitboxBehavior, IntoElement,
    MouseButton, MouseDownEvent, NavigationDirection, ParentElement as _, Render, ScrollDelta, ScrollEvent,
    StyleRefinement, Styled as _, TouchPhase, Window, canvas, div, point, px,
};

use super::swipe::{Moved, Swipe, Toward};
use crate::{motion, theme};

/// How far a page must be pulled for letting go to take it off.
const BACK_DISTANCE: f32 = 120.;
/// How far the page under a sliding one drifts left, as a share of the
/// stack's width, when the sliding one is fully in.
const PARALLAX: f32 = 0.3;
/// How dark the page under a sliding one gets, when that one is fully in.
const DIM: f32 = 0.2;

/// A page of the stack: a view, drawn again only when it changes if it is
/// cached.
#[derive(Clone)]
pub struct Page {
    view: AnyView,
    cached: bool,
}

impl Page {
    pub fn new(view: impl Into<AnyView>) -> Self {
        Self { view: view.into(), cached: false }
    }

    /// A page drawn again only when its view changes, not with the rest of
    /// the window.
    pub fn cached(view: impl Into<AnyView>) -> Self {
        Self { view: view.into(), cached: true }
    }

    fn id(&self) -> EntityId {
        self.view.entity_id()
    }

    fn element(&self) -> AnyElement {
        match self.cached {
            true => self.view.clone().cached(StyleRefinement::default().size_full()).into_any_element(),
            false => self.view.clone().into_any_element(),
        }
    }
}

/// The user asked to go back: a swipe let go of far enough, or the mouse's
/// back button.
pub struct Back;

enum Change {
    /// The top page slides in, from `from` pixels right of its place.
    In { from: f32 },
    /// The page that was on top slides out past the right edge, from
    /// `from` pixels right of its place.
    Out { page: Page, from: f32 },
    /// A page that replaced the top one fades in.
    Fade,
}

struct Moving {
    change: Change,
    start: Instant,
}

impl Moving {
    fn new(change: Change) -> Self {
        Self { change, start: Instant::now() }
    }
}

#[derive(Default)]
pub struct Navigation {
    /// The pages, the one showing last.
    pages: Vec<Page>,
    moving: Option<Moving>,
    /// The swipe the fingers are making, from touching down until they
    /// next do.
    swipe: Option<Swipe>,
    /// Where a page let go of mid-swipe was, until the owner takes it off:
    /// its slide out starts there.
    released_at: Option<f32>,
    /// The stack's width as of its last layout: how far a page slides.
    width: Rc<Cell<f32>>,
}

impl EventEmitter<Back> for Navigation {}

impl Navigation {
    /// Sets the pages, the one to show last. Pages added on top of the ones
    /// there were slide in, pages taken off the top slide out, and a new
    /// top page in their place fades in.
    pub fn set_pages(&mut self, pages: Vec<Page>, cx: &mut Context<Self>) {
        let ids = |pages: &[Page]| pages.iter().map(Page::id).collect::<Vec<EntityId>>();
        let (old, new) = (ids(&self.pages), ids(&pages));
        if old == new {
            // The same views, perhaps drawn differently (cached or not).
            self.pages = pages;
            return;
        }
        let released = self.released_at.take();
        let change = if old.is_empty() {
            None
        } else if new.len() > old.len() && new.starts_with(&old) {
            Some(Change::In { from: self.width.get() })
        } else if !new.is_empty() && new.len() < old.len() && old.starts_with(&new) {
            self.pages.last().cloned().map(|page| Change::Out { page, from: released.unwrap_or(0.) })
        } else if old.last() != new.last() {
            Some(Change::Fade)
        } else {
            None
        };
        self.moving = change.map(Moving::new);
        self.pages = pages;
        cx.notify();
    }

    /// Whether there is a page under the one showing.
    pub fn can_go_back(&self) -> bool {
        self.pages.len() > 1
    }

    /// A trackpad scroll over the stack. Returns whether the swipe took it,
    /// so nothing under it scrolls.
    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let ScrollDelta::Pixels(delta) = event.delta else { return false };
        match event.touch_phase {
            TouchPhase::Started => {
                // Not while a page is still sliding.
                let can = self.can_go_back() && self.moving.is_none();
                self.swipe = can.then(|| Swipe::new(Toward::Right, BACK_DISTANCE));
                false
            }
            TouchPhase::Moved => {
                // After the fingers lift, the swipe keeps its momentum, which
                // would scroll the page it uncovered sideways.
                let Some(swipe) = self.swipe.as_mut() else { return false };
                let moved = swipe.moved(delta);
                if moved == Moved::Pulled {
                    cx.notify();
                }
                moved.taken()
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.release(event.touch_phase, cx);
                false
            }
        }
    }

    /// The fingers lifted: the page goes if pulled far enough, or eases
    /// back into place.
    fn release(&mut self, phase: TouchPhase, cx: &mut Context<Self>) {
        let Some((from, back)) = self.swipe.as_mut().and_then(|swipe| swipe.release(phase)) else { return };
        if back {
            self.released_at = Some(from);
            cx.emit(Back);
        } else {
            self.moving = Some(Moving::new(Change::In { from }));
        }
        cx.notify();
    }

    /// Hears trackpad swipes and the mouse's back button over the stack,
    /// ahead of the pages in it.
    fn listener(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event({
                    let (view, hitbox) = (view.clone(), hitbox.clone());
                    move |event: &ScrollEvent, phase, window, cx| {
                        // The end comes wherever the pointer is by then.
                        let ended = matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                        if phase != DispatchPhase::Capture || !(ended || hitbox.should_handle_scroll(window)) {
                            return;
                        }
                        if view.update(cx, |this, cx| this.scroll(event, cx)).unwrap_or(false) {
                            cx.stop_propagation();
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    let back = event.button == MouseButton::Navigate(NavigationDirection::Back);
                    if phase == DispatchPhase::Capture && back && hitbox.is_hovered(window) {
                        view.update(cx, |_, cx| cx.emit(Back)).ok();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

impl Render for Navigation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A page let go of that the owner kept goes back to its place.
        self.released_at = None;
        let width = self.width.get();
        let duration = match self.moving.as_ref().map(|moving| &moving.change) {
            Some(Change::Fade) => motion::QUICK,
            _ => motion::PUSH,
        };
        let progress = self.moving.as_ref().map_or(1., |moving| motion::progress(moving.start, duration, window));
        if progress == 1. {
            self.moving = None;
        }
        let top = self.pages.last().cloned();
        let second = self.pages.len().checked_sub(2).map(|ix| self.pages[ix].clone());
        let pulled = self.swipe.as_ref().and_then(Swipe::pull).map(|pull| pull.min(width));
        // The page that slides, how far right of its place it is, and the
        // page it uncovers.
        let (sliding, under) = match (pulled, self.moving.as_ref().map(|moving| &moving.change)) {
            (Some(pull), _) => (top.clone().map(|top| (top, pull)), second),
            (None, Some(Change::In { from })) => (top.clone().map(|top| (top, from * (1. - progress))), second),
            (None, Some(Change::Out { page, from })) => {
                (Some((page.clone(), from + (width - from) * progress)), top.clone())
            }
            (None, Some(Change::Fade) | None) => (None, None),
        };

        let measure = {
            let width = self.width.clone();
            canvas(move |bounds, _, _| width.set(f32::from(bounds.size.width)), |_, _, _, _| {}).absolute().inset_0()
        };
        let page =
            |page: Page| div().absolute().top_0().bottom_0().w_full().flex().bg(theme::chat_bg()).child(page.element());
        let stack = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(measure)
            .children((self.can_go_back() || self.swipe.is_some()).then(|| self.listener(cx)));
        match sliding {
            Some((view, x)) => {
                // How far in the sliding page is, from 0 (out) to 1 (in).
                let shown = if width > 0. { 1. - (x / width).clamp(0., 1.) } else { 1. };
                let under = under.map(|under| {
                    let dim = div().absolute().inset_0().bg(theme::black().opacity(DIM * shown));
                    page(under).left(px(-PARALLAX * width * shown)).child(dim)
                });
                let shadow = BoxShadow {
                    color: theme::black().opacity(0.25 * shown),
                    offset: point(px(-2.), px(0.)),
                    blur_radius: px(16.),
                    spread_radius: px(0.),
                    inset: false,
                };
                let sliding = page(view).left(px(x)).shadow(vec![shadow]);
                stack.children(under).child(sliding)
            }
            None => stack.children(top.map(|top| page(top).left_0().opacity(progress))),
        }
    }
}
