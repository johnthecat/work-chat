//! The settings window: the account, notifications, privacy and security,
//! and signing out. The rail's quick menu keeps the most used of these.

use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::{
    Icon, h_flex,
    input::{Input, InputEvent, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    Session,
    people::Person,
    settings::{NotificationContent, ThemeChoice},
    status,
};

use super::avatar::avatar;
use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{
    runtime,
    theme::{self, Look},
};

/// Something picked in the settings window or the quick menu that opens a
/// dialog of its own (or signs out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    Open,
    EditProfile,
    ChangePhoto,
    EditKeywords,
    ChangePassword,
    ShowDevices,
    LinkDevice,
    /// "Export message keys…" (true) or "Import message keys…" (false).
    MoveKeys {
        export: bool,
    },
    SignOut,
}

pub enum SettingsEvent {
    Close,
    Action(SettingsAction),
    /// The status was saved: the name changed with it.
    ProfileChanged,
}

/// The notification choices, in the order they are offered.
pub const NOTIFICATION_CHOICES: [(&str, NotificationContent); 4] = [
    ("Chat and sender", NotificationContent::Sender),
    ("Chat, sender and message", NotificationContent::Message),
    ("Only \u{201c}New message\u{201d}", NotificationContent::Hidden),
    ("Off", NotificationContent::Off),
];

pub struct SettingsDialog {
    session: Session,
    profile: Option<Person>,
    /// The status, kept in the display name, edited in place.
    status: Entity<InputState>,
    /// A status loaded from the server, for the field once it can be set.
    loaded_status: Option<String>,
    status_error: Option<SharedString>,
    _save: Option<Task<()>>,
}

impl EventEmitter<SettingsEvent> for SettingsDialog {}

