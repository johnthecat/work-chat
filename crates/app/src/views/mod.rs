//! Screens and panels.
//!
//! ```text
//! AppView ── LoginView
//!         └─ MainView ─┬─ Rail (folders: all chats, people, spaces)
//!                      ├─ the columns that fit, side by side; the rest
//!                      │  are pages of a Navigation stack:
//!                      │    ChatList
//!                      │    ChatView (header, timeline, composer)
//!                      │    ProfilePanel (user or room)
//!                      ├─ media viewer overlay
//!                      └─ verification dialog overlay
//! ```

mod avatar;
mod call;
mod chat;
mod chat_list;
mod composer;
mod devices;
mod edit_dialog;
pub mod float;
mod forward;
mod layout;
mod leave_space;
mod live_share;
mod login;
pub(crate) mod main_view;
mod message;
mod modal;
mod name;
mod navigation;
mod notice;
mod people_picker;
mod profile;
mod qr_login;
mod rail;
mod recovery;
mod resizable;
mod room_menu;
mod room_preview;
mod room_settings;
mod scroller;
pub(crate) mod settings;
mod space_home;
mod swipe;
mod timeline;
pub(crate) mod ui;
mod update;
mod verification;
mod viewer;
pub mod window;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    Window, div,
};
use gpui_component::spinner::Spinner;
use work_chat_core::Session;

use crate::runtime;
use login::{LoggedIn, LoginView};
pub(crate) use main_view::MainView;
use main_view::SignedOut;

/// Ask before an action. `on_ok` runs on `view` if the user agrees and the
/// view still exists; `danger` paints the button red.
#[allow(clippy::too_many_arguments)]
pub fn confirm<T: 'static>(
    window: &mut Window,
    cx: &mut gpui::App,
    view: gpui::WeakEntity<T>,
    title: impl Into<gpui::SharedString>,
    description: impl Into<gpui::SharedString>,
    ok: impl Into<gpui::SharedString>,
    danger: bool,
    on_ok: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    use gpui::prelude::FluentBuilder as _;
    use gpui_component::{WindowExt as _, button::ButtonVariant};
    let (title, description, ok, on_ok) = (title.into(), description.into(), ok.into(), std::rc::Rc::new(on_ok));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (view, on_ok) = (view.clone(), on_ok.clone());
        alert
            .title(title.clone())
            .description(description.clone())
            .confirm()
            // Like every dialog: a close button, and Escape closes it.
            .close_button(true)
            .keyboard(true)
            .ok_text(ok.clone())
            .when(danger, |alert| alert.ok_variant(ButtonVariant::Danger))
            .on_ok(move |_, window, cx| {
                view.update(cx, |this, cx| on_ok(this, window, cx)).ok();
                true
            })
    });
}

gpui::actions!(
    work_chat,
    [
        /// Jump to the search box.
        FocusSearch,
        /// Search in the open chat (or everywhere, with no chat open).
        FindInChat,
        /// Open the chat above the current one.
        PreviousChat,
        /// Open the chat below the current one.
        NextChat,
        /// Open the settings window.
        OpenSettings,
        /// Check for a new version now, in the update dialog.
        CheckForUpdates,
        /// The app menu's standard items (macOS).
        Quit,
        Hide,
        HideOthers,
        ShowAll,
    ]
);

/// Ask for one file; nothing when the user cancels.
fn pick_one_file(cx: &gpui::App, prompt: &str) -> impl Future<Output = Option<std::path::PathBuf>> + use<> {
    let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.to_owned().into()),
    });
    async move { paths.await.ok()?.ok()??.into_iter().next() }
}

/// Ask for an image, then make it the user's photo (no `room_id`) or the
/// room's. `done` gets whether it changed and a notice saying so.
fn change_photo<V: 'static>(
    session: Session,
    room_id: Option<work_chat_core::OwnedRoomId>,
    cx: &mut gpui::Context<V>,
    done: impl FnOnce(&mut V, bool, String, &mut gpui::Context<V>) + 'static,
) {
    let picked = pick_one_file(cx, &t!("app-use-as-photo"));
    cx.spawn(async move |this, cx| {
        let Some(path) = picked.await else { return };
        this.update(cx, |_, cx| {
            let set = async move { session.set_photo(room_id.as_deref(), &path).await };
            runtime::run(cx, set, |this, result, cx| match result {
                Ok(()) => done(this, true, t!("app-photo-changed"), cx),
                Err(error) => done(this, false, t!("app-photo-failed", error = format!("{error:#}")), cx),
            })
            .detach();
        })
        .ok();
    })
    .detach();
}

