//! The one shape every dialog takes over the window. While a modal is open
//! nothing beneath it can be reached:
//!
//! - the pointer: its dimmed layer covers the window and takes every press,
//!   hover and scroll, so nothing under it highlights, scrolls or clicks;
//! - focus: it is held inside the topmost modal (Tab cycles there, and
//!   focus that slips out is brought back), so typing never lands below;
//! - shortcuts: the window-wide ones (search, find, switching chats,
//!   settings) do nothing until it closes.
//!
//! It closes with its close button, Escape, or a press on the dimmed area.
//! Built on gpui-base's dialog layer, which paints it above everything else,
//! traps Tab and turns Escape into its close.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui::{
    AnyElement, App, Context, DefiniteLength, ElementId, Entity, EventEmitter, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit_assets::IconName as Lucide;

use super::{FindInChat, FocusSearch, NextChat, OpenSettings, PreviousChat};
use crate::theme::TextScale as _;
use crate::{motion, theme};

type Close = Rc<dyn Fn(&mut Window, &mut App)>;

/// A close handler that emits `event` from the view that owns the modal.
pub fn emit<V, E>(cx: &Context<V>, event: impl Fn() -> E + 'static) -> impl Fn(&mut Window, &mut App) + 'static
where
    V: EventEmitter<E> + 'static,
    E: 'static,
{
    let view = cx.entity().downgrade();
    move |_, cx| {
        view.update(cx, |_, cx| cx.emit(event())).ok();
    }
}

/// A close handler that calls `f` on the view that owns the modal.
pub fn call<V: 'static>(
    cx: &Context<V>,
    f: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let view = cx.entity().downgrade();
    move |window, cx| {
        view.update(cx, |this, cx| f(this, window, cx)).ok();
    }
}

#[derive(IntoElement)]
pub struct Modal {
    id: SharedString,
    on_close: Close,
    title: Option<SharedString>,
    icon: Option<Lucide>,
    header: Vec<AnyElement>,
    focus: Option<FocusHandle>,
    width: Pixels,
    height: Option<DefiniteLength>,
    max_height: Option<DefiniteLength>,
    scroll: bool,
    bare: bool,
    backdrop_closes: bool,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    list: Option<AnyElement>,
    footer: Option<AnyElement>,
}

impl Modal {
    /// A dialog card in the middle of the window. `on_close` runs for the
    /// close button, Escape and a press on the dimmed area.
    pub fn new(id: impl Into<SharedString>, on_close: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        // The body's usual spacing; a dialog's own styles refine it. (Its
        // bottom depends on what follows it.)
        let mut body = div().px_4().gap_3();
        let style = body.style().clone();
        Self {
            id: id.into(),
            on_close: Rc::new(on_close),
            title: None,
            icon: None,
            header: Vec::new(),
            focus: None,
            width: px(440.),
            height: None,
            max_height: None,
            scroll: false,
            bare: false,
            backdrop_closes: true,
            style,
            children: Vec::new(),
            list: None,
            footer: None,
        }
    }

    /// The heading, beside the close button. Also the dialog's name for
    /// accessibility clients.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// An icon before the title.
    pub fn icon(mut self, icon: Lucide) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Something shown in the header between the title and the close
    /// button, such as a spinner.
    pub fn header_child(mut self, child: impl IntoElement) -> Self {
        self.header.push(child.into_any_element());
        self
    }

    /// Where focus goes when it opens, and goes back to if it slips out.
    /// By default the modal itself, where Escape still works.
    pub fn focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// A fixed height (never more than the window allows): with a
    /// [`list`](Self::list), the dialog then keeps its size while the list
    /// fills or empties.
    pub fn height(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = Some(height.into());
        self
    }

    pub fn max_height(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.max_height = Some(height.into());
        self
    }

    /// Rows under the body, across the card's whole width, scrolling when
    /// there are more than fit; the rest of the dialog keeps its size.
    pub fn list(mut self, rows: impl IntoElement) -> Self {
        self.list = Some(rows.into_any_element());
        self
    }

    /// What went wrong, if anything, in red under the content so far.
    pub fn error(self, error: Option<impl Into<SharedString>>) -> Self {
        match error {
            Some(error) => self.child(div().text_small().text_color(theme::danger()).child(error.into())),
            None => self,
        }
    }

    /// What closes the dialog's content, such as its buttons: last, below
    /// the list.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    /// Scroll the body when it is taller than the card may be.
    pub fn scrollable(mut self) -> Self {
        self.scroll = true;
        self
    }

    /// A press on the dimmed area leaves it open: for what must not be
    /// lost to a stray click (a recovery key shown once).
    pub fn keep_on_backdrop_press(mut self) -> Self {
        self.backdrop_closes = false;
        self
    }

    /// No dimmed layer, card or header: the content covers the window and
    /// draws its own (the media viewer). Escape still closes it.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }
}

/// The body: what is under the header.
impl Styled for Modal {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Modal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id.clone();
        let host = window.use_keyed_state(part(&id, "modal-focus"), cx, |_, cx| cx.focus_handle());
        let host = host.read(cx).clone();
        let order = window.use_keyed_state(part(&id, "modal-order"), cx, |_, _| Opened::next());
        let (layer, topmost) = Stack::place(&order, cx);
        if topmost {
            // Once this frame is on screen, so that what the dialog focused
            // while drawing counts as inside it.
            let (host, target) = (host.clone(), self.focus.clone().unwrap_or_else(|| host.clone()));
            window.defer(cx, move |window, cx| {
                if !host.contains_focused(window, cx) {
                    target.focus(window, cx);
                }
            });
        }