impl SettingsDialog {
    /// `me`: the user's profile, as the chat list has it.
    pub fn new(session: Session, me: Option<Person>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The update status line follows the updater.
        cx.observe(&crate::update::updater(cx), |_, _, cx| cx.notify()).detach();
        let status = cx.new(|cx| InputState::new(window, cx).placeholder("Set a status: OOO, on leave, back Monday…"));
        // Saved on Enter, or on leaving the field.
        cx.subscribe(&status, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.save_status(cx);
            }
        })
        .detach();
        let mut this = Self { session, profile: None, status, loaded_status: None, status_error: None, _save: None };
        this.set_profile(me, cx);
        this
    }

    /// Show the user's name and photo as they are now.
    pub fn set_profile(&mut self, profile: Option<Person>, cx: &mut Context<Self>) {
        if let Some(profile) = &profile {
            let full = profile.name.as_deref().unwrap_or_default();
            self.loaded_status = Some(status::split(full).status.unwrap_or_default().to_owned());
        }
        self.profile = profile;
        cx.notify();
    }

    /// The name and status the server has now.
    fn name_and_status(&self) -> Option<(String, String)> {
        let profile = self.profile.as_ref()?;
        let full = profile.name.clone().unwrap_or_else(|| profile.user_id.localpart().to_owned());
        let parts = status::split(&full);
        Some((parts.name.to_owned(), parts.status.unwrap_or_default().to_owned()))
    }

    /// Write the typed status into the display name, if it changed.
    fn save_status(&mut self, cx: &mut Context<Self>) {
        let typed = self.status.read(cx).value().trim().to_owned();
        let Some((name, current)) = self.name_and_status() else { return };
        if typed == current {
            return;
        }
        let session = self.session.clone();
        self._save =
            Some(runtime::run(cx, async move { session.set_display_name(&name, &typed).await }, |this, result, cx| {
                match result {
                    Ok(()) => {
                        this.status_error = None;
                        cx.emit(SettingsEvent::ProfileChanged);
                    }
                    Err(error) => this.status_error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            }));
    }

    fn status_field(&self) -> impl IntoElement {
        v_flex()
            .px_4()
            .py_1()
            .gap_1()
            .child(
                h_flex()
                    .gap_4()
                    .child(Icon::new(Lucide::MessageSquareText).size(px(20.)).text_color(theme::text_muted()))
                    .child(div().flex_1().child(Input::new(&self.status))),
            )
            .children(
                self.status_error
                    .clone()
                    .map(|error| div().pl(px(36.)).text_small().text_color(theme::danger()).child(error)),
            )
    }

    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let user_id = self.session.user_id();
        let name = self.name_and_status().map_or_else(|| user_id.localpart().to_owned(), |(name, _)| name);
        let photo = self.profile.as_ref().and_then(|p| p.avatar.clone());
        h_flex().gap_4().px_4().py_3().child(avatar(user_id.as_str(), &name, photo.as_ref(), px(64.), cx)).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_title().font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                .child(div().text_small().text_color(theme::text_muted()).truncate().child(user_id.to_string())),
        )
    }

    fn action_row(
        &self,
        id: &'static str,
        icon: Lucide,
        label: &'static str,
        action: SettingsAction,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        row(id, icon, label, false)
            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                if event.standard_click() {
                    cx.emit(SettingsEvent::Action(action));
                }
            }))
            .into_any_element()
    }

    fn notifications(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let current = crate::settings::get(cx).notifications;
        NOTIFICATION_CHOICES
            .iter()
            .enumerate()
            .map(|(ix, (label, value))| {
                let value = *value;
                let checked = current == value;
                h_flex()
                    .id(("notify", ix))
                    .gap_4()
                    .px_4()
                    .py_2()
                    .cursor_pointer()
                    .hover(|this| this.bg(theme::hover()))
                    .child(
                        div().size(px(20.)).flex_none().flex().items_center().justify_center().child(
                            div()
                                .size(px(18.))
                                .rounded_full()
                                .border_2()
                                .border_color(if checked { theme::accent() } else { theme::text_muted() })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(checked, |this| {
                                    this.child(div().size(px(8.)).rounded_full().bg(theme::accent()))
                                }),
                        ),
                    )
                    .child(div().flex_1().child(*label))
                    .on_click(move |_, _, cx| crate::settings::update(cx, |s| s.notifications = value))
                    .into_any_element()
            })
            .collect()
    }

    /// A preview of each theme, drawn in its own colours: the chat
    /// background with an incoming and an own message. System shows Day
    /// and Night side by side.
    fn themes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = crate::settings::get(cx).theme;
        h_flex().gap_3().px_4().py_2().children(ThemeChoice::ALL.into_iter().enumerate().map(move |(ix, choice)| {
            let checked = current == choice;
            let frame = div()
                .relative()
                .h(px(PREVIEW_HEIGHT))
                .w_full()
                .rounded_lg()
                .overflow_hidden()
                .border_2()
                .border_color(if checked { theme::accent() } else { theme::divider() });
            let frame =
                match choice {
                    ThemeChoice::Day => frame.child(preview(Look::Day)),
                    ThemeChoice::Night => frame.child(preview(Look::Night)),
                    ThemeChoice::System => {
                        frame.child(preview(Look::Day)).child(
                            // The right half of the Night preview over the Day one.
                            div().absolute().top_0().bottom_0().right_0().w(relative(0.5)).overflow_hidden().child(
                                div().absolute().top_0().right_0().w(px(PREVIEW_WIDTH)).child(preview(Look::Night)),
                            ),
                        )
                    }
                };
            v_flex()
                .id(("theme", ix))
                .flex_1()
                .gap_1p5()
                .cursor_pointer()
                .child(frame)
                .child(
                    h_flex()
                        .gap_1()
                        .text_body()
                        .when(checked, |this| {
                            this.font_weight(FontWeight::SEMIBOLD)
                                .child(Icon::new(Lucide::Check).size(px(14.)).text_color(theme::accent()))
                        })
                        .when(!checked, |this| this.text_color(theme::text_muted()))
                        .child(choice.name()),
                )
                .on_click(move |event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        crate::settings::update(cx, |s| s.theme = choice);
                    }
                })
        }))
    }

    /// The version, where updates stand, and the way to check.
    fn updates(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let status = crate::update::updater(cx).read(cx).status();
        let automatic = crate::settings::get(cx).check_for_updates;
        vec![
            h_flex()
                .gap_4()
                .px_4()
                .py_2()
                .child(Icon::new(Lucide::Info).size(px(20.)).text_color(theme::text_muted()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().child(format!("Work Chat {}", crate::update::VERSION)))
                        .child(div().text_small().text_color(theme::text_muted()).child(status)),
                )
                .into_any_element(),
            self.toggle(
                "settings-auto-update",
                "Check for updates automatically",
                "Downloads new versions in the background, checks they are signed by the project, and installs them when you restart.",
                automatic,
                |s| s.check_for_updates = !s.check_for_updates,
            ),
            row("settings-check-updates", Lucide::RefreshCw, "Check for Updates\u{2026}", false)
                .on_click(|event: &ClickEvent, window, cx| {
                    if event.standard_click() {
                        window.dispatch_action(Box::new(super::CheckForUpdates), cx);
                    }
                })
                .into_any_element(),
        ]
    }

    fn toggle(
        &self,
        id: &'static str,
        label: &'static str,
        description: &'static str,
        checked: bool,
        flip: fn(&mut work_chat_core::settings::Settings),
    ) -> AnyElement {
        h_flex()
            .id(id)
            .gap_4()
            .px_4()
            .py_2()
            .cursor_pointer()
            .hover(|this| this.bg(theme::hover()))
            .on_click(move |event: &ClickEvent, _, cx| {
                if event.standard_click() {
                    crate::settings::update(cx, flip);
                }
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().child(label))
                    .child(div().text_small().text_color(theme::text_muted()).child(description)),
            )
            .child(
                Switch::new(SharedString::from(format!("{id}-switch")))
                    .checked(checked)
                    .on_click(move |_, _, cx| crate::settings::update(cx, flip)),
            )
            .into_any_element()
    }
}

