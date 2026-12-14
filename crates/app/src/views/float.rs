//! Floating surfaces: menus and tooltips in borderless windows of their own,
//! over everything, so they can reach past the app window. Each is placed
//! against the screen it opens on, flipped or slid to stay on it, like the
//! system's own menus.
//!
//! A surface is laid out once in its window, out of sight, to learn its
//! size; the next moment its own window opens at that size where it fits.
//! macOS places it natively; elsewhere gpui does, in desktop coordinates,
//! and on Wayland, where apps can't place windows, the compositor does,
//! next to the app window.
//!
//! Menus take the keyboard and close on a press anywhere else, on Escape,
//! or when the app goes to the background. The press that closes one only
//! closes it, as with the system's menus. A menu's row can open a submenu
//! beside it (`submenu`), a floating menu of its own, to any depth; the
//! keyboard stays with the first menu. Tooltips follow the pointer and take
//! no input.

use std::{cell::Cell, collections::HashMap, rc::Rc, time::Duration};

use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, DismissEvent, ElementId, Entity, EntityId,
    FocusHandle, Focusable as _, Global, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent, SharedString, Styled as _, Subscription,
    Task, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowKind, WindowOptions, anchored,
    canvas, deferred, div, point, px, size,
};
use gpui_base::POPUP_PRIORITY;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, ThemeStyled as _, h_flex,
    menu::{PopupMenu, PopupMenuItem},
};

use crate::theme::TextScale as _;

/// Room around a surface in its window, for its shadow.
const MARGIN: f32 = 10.;
/// Between a surface and what it opens from.
const GAP: f32 = 4.;
/// How long the pointer rests on something before its tooltip shows.
const TIP_DELAY: Duration = Duration::from_millis(500);
/// How wide a surface may lay out while it is measured.
const MEASURE_WIDTH: f32 = 2000.;
/// A menu's own padding: a submenu's first row lines up with the row that
/// opened it.
const MENU_PADDING: f32 = 4.;
/// How long a menu's window may be inactive before the menus close, for
/// the pointer to move to another menu (a submenu's window takes the press
/// that clicks its row).
const HANDOVER: Duration = Duration::from_millis(60);

/// Where a surface goes, in its window's coordinates. Each falls back to
/// the other side, and slides, when it would leave the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Its top left corner at the point (a context menu); `lift` higher,
    /// for what goes over the point (a message's reactions).
    At { point: Point<Pixels>, lift: Pixels },
    /// Under the rectangle, their left edges in line (a dropdown).
    Below(Bounds<Pixels>),
    /// Over the rectangle, their left edges in line (a menu at the bottom).
    Above(Bounds<Pixels>),
    /// Right of the rectangle, their tops in line (a submenu); left of it
    /// when that side is short of room.
    Beside(Bounds<Pixels>),
}

impl Place {
    /// The same place with its coordinates moved by `shift`.
    fn moved(self, shift: impl Fn(Point<Pixels>) -> Point<Pixels>) -> Self {
        let rect = |anchor: Bounds<Pixels>| Bounds::new(shift(anchor.origin), anchor.size);
        match self {
            Self::At { point, lift } => Self::At { point: shift(point), lift },
            Self::Below(anchor) => Self::Below(rect(anchor)),
            Self::Above(anchor) => Self::Above(rect(anchor)),
            Self::Beside(anchor) => Self::Beside(rect(anchor)),
        }
    }

