// No console window beside the app on Windows (release builds; a debug
// build keeps it for the logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// The SDK's futures nest deep: working out the layout of one that awaits
// them (creating a poll) passes the default limit of 128.
#![recursion_limit = "256"]

// First: its `t!` macro is used by every module after it.
#[macro_use]
mod i18n;
mod apca;
mod assets;
mod audio;
#[cfg(feature = "demo")]
mod bench;
mod clipboard;
#[cfg(feature = "demo")]
mod demo;
mod downloads;
mod external;
mod format;
mod link_previews;
mod location;
mod logs;
mod mcp;
mod media;
mod motion;
mod notify;
mod oklch;
mod playback;
mod runtime;
mod settings;
mod summary;
mod theme;
mod update;
mod video;
mod views;

use gpui::{App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size};
use views::window;

/// The app’s name, for the system. A development (debug) build says so, to
/// tell it from an installed copy running beside it.
pub const APP_NAME: &str = if cfg!(debug_assertions) { "Work Chat (dev)" } else { "Work Chat" };

/// The app’s id on Linux: the Wayland app id and the name of its desktop
/// file (packaging/linux), which the desktop uses for the window’s icon and
/// names in permission prompts. (macOS takes the bundle identifier from the
/// bundle.)
pub const APP_ID: &str = "dev.workchat.WorkChat";

fn main() {
    // Never message content, names or tokens: see logs.rs.
    logs::init();

    if work_chat_core::migrate_from_old_name() == work_chat_core::Migration::OldAppRunning {
        tracing::info!("the app is running under its old name");
        already_running();
        return;
    }
    // Restarted by an update: the old copy may still be quitting, holding
    // the lock for a moment.
    let relaunched = std::env::args().any(|arg| arg == work_chat_core::update::RELAUNCH_ARG);
    let _instance = match lock_instance(relaunched) {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            tracing::info!("another copy of the app is running");
            already_running();
            return;
        }
        Err(error) => {
            // Better to run than not, if the lock itself fails (as on some
            // network home folders). The stores then take the SDK's own
            // locks between processes (`store::instance_locked`).
            tracing::warn!("could not take the app lock: {error:#}");
            None
        }
    };

    // The demo starts from the same state on every run.
    #[cfg(feature = "demo")]
    work_chat_core::demo::reset();

    // Decrypted files left over from a crash.
    work_chat_core::wipe_opened_files();

    let tokio = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("failed to start the tokio runtime");
    let handle = tokio.handle().clone();

    let application = gpui_platform::application().with_assets(assets::AppAssets);
    // The Dock icon, clicked while the app is hidden, brings it back.
    #[cfg(target_os = "macos")]
    application.on_reopen(|cx| cx.activate(true));
    application.run(move |cx: &mut App| {
        runtime::init(handle, cx);
        gpui_component::init(cx);
        settings::init(cx);
        i18n::init(settings::get(cx).language.as_deref());
        motion::init();
        media::MediaCache::init(cx);
        playback::Playback::init(cx);
        link_previews::LinkPreviews::init(cx);
        downloads::Downloads::init(cx);
        notify::init(cx);
        mcp::init(cx);
        theme::apply(settings::get(cx).theme, cx);
        views::bind_keys(cx);
        views::set_menus(cx);
        update::init(cx);

        cx.on_app_quit(|_| async {
            work_chat_core::wipe_opened_files();
        })
        .detach();

        // Narrow enough for one column beside the rail: the chat list, a
        // chat or its info (views::layout).
        let minimum = (480., 480.);
        let bounds = window::place::initial(minimum, cx);
        // Screenshots are all the same size.
        #[cfg(feature = "demo")]
        let bounds = demo::window_bounds(cx).unwrap_or(bounds);
        let options = window::options(APP_NAME, bounds, size(px(minimum.0), px(minimum.1)));
        let main = window::open(
            options,
            |window, cx| {
                // "System" follows light and dark mode as it changes.
                window
                    .observe_window_appearance(|_, cx| {
                        let choice = settings::get(cx).theme;
                        if choice == work_chat_core::settings::ThemeChoice::System {
                            theme::apply(choice, cx);
                        }
                    })
                    .detach();
                let app = cx.new(|cx| views::AppView::new(window, cx));
                // On macOS closing the window only hides the app, as Mac apps
                // do: it keeps syncing and notifying until it is quit. A video
                // open in the viewer closes, rather than play on unseen.
                #[cfg(target_os = "macos")]
                window.on_window_should_close(cx, {
                    let app = app.downgrade();
                    move |_, cx| {
                        app.update(cx, |app, cx| app.window_closed(cx)).ok();
                        cx.hide();
                        false
                    }
                });
                app
            },
            cx,
        );
        main.detach_and_log_err(cx);
        views::float::init(cx);
        cx.on_window_closed(|cx, _| {
            // Menus and tooltips close with their window.
            if cx.windows().into_iter().all(|window| views::float::is_float(window, cx)) {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });

    drop(tokio);
}

/// The single-instance lock; after an update's restart, waiting up to half
/// a minute for the old copy to let go of it.
fn lock_instance(wait: bool) -> anyhow::Result<Option<std::fs::File>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match work_chat_core::lock_single_instance() {
            Ok(None) if wait && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            other => return other,
        }
    }
}

/// Another copy of the app is running: say so, in a small window, and quit.
fn already_running() {
    gpui_platform::application().with_assets(assets::AppAssets).run(|cx: &mut App| {
        gpui_component::init(cx);
        i18n::init(work_chat_core::settings::Settings::load().language.as_deref());
        theme::apply(work_chat_core::settings::ThemeChoice::System, cx);
        let bounds = Bounds::centered(None, size(px(380.), px(150.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions { title: Some(APP_NAME.into()), ..Default::default() }),
            app_id: Some(APP_ID.to_owned()),
            is_resizable: false,
            ..Default::default()
        };
        window::open(options, |_, cx| cx.new(|_| AlreadyRunning), cx).detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

struct AlreadyRunning;

impl gpui::Render for AlreadyRunning {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        use gpui_component::button::ButtonVariants as _;
        gpui_component::v_flex()
            .size_full()
            .p_6()
            .gap_4()
            .justify_center()
            .bg(theme::chat_bg())
            .text_color(theme::text())
            .child(t!("app-already-open", app = APP_NAME))
            .child(
                gpui_component::h_flex().justify_end().child(
                    gpui_component::button::Button::new("quit")
                        .primary()
                        .label(t!("common-ok"))
                        .on_click(|_, _, cx| cx.quit()),
                ),
            )
    }
}