/// The menu bar. macOS shows it at the top of the screen; elsewhere these
/// are in the settings.
pub fn set_menus(cx: &mut gpui::App) {
    use gpui::{Menu, MenuItem, SystemMenuType};
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    let name = crate::APP_NAME;
    cx.set_menus([Menu::new(name).items([
        MenuItem::action(t!("menu-check-for-updates"), CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action(t!("menu-settings"), OpenSettings),
        MenuItem::separator(),
        MenuItem::os_submenu(t!("menu-services"), SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(t!("menu-hide", app = name), Hide),
        MenuItem::action(t!("menu-hide-others"), HideOthers),
        MenuItem::action(t!("menu-show-all"), ShowAll),
        MenuItem::separator(),
        MenuItem::action(t!("menu-quit", app = name), Quit),
    ])]);
}

/// `key` with the platform's command modifier: cmd on macOS, ctrl
/// elsewhere (where cmd is the Super/Windows key). gpui's `secondary-`
/// would say the same, but `KeyBinding::new` can't parse it.
macro_rules! command {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys(bindings());
}

fn bindings() -> Vec<gpui::KeyBinding> {
    use gpui::KeyBinding;
    let mut bindings = vec![
        KeyBinding::new(command!("k"), FocusSearch, None),
        KeyBinding::new(command!("f"), FindInChat, None),
        KeyBinding::new("alt-up", PreviousChat, None),
        KeyBinding::new("alt-down", NextChat, None),
        KeyBinding::new("ctrl-shift-tab", PreviousChat, None),
        KeyBinding::new("ctrl-tab", NextChat, None),
        KeyBinding::new(command!(","), OpenSettings, None),
        // In the message field the library sends on cmd-enter; there it is
        // a line break, like shift-enter.
        KeyBinding::new(
            command!("enter"),
            gpui_component::input::Enter { secondary: false, shift: true },
            Some("Composer > Input"),
        ),
    ];
    // The app menu's. Elsewhere the window's close button quits, and cmd is
    // the Super/Windows key, which belongs to the desktop.
    if cfg!(target_os = "macos") {
        bindings.extend([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-w", settings::CloseSettings, Some(settings::KEY_CONTEXT)),
        ]);
    }
    bindings
}

/// Top level: restores the saved session, then shows login or the main screen.
pub struct AppView {
    screen: Screen,
    /// Holds keyboard focus when nothing else does, so app-wide shortcuts
    /// still reach us.
    focus: gpui::FocusHandle,
    /// "Check for Updates…", over whichever screen is showing.
    update_dialog: Option<Entity<update::UpdateDialog>>,
    frame: window::Frame,
    _save_place: gpui::Subscription,
}

enum Screen {
    Restoring,
    /// The saved account is there but couldn't be opened (offline before
    /// sync could start, a locked keychain, a full disk).
    RestoreFailed,
    Login(Entity<LoginView>),
    Main(Entity<MainView>),
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            screen: Screen::Restoring,
            focus: cx.focus_handle(),
            update_dialog: None,
            frame: window::Frame::default(),
            _save_place: window::place::watch(window, cx),
        };
        this.restore(window, cx);
        this
    }

    /// Open the saved account, if there is one. One that fails to open is
    /// never swapped for the sign-in screen unasked: signing in again
    /// replaces this computer's copy, keys and all.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "demo")]
        let restore = {
            let bench = crate::bench::out_file().is_some();
            work_chat_core::demo::start(crate::demo::shots_dir().is_none() && !bench, bench)
        };
        #[cfg(not(feature = "demo"))]
        let restore = Session::restore();
        self.screen = Screen::Restoring;
        cx.notify();
        runtime::run_in(window, cx, restore, |this, result, window, cx| match result {
            Ok(Some(session)) => this.show_main(session, window, cx),
            Ok(None) => this.show_login(None, window, cx),
            Err(error) => {
                tracing::error!("could not restore the session: {error:#}");
                this.screen = Screen::RestoreFailed;
                cx.notify();
            }
        })
        .detach();
    }

    fn restore_failed(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::theme::TextScale as _;
        use gpui::FontWeight;
        use gpui_component::{
            button::{Button, ButtonVariants as _},
            v_flex,
        };
        let retry = cx.listener(|this, _, window, cx| this.restore(window, cx));
        let sign_in = cx.listener(|this, _, window, cx| this.show_login(None, window, cx));
        ui::centered(
            v_flex()
                .w(gpui::px(380.))
                .gap_3()
                .child(div().text_title().font_weight(FontWeight::SEMIBOLD).child(t!("restore-failed-title")))
                .child(ui::muted(t!("restore-failed-description")))
                .child(Button::new("restore-retry").primary().label(t!("common-try-again")).on_click(retry))
                .child(Button::new("restore-sign-in").outline().label(t!("restore-failed-sign-in")).on_click(sign_in))
                .child(ui::note(t!("restore-failed-sign-in-note"))),
        )
        .into_any_element()
    }

    fn show_login(&mut self, notice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        crate::mcp::signed_out(cx);
        crate::media::MediaCache::global(cx).update(cx, |cache, cx| cache.set_session(None, cx));
        crate::playback::Playback::global(cx).update(cx, |playback, cx| playback.stop(cx));
        crate::link_previews::LinkPreviews::global(cx).update(cx, |previews, cx| previews.clear(cx));
        crate::downloads::Downloads::global(cx).update(cx, |downloads, cx| downloads.clear(cx));
        let login = cx.new(|cx| LoginView::new(notice, window, cx));
        cx.subscribe_in(&login, window, |this, _, LoggedIn(session), window, cx| {
            this.show_main(session.clone(), window, cx);
        })
        .detach();
        self.screen = Screen::Login(login);
        cx.notify();
    }

    fn show_main(&mut self, session: Session, window: &mut Window, cx: &mut Context<Self>) {
        crate::media::MediaCache::global(cx).update(cx, |cache, cx| cache.set_session(Some(session.clone()), cx));
        let main = cx.new(|cx| MainView::new(session.clone(), window, cx));
        #[cfg(feature = "demo")]
        if let Some(dir) = crate::demo::shots_dir() {
            crate::demo::shoot(main.clone(), dir, window, cx);
        }
        #[cfg(feature = "demo")]
        if let Some(out) = crate::bench::out_file() {
            crate::bench::run(main.clone(), out, window, cx);
        }
        crate::mcp::signed_in(session, main.downgrade(), window.window_handle(), cx);
        cx.subscribe_in(&main, window, |this, _, SignedOut { notice }, window, cx| {
            this.show_login(notice.clone(), window, cx);
        })
        .detach();
        self.screen = Screen::Main(main);
        cx.notify();
    }
}