    /// A point of the place, to find the screen it is on.
    fn probe(self) -> Point<Pixels> {
        match self {
            Self::At { point, .. } => point,
            Self::Below(anchor) | Self::Above(anchor) | Self::Beside(anchor) => anchor.origin,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Takes the keyboard; a press anywhere else closes it.
    Menu,
    /// Opened from a menu's row; goes with that menu.
    Submenu,
    Tip,
}

impl Kind {
    fn is_menu(self) -> bool {
        matches!(self, Self::Menu | Self::Submenu)
    }
}

/// A surface's size, once laid out.
type Measured = Rc<Cell<Option<gpui::Size<Pixels>>>>;

/// Draws a surface; called in each window it shows in.
pub type Content = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct Pending {
    id: u64,
    kind: Kind,
    /// The menu in it, if it is a menu.
    menu: Option<EntityId>,
    parent: AnyWindowHandle,
    place: Place,
    content: Content,
    /// The surface's size, once laid out.
    size: Measured,
    focus: Option<FocusHandle>,
    /// Re-draws the surface when what it shows changes.
    watch: Option<Watch>,
    keep: Vec<Subscription>,
}

impl Pending {
    /// A surface with no menu, focus, watch or subscriptions.
    fn new(id: u64, kind: Kind, parent: AnyWindowHandle, place: Place, content: Content) -> Self {
        Self {
            id,
            kind,
            menu: None,
            parent,
            place,
            content,
            size: Rc::default(),
            focus: None,
            watch: None,
            keep: Vec::new(),
        }
    }
}

/// Draws `menu` as a floating surface's content.
fn menu_content(menu: &Entity<PopupMenu>) -> Content {
    let menu = menu.clone();
    Rc::new(move |_: &mut Window, _: &mut App| menu_element(&menu).into_any_element())
}

/// Subscribes the surface's window to what it shows.
pub type Watch = Rc<dyn Fn(&mut Window, &mut Context<FloatView>) -> Subscription>;

struct Open {
    id: u64,
    kind: Kind,
    menu: Option<EntityId>,
    parent: AnyWindowHandle,
    /// Once gpui has opened it.
    window: Option<AnyWindowHandle>,
    _keep: Vec<Subscription>,
}

/// A tooltip waiting to show, or showing.
struct Tip {
    text: SharedString,
    window: AnyWindowHandle,
    shown: Option<u64>,
    _wait: Option<Task<()>>,
}

#[derive(Default)]
struct Floats {
    next: u64,
    pending: Vec<Pending>,
    open: Vec<Open>,
    tip: Option<Tip>,
    /// A press closed a menu over this window: the press stays with the
    /// layer until it is released.
    pressed: Option<AnyWindowHandle>,
    /// Where each menu was last drawn, in each window it was drawn in
    /// (`menu_element`): a menu's window holds more than the menu.
    menu_bounds: HashMap<(AnyWindowHandle, EntityId), Bounds<Pixels>>,
}

impl Global for Floats {}

fn floats(cx: &mut App) -> &mut Floats {
    cx.default_global::<Floats>()
}

/// Whether a menu (not a submenu: those open over menus) is open, or
/// opening, over `window`.
fn menu_over(window: AnyWindowHandle, cx: &App) -> bool {
    cx.try_global::<Floats>().is_some_and(|floats| {
        floats.pending.iter().any(|p| p.kind == Kind::Menu && p.parent == window)
            || floats.open.iter().any(|o| o.kind == Kind::Menu && o.parent == window)
    })
}

/// Opens `menu` as a floating menu at `place`. Other menus close first.
pub fn menu(
    place: Place,
    build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
    window: &mut Window,
    cx: &mut App,
) {
    let menu = PopupMenu::build(window, cx, build);
    if menu.read(cx).is_empty() {
        return;
    }
    open_menu(place, menu_content(&menu), &menu, None, window, cx);
}

/// Opens `content` as a floating menu at `place`, with `menu` in it taking
/// the keyboard; it closes when `menu` does. `watch` re-draws it when what
/// it shows changes.
pub fn open_menu(
    place: Place,
    content: Content,
    menu: &Entity<PopupMenu>,
    watch: Option<Watch>,
    window: &mut Window,
    cx: &mut App,
) {
    close_menus(cx);
    hide_tip(cx);
    let id = next_id(cx);
    let dismissed = cx.subscribe(menu, move |_, _: &DismissEvent, cx| close(id, cx));
    let focus = Some(menu.focus_handle(cx));
    floats(cx).pending.push(Pending {
        menu: Some(menu.entity_id()),
        focus,
        watch,
        keep: vec![dismissed],
        ..Pending::new(id, Kind::Menu, window.window_handle(), place, content)
    });
    window.refresh();
}

fn next_id(cx: &mut App) -> u64 {
    let floats = floats(cx);
    floats.next += 1;
    floats.next
}

/// Builds a menu's items, as the library's menus do.
pub trait MenuBuilder: Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {}
impl<F: Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static> MenuBuilder for F {}

/// Menus on a right click, floating: in place of the library's
/// `context_menu`, which stays inside the window.
pub trait ContextMenuExt: InteractiveElement + Sized {
    /// A right click opens `build`'s menu at the pointer.
    fn float_context_menu(self, build: impl MenuBuilder) -> Self {
        let build = Rc::new(build);
        self.on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            let (build, point) = (build.clone(), event.position);
            // In the next frame, as the library's: the press settles focus.
            window.defer(cx, move |window, cx| {
                menu(Place::At { point, lift: px(0.) }, move |menu, window, cx| build(menu, window, cx), window, cx);
            });
        })
    }
}

impl<E: InteractiveElement> ContextMenuExt for E {}

/// `trigger` opening `build`'s menu on a press, floating under it (or over
/// it, `upward`): in place of the library's `dropdown_menu`.
pub fn dropdown(
    id: impl Into<ElementId>,
    trigger: impl IntoElement,
    upward: bool,
    build: impl MenuBuilder,
) -> gpui::Stateful<gpui::Div> {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let build = Rc::new(build);
    let measure = {
        let bounds = bounds.clone();
        canvas(move |at, _, _| bounds.set(at), |_, _, _, _| {}).absolute().inset_0()
    };
    div().id(id).relative().child(trigger).child(measure).capture_any_mouse_down(move |event, window, cx| {
        if event.button != MouseButton::Left {
            return;
        }
        let anchor = bounds.get();
        let place = if upward { Place::Above(anchor) } else { Place::Below(anchor) };
        let build = build.clone();
        menu(place, move |menu, window, cx| build(menu, window, cx), window, cx);
    })
}