const PREVIEW_WIDTH: f32 = 128.;
const PREVIEW_HEIGHT: f32 = 84.;

/// A tiny chat in a palette's colours.
fn preview(look: Look) -> gpui::Div {
    let p = theme::palette_of(look);
    let line = |width: f32, color| div().w(px(width)).h(px(4.)).rounded_full().bg(color);
    let bubble = |bg, own: bool| {
        v_flex()
            .gap_1()
            .px_2()
            .py_1p5()
            .rounded_lg()
            .bg(bg)
            .when(own, |this| this.self_end())
            .child(line(if own { 44. } else { 56. }, if own { p.text } else { p.peers[2] }))
            .child(line(if own { 30. } else { 38. }, p.text_muted))
    };
    v_flex()
        .size_full()
        .h(px(PREVIEW_HEIGHT))
        .p_2()
        .gap_1p5()
        .bg(p.chat_bg)
        .child(bubble(p.bubble_in, false))
        .child(bubble(p.bubble_out, true))
        .child(
            h_flex()
                .mt_auto()
                .gap_1()
                .child(div().size(px(10.)).rounded_full().bg(p.accent))
                .child(div().size(px(10.)).rounded_full().bg(p.link)),
        )
}

/// A clickable line: an icon, then its label.
fn row(id: &'static str, icon: Lucide, label: &'static str, danger: bool) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .gap_4()
        .px_4()
        .py_2()
        .cursor_pointer()
        .hover(|this| this.bg(theme::hover()))
        .when(danger, |this| this.text_color(theme::danger()))
        .child(Icon::new(icon).size(px(20.)).text_color(if danger { theme::danger() } else { theme::text_muted() }))
        .child(div().flex_1().child(label))
}

fn section(title: &'static str) -> impl IntoElement {
    div().px_4().pt_4().pb_1().text_body().font_weight(FontWeight::SEMIBOLD).text_color(theme::link()).child(title)
}

