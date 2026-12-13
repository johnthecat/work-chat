//! Screens and panels.
//!
//! ```text
//! AppView ── LoginView
//!         └─ MainView ─┬─ rail (folders: all chats, people, spaces)
//!                      ├─ ChatList
//!                      ├─ ChatView (header, timeline, composer)
//!                      ├─ ProfilePanel (user or room)
//!                      ├─ media viewer overlay
//!                      └─ verification dialog overlay
//! ```

mod avatar;
mod call;
mod chat;
mod chat_list;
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
mod people_picker;
mod profile;
mod qr_login;
mod rail;
mod recovery;
mod resizable;
mod room_menu;
mod room_preview;
mod room_settings;
mod settings;
mod space_home;
mod swipe;
mod update;
mod verification;
mod viewer;
mod window_drag;

use std::{cell::Cell, rc::Rc};

use gpui::{
    AppContext as _, Context, DispatchPhase, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Point, Render, Styled as _, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::{TitleBar, spinner::Spinner};
use work_chat_core::Session;

use crate::theme::TextScale as _;
use crate::{runtime, theme};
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
    ok: &'static str,
    danger: bool,
    on_ok: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    use gpui::prelude::FluentBuilder as _;
    use gpui_component::{WindowExt as _, button::ButtonVariant};
    let (title, description, on_ok) = (title.into(), description.into(), std::rc::Rc::new(on_ok));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (view, on_ok) = (view.clone(), on_ok.clone());
        alert
            .title(title.clone())
            .description(description.clone())
            .confirm()
            // Like every dialog: a close button, and Escape closes it.
            .close_button(true)
            .keyboard(true)
            .ok_text(ok)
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
        MenuItem::action("Check for Updates\u{2026}", CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action("Settings\u{2026}", OpenSettings),
        MenuItem::separator(),
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(format!("Hide {name}"), Hide),
        MenuItem::action("Hide Others", HideOthers),
        MenuItem::action("Show All", ShowAll),
        MenuItem::separator(),
        MenuItem::action(format!("Quit {name}"), Quit),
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
    /// Where the window was when the mouse was last pressed (`drag_guard`).
    pressed_at: Rc<Cell<Option<Point<Pixels>>>>,
    _save_place: gpui::Subscription,
}

enum Screen {
    Restoring,
    Login(Entity<LoginView>),
    Main(Entity<MainView>),
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        #[cfg(feature = "demo")]
        let restore = work_chat_core::demo::start(crate::demo::shots_dir().is_none());
        #[cfg(not(feature = "demo"))]
        let restore = Session::restore();
        runtime::run_in(window, cx, restore, |this, result, window, cx| {
            let session = result.unwrap_or_else(|error| {
                tracing::error!("could not restore the session: {error:#}");
                None
            });
            match session {
                Some(session) => this.show_main(session, window, cx),
                None => this.show_login(None, window, cx),
            }
        })
        .detach();
        Self {
            screen: Screen::Restoring,
            focus: cx.focus_handle(),
            update_dialog: None,
            pressed_at: Rc::default(),
            _save_place: crate::window_place::watch(window, cx),
        }
    }

    fn show_login(&mut self, notice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        crate::mcp::signed_out(cx);
        crate::media::MediaCache::global(cx).update(cx, |cache, cx| cache.set_session(None, cx));
        crate::playback::Playback::global(cx).update(cx, |playback, cx| playback.stop(cx));
        crate::link_previews::LinkPreviews::global(cx).update(cx, |previews, cx| previews.clear(cx));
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
        let screen_id = match &self.screen {
            Screen::Restoring => "screen-restoring",
            Screen::Login(_) => "screen-login",
            Screen::Main(_) => "screen-main",
        };
        let content = match &self.screen {
            Screen::Restoring => {
                div().size_full().flex().items_center().justify_center().child(Spinner::new()).into_any_element()
            }
            Screen::Login(login) => login.clone().into_any_element(),
            Screen::Main(main) => main.clone().into_any_element(),
        };
        gpui_component::v_flex()
            .size_full()
            .child(drag_guard(self.pressed_at.clone()))
            .child(window_drag::mover())
            .child(float::layer(window, cx))
            // The top strip, where the system's title bar would be: under
            // everything, so what's drawn there takes the press first.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(gpui_component::TITLE_BAR_HEIGHT)
                    .child(window_drag::area()),
            )
            .bg(theme::chat_bg())
            .text_color(theme::text())
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.with_main(cx, |main, cx| main.focus_search(window, cx));
            }))
            .on_action(cx.listener(|this, _: &FindInChat, window, cx| {
                this.with_main(cx, |main, cx| main.find_in_chat(window, cx));
            }))
            .on_action(cx.listener(|this, _: &PreviousChat, _, cx| {
                this.with_main(cx, |main, cx| main.switch_chat(-1, cx));
            }))
            .on_action(cx.listener(|this, _: &NextChat, _, cx| {
                this.with_main(cx, |main, cx| main.switch_chat(1, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.with_main(cx, |main, cx| main.open_settings(window, cx));
            }))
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
            // macOS draws its window buttons over the content; elsewhere the
            // app draws a title bar, which moves the window and holds the
            // window buttons (Windows, and Linux desktops that leave the
            // decorations to the app).
            .when(!cfg!(target_os = "macos"), |this| {
                this.child(
                    TitleBar::new()
                        .bg(theme::rail_bg())
                        .border_b_1()
                        .border_color(theme::divider())
                        .child(div().text_small().text_color(theme::text_muted()).child(crate::APP_NAME)),
                )
            })
            .child(div().relative().flex_1().min_h_0().w_full().child(crate::motion::fade_in(
                screen_id,
                crate::motion::SOFT,
                div().size_full().child(content),
            )))
            .children(self.update_dialog.clone())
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

#[cfg(test)]
mod tests {
    /// `KeyBinding::new` panics on a keystroke it can't parse, at startup.
    #[test]
    fn every_binding_parses() {
        assert_eq!(super::bindings().len(), if cfg!(target_os = "macos") { 11 } else { 8 });
    }
}