/// A row of a floating menu showing `label`, that opens `build`'s menu
/// beside it when the pointer comes to it, or on a press. The submenu
/// closes when the pointer goes to another row, and with its menu; when an
/// item of it is chosen, every menu closes.
pub fn submenu(
    label: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    build: impl MenuBuilder,
) -> PopupMenuItem {
    let row = Rc::new(Cell::new(Bounds::default()));
    let open = Rc::new(Cell::new(None::<u64>));
    let build = Rc::new(build);
    PopupMenuItem::element(move |window, cx| {
        let (row, open, build) = (row.clone(), open.clone(), build.clone());
        let opener = {
            let (row, open, build) = (row.clone(), open.clone(), build.clone());
            move |window: &mut Window, cx: &mut App| open_submenu(row.get(), &open, build.clone(), window, cx)
        };
        let watcher = canvas(
            {
                let row = row.clone();
                move |bounds, _, _| row.set(bounds)
            },
            move |_, _, window, _| {
                let opener = opener.clone();
                let row = row.clone();
                // The whole row, padding and icon included, between the
                // menu's edges.
                let in_row = move |position: Point<Pixels>, window: &Window, cx: &App| {
                    let menu = menu_box(window, cx);
                    let row = row.get();
                    position.x >= menu.left()
                        && position.x < menu.right()
                        && position.y >= row.top() - px(MENU_PADDING)
                        && position.y < row.bottom() + px(MENU_PADDING)
                };
                let (in_row_press, opener_press) = (in_row.clone(), opener.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if !phase.bubble() {
                        return;
                    }
                    if in_row(event.position, window, cx) {
                        opener(window, cx);
                    } else if menu_box(window, cx).contains(&event.position)
                        && let Some(id) = open.take()
                    {
                        close(id, cx);
                    }
                });
                // The press is the row's: the menu would take it as a
                // choice, and close.
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture && in_row_press(event.position, window, cx) {
                        cx.stop_propagation();
                        opener_press(window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        h_flex()
            .relative()
            .w_full()
            .gap_2()
            .child(label(window, cx))
            .child(Icon::new(IconName::ChevronRight).size_4().text_color(cx.theme().muted_foreground))
            .child(watcher)
            .into_any_element()
    })
}

/// `menu` as a floating surface draws it, keeping where it is.
pub fn menu_element(menu: &Entity<PopupMenu>) -> impl IntoElement + use<> {
    let key = menu.entity_id();
    div().relative().child(menu.clone()).child(
        canvas(
            move |bounds, window, cx| {
                floats(cx).menu_bounds.insert((window.window_handle(), key), bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

/// The menu in a menu's window, which may hold more (a message's
/// reactions); the window inside the room for its shadow until it is drawn.
fn menu_box(window: &Window, cx: &App) -> Bounds<Pixels> {
    let handle = window.window_handle();
    let drawn = cx.try_global::<Floats>().and_then(|floats| {
        let menu = floats.open.iter().find(|open| open.window == Some(handle))?.menu?;
        floats.menu_bounds.get(&(handle, menu)).copied()
    });
    drawn.unwrap_or_else(|| {
        let viewport = window.viewport_size();
        let margin = px(MARGIN);
        Bounds::new(point(margin, margin), size(viewport.width - margin * 2., viewport.height - margin * 2.))
    })
}

/// Opens a submenu beside `row`, unless it is open.
fn open_submenu(
    row: Bounds<Pixels>,
    open: &Rc<Cell<Option<u64>>>,
    build: Rc<dyn MenuBuilder>,
    window: &mut Window,
    cx: &mut App,
) {
    let alive = |id: u64, cx: &App| {
        cx.try_global::<Floats>()
            .is_some_and(|floats| floats.pending.iter().any(|p| p.id == id) || floats.open.iter().any(|o| o.id == id))
    };
    if open.get().is_some_and(|id| alive(id, cx)) {
        return;
    }
    let menu = PopupMenu::build(window, cx, move |menu, window, cx| build(menu, window, cx));
    if menu.read(cx).is_empty() {
        return;
    }
    let id = next_id(cx);
    open.set(Some(id));
    // An item chosen there closes every menu.
    let dismissed = cx.subscribe(&menu, |_, _: &DismissEvent, cx| close_menus(cx));
    let content = menu_content(&menu);
    let menu_box = menu_box(window, cx);
    let anchor =
        Bounds::new(point(menu_box.left(), row.top() - px(MENU_PADDING)), size(menu_box.size.width, row.size.height));
    floats(cx).pending.push(Pending {
        menu: Some(menu.entity_id()),
        keep: vec![dismissed],
        ..Pending::new(id, Kind::Submenu, window.window_handle(), Place::Beside(anchor), content)
    });
    window.refresh();
}

/// Closes every open menu.
pub fn close_menus(cx: &mut App) {
    let floats = floats(cx);
    let pending = floats.pending.iter().filter(|p| p.kind.is_menu()).map(|p| p.id);
    let open = floats.open.iter().filter(|o| o.kind.is_menu()).map(|o| o.id);
    let ids: Vec<u64> = pending.chain(open).collect();
    for id in ids {
        close(id, cx);
    }
}

fn close(id: u64, cx: &mut App) {
    let floats = floats(cx);
    if let Some(at) = floats.pending.iter().position(|p| p.id == id) {
        let pending = floats.pending.remove(at);
        pending.parent.update(cx, |_, window, _| window.refresh()).ok();
        return;
    }
    let Some(at) = floats.open.iter().position(|o| o.id == id) else { return };
    let open = floats.open.remove(at);
    if let Some(menu) = open.menu {
        floats.menu_bounds.retain(|(_, drawn), _| *drawn != menu);
    }
    if floats.tip.as_ref().is_some_and(|tip| tip.shown == Some(id)) {
        floats.tip = None;
    }
    open.parent.update(cx, |_, window, _| window.refresh()).ok();
    // Not while the window may be the one being updated. A window still
    // opening is removed once it is there (`attach`).
    cx.defer(move |cx| {
        if let Some(window) = open.window {
            window.update(cx, |_, window, _| window.remove_window()).ok();
        }
        drop(open);
    });
}

/// Runs `f` in the window a floating surface opened from, when `window` is
/// one (as in a menu's item handlers), or else in `window`: what an item
/// does belongs to the app window, not to the menu that is closing.
pub fn in_parent(window: &mut Window, cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    let parent_of = |handle: AnyWindowHandle, cx: &App| {
        cx.try_global::<Floats>()
            .and_then(|floats| floats.open.iter().find(|open| open.window == Some(handle)).map(|open| open.parent))
    };
    // A submenu's menu is a surface too: up to the app window.
    let mut app_window = None;
    let mut handle = window.window_handle();
    while let Some(parent) = parent_of(handle, cx) {
        app_window = Some(parent);
        handle = parent;
    }
    match app_window {
        Some(parent) => cx.defer(move |cx| {
            parent.update(cx, |_, window, cx| f(window, cx)).ok();
        }),
        None => f(window, cx),
    }
}

/// A hover handler that shows `text` in a tooltip once the pointer rests:
/// `.on_hover(float::tip("Search"))`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let text = text.into();
    move |hovered, window, cx| {
        if *hovered {
            wait_tip(text.clone(), window, cx);
        } else if cx.try_global::<Floats>().and_then(|floats| floats.tip.as_ref()).is_some_and(|tip| tip.text == text) {
            hide_tip(cx);
        }
    }
}

fn wait_tip(text: SharedString, window: &mut Window, cx: &mut App) {
    hide_tip(cx);
    if menu_over(window.window_handle(), cx) {
        return;
    }
    let wait = window.spawn(cx, {
        let text = text.clone();
        async move |cx| {
            cx.background_executor().timer(TIP_DELAY).await;
            cx.update(|window, cx| show_tip(text, window, cx)).ok();
        }
    });
    floats(cx).tip = Some(Tip { text, window: window.window_handle(), shown: None, _wait: Some(wait) });
}

fn show_tip(text: SharedString, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    if !floats(cx).tip.as_ref().is_some_and(|tip| tip.text == text && tip.window == handle) {
        return;
    }
    let id = next_id(cx);
    let mouse = window.mouse_position();
    // Under the pointer, clear of its arrow.
    let place = Place::Below(Bounds::new(mouse, size(px(1.), px(18.))));
    let label = text.clone();
    let content: Content = Rc::new(move |_, cx| {
        div().px_2().py_1().max_w(px(320.)).text_small().popover_style(cx).child(label.clone()).into_any_element()
    });
    let floats = floats(cx);
    if let Some(tip) = floats.tip.as_mut() {
        tip.shown = Some(id);
        tip._wait = None;
    }
    floats.pending.push(Pending::new(id, Kind::Tip, handle, place, content));
    window.refresh();
}

fn hide_tip(cx: &mut App) {
    if let Some(tip) = cx.try_global::<Floats>().and_then(|floats| floats.tip.as_ref()) {
        let shown = tip.shown;
        floats(cx).tip = None;
        if let Some(id) = shown {
            close(id, cx);
        }
    }
}

/// Goes in each app window: lays out the surfaces opening over it, and while
/// a menu is open, takes the press that closes it.
pub fn layer(window: &mut Window, cx: &mut App) -> impl IntoElement {
    let handle = window.window_handle();
    let measuring: Vec<(u64, Content, Measured)> = cx.try_global::<Floats>().map_or_default(|floats| {
        floats
            .pending
            .iter()
            .filter(|p| p.parent == handle)
            .map(|p| (p.id, p.content.clone(), p.size.clone()))
            .collect()
    });
    let blocking = menu_over(handle, cx) || cx.try_global::<Floats>().is_some_and(|f| f.pressed == Some(handle));
    let mut layer = div().absolute().top_0().left_0().size_0();
    for (id, content, measured) in measuring {
        // Far out of sight, as wide as it likes.
        layer = layer.child(
            div().absolute().left(px(-4. * MEASURE_WIDTH)).top_0().w(px(MEASURE_WIDTH)).flex().items_start().child(
                div().relative().child(content(window, cx)).child(
                    canvas(
                        move |bounds, window, cx| {
                            measured.set(Some(bounds.size));
                            window.defer(cx, move |window, cx| realize(id, window, cx));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                ),
            ),
        );
    }
    // Tooltips go on a press or a scroll anywhere in the window; the press
    // that closed a menu ends with its release, wherever that is.
    layer = layer.child(
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(|_: &MouseDownEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        hide_tip(cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && cx.try_global::<Floats>().is_some_and(|f| f.pressed == Some(handle))
                    {
                        floats(cx).pressed = None;
                        window.refresh();
                    }
                });
                window.on_mouse_event(|_: &ScrollEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        hide_tip(cx);
                    }
                });
            },
        )
        .size_0(),
    );
    if blocking {
        let viewport = window.viewport_size();
        let blocker = div()
            .id("float-blocker")
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_any_mouse_down(move |_: &MouseDownEvent, window, cx| {
                floats(cx).pressed = Some(handle);
                close_menus(cx);
                window.refresh();
            });
        layer =
            layer.child(deferred(anchored().position(Point::default()).child(blocker)).with_priority(POPUP_PRIORITY));
    }
    layer
}

/// Opens the window of a surface laid out over `window`.
fn realize(id: u64, window: &mut Window, cx: &mut App) {
    let all = floats(cx);
    let Some(at) = all.pending.iter().position(|p| p.id == id) else { return };
    let Some(content_size) = all.pending[at].size.get() else { return };
    let pending = all.pending.remove(at);
    let size = size(content_size.width.ceil(), content_size.height.ceil());
    let margin = px(MARGIN);
    let outer = gpui::Size { width: size.width + margin * 2., height: size.height + margin * 2. };
    let kind = pending.kind;

    #[cfg(target_os = "macos")]
    let frame = mac::frame(window, pending.place, size, margin);
    #[cfg(not(target_os = "macos"))]
    let (bounds, display_id) = desktop_bounds(window, pending.place, size, margin, cx);

    let options = |kind_of_window: WindowKind, bounds: Bounds<Pixels>, display_id| WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: kind == Kind::Menu,
        show: true,
        kind: kind_of_window,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id,
        window_background: WindowBackgroundAppearance::Transparent,
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some(crate::APP_ID.to_owned()),
        ..Default::default()
    };
    let parent = pending.parent;
    let build = {
        let content = pending.content.clone();
        let focus = pending.focus.clone();
        let watch = pending.watch.clone();
        move |window: &mut Window, cx: &mut App| {
            #[cfg(target_os = "macos")]
            if let Some(frame) = frame {
                mac::place(window, frame, kind == Kind::Tip);
            }
            if let Some(focus) = &focus {
                focus.focus(window, cx);
            }
            let view = cx.new(|cx| FloatView::new(kind, content, margin, watch, window, cx));
            // The library paints the theme's background over the whole window;
            // here only the surface itself is drawn, on the desktop.
            cx.new(|cx| super::window::root(view, window, cx).bg(gpui::transparent_black()).rounded(px(0.)))
        }
    };

    // Built by whichever opening succeeds.
    let build: Build = Rc::new(std::cell::RefCell::new(Some(Box::new(build))));
    #[cfg(target_os = "macos")]
    let opening = {
        let first = cx
            .open_window(options(WindowKind::PopUp, Bounds::new(point(px(0.), px(0.)), outer), None), builder(&build));
        cx.spawn(async move |_| first.await)
    };
    #[cfg(not(target_os = "macos"))]
    let opening = {
        // Wayland places popups itself, next to the app window; elsewhere
        // that kind is refused and the window goes where it is put.
        let anchored = popup_options(parent, pending.place, margin);
        let first = cx.open_window(
            options(WindowKind::AnchoredPopup(anchored), Bounds::new(point(px(0.), px(0.)), outer), None),
            builder(&build),
        );
        let fallback = options(WindowKind::PopUp, bounds, display_id);
        let second = builder(&build);
        cx.spawn(async move |cx| match first.await {
            Ok(handle) => Ok(handle),
            Err(_) => cx.update(|cx| cx.open_window(fallback, second)).await,
        })
    };
    floats(cx).open.push(Open { id, kind, menu: pending.menu, parent, window: None, _keep: pending.keep });
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| attach(id, opened.map(Into::into), cx));
    })
    .detach();
    window.refresh();
}

type Build = Rc<std::cell::RefCell<Option<Box<dyn FnOnce(&mut Window, &mut App) -> Entity<gpui_component::Root>>>>>;

/// The root of a surface's window, from `build`, for one of the ways of
/// opening it.
fn builder(build: &Build) -> impl FnOnce(&mut Window, &mut App) -> Entity<gpui_component::Root> + 'static {
    let build = build.clone();
    move |window, cx| (build.borrow_mut().take().expect("built once"))(window, cx)
}