fn divider() -> impl IntoElement {
    div().mt_2().h(px(1.)).bg(theme::divider())
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A status loaded from the server fills the field, unless the user
        // is typing in it.
        if !self.status.read(cx).focus_handle(cx).is_focused(window)
            && let Some(loaded) = self.loaded_status.take()
        {
            self.status.update(cx, |input, cx| input.set_value(loaded, window, cx));
        }
        let (link_previews, verified_only, ai_agents) = {
            let settings = crate::settings::get(cx);
            (settings.link_previews, settings.verified_sessions_only, settings.ai_agents)
        };
        Modal::new("settings", modal::emit(cx, || SettingsEvent::Close))
            .title("Settings")
            .width(px(460.))
            .max_height(px(680.))
            .scrollable()
            .px_0()
            .pb_2()
            .gap_0()
                            .child(self.account(cx))
                            .child(self.status_field())
                            .child(self.action_row(
                                "settings-name",
                                Lucide::Pencil,
                                "Edit name",
                                SettingsAction::EditProfile,
                                cx,
                            ))
                            .child(self.action_row(
                                "settings-photo",
                                Lucide::Camera,
                                "Change photo",
                                SettingsAction::ChangePhoto,
                                cx,
                            ))
                            .child(divider())
                            .child(section("Appearance"))
                            .child(self.themes(cx))
                            .child(self.toggle(
                                "settings-mention-chips",
                                "Mentions as blocks",
                                "A person you pick after @ goes in as one block, deleted as a whole, instead of \
                                 text you can edit.",
                                crate::settings::get(cx).mention_chips,
                                |settings| settings.mention_chips = !settings.mention_chips,
                            ))
                            .child(divider())
                            .child(section("Notifications"))
                            .children(self.notifications(cx))
                            .child(self.action_row(
                                "settings-keywords",
                                Lucide::Tag,
                                "Alert keywords\u{2026}",
                                SettingsAction::EditKeywords,
                                cx,
                            ))
                            .child(divider())
                            .child(section("Privacy and security"))
                            .child(self.toggle(
                                "settings-previews",
                                "Link previews",
                                "Your server fetches every link to preview it, so it learns what was shared, even in encrypted chats.",
                                link_previews,
                                |s| s.link_previews = !s.link_previews,
                            ))
                            .child(self.toggle(
                                "settings-verified-only",
                                "Verified sessions only",
                                "Share keys only with verified sessions, and refuse messages from unverified ones. Applies after a restart.",
                                verified_only,
                                |s| s.verified_sessions_only = !s.verified_sessions_only,
                            ))
                            .child(self.toggle(
                                "settings-ai-agents",
                                "AI agents",
                                "AI agents you approve, like Claude Code, can read your chats, messages and files, and open them here (MCP, on this computer only). They send messages only if you let them, below. What they read may go to the AI service behind them.",
                                ai_agents,
                                |s| s.ai_agents = !s.ai_agents,
                            ))
                            .children(crate::mcp::settings_rows(cx))
                            .child(self.action_row(
                                "settings-devices",
                                Lucide::Monitor,
                                "Devices\u{2026}",
                                SettingsAction::ShowDevices,
                                cx,
                            ))
                            .child(self.action_row(
                                "settings-link",
                                Lucide::QrCode,
                                "Link a new device\u{2026}",
                                SettingsAction::LinkDevice,
                                cx,
                            ))
                            .child(self.action_row(
                                "settings-password",
                                Lucide::KeyRound,
                                "Change password\u{2026}",
                                SettingsAction::ChangePassword,
                                cx,
                            ))
                            .child(self.action_row(
                                "settings-export",
                                Lucide::Download,
                                "Export message keys\u{2026}",
                                SettingsAction::MoveKeys { export: true },
                                cx,
                            ))
                            .child(self.action_row(
                                "settings-import",
                                Lucide::Upload,
                                "Import message keys\u{2026}",
                                SettingsAction::MoveKeys { export: false },
                                cx,
                            ))
                            .child(divider())
                            .child(section("Updates"))
                            .children(self.updates(cx))
                            .child(divider())
                            .child(
                                row("settings-sign-out", Lucide::LogOut, "Sign out", true).mt_2().on_click(
                                    cx.listener(|_, event: &ClickEvent, _, cx| {
                                        if event.standard_click() {
                                            cx.emit(SettingsEvent::Action(SettingsAction::SignOut));
                                        }
                                    }),
                                ),
                            )
    }
}

/// The few settings worth one click from the rail, then the full window.
pub fn quick_menu(
    menu: gpui_component::menu::PopupMenu,
    emit: impl Fn(SettingsAction, &mut App) + Clone + 'static,
    cx: &App,
) -> gpui_component::menu::PopupMenu {
    use gpui_component::menu::PopupMenuItem;
    let current = crate::settings::get(cx).notifications;
    let mut menu = menu.label("Notifications");
    for (label, value) in NOTIFICATION_CHOICES {
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(current == value)
                .on_click(move |_, _, cx| crate::settings::update(cx, |s| s.notifications = value)),
        );
    }
    let item = |label: &'static str, icon: Lucide, action: SettingsAction| {
        let emit = emit.clone();
        PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, _, cx| emit(action, cx))
    };
    menu.separator()
        .item(item("Edit name\u{2026}", Lucide::Pencil, SettingsAction::EditProfile))
        .item(item("Devices\u{2026}", Lucide::Monitor, SettingsAction::ShowDevices))
        .separator()
        .item(item("All settings\u{2026}", Lucide::Settings, SettingsAction::Open))
        .item(item("Sign out", Lucide::LogOut, SettingsAction::SignOut))
}
