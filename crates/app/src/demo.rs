//! The demo build (`--features demo`): signed in to invented chats on a
//! local fake homeserver (work_chat_core::demo). With WORK_CHAT_SHOTS set to
//! a folder, it opens a fixed series of screens in the day and the night
//! look, saves a screenshot of the window for each, and quits:
//! scripts/screenshots.sh.

use std::{path::PathBuf, time::Duration};

use anyhow::Context as _;

use gpui::{App, AppContext as _, AsyncWindowContext, Bounds, Entity, Window, WindowBounds, px, size};
use work_chat_core::{OwnedRoomId, settings::ThemeChoice};

use crate::views::main_view::MainView;

/// The window's size in screenshots, in points (pixels are twice that on
/// a Retina display).
const SHOT_SIZE: (f32, f32) = (1280., 820.);

/// A window too narrow for the list and a chat side by side: the app's
/// smallest width, one column at a time.
const NARROW_SIZE: (f32, f32) = (480., 820.);

/// Room for the list and a chat side by side, not for the info panel too:
/// it goes over the chat, the list staying.
const MEDIUM_SIZE: (f32, f32) = (1000., 820.);

/// How long a screen gets to settle (load pictures, scroll, fade in)
/// before its screenshot.
const SETTLE: Duration = Duration::from_millis(2500);

/// Where screenshots go, when this run takes them.
pub fn shots_dir() -> Option<PathBuf> {
    std::env::var_os("WORK_CHAT_SHOTS").map(PathBuf::from)
}

/// The window's place: the same size on every run when taking screenshots.
pub fn window_bounds(cx: &App) -> Option<WindowBounds> {
    shots_dir()?;
    Some(WindowBounds::Windowed(Bounds::centered(None, size(px(SHOT_SIZE.0), px(SHOT_SIZE.1)), cx)))
}