/// Keeps the window gpui opened for `id`, or removes it if the surface
/// closed meanwhile.
fn attach(id: u64, opened: anyhow::Result<AnyWindowHandle>, cx: &mut App) {
    let open = floats(cx).open.iter_mut().find(|open| open.id == id);
    match (opened, open) {
        (Ok(window), Some(open)) => open.window = Some(window),
        (Ok(window), None) => {
            window.update(cx, |_, window, _| window.remove_window()).ok();
        }
        (Err(error), _) => {
            tracing::warn!("opening a floating window failed: {error:#}");
            floats(cx).open.retain(|open| open.id != id);
        }
    }
}

/// Whether `window` is a floating surface's.
pub fn is_float(window: AnyWindowHandle, cx: &App) -> bool {
    cx.try_global::<Floats>().is_some_and(|floats| floats.open.iter().any(|open| open.window == Some(window)))
}

/// Closes the surfaces over a window that closed.
pub fn init(cx: &mut App) {
    cx.on_window_closed(|cx, closed| {
        let ids: Vec<u64> = cx.try_global::<Floats>().map_or_default(|floats| {
            let pending = floats.pending.iter().filter(|p| p.parent.window_id() == closed).map(|p| p.id);
            let open = floats.open.iter().filter(|open| open.parent.window_id() == closed).map(|open| open.id);
            pending.chain(open).collect()
        });
        for id in ids {
            close(id, cx);
        }
    })
    .detach();
}

