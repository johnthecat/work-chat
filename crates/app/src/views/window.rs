//! The app's windows: how each opens, and the frame each draws around its
//! content.
//!
//! On macOS the window buttons sit over the content and the app moves the
//! window by its top strip and headers ([`drag`]). Elsewhere the frame draws a
//! title bar, which moves the window and holds its buttons (Windows, and Linux
//! desktops that leave the decorations to the app). The main window opens
//! where it was last left ([`place`]). Menus and tips are windows of their own
//! ([`super::float`]).

pub mod drag;
pub mod place;

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyView, App, AppContext as _, Bounds, DispatchPhase, Entity, IntoElement, ParentElement as _, Pixels, Point,
    Render, SharedString, Size, Styled as _, Task, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions,
    div, prelude::FluentBuilder as _,
};
use gpui_component::{Root, TITLE_BAR_HEIGHT, TitleBar, v_flex};

use crate::theme::{self, TextScale as _};

/// How far down a window's content starts clear of the window buttons, on
/// macOS where they sit over it. Elsewhere the frame's title bar holds them.
pub const BUTTONS_INSET: f32 = if cfg!(target_os = "macos") { 38. } else { 8. };

/// A window of the app's, drawn in its [`Frame`]: titled `title` in the
/// system's window lists, at `bounds`, never smaller than `minimum`.
pub fn options(title: &str, bounds: WindowBounds, minimum: Size<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions { title: Some(title.to_owned().into()), ..TitleBar::title_bar_options() }),
        app_id: Some(crate::APP_ID.to_owned()),
        window_min_size: Some(minimum),
        // On macOS the app moves the window from its top strip itself
        // (drag); off macOS this does nothing.
        app_owns_titlebar_drag: true,
        ..Default::default()
    }
}

/// `size`, centred over `parent`.
pub fn centred_over(parent: &Window, size: Size<Pixels>) -> WindowBounds {
    WindowBounds::Windowed(Bounds::centered_at(parent.bounds().center(), size))
}

/// The library's root over a window's view, which its dialogs, menus and
/// inputs need, with the type scale's body size for all text; the rem size
/// stays the library's, for spacing.
pub fn root(view: impl Into<AnyView>, window: &mut Window, cx: &mut gpui::Context<Root>) -> Root {
    Root::new(view, window, cx).text_size(theme::font::BODY)
}

/// Open a window over the view `build` makes.
pub fn open<V: Render + 'static>(
    options: WindowOptions,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<Root>>> {
    cx.open_window(options, move |window, cx| {
        let view = build(window, cx);
        cx.new(|cx| root(view, window, cx))
    })
}

/// What every window draws around its content: the top strip that moves it,
/// its title bar off macOS, and the menus and tips over it. Kept by the
/// window's view, one per window.
#[derive(Default)]
pub struct Frame {
    /// Where the window was when the button went down (see `drag_guard`).
    pressed_at: Rc<Cell<Option<Point<Pixels>>>>,
}

impl Frame {
    /// `content` in the frame, under the title bar (off macOS) titled `title`.
    pub fn render(
        &self,
        title: impl Into<SharedString>,
        content: impl IntoElement,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Div {
        v_flex()
            .size_full()
            .bg(theme::chat_bg())
            .text_color(theme::text())
            .child(drag_guard(self.pressed_at.clone()))
            .child(drag::mover())
            .child(super::float::layer(window, cx))
            // The top strip, where the system's title bar would be: under
            // everything, so what's drawn there takes the press first.
            .child(div().absolute().top_0().left_0().right_0().h(TITLE_BAR_HEIGHT).child(drag::area()))
            .when(!cfg!(target_os = "macos"), |this| {
                this.child(
                    TitleBar::new()
                        .bg(theme::rail_bg())
                        .border_b_1()
                        .border_color(theme::divider())
                        .child(div().text_small().text_color(theme::text_muted()).child(title.into())),
                )
            })
            .child(div().relative().flex_1().min_h_0().w_full().child(content))
    }
}

/// Keeps dragging the window from clicking. The window's top strip moves it
/// (on macOS, where the window buttons sit over the content), and the window
/// moves with the pointer: the release lands on what the press did, such as
/// a back button, and would click it. A release after the window moved goes
/// nowhere. Painted first, so its listeners go before everything else's.
fn drag_guard(pressed_at: Rc<Cell<Option<Point<Pixels>>>>) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let pressed = pressed_at.clone();
            window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Capture {
                    pressed.set(Some(window.bounds().origin));
                }
            });
            window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && pressed_at.take().is_some_and(|origin| origin != window.bounds().origin)
                {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_0()
}