enum Screen {
    Chat(&'static str),
    /// A chat with its info panel open.
    Info(&'static str),
    Space(&'static str),
    Settings,
    /// The chat list alone.
    List,
    /// A chat's last photo in the viewer, full screen.
    Viewer(&'static str),
}

/// Each screenshot: its name, its screen and the window's size.
const SHOTS: &[(&str, Screen, (f32, f32))] = &[
    ("home", Screen::List, SHOT_SIZE),
    ("chat", Screen::Chat("design"), SHOT_SIZE),
    ("group", Screen::Chat("engineering"), SHOT_SIZE),
    ("poll", Screen::Chat("launch"), SHOT_SIZE),
    ("voice", Screen::Chat("dm-jonas"), SHOT_SIZE),
    ("info", Screen::Info("design"), SHOT_SIZE),
    ("space", Screen::Space("acme"), SHOT_SIZE),
    ("settings", Screen::Settings, SHOT_SIZE),
    ("medium-info", Screen::Info("design"), MEDIUM_SIZE),
    ("narrow-list", Screen::List, NARROW_SIZE),
    ("narrow-chat", Screen::Chat("design"), NARROW_SIZE),
    ("narrow-info", Screen::Info("design"), NARROW_SIZE),
    ("viewer", Screen::Viewer("design"), SHOT_SIZE),
];

fn room(slug: &str) -> OwnedRoomId {
    format!("!{slug}:acme.example").try_into().expect("a valid room ID")
}

/// Take every screenshot into `dir`, then quit.
pub fn shoot(main: Entity<MainView>, dir: PathBuf, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = run(&main, &dir, cx).await {
                eprintln!("screenshots failed: {error:#}");
                std::process::exit(1);
            }
            cx.update(|_, cx| cx.quit()).ok();
        })
        .detach();
}

async fn run(main: &Entity<MainView>, dir: &std::path::Path, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    // Every chat and the space folder loaded, before the first shot.
    for _ in 0..120 {
        if main.read_with(cx, |main, cx| main.demo_ready(cx)) {
            break;
        }
        cx.background_executor().timer(Duration::from_millis(250)).await;
    }
    for (look, choice) in [("night", ThemeChoice::Night), ("day", ThemeChoice::Day)] {
        for (name, screen, (width, height)) in SHOTS {
            main.update_in(cx, |main, window, cx| {
                window.resize(size(px(*width), px(*height)));
                // Saved as the choice too, so the settings screen shows it.
                crate::settings::update(cx, |settings| settings.theme = choice);
                crate::theme::apply(choice, cx);
                main.demo_reset(cx);
                match screen {
                    Screen::Chat(slug) | Screen::Info(slug) | Screen::Viewer(slug) => {
                        main.demo_open_room(room(slug), cx)
                    }
                    Screen::Space(slug) => main.demo_open_space(room(slug), cx),
                    Screen::Settings => main.open_settings(window, cx),
                    Screen::List => {}
                }
                // In front and focused, so the window buttons show in colour.
                cx.activate(true);
                window.activate_window();
                window.refresh();
            })?;
            // The info panel and the viewer open once their chat has.
            if let Screen::Info(_) | Screen::Viewer(_) = screen {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                main.update_in(cx, |main, window, cx| match screen {
                    Screen::Info(slug) => main.demo_open_info(room(slug), window, cx),
                    _ => main.demo_open_viewer(window, cx),
                })?;
            }
            cx.background_executor().timer(SETTLE).await;
            // Settings and the viewer are windows of their own.
            let own_window = match screen {
                Screen::Settings => main.read_with(cx, |main, _| main.demo_settings_window()),
                Screen::Viewer(_) => {
                    Some(main.read_with(cx, |main, _| main.demo_viewer_window()).context("the viewer didn't open")?)
                }
                _ => None,
            };
            let id = match own_window {
                Some(own) if matches!(screen, Screen::Settings) => {
                    // In front of the main window, which came forward above.
                    cx.update(|_, cx| own.update(cx, |_, window, _| window.activate_window()))??;
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    cx.update(|_, cx| own.update(cx, |_, window, _| window_number(window)))??
                }
                Some(own) => cx.update(|_, cx| own.update(cx, |_, window, _| window_number(window)))??,
                None => cx.update(|window, _| window_number(window))?,
            }
            .context("no native window")?;
            let path = dir.join(format!("{look}-{name}.png"));
            let status = cx
                .background_spawn(async move {
                    std::process::Command::new("/usr/sbin/screencapture")
                        .arg("-x")
                        .arg(format!("-l{id}"))
                        .arg(&path)
                        .status()
                })
                .await?;
            anyhow::ensure!(status.success(), "screencapture failed for {look}-{name}");
            println!("saved {look}-{name}.png");
            if let Some(viewer) = own_window.filter(|_| matches!(screen, Screen::Viewer(_))) {
                check_viewer(main, viewer, cx).await?;
            }
        }
    }
    Ok(())
}

/// The viewer covers its display, and goes when the main window comes
/// forward (as by ⌘`, or a notification), handing back the menu bar.
async fn check_viewer(
    main: &Entity<MainView>,
    viewer: gpui::AnyWindowHandle,
    cx: &mut AsyncWindowContext,
) -> anyhow::Result<()> {
    let (bounds, display) = cx.update(|_, cx| {
        viewer.update(cx, |_, window, cx| (window.bounds(), window.display(cx).map(|display| display.bounds())))
    })??;
    let display = display.context("the viewer has no display")?;
    anyhow::ensure!(bounds == display, "the viewer is at {bounds:?}, not over its display at {display:?}");
    let mac = cfg!(target_os = "macos");
    anyhow::ensure!(!mac || menu_bar_hides(), "the menu bar stays over the viewer");
    cx.update(|window, cx| {
        cx.activate(true);
        window.activate_window();
    })?;
    cx.background_executor().timer(Duration::from_millis(500)).await;
    anyhow::ensure!(
        main.read_with(cx, |main, _| main.demo_viewer_window()).is_none(),
        "the viewer stayed open over the main window"
    );
    anyhow::ensure!(!mac || !menu_bar_hides(), "the menu bar stayed hidden after the viewer closed");
    println!("viewer: covered its display, closed as the main window came forward, menu bar back");
    Ok(())
}

/// Whether the app hides the menu bar while in front (macOS).
fn menu_bar_hides() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSApplication, NSApplicationPresentationOptions};
        objc2::MainThreadMarker::new().is_some_and(|mtm| {
            NSApplication::sharedApplication(mtm)
                .presentationOptions()
                .contains(NSApplicationPresentationOptions::AutoHideMenuBar)
        })
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// The window's number in the window server, which screencapture takes.
#[cfg(target_os = "macos")]
fn window_number(window: &Window) -> Option<isize> {
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
    // SAFETY: gpui's window handle is its NSView, alive as the window is.
    let view: Retained<NSView> = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }?;
    Some(view.window()?.windowNumber())
}

#[cfg(not(target_os = "macos"))]
fn window_number(_: &Window) -> Option<isize> {
    None
}