/// The window of a floating surface.
pub struct FloatView {
    content: Content,
    margin: Pixels,
    /// Menus close when the app's menus stop having the active window, once
    /// this one has had it.
    was_active: bool,
    _subscriptions: Vec<Subscription>,
}

impl FloatView {
    fn new(
        kind: Kind,
        content: Content,
        margin: Pixels,
        watch: Option<Watch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        if kind.is_menu() {
            subscriptions.push(cx.observe_window_activation(window, move |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    this.was_active = true;
                } else if this.was_active {
                    // Unless another of the menus takes over: a press in a
                    // submenu makes its window the active one.
                    cx.spawn(async move |_, cx| {
                        cx.background_executor().timer(HANDOVER).await;
                        cx.update(|cx| {
                            if !cx.active_window().is_some_and(|window| is_float(window, cx)) {
                                close_menus(cx);
                            }
                        });
                    })
                    .detach();
                }
            }));
        }
        if let Some(watch) = watch {
            subscriptions.push(watch(window, cx));
        }
        Self { content, margin, was_active: false, _subscriptions: subscriptions }
    }
}

impl Render for FloatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A menu's submenus are laid out here before they open.
        div().id("float").size_full().p(self.margin).child((self.content)(window, cx)).child(layer(window, cx))
    }
}