impl AppView {
    /// The window was closed but the app goes on (macOS).
    #[cfg(target_os = "macos")]
    pub fn window_closed(&mut self, cx: &mut Context<Self>) {
        self.with_main(cx, |main, cx| main.close_viewer(cx));
    }

    fn with_main(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut MainView, &mut Context<MainView>)) {
        if let Screen::Main(main) = &self.screen {
            main.update(cx, f);
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let (screen_id, content) = match &self.screen {
            Screen::Restoring => ("screen-restoring", ui::centered(Spinner::new()).into_any_element()),
            Screen::RestoreFailed => ("screen-restore-failed", self.restore_failed(cx)),
            Screen::Login(login) => ("screen-login", login.clone().into_any_element()),
            Screen::Main(main) => ("screen-main", main.clone().into_any_element()),
        };
        let screen = div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(on_main::<FocusSearch>(cx, MainView::focus_search))
            .on_action(on_main::<FindInChat>(cx, MainView::find_in_chat))
            .on_action(on_main::<PreviousChat>(cx, |main, _, cx| main.switch_chat(-1, cx)))
            .on_action(on_main::<NextChat>(cx, |main, _, cx| main.switch_chat(1, cx)))
            .on_action(on_main::<OpenSettings>(cx, MainView::open_settings))
            .on_action(cx.listener(|this, _: &CheckForUpdates, _, cx| {
                if this.update_dialog.is_none() {
                    let dialog = cx.new(update::UpdateDialog::new);
                    cx.subscribe(&dialog, |this, _, _: &update::UpdateClosed, cx| {
                        this.update_dialog = None;
                        cx.notify();
                    })
                    .detach();
                    this.update_dialog = Some(dialog);
                } else {
                    update::check_again(cx);
                }
                cx.notify();
            }))
            .child(crate::motion::fade_in(screen_id, crate::motion::SOFT, div().size_full().child(content)))
            .children(self.update_dialog.clone());
        self.frame.render(crate::APP_NAME, screen, window, cx)
    }
}

/// An action's handler doing `f` on the main screen, when it is showing.
fn on_main<A: gpui::Action>(
    cx: &mut Context<AppView>,
    f: impl Fn(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
) -> impl Fn(&A, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |this, _: &A, window, cx| this.with_main(cx, |main, cx| f(main, window, cx)))
}

#[cfg(test)]
mod tests {
    /// `KeyBinding::new` panics on a keystroke it can't parse, at startup.
    #[test]
    fn every_binding_parses() {
        assert_eq!(super::bindings().len(), if cfg!(target_os = "macos") { 12 } else { 8 });
    }
}
