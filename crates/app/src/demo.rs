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
    /// A screen in a narrow window.
    Narrow(&'static Screen),
    /// The chat list alone.
    List,
}

const SHOTS: &[(&str, Screen)] = &[
    ("home", Screen::List),
    ("chat", Screen::Chat("design")),
    ("group", Screen::Chat("engineering")),
    ("poll", Screen::Chat("launch")),
    ("voice", Screen::Chat("dm-jonas")),
    ("info", Screen::Info("design")),
    ("space", Screen::Space("acme")),
    ("settings", Screen::Settings),
    ("narrow-list", Screen::Narrow(&Screen::List)),
    ("narrow-chat", Screen::Narrow(&Screen::Chat("design"))),
    ("narrow-info", Screen::Narrow(&Screen::Info("design"))),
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
        for (name, screen) in SHOTS {
            let (screen, (width, height)) = match screen {
                Screen::Narrow(screen) => (*screen, NARROW_SIZE),
                screen => (screen, SHOT_SIZE),
            };
            main.update_in(cx, |main, window, cx| {
                window.resize(size(px(width), px(height)));
                // Saved as the choice too, so the settings screen shows it.
                crate::settings::update(cx, |settings| settings.theme = choice);
                crate::theme::apply(choice, cx);
                main.demo_reset(cx);
                match screen {
                    Screen::Chat(slug) => main.demo_open_room(room(slug), cx),
                    Screen::Info(slug) => main.demo_open_room(room(slug), cx),
                    Screen::Space(slug) => main.demo_open_space(room(slug), cx),
                    Screen::Settings => main.open_settings(window, cx),
                    Screen::List | Screen::Narrow(_) => {}
                }
                // In front and focused, so the window buttons show in colour.
                cx.activate(true);
                window.activate_window();
                window.refresh();
            })?;
            // The info panel opens once its chat has.
            if let Screen::Info(slug) = screen {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                main.update_in(cx, |main, window, cx| main.demo_open_info(room(slug), window, cx))?;
            }
            cx.background_executor().timer(SETTLE).await;
            // Settings is a window of its own.
            let settings = match screen {
                Screen::Settings => main.read_with(cx, |main, _| main.demo_settings_window()),
                _ => None,
            };
            let id = match settings {
                Some(settings) => {
                    // In front of the main window, which came forward above.
                    cx.update(|_, cx| settings.update(cx, |_, window, _| window.activate_window()))??;
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    cx.update(|_, cx| settings.update(cx, |_, window, _| window_number(window)))??
                }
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
        }
    }
    Ok(())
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