/// Where a surface of `size` goes for `place`, its anchor already in the
/// coordinates of `area`, the part of the screen it may cover: the top left
/// corner of the surface.
fn place(size: gpui::Size<Pixels>, place: Place, area: Bounds<Pixels>) -> Point<Pixels> {
    let (w, h) = (size.width, size.height);
    let (left, right, top, bottom) = (area.left(), area.right(), area.top(), area.bottom());
    let (x, y) = match place {
        Place::At { point, lift } => {
            // Right of the point, or left of it; under it, or over it.
            let x = if point.x + w <= right { point.x } else { point.x - w };
            let y = if point.y - lift + h <= bottom { point.y - lift } else { point.y - h };
            (x, y)
        }
        Place::Beside(anchor) => {
            let x = if anchor.right() + px(GAP) + w <= right || anchor.left() - px(GAP) - w < left {
                anchor.right() + px(GAP)
            } else {
                anchor.left() - px(GAP) - w
            };
            (x, anchor.top())
        }
        Place::Below(anchor) | Place::Above(anchor) => {
            let below = anchor.bottom() + px(GAP);
            let above = anchor.top() - px(GAP) - h;
            let fits_below = below + h <= bottom;
            let fits_above = above >= top;
            let y = match place {
                Place::Below(_) if fits_below || !fits_above => below,
                Place::Above(_) if !fits_above && fits_below => below,
                _ => above,
            };
            (anchor.left(), y)
        }
    };
    // Slid onto the screen; a surface larger than it keeps its top left.
    let x = x.min(right - w).max(left);
    let y = y.min(bottom - h).max(top);
    point(x, y)
}