        let close = self.on_close.clone();
        let title = self.title.clone();
        let content = if self.bare {
            div().id(id.clone()).absolute().inset_0().occlude().children(self.children).into_any_element()
        } else {
            self.card()
        };
        let mut layer = gpui_base::Dialog::new(cx)
            .focus_handle(host)
            .layer(layer, topmost)
            .on_cancel(move |_, window, cx| {
                close(window, cx);
                false
            })
            .child(motion::fade_in(part(&id, "modal-fade"), motion::SOFT, div().absolute().inset_0().child(content)))
            // Below the app's own title bar, off macOS, which keeps moving
            // and closing the window.
            .when(!cfg!(target_os = "macos"), |layer| {
                let title_bar = gpui_component::TITLE_BAR_HEIGHT;
                layer.top(title_bar).h(window.viewport_size().height - title_bar)
            });
        if let Some(title) = title {
            layer = layer.accessibility_label(title);
        }
        // Out of the flow, so it never moves what it is drawn beside. Its
        // listeners sit on the path of everything focused inside the modal.
        div()
            .absolute()
            .size_0()
            .on_action(|_: &FocusSearch, _, _| {})
            .on_action(|_: &FindInChat, _, _| {})
            .on_action(|_: &PreviousChat, _, _| {})
            .on_action(|_: &NextChat, _, _| {})
            .on_action(|_: &OpenSettings, _, _| {})
            .child(layer)
    }
}

impl Modal {
    fn card(self) -> AnyElement {
        let close = self.on_close.clone();
        let backdrop_close = self.backdrop_closes.then(|| self.on_close.clone());
        let close_button = Button::new(part(&self.id, "close"))
            .ghost()
            .small()
            .icon(Icon::new(Lucide::X).size(px(18.)))
            .on_click(move |_, window, cx| close(window, cx));
        let header = h_flex()
            .flex_none()
            .gap_2()
            .pl_4()
            .pr_2()
            .pt_2()
            .pb_1()
            .min_h(px(48.))
            .children(self.icon.map(|icon| Icon::new(icon).size(px(20.)).text_color(theme::link())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_title()
                    .font_weight(FontWeight::SEMIBOLD)
                    .children(self.title.clone()),
            )
            .children(self.header)
            .child(close_button);
        // Each part is as tall as what it holds; when the card reaches its
        // greatest height, the list shrinks and scrolls (or, without one,
        // the body, if it may). `flex_1` would size them from nothing,
        // and the content would spill out of a card sized by it.
        let list = self
            .list
            .map(|rows| div().id(part(&self.id, "list")).flex_auto().min_h_0().overflow_y_scroll().child(rows));
        let mut body = v_flex().id(part(&self.id, "body"));
        body = match &list {
            Some(_) => body.flex_none(),
            None => body.flex_auto().min_h_0(),
        };
        if self.scroll {
            body = body.overflow_y_scroll();
        }
        let followed = list.is_some() || self.footer.is_some();
        // A dialog that is only a list has no body above it.
        let body = (!self.children.is_empty()).then(|| {
            body.pb(if followed { px(12.) } else { px(16.) }).children(self.children).refine_style(&self.style)
        });
        let footer = self
            .footer
            .map(|footer| div().flex_none().px_4().pb_4().when(list.is_some(), |footer| footer.pt_3()).child(footer));
        let list_ends = list.is_some() && footer.is_none();
        let card = v_flex()
            .id(part(&self.id, "card"))
            .w(self.width)
            .max_w(gpui::relative(0.9))
            .when_some(self.height, |card, height| card.h(height))
            .max_h(self.max_height.unwrap_or(gpui::relative(0.9)))
            .map(theme::card)
            // Presses on the card stay on it, away from the dimmed area.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .children(body)
            .children(list)
            .children(footer)
            // Rows that end the card stop short of its rounded corners.
            .when(list_ends, |card| card.pb_2());
        div()
            .id(part(&self.id, "backdrop"))
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::scrim())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                if let Some(close) = &backdrop_close {
                    close(window, cx);
                }
            })
            .child(card)
            .into_any_element()
    }
}

/// The id of one of a modal’s parts.
/// A paragraph of a dialog's body.
pub fn text(content: impl Into<SharedString>) -> gpui::Div {
    div().text_body().line_height(px(20.)).child(content.into())
}

/// A spinner beside what is being waited for.
pub fn waiting(message: impl Into<SharedString>) -> gpui::Div {
    h_flex()
        .gap_3()
        .py_2()
        .child(gpui_component::spinner::Spinner::new())
        .child(div().text_small().text_color(theme::text_muted()).child(message.into()))
}

fn part(id: &SharedString, name: &str) -> ElementId {
    ElementId::Name(format!("{id}-{name}").into())
}

/// When a modal opened: the newest one is on top.
struct Opened(u64);

impl Opened {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The modals open in any window. A modal's entry goes with its state,
/// which lives only while the modal is drawn.
#[derive(Default)]
struct Stack(RefCell<Vec<WeakEntity<Opened>>>);

impl gpui::Global for Stack {}

impl Stack {
    /// Notes `modal` as open. Returns how many open modals are older,
    /// which sets how high it paints, and whether it is the newest.
    fn place(modal: &Entity<Opened>, cx: &mut App) -> (usize, bool) {
        let stack = cx.default_global::<Stack>();
        let mut open = stack.0.borrow_mut();
        let weak = modal.downgrade();
        if !open.contains(&weak) {
            open.push(weak);
        }
        let open_now: Vec<Entity<Opened>> = open.iter().filter_map(WeakEntity::upgrade).collect();
        *open = open_now.iter().map(Entity::downgrade).collect();
        drop(open);
        let mine = modal.read(cx).0;
        let older = open_now.iter().filter(|opened| opened.read(cx).0 < mine).count();
        (older, older + 1 == open_now.len())
    }
}
