//! Moving the window by its headers, on macOS, where the window buttons
//! sit over the content: the top strip and every header under it.
//!
//! A press there that nothing else took (a button or a text field prevents
//! the default) moves the window as soon as the pointer moves; released in
//! place it was a click; pressed twice it zooms or minimizes, as the system
//! settings say. Whatever is drawn over it (a dialog) keeps it.
//!
//! The app moves the window itself. The system's title bar drag
//! (`app_owns_titlebar_drag` turns it off) waits to tell a double click
//! from a drag and misses short ones, and a move handed to the system from
//! here (`performWindowDragWithEvent`) mostly ends before it begins.

use gpui::{DispatchPhase, IntoElement, Styled as _};

/// Makes what it fills move the window. Put it first in a `relative`
/// element, under its other children.
pub fn area() -> impl IntoElement {
    gpui::canvas(
        |bounds, window, _| {
            cfg!(target_os = "macos").then(|| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal))
        },
        |_, hitbox, window, _| {
            let Some(hitbox) = hitbox else { return };
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, _| {
                if phase != DispatchPhase::Bubble
                    || event.button != gpui::MouseButton::Left
                    || !hitbox.is_hovered(window)
                    || window.default_prevented()
                {
                    return;
                }
                if event.click_count == 2 {
                    window.titlebar_double_click();
                } else {
                    press::hold();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Moves the window with the pointer after a press on an [`area`], until
/// the release. Once per window, anywhere.
pub fn mover() -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|event: &gpui::MouseMoveEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    if event.pressed_button == Some(gpui::MouseButton::Left) {
                        press::follow();
                    } else {
                        press::drop();
                    }
                }
            });
            window.on_mouse_event(|_: &gpui::MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    press::drop();
                }
            });
        },
    )
    .absolute()
    .size_0()
}

#[cfg(target_os = "macos")]
mod press {
    use std::cell::RefCell;

    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{NSApplication, NSEvent, NSScreen, NSWindow};
    use objc2_foundation::{NSPoint, NSRect};

    /// How far the pointer goes before the window follows: a click's
    /// tremble stays a click.
    const SLOP: f64 = 1.;

    /// A press on a drag area: its window, where the pointer and the
    /// window were (screen points), and whether the window follows yet.
    struct Press {
        window: Retained<NSWindow>,
        pointer: NSPoint,
        origin: NSPoint,
        moving: bool,
    }

    thread_local! {
        static PRESS: RefCell<Option<Press>> = const { RefCell::new(None) };
    }

    /// Notes the press being handled now.
    pub fn hold() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let window = NSApplication::sharedApplication(mtm).currentEvent().and_then(|event| event.window(mtm));
        PRESS.set(window.map(|window| Press {
            origin: window.frame().origin,
            pointer: NSEvent::mouseLocation(),
            moving: false,
            window,
        }));
    }

    /// Puts the window where the press put it, as far from the pointer as
    /// it was; not under the menu bar of the screen the pointer is on.
    pub fn follow() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        PRESS.with_borrow_mut(|press| {
            let Some(press) = press else { return };
            let pointer = NSEvent::mouseLocation();
            let (dx, dy) = (pointer.x - press.pointer.x, pointer.y - press.pointer.y);
            if !press.moving && dx.hypot(dy) < SLOP {
                return;
            }
            press.moving = true;
            let frame = NSRect::new(NSPoint::new(press.origin.x + dx, press.origin.y + dy), press.window.frame().size);
            let screen = NSScreen::screens(mtm).into_iter().find(|screen| {
                let area = screen.frame();
                (area.origin.x..area.origin.x + area.size.width).contains(&pointer.x)
                    && (area.origin.y..area.origin.y + area.size.height).contains(&pointer.y)
            });
            let frame = press.window.constrainFrameRect_toScreen(frame, screen.as_deref());
            press.window.setFrameOrigin(frame.origin);
        });
    }

    pub fn drop() {
        PRESS.set(None);
    }
}

#[cfg(not(target_os = "macos"))]
mod press {
    pub fn hold() {}
    pub fn follow() {}
    pub fn drop() {}
}