/// The window's bounds in desktop coordinates, and its display: off macOS,
/// where gpui gives windows and displays in one space.
#[cfg(not(target_os = "macos"))]
fn desktop_bounds(
    window: &Window,
    place_at: Place,
    size: gpui::Size<Pixels>,
    margin: Pixels,
    cx: &App,
) -> (Bounds<Pixels>, Option<gpui::DisplayId>) {
    let origin = window.bounds().origin;
    let shift = |p: Point<Pixels>| point(p.x + origin.x, p.y + origin.y);
    let at = place_at.moved(shift);
    let probe = at.probe();
    let display =
        cx.displays().into_iter().find(|display| display.bounds().contains(&probe)).or_else(|| window.display(cx));
    let area = display.as_ref().map_or_else(|| window.bounds(), |display| display.visible_bounds());
    let top_left = place(size, at, area);
    let bounds = Bounds::new(
        point(top_left.x - margin, top_left.y - margin),
        gpui::Size { width: size.width + margin * 2., height: size.height + margin * 2. },
    );
    (bounds, display.map(|display| display.id()))
}

/// Where the compositor is to put the window, for platforms that place
/// popups themselves (Wayland).
#[cfg(not(target_os = "macos"))]
fn popup_options(parent: AnyWindowHandle, place_at: Place, margin: Pixels) -> gpui::popup::PopupOptions {
    use gpui::popup::{PopupAnchor, PopupConstraintAdjustment, PopupGravity};
    let (anchor_rect, anchor, gravity, offset) = match place_at {
        Place::At { point: at, lift } => (
            Bounds::new(at, size(px(1.), px(1.))),
            PopupAnchor::TopLeft,
            PopupGravity::BottomRight,
            point(-margin, -lift - margin),
        ),
        Place::Below(rect) => {
            (rect, PopupAnchor::BottomLeft, PopupGravity::BottomRight, point(-margin, px(GAP) - margin))
        }
        Place::Above(rect) => (rect, PopupAnchor::TopLeft, PopupGravity::TopRight, point(-margin, margin - px(GAP))),
        Place::Beside(rect) => {
            (rect, PopupAnchor::TopRight, PopupGravity::BottomRight, point(px(GAP) - margin, -margin))
        }
    };
    gpui::popup::PopupOptions {
        parent,
        anchor_rect,
        anchor,
        gravity,
        constraint_adjustment: PopupConstraintAdjustment::all(),
        offset,
        // A grab must come with the press that opens it, and these open a
        // moment later: the layer closes them instead.
        grab: false,
    }
}

#[cfg(target_os = "macos")]
mod mac {
    //! macOS: AppKit's coordinates, measured up from the bottom of the main
    //! screen, turned over (y down) for placing, and back.

    use gpui::{Bounds, Pixels, Window, point, px};
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{NSScreen, NSView, NSWindow};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::Place;

