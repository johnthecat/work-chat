//! The main window opens where it was last left, at the size it had
//! (`Settings::window`).

use std::time::Duration;

use gpui::{App, Bounds, Context, Subscription, Task, Window, WindowBounds, point, px, size};
use work_chat_core::settings::WindowPlacement;

/// The size the window first opens at.
const DEFAULT_SIZE: (f32, f32) = (1280., 820.);
/// A move or resize is saved once the window rests this long.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// Where to open the window: where it was, if that is still on a screen
/// (one may have been unplugged since); else centered, at its last size.
pub fn initial(minimum: (f32, f32), cx: &App) -> WindowBounds {
    let Some(placement) = crate::settings::get(cx).window else {
        return WindowBounds::Windowed(Bounds::centered(None, size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)), cx));
    };
    let saved = to_bounds(placement, minimum);
    let on_screen = cx.displays().iter().any(|display| display.bounds().intersects(&saved.get_bounds()));
    if on_screen { saved } else { WindowBounds::Windowed(Bounds::centered(None, saved.get_bounds().size, cx)) }
}

/// Saves the window's place whenever it moves or is resized, once it rests.
pub fn watch<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Subscription {
    let mut save: Option<Task<()>> = None;
    cx.observe_window_bounds(window, move |_, window, cx| {
        let placement = to_placement(window.window_bounds());
        // The save waiting from the last change is dropped, so cancelled.
        save.replace(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            cx.update(|cx| {
                if crate::settings::get(cx).window != Some(placement) {
                    crate::settings::update(cx, |settings| settings.window = Some(placement));
                }
            });
        }));
    })
}

fn to_placement(bounds: WindowBounds) -> WindowPlacement {
    let (restore, maximized) = match bounds {
        WindowBounds::Windowed(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) => (bounds, true),
    };
    WindowPlacement {
        x: f32::from(restore.origin.x).round() as i32,
        y: f32::from(restore.origin.y).round() as i32,
        width: f32::from(restore.size.width).round() as u32,
        height: f32::from(restore.size.height).round() as u32,
        maximized,
    }
}

/// No smaller than `minimum`, which the window can't be made.
fn to_bounds(placement: WindowPlacement, minimum: (f32, f32)) -> WindowBounds {
    let bounds = Bounds::new(
        point(px(placement.x as f32), px(placement.y as f32)),
        size(px((placement.width as f32).max(minimum.0)), px((placement.height as f32).max(minimum.1))),
    );
    if placement.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, WindowBounds, point, px, size};
    use work_chat_core::settings::WindowPlacement;

    use super::{to_bounds, to_placement};

    #[test]
    fn a_placement_opens_where_it_was_saved() {
        let bounds = Bounds::new(point(px(-1200.), px(40.)), size(px(900.), px(700.)));
        for saved in [WindowBounds::Windowed(bounds), WindowBounds::Maximized(bounds)] {
            assert_eq!(to_bounds(to_placement(saved), (480., 480.)), saved);
        }
        // Full screen opens back as the window it was.
        assert_eq!(
            to_bounds(to_placement(WindowBounds::Fullscreen(bounds)), (480., 480.)),
            WindowBounds::Windowed(bounds)
        );
    }

    #[test]
    fn a_placement_is_no_smaller_than_the_window_can_be() {
        let tiny = WindowPlacement { x: 0, y: 0, width: 100, height: 900, maximized: false };
        assert_eq!(to_bounds(tiny, (480., 480.)).get_bounds().size, size(px(480.), px(900.)));
    }
}