    fn native(window: &Window) -> Option<(Retained<NSView>, Retained<NSWindow>)> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
        // SAFETY: gpui's window handle is its NSView, alive as the window is.
        let view: Retained<NSView> = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }?;
        let ns_window = view.window()?;
        Some((view, ns_window))
    }

    fn turned(rect: NSRect) -> Bounds<Pixels> {
        Bounds::new(
            point(px(rect.origin.x as f32), px(-(rect.origin.y + rect.size.height) as f32)),
            gpui::size(px(rect.size.width as f32), px(rect.size.height as f32)),
        )
    }

    /// The window frame for a surface of `size` at `place` in `window`, in
    /// AppKit's coordinates, on the screen the place is on.
    pub fn frame(window: &Window, place: Place, size: gpui::Size<Pixels>, margin: Pixels) -> Option<NSRect> {
        let mtm = MainThreadMarker::new()?;
        let (view, ns_window) = native(window)?;
        let on_screen = ns_window.convertRectToScreen(view.convertRect_toView(view.bounds(), None));
        let view_top = on_screen.origin.y + on_screen.size.height;
        // Window coordinates to turned screen coordinates.
        let shift = |p: gpui::Point<Pixels>| point(px(on_screen.origin.x as f32) + p.x, p.y - px(view_top as f32));
        let at = place.moved(shift);
        let probe = at.probe();
        let probe = NSPoint::new(probe.x.as_f32() as f64, -(probe.y.as_f32() as f64));
        let screen = NSScreen::screens(mtm)
            .iter()
            .find(|screen| {
                let frame = screen.frame();
                probe.x >= frame.origin.x
                    && probe.x < frame.origin.x + frame.size.width
                    && probe.y > frame.origin.y
                    && probe.y <= frame.origin.y + frame.size.height
            })
            .or_else(|| ns_window.screen())?;
        let area = turned(screen.visibleFrame());
        let top_left = super::place(size, at, area);
        let (w, h) = ((size.width + margin * 2.).as_f32() as f64, (size.height + margin * 2.).as_f32() as f64);
        let x = (top_left.x - margin).as_f32() as f64;
        let top = -((top_left.y - margin).as_f32() as f64);
        Some(NSRect::new(NSPoint::new(x, top - h), NSSize::new(w, h)))
    }

    /// Puts the surface's window at `frame`; a tooltip lets the pointer
    /// through. The surface draws its own shadow.
    pub fn place(window: &Window, frame: NSRect, passive: bool) {
        let Some((_, ns_window)) = native(window) else { return };
        ns_window.setHasShadow(false);
        ns_window.setFrame_display(frame, true);
        if passive {
            ns_window.setIgnoresMouseEvents(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};

    use super::{GAP, Place, place};

    fn area() -> Bounds<gpui::Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(800.)))
    }

    #[test]
    fn a_context_menu_opens_right_and_under_the_point() {
        let at = Place::At { point: point(px(100.), px(100.)), lift: px(0.) };
        assert_eq!(place(size(px(200.), px(300.)), at, area()), point(px(100.), px(100.)));
    }

    #[test]
    fn near_an_edge_it_turns_to_the_other_side() {
        let at = Place::At { point: point(px(900.), px(700.)), lift: px(0.) };
        assert_eq!(place(size(px(200.), px(300.)), at, area()), point(px(700.), px(400.)));
    }

    #[test]
    fn what_goes_over_the_point_is_lifted() {
        let at = Place::At { point: point(px(100.), px(100.)), lift: px(40.) };
        assert_eq!(place(size(px(200.), px(300.)), at, area()), point(px(100.), px(60.)));
    }

    #[test]
    fn a_dropdown_goes_under_its_button_or_over_it() {
        let button = Bounds::new(point(px(50.), px(100.)), size(px(30.), px(30.)));
        let menu = size(px(200.), px(100.));
        assert_eq!(place(menu, Place::Below(button), area()), point(px(50.), px(130.) + px(GAP)));
        let low = Bounds::new(point(px(50.), px(750.)), size(px(30.), px(30.)));
        assert_eq!(place(menu, Place::Below(low), area()), point(px(50.), px(650.) - px(GAP)));
        assert_eq!(place(menu, Place::Above(low), area()), point(px(50.), px(650.) - px(GAP)));
        assert_eq!(place(menu, Place::Above(button), area()), point(px(50.), px(130.) + px(GAP)));
    }

    #[test]
    fn a_submenu_goes_beside_its_menu_or_on_the_other_side() {
        let menu = Bounds::new(point(px(100.), px(100.)), size(px(200.), px(30.)));
        let sub = size(px(250.), px(200.));
        assert_eq!(place(sub, Place::Beside(menu), area()), point(px(300.) + px(GAP), px(100.)));
        let right = Bounds::new(point(px(700.), px(700.)), size(px(200.), px(30.)));
        assert_eq!(place(sub, Place::Beside(right), area()), point(px(450.) - px(GAP), px(600.)));
    }

    #[test]
    fn it_slides_to_stay_on_the_screen() {
        let button = Bounds::new(point(px(950.), px(100.)), size(px(30.), px(30.)));
        assert_eq!(place(size(px(200.), px(100.)), Place::Below(button), area()).x, px(800.));
        let offset = Bounds::new(point(px(-500.), px(0.)), size(px(1000.), px(800.)));
        let at = Place::At { point: point(px(-600.), px(10.)), lift: px(0.) };
        assert_eq!(place(size(px(50.), px(50.)), at, offset).x, px(-500.));
    }

    /// An absolutely placed element sized to its parent is pinned to it.
    /// Without an inset it goes where it would have flowed, after its
    /// siblings: a canvas measuring a button then reports the box under it,
    /// and the button's menu opens a button's height too low.
    #[test]
    fn overlays_are_pinned_to_their_parent() {
        let absolute = regex::Regex::new(r"\.absolute\(\)((?:\s*\.\w+\([^()]*\))*)").unwrap();
        let mut unpinned = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let code = std::fs::read_to_string(&path).unwrap();
                    for found in absolute.captures_iter(&code) {
                        let chain: String = found[1].split_whitespace().collect();
                        let full = ["size_full", "w_full", "h_full"].iter().any(|s| chain.contains(s));
                        let pinned = ["inset_0", "top", "bottom", "left", "right"].iter().any(|s| chain.contains(s));
                        if full && !pinned {
                            let line = code[..found.get(0).unwrap().start()].lines().count();
                            unpinned.push(format!("{}:{line}", path.display()));
                        }
                    }
                }
            }
        }
        assert!(unpinned.is_empty(), "use .inset_0() (or set its edges): {unpinned:?}");
    }
}
