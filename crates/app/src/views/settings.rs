//! The settings window: a window of its own, its sections listed down the
//! side (the account, appearance, language, notifications, privacy and
//! security, devices, AI agents, updates), each shown as rounded groups of rows. The
//! rail's quick menu keeps the most used of these.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, WindowOptions, div, prelude::FluentBuilder as _, px,
    relative, size,
};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    Session,
    people::Person,
    rooms::RoomEntry,
    settings::{MEDIA_CACHE_LIMITS, NotificationContent, Settings, ThemeChoice},
    status,
    timeline::ChangeKind,
};

use super::avatar::avatar;
use super::devices::DevicesList;
use super::edit_dialog::{EditDialog, EditEvent, Field};
use super::forward::{ForwardDialog, ForwardEvent};
use super::modal::{self, Modal};
use super::notice::Notice;
use super::qr_login::{QrMode, QrOutcome, QrPanel};
use super::ui::{self, ListItem, group, note, radio, titled};
use super::window::{self, Frame};
use crate::oklch::{hsla, oklch};
use crate::theme::TextScale as _;
use crate::update::Phase;
use crate::{
    format, runtime,
    theme::{self, Look},
};

gpui::actions!(
    settings,
    [
        /// Close the settings window (cmd-W on macOS).
        CloseSettings,
    ]
);

/// The key context of the settings window, for its own shortcuts.
pub const KEY_CONTEXT: &str = "Settings";

/// The settings window's sections, in the order the side lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Account,
    General,
    Appearance,
    Language,
    Notifications,
    Privacy,
    Devices,
    Agents,
    Storage,
    Updates,
    Advanced,
}

impl Section {
    /// Below the account, in groups divided by a gap: how chats behave;
    /// how the app looks and talks to you; who can read your chats; where
    /// they go outside it; the app itself.
    const GROUPS: [&[Section]; 5] = [
        &[Section::General],
        &[Section::Appearance, Section::Language, Section::Notifications],
        &[Section::Privacy, Section::Devices],
        &[Section::Storage, Section::Agents],
        &[Section::Updates, Section::Advanced],
    ];

    fn title(self) -> String {
        match self {
            Section::Account => t!("settings-account"),
            Section::General => t!("settings-general"),
            Section::Appearance => t!("settings-appearance"),
            Section::Language => t!("settings-language"),
            Section::Notifications => t!("settings-notifications"),
            Section::Privacy => t!("settings-privacy"),
            Section::Devices => t!("settings-devices"),
            Section::Agents => t!("settings-agents"),
            Section::Storage => t!("settings-storage"),
            Section::Updates => t!("settings-updates"),
            Section::Advanced => t!("settings-advanced"),
        }
    }

    fn icon(self) -> Lucide {
        match self {
            Section::Account => Lucide::CircleUser,
            Section::General => Lucide::Settings,
            Section::Appearance => Lucide::Palette,
            Section::Language => Lucide::Languages,
            Section::Notifications => Lucide::Bell,
            Section::Privacy => Lucide::Lock,
            Section::Devices => Lucide::Monitor,
            Section::Agents => Lucide::Bot,
            Section::Storage => Lucide::HardDrive,
            Section::Updates => Lucide::RefreshCw,
            Section::Advanced => Lucide::Wrench,
        }
    }

    /// The colour of the section's icon tile, the same in every theme.
    fn tint(self) -> Hsla {
        hsla(match self {
            Section::Account | Section::Privacy => oklch(0.60, 0.17, 255.),
            Section::General => oklch(0.58, 0.04, 250.),
            Section::Appearance => oklch(0.60, 0.20, 300.),
            Section::Language => oklch(0.62, 0.15, 200.),
            Section::Notifications => oklch(0.63, 0.21, 25.),
            Section::Devices => oklch(0.58, 0.02, 260.),
            Section::Agents => oklch(0.70, 0.16, 55.),
            Section::Storage => oklch(0.58, 0.15, 275.),
            Section::Updates => oklch(0.64, 0.16, 150.),
            Section::Advanced => oklch(0.55, 0.03, 280.),
        })
    }
}

/// Something picked in the rail's quick menu, for the main window to do.
/// What the settings window offers it does itself, over itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// The settings window, at a section.
    Open(Section),
    EditProfile,
    SignOut,
}

pub enum SettingsEvent {
    /// Sign out, once confirmed over the settings window.
    SignOut,
    /// The name or status was saved.
    ProfileChanged,
}

/// A secret asked for over the settings window, and what it is for.
#[derive(Clone)]
enum Secret {
    Password,
    ExportKeys(PathBuf),
    ImportKeys(PathBuf),
}

/// The notification choices, in the order they are offered.
pub fn notification_choices() -> [(String, NotificationContent); 4] {
    [
        (t!("notify-sender"), NotificationContent::Sender),
        (t!("notify-message"), NotificationContent::Message),
        (t!("notify-hidden"), NotificationContent::Hidden),
        (t!("notify-off"), NotificationContent::Off),
    ]
}

/// A language's name in the language shown, by its tag.
fn language_name(tag: &str) -> String {
    match tag {
        "en" => t!("language-en"),
        "zh-CN" => t!("language-zh-CN"),
        "hi" => t!("language-hi"),
        "es" => t!("language-es"),
        "ar" => t!("language-ar"),
        "fr" => t!("language-fr"),
        "bn" => t!("language-bn"),
        "pt-BR" => t!("language-pt-BR"),
        "ru" => t!("language-ru"),
        _ => tag.to_owned(),
    }
}

/// A theme's name, under its preview.
fn theme_name(choice: ThemeChoice) -> String {
    match choice {
        ThemeChoice::System => t!("theme-system"),
        ThemeChoice::Day => t!("theme-day"),
        ThemeChoice::Night => t!("theme-night"),
    }
}

/// The window's size when it opens, and the least it can be made.
const SIZE: (f32, f32) = (860., 640.);
const MIN_SIZE: (f32, f32) = (680., 460.);
const SIDEBAR_WIDTH: f32 = 232.;
/// The height of a page's header, which lines up with the window buttons.
const HEADER_HEIGHT: f32 = 52.;

/// The settings window's options, centred over `parent`.
pub fn window_options(parent: &Window) -> WindowOptions {
    window::options(
        &t!("common-settings"),
        window::centred_over(parent, size(px(SIZE.0), px(SIZE.1))),
        size(px(MIN_SIZE.0), px(MIN_SIZE.1)),
    )
}

pub struct SettingsView {
    session: Session,
    section: Section,
    profile: Option<Person>,
    /// The name and status, kept together in the display name, edited in
    /// place.
    name: Entity<InputState>,
    status: Entity<InputState>,
    /// A name and status loaded from the server, for the fields once they
    /// can be set.
    loaded_profile: Option<(String, String)>,
    profile_error: Option<SharedString>,
    /// The alert keywords, comma separated, as saved and as loaded.
    keywords: Entity<InputState>,
    saved_keywords: Option<String>,
    loaded_keywords: Option<String>,
    keywords_error: Option<SharedString>,
    /// Made when the Devices section first shows: it asks the server.
    devices: Option<Entity<DevicesList>>,
    /// The media cache's size, asked for each time the Storage section
    /// shows, and whether it is being cleared.
    cache_size: Option<u64>,
    clearing_cache: bool,
    /// Dialogs over this window: chats being picked (the rooms to hide from
    /// agents), a password or passphrase asked for, a device being linked.
    chat_picker: Option<Entity<ForwardDialog>>,
    secret: Option<Entity<EditDialog>>,
    link_device: Option<Entity<QrPanel<()>>>,
    notice: Notice,
    focus: FocusHandle,
    frame: Frame,
    _save: Option<Task<()>>,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    /// `me`: the user's profile, as the chat list has it.
    pub fn new(
        session: Session,
        me: Option<Person>,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The update status line follows the updater.
        cx.observe(&crate::update::updater(cx), |_, _, cx| cx.notify()).detach();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(t!("settings-name-placeholder")));
        let status = cx.new(|cx| InputState::new(window, cx).placeholder(t!("settings-status-placeholder")));
        let keywords = cx.new(|cx| InputState::new(window, cx).placeholder(t!("settings-keywords-placeholder")));
        // Each is saved on Enter, or on leaving the field.
        for field in [&name, &status] {
            cx.subscribe(field, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_profile(cx);
                }
            })
            .detach();
        }
        cx.subscribe(&keywords, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.save_keywords(cx);
            }
        })
        .detach();
        let loading = session.clone();
        runtime::run(cx, async move { anyhow::Ok(loading.alert_keywords().await) }, |this, result, cx| {
            let keywords = result.unwrap_or_default().join(", ");
            this.saved_keywords = Some(keywords.clone());
            this.loaded_keywords = Some(keywords);
            cx.notify();
        })
        .detach();
        let mut this = Self {
            session,
            section,
            profile: None,
            name,
            status,
            loaded_profile: None,
            profile_error: None,
            keywords,
            saved_keywords: None,
            loaded_keywords: None,
            keywords_error: None,
            devices: None,
            cache_size: None,
            clearing_cache: false,
            chat_picker: None,
            secret: None,
            link_device: None,
            notice: Notice::default(),
            focus: cx.focus_handle(),
            frame: Frame::default(),
            _save: None,
        };
        this.set_profile(me, cx);
        this.show(section, cx);
        this
    }

    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        if section == Section::Storage {
            self.load_cache_size(cx);
        }
        cx.notify();
    }

    /// Show the user's name and photo as they are now.
    pub fn set_profile(&mut self, profile: Option<Person>, cx: &mut Context<Self>) {
        self.profile = profile;
        self.loaded_profile = self.name_and_status();
        cx.notify();
    }

    /// The name and status the server has now.
    fn name_and_status(&self) -> Option<(String, String)> {
        let profile = self.profile.as_ref()?;
        let full = profile.name.clone().unwrap_or_else(|| profile.user_id.localpart().to_owned());
        let parts = status::split(&full);
        Some((parts.name.to_owned(), parts.status.unwrap_or_default().to_owned()))
    }

    /// Write the typed name and status into the display name, if they
    /// changed.
    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let status = self.status.read(cx).value().trim().to_owned();
        let Some(current) = self.name_and_status() else { return };
        if (&name, &status) == (&current.0, &current.1) {
            return;
        }
        if name.is_empty() {
            self.profile_error = Some(t!("settings-name-empty").into());
            cx.notify();
            return;
        }
        let session = self.session.clone();
        self._save = Some(runtime::run(
            cx,
            async move { session.set_display_name(&name, &status).await },
            |this, result, cx| {
                match result {
                    Ok(()) => {
                        this.profile_error = None;
                        cx.emit(SettingsEvent::ProfileChanged);
                    }
                    Err(error) => this.profile_error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            },
        ));
    }

    fn save_keywords(&mut self, cx: &mut Context<Self>) {
        let typed = self.keywords.read(cx).value().trim().to_owned();
        // Not loaded yet, or unchanged.
        if self.saved_keywords.as_ref().is_none_or(|saved| *saved == typed) {
            return;
        }
        let session = self.session.clone();
        // Commas as each language types them: Chinese full-width and
        // enumeration commas, the Arabic comma.
        let keywords: Vec<String> = typed.split([',', '，', '、', '،']).map(str::to_owned).collect();
        runtime::run(cx, async move { session.set_alert_keywords(&keywords).await }, move |this, result, cx| {
            match result {
                Ok(()) => {
                    this.saved_keywords = Some(typed);
                    this.keywords_error = None;
                }
                Err(error) => this.keywords_error = Some(format!("{error:#}").into()),
            }
            cx.notify();
        })
        .detach();
    }

    /// A row that opens a dialog over this window.
    fn action_row(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        open: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> ListItem {
        link_row(id, label, false).on_click(cx.listener(move |this, _, window, cx| open(this, window, cx)))
    }

    fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice.show(text, |this: &mut Self| &mut this.notice, cx);
    }

    /// Ask for a picture, then make it the user's photo.
    fn change_photo(&mut self, cx: &mut Context<Self>) {
        super::change_photo(self.session.clone(), None, cx, |this, changed, notice, cx| {
            this.show_notice(notice, cx);
            if changed {
                cx.emit(SettingsEvent::ProfileChanged);
            }
        });
    }

    /// Ask for the old and new password, or, for an account that signs in
    /// through the browser, open its account page there.
    fn change_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let page = async move { session.password_page().await };
        runtime::run_in(window, cx, page, |this, result, window, cx| match result {
            Ok(Some(url)) => {
                cx.open_url(url.as_str());
                this.show_notice(t!("settings-password-in-browser"), cx);
            }
            Ok(None) => this.ask_secret(Secret::Password, window, cx),
            Err(error) => this.show_notice(format!("{error:#}"), cx),
        })
        .detach();
    }

    /// Ask where to export the message keys to (`export`) or which file to
    /// import them from, then for its passphrase.
    fn move_keys(&mut self, export: bool, window: &mut Window, cx: &mut Context<Self>) {
        let home = std::env::home_dir().unwrap_or_default();
        let start = [home.join("Documents"), home].into_iter().find(|dir| dir.is_dir()).unwrap_or_default();
        let picked = if export {
            let name = format!("matrix-keys-{}.txt", chrono::Local::now().format("%Y-%m-%d"));
            let path = cx.prompt_for_new_path(&start, Some(&name));
            cx.spawn(async move |_, _| path.await.ok().and_then(Result::ok).flatten())
        } else {
            let picked = super::pick_one_file(cx, &t!("settings-keys-import"));
            cx.spawn(async move |_, _| picked.await)
        };
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picked.await else { return };
            this.update_in(cx, |this, window, cx| {
                let secret = if export { Secret::ExportKeys(path) } else { Secret::ImportKeys(path) };
                this.ask_secret(secret, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Ask for `fields`, then use them for `secret`; what failed shows in the
    /// dialog, what was done in a notice once it closes.
    fn ask_secret(&mut self, secret: Secret, window: &mut Window, cx: &mut Context<Self>) {
        let (title, description, save, fields) = match &secret {
            Secret::ExportKeys(_) => (
                t!("settings-keys-export-title"),
                t!("settings-keys-export-description"),
                t!("settings-keys-export"),
                vec![Field::secret(t!("settings-passphrase")), Field::secret(t!("settings-passphrase-again"))],
            ),
            Secret::ImportKeys(_) => (
                t!("settings-keys-import-title"),
                t!("settings-keys-import-description"),
                t!("settings-keys-import"),
                vec![Field::secret(t!("settings-passphrase"))],
            ),
            Secret::Password => (
                t!("common-change-password"),
                t!("settings-password-description"),
                t!("common-change-password"),
                vec![
                    Field::secret(t!("settings-password-current")),
                    Field::secret(t!("settings-password-new")),
                    Field::secret(t!("settings-password-new-again")),
                ],
            ),
        };
        let dialog =
            cx.new(|cx| EditDialog::with_fields(title, fields, window, cx).save_label(save).description(description));
        cx.subscribe(&dialog, move |this, dialog, event: &EditEvent, cx| match event {
            EditEvent::Close => {
                this.secret = None;
                cx.notify();
            }
            EditEvent::Save(values) => {
                let session = this.session.clone();
                let values = values.clone();
                let secret = secret.clone();
                let work = async move {
                    match secret {
                        Secret::Password => {
                            anyhow::ensure!(values[1] == values[2], t!("settings-passwords-differ"));
                            session.change_password(&values[0], &values[1]).await?;
                            Ok(t!("settings-password-changed"))
                        }
                        Secret::ExportKeys(path) => {
                            anyhow::ensure!(values[0] == values[1], t!("settings-passphrases-differ"));
                            let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
                            session.export_room_keys(path, &values[0]).await?;
                            Ok(t!("settings-keys-exported", file = name))
                        }
                        Secret::ImportKeys(path) => {
                            let (new, total) = session.import_room_keys(path, &values[0]).await?;
                            Ok(t!("settings-keys-imported", new = new, total = total))
                        }
                    }
                };
                runtime::run(cx, work, move |this, result, cx| {
                    match result {
                        Ok(done) => {
                            // Only this dialog: the user may have closed it and
                            // opened another meanwhile.
                            if this.secret.as_ref() == Some(&dialog) {
                                this.secret = None;
                            }
                            this.show_notice(done, cx);
                        }
                        Err(error) => dialog.update(cx, |dialog, cx| dialog.fail(format!("{error:#}"), cx)),
                    }
                    cx.notify();
                })
                .detach();
            }
        })
        .detach();
        self.secret = Some(dialog);
        cx.notify();
    }

    /// Show a code for a new device to scan, which then signs in as this
    /// account and is verified.
    fn link_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let panel = cx.new(|cx| QrPanel::new(QrMode::LinkDevice, move || session.link_device(), window, cx));
        cx.subscribe(&panel, |this, _, outcome: &QrOutcome<()>, cx| {
            this.link_device = None;
            match outcome {
                QrOutcome::Done(()) => {
                    this.show_notice(t!("settings-device-linked"), cx);
                    // The devices list shows the new one.
                    if let Some(devices) = &this.devices {
                        devices.update(cx, DevicesList::reload);
                    }
                }
                QrOutcome::Failed(error) => this.show_notice(error.to_string(), cx),
                QrOutcome::Cancelled => {}
            }
            cx.notify();
        })
        .detach();
        self.link_device = Some(panel);
        cx.notify();
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut nav = v_flex().gap_0p5().child(self.account_item(cx));
        for group in Section::GROUPS {
            nav = nav.child(div().h_3());
            for &section in group {
                nav = nav.child(self.nav_item(section, cx));
            }
        }
        v_flex()
            .relative()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .h_full()
            .bg(theme::list_bg())
            .border_r_1()
            .border_color(theme::divider())
            // Clear of the window buttons, and moving the window above
            // the list, on macOS.
            .when(cfg!(target_os = "macos"), |this| {
                this.child(div().relative().h(px(HEADER_HEIGHT)).flex_none().child(window::drag::area()))
            })
            .child(
                div()
                    .id("settings-nav")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .when(!cfg!(target_os = "macos"), |this| this.pt_2())
                    .child(nav),
            )
    }

    fn nav_row(&self, section: Section, cx: &mut Context<Self>) -> ListItem {
        ListItem::new(("settings-nav", section as usize))
            .gap_2p5()
            .px_2()
            .py_1p5()
            .rounded_lg()
            .selected(self.section == section)
            .on_click(cx.listener(move |this, _, _, cx| this.show(section, cx)))
    }

    fn nav_item(&self, section: Section, cx: &mut Context<Self>) -> impl IntoElement {
        self.nav_row(section, cx).leading(tile(section)).title(section.title())
    }

    /// The user, standing for the Account section.
    fn account_item(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let user_id = self.session.user_id();
        let name = self.name_and_status().map_or_else(|| user_id.localpart().to_owned(), |(name, _)| name);
        let photo = self.profile.as_ref().and_then(|p| p.avatar.clone());
        self.nav_row(Section::Account, cx)
            .py_2()
            .leading(avatar(user_id.as_str(), &name, photo.as_ref(), px(36.), cx))
            .title(div().font_weight(FontWeight::SEMIBOLD).child(name))
            .detail(user_id.to_string())
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.section {
            Section::Account => self.account(cx),
            Section::General => self.general(cx),
            Section::Appearance => self.appearance(cx),
            Section::Language => self.language(cx),
            Section::Notifications => self.notifications(cx),
            Section::Privacy => self.privacy(cx),
            Section::Devices => self.devices(window, cx),
            Section::Agents => self.agents(cx),
            Section::Storage => self.storage(cx),
            Section::Updates => self.updates(cx),
            Section::Advanced => self.advanced(cx),
        }
    }

    fn account(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let user_id = self.session.user_id();
        let name = self.name_and_status().map_or_else(|| user_id.localpart().to_owned(), |(name, _)| name);
        let photo = self.profile.as_ref().and_then(|p| p.avatar.clone());
        let field = |label: String, input: &Entity<InputState>| {
            h_flex()
                .gap_4()
                .px_4()
                .py_2()
                .child(div().w(px(64.)).flex_none().child(label))
                .child(div().flex_1().child(Input::new(input)))
        };
        vec![
            ListItem::new("settings-me")
                .gap_4()
                .leading(avatar(user_id.as_str(), &name, photo.as_ref(), px(72.), cx))
                .title(div().text_heading().font_weight(FontWeight::SEMIBOLD).child(name))
                .detail(user_id.to_string())
                .child(
                    Button::new("settings-photo")
                        .small()
                        .label(t!("settings-change-photo"))
                        .on_click(cx.listener(|this, _, _, cx| this.change_photo(cx))),
                )
                .into_any_element(),
            v_flex()
                .gap_1p5()
                .child(group([field(t!("common-name"), &self.name), field(t!("settings-status"), &self.status)]))
                .children(self.profile_error.clone().map(|error| ui::error(error).px_1()))
                .child(note(t!("settings-status-note")))
                .into_any_element(),
            group([link_row("settings-sign-out", t!("settings-sign-out"), true)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::SignOut)))])
            .into_any_element(),
        ]
    }

    /// How writing and reading chats behaves.
    fn general(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            group([toggle(
                "settings-mention-chips",
                t!("settings-mention-chips"),
                t!("settings-mention-chips-description"),
                crate::settings::get(cx).mention_chips,
                |settings| settings.mention_chips = !settings.mention_chips,
            )])
            .into_any_element(),
            self.chat_events(cx).into_any_element(),
        ]
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![titled(t!("settings-theme"), group([self.themes(cx)])).into_any_element()]
    }

    /// Each kind of room change, checked while it shows in chats.
    fn chat_events(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = &crate::settings::get(cx).hidden_changes;
        let rows = ChangeKind::ALL.into_iter().map(|kind| {
            let flip = move |cx: &mut App| {
                crate::settings::update(cx, |s| {
                    if !s.hidden_changes.remove(&kind) {
                        s.hidden_changes.insert(kind);
                    }
                });
            };
            let label = change_kind_name(kind);
            ListItem::in_group(("settings-event", kind as usize))
                .leading(
                    Checkbox::new(("settings-event-check", kind as usize))
                        .checked(!hidden.contains(&kind))
                        // Its label is drawn beside it, by the row.
                        .accessibility_label(label.clone())
                        // The click is the row's too: flipped there as well,
                        // the setting would end where it started.
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            flip(cx);
                        }),
                )
                .title(label)
                .on_click(move |_, _, cx| flip(cx))
        });
        v_flex()
            .gap_1p5()
            .child(titled(t!("settings-chat-events"), group(rows)))
            .child(note(t!("settings-chat-events-note")))
    }

    /// A preview of each theme, drawn in its own colours: the chat
    /// background with an incoming and an own message. System shows Day
    /// and Night side by side.
    fn themes(&self, cx: &mut Context<Self>) -> gpui::Div {
        let current = crate::settings::get(cx).theme;
        h_flex().gap_4().px_4().py_3().children(ThemeChoice::ALL.into_iter().enumerate().map(move |(ix, choice)| {
            let checked = current == choice;
            let frame = div()
                .relative()
                .w(px(PREVIEW_WIDTH + 2. * PREVIEW_BORDER))
                .h(px(PREVIEW_HEIGHT + 2. * PREVIEW_BORDER))
                .rounded_lg()
                .overflow_hidden()
                .border(px(PREVIEW_BORDER))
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
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .child(frame)
                .child(
                    h_flex()
                        .gap_1()
                        .when(checked, |this| {
                            this.font_weight(FontWeight::SEMIBOLD)
                                .child(Icon::new(Lucide::Check).size(px(14.)).text_color(theme::accent()))
                        })
                        .when(!checked, |this| this.text_color(theme::text_muted()))
                        .child(theme_name(choice)),
                )
                .on_click(move |event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        crate::settings::update(cx, |s| s.theme = choice);
                    }
                })
        }))
    }

    /// The system's language, then each the app has, by its own name and
    /// its name in the language shown. A change shows after a restart.
    fn language(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let saved = crate::settings::get(cx).language.clone();
        let row = |ix: usize, choice: Option<&'static str>, name: SharedString, local: Option<String>| {
            ListItem::in_group(("language", ix))
                .title(name)
                .when_some(local, ListItem::detail)
                .child(radio(saved.as_deref() == choice))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_language(choice, window, cx)))
        };
        let system = row(0, None, t!("language-system").into(), None);
        let languages = crate::i18n::LANGUAGES.iter().enumerate().map(|(ix, language)| {
            let local = language_name(language.tag);
            let local = (local != language.name).then_some(local);
            row(ix + 1, Some(language.tag), language.name.into(), local)
        });
        let mut page = vec![group([system]).into_any_element(), group(languages).into_any_element()];
        if !crate::i18n::shows(saved.as_deref()) {
            page.push(
                v_flex()
                    .gap_1p5()
                    .child(group([self.action_row(
                        "settings-language-restart",
                        t!("language-restart"),
                        |this, _, cx| this.restart(cx),
                        cx,
                    )]))
                    .child(note(t!("language-restart-pending")))
                    .into_any_element(),
            );
        }
        page
    }

    /// Keep `language` as the setting, and offer to restart into it.
    fn pick_language(&mut self, language: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        if crate::settings::get(cx).language.as_deref() == language {
            return;
        }
        crate::settings::update(cx, |s| s.language = language.map(ToOwned::to_owned));
        if crate::i18n::shows(language) {
            return;
        }
        use gpui_component::WindowExt as _;
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(t!("language-restart-title"))
                .description(t!("language-restart-description"))
                .confirm()
                .close_button(true)
                .keyboard(true)
                .ok_text(t!("language-restart"))
                .cancel_text(t!("language-restart-later"))
                .on_ok(move |_, _, cx| {
                    view.update(cx, |this, cx| this.restart(cx)).ok();
                    true
                })
        });
    }

    /// Start the app again, in the language now set.
    fn restart(&mut self, cx: &mut Context<Self>) {
        match work_chat_core::update::relaunch_this() {
            Ok(()) => cx.quit(),
            Err(error) => {
                tracing::warn!("restarting failed: {error:#}");
                self.show_notice(t!("language-restart-failed"), cx);
            }
        }
    }

    fn notifications(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let current = crate::settings::get(cx).notifications;
        let choices = notification_choices().into_iter().enumerate().map(|(ix, (label, value))| {
            ListItem::in_group(("notify", ix))
                .title(label)
                .child(radio(current == value))
                .on_click(move |_, _, cx| crate::settings::update(cx, |s| s.notifications = value))
        });
        vec![
            titled(t!("settings-show-in-notifications"), group(choices)).into_any_element(),
            titled(
                t!("settings-keywords"),
                v_flex()
                    .gap_1p5()
                    .child(group([div().px_4().py_2().child(Input::new(&self.keywords))]))
                    .children(self.keywords_error.clone().map(|error| ui::error(error).px_1()))
                    .child(note(t!("settings-keywords-note"))),
            )
            .into_any_element(),
        ]
    }

    fn privacy(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = crate::settings::get(cx);
        vec![
            group([
                toggle(
                    "settings-previews",
                    t!("settings-link-previews"),
                    t!("settings-link-previews-description"),
                    settings.link_previews,
                    |s| s.link_previews = !s.link_previews,
                ),
                toggle(
                    "settings-verified-only",
                    t!("settings-verified-only"),
                    t!("settings-verified-only-description"),
                    settings.verified_sessions_only,
                    |s| s.verified_sessions_only = !s.verified_sessions_only,
                ),
            ])
            .into_any_element(),
            titled(
                t!("settings-message-keys"),
                group([
                    self.action_row(
                        "settings-export",
                        t!("settings-export-keys"),
                        |this, window, cx| this.move_keys(true, window, cx),
                        cx,
                    ),
                    self.action_row(
                        "settings-import",
                        t!("settings-import-keys"),
                        |this, window, cx| this.move_keys(false, window, cx),
                        cx,
                    ),
                ]),
            )
            .into_any_element(),
            group([self.action_row("settings-password", t!("settings-change-password"), Self::change_password, cx)])
                .into_any_element(),
        ]
    }

    fn devices(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let session = self.session.clone();
        let list = self.devices.get_or_insert_with(|| cx.new(|cx| DevicesList::new(session, window, cx))).clone();
        vec![
            list.into_any_element(),
            group([self.action_row("settings-link", t!("settings-link-device"), Self::link_device, cx)])
                .into_any_element(),
        ]
    }

    /// Ask for some of `rooms`, ticked, then confirmed with `confirm`, over
    /// this window; `on_pick` gets them.
    pub fn pick_chats(
        &mut self,
        title: impl Into<SharedString>,
        confirm: impl Into<SharedString>,
        rooms: Vec<RoomEntry>,
        on_pick: impl Fn(&[RoomEntry], &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| ForwardDialog::new(rooms, false, window, cx).title(title).pick_many(confirm));
        cx.subscribe(&dialog, move |this, _, event: &ForwardEvent, cx| {
            this.chat_picker = None;
            if let ForwardEvent::PickMany(rooms) = event {
                on_pick(rooms, cx);
            }
            cx.notify();
        })
        .detach();
        self.chat_picker = Some(dialog);
        cx.notify();
    }

    /// The switch, then while it is on, what agents may do and who is
    /// connected.
    fn agents(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut page = vec![
            group([toggle(
                "settings-ai-agents",
                t!("settings-agents"),
                t!("settings-agents-description"),
                crate::settings::get(cx).ai_agents,
                |s| s.ai_agents = !s.ai_agents,
            )])
            .into_any_element(),
        ];
        for (title, blocks) in [
            (t!("settings-agents-security"), crate::mcp::security(cx.entity().downgrade(), cx)),
            (t!("settings-agents-connections"), crate::mcp::connections(cx)),
        ] {
            if !blocks.is_empty() {
                page.push(titled(title, v_flex().gap_3().children(blocks)).into_any_element());
            }
        }
        page
    }

    /// The version, where updates stand, and what can be done next.
    fn updates(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let updater = crate::update::updater(cx);
        let (status, phase, page) = {
            let updater = updater.read(cx);
            (updater.status(), updater.phase().clone(), updater.page())
        };
        let button = match phase {
            Phase::Ready { .. } => {
                Button::new("settings-update-restart").small().primary().label(t!("update-restart")).on_click({
                    let updater = updater.clone();
                    move |_, _, cx| updater.update(cx, |updater, cx| updater.restart(cx))
                })
            }
            Phase::Available { .. } => {
                Button::new("settings-update-page").small().label(t!("update-open-page")).on_click(move |_, _, _| {
                    if let Some(page) = &page {
                        crate::external::open_web(page.as_str());
                    }
                })
            }
            _ => Button::new("settings-update-check")
                .small()
                .label(t!("update-check-now"))
                .disabled(matches!(phase, Phase::Off | Phase::Checking | Phase::Downloading { .. }))
                .on_click(move |_, _, cx| updater.update(cx, |updater, cx| updater.check(cx))),
        };
        let why = match &phase {
            Phase::Available { why, .. } => Some(why.clone()),
            Phase::Failed(error) => Some(error.clone()),
            _ => None,
        };
        vec![
            v_flex()
                .gap_1p5()
                .child(group([ListItem::in_group("settings-version")
                    .gap_4()
                    .wrap()
                    .title(t!("update-version", version = crate::update::VERSION))
                    .detail(status)
                    .child(button)]))
                .children(why.map(note))
                .into_any_element(),
            group([toggle(
                "settings-auto-update",
                t!("update-automatically"),
                t!("update-automatically-description"),
                crate::settings::get(cx).check_for_updates,
                |s| s.check_for_updates = !s.check_for_updates,
            )])
            .into_any_element(),
        ]
    }

    /// Where downloaded files go, and the media cache.
    fn storage(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = crate::settings::get(cx);
        let folder = settings.downloads_folder();
        let custom = settings.download_dir.is_some();
        let limit = settings.media_cache_limit;
        let shown = match std::env::home_dir().and_then(|home| folder.strip_prefix(home).ok().map(ToOwned::to_owned)) {
            Some(inside) => format!("~{}{}", std::path::MAIN_SEPARATOR, inside.display()),
            None => folder.display().to_string(),
        };
        let mut rows = vec![
            ListItem::in_group("settings-downloads-folder")
                .gap_4()
                .title(t!("settings-downloads-folder"))
                .detail(shown)
                .child(
                    Button::new("settings-downloads-change")
                        .small()
                        .label(t!("settings-downloads-change"))
                        .on_click(cx.listener(|this, _, _, cx| this.pick_downloads_folder(cx))),
                ),
        ];
        if custom {
            rows.push(self.action_row(
                "settings-downloads-default",
                t!("settings-downloads-default"),
                |_, _, cx| crate::settings::update(cx, |settings| settings.download_dir = None),
                cx,
            ));
        }
        let used = self.cache_size.map_or_else(|| t!("common-loading"), format::bytes);
        let cache = [
            ListItem::in_group("settings-cache-media").gap_4().title(t!("settings-cache-media")).detail(used).child(
                Button::new("settings-cache-clear")
                    .small()
                    .label(t!("settings-cache-clear"))
                    .loading(self.clearing_cache)
                    .on_click(cx.listener(|this, _, _, cx| this.clear_cache(cx))),
            ),
            ListItem::in_group("settings-cache-limit")
                .gap_4()
                .title(t!("settings-cache-limit"))
                .child(self.cache_limit_menu(limit, cx)),
        ];
        vec![
            v_flex()
                .gap_1p5()
                .child(titled(t!("settings-downloads"), group(rows)))
                .child(note(t!("settings-downloads-note")))
                .into_any_element(),
            v_flex()
                .gap_1p5()
                .child(titled(t!("settings-cache"), group(cache)))
                .child(note(t!("settings-cache-note")))
                .into_any_element(),
        ]
    }

    /// The media cache's limit, `current`, and the others to pick from.
    fn cache_limit_menu(&self, current: Option<u64>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use gpui_component::menu::PopupMenuItem;
        let view = cx.entity().downgrade();
        let button = Button::new("settings-cache-limit-button").small().dropdown_caret(true).label(limit_name(current));
        super::float::dropdown("settings-cache-limit-menu", button, false, move |menu, _, _| {
            MEDIA_CACHE_LIMITS.into_iter().map(Some).chain([None]).fold(menu, |menu, limit| {
                let view = view.clone();
                menu.item(PopupMenuItem::new(limit_name(limit)).checked(limit == current).on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.limit_cache(limit, cx)).ok();
                }))
            })
        })
    }

    /// Ask how much room the media cache takes.
    fn load_cache_size(&mut self, cx: &mut Context<Self>) {
        let session = self.session.clone();
        runtime::run(cx, async move { session.media_cache_size().await }, |this, size, cx| {
            match size {
                Ok(size) => this.cache_size = Some(size),
                Err(error) => tracing::warn!("could not measure the media cache: {error:#}"),
            }
            cx.notify();
        })
        .detach();
    }

    /// Keep the media cache within `limit`, freeing the room over it now.
    fn limit_cache(&mut self, limit: Option<u64>, cx: &mut Context<Self>) {
        crate::settings::update(cx, |settings| settings.media_cache_limit = limit);
        let session = self.session.clone();
        runtime::run(cx, async move { session.limit_media_cache(limit).await }, |this, limited, cx| {
            if let Err(error) = limited {
                tracing::warn!("could not limit the media cache: {error:#}");
            }
            this.load_cache_size(cx);
        })
        .detach();
    }

    /// Empty the media cache.
    fn clear_cache(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.clearing_cache, true) {
            return;
        }
        tracing::info!(target: work_chat_core::activity::TARGET, "clear the media cache");
        cx.notify();
        let session = self.session.clone();
        runtime::run(cx, async move { session.clear_media_cache().await }, |this, cleared, cx| {
            this.clearing_cache = false;
            let notice = match cleared {
                Ok(()) => t!("settings-cache-cleared"),
                Err(error) => {
                    tracing::warn!("could not clear the media cache: {error:#}");
                    t!("settings-cache-clear-failed")
                }
            };
            this.show_notice(notice, cx);
            this.load_cache_size(cx);
        })
        .detach();
    }

    /// Ask for the folder files are downloaded into.
    fn pick_downloads_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("settings-downloads-pick").into()),
        });
        cx.spawn(async move |_, cx| {
            let Some(folder) =
                picked.await.ok().and_then(Result::ok).flatten().and_then(|paths| paths.into_iter().next())
            else {
                return;
            };
            cx.update(|cx| crate::settings::update(cx, |settings| settings.download_dir = Some(folder)));
        })
        .detach();
    }

    /// The log, to send with a bug report.
    fn advanced(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            v_flex()
                .gap_1p5()
                .child(titled(
                    t!("settings-log"),
                    group([
                        self.action_row(
                            "settings-log-open",
                            t!("settings-log-open"),
                            |_, _, _| crate::logs::open(),
                            cx,
                        ),
                        self.action_row(
                            "settings-log-copy",
                            t!("settings-log-copy"),
                            |this, _, cx| {
                                let notice = match crate::logs::copy(cx) {
                                    true => t!("settings-log-copied"),
                                    false => t!("settings-log-missing"),
                                };
                                this.show_notice(notice, cx);
                            },
                            cx,
                        ),
                    ]),
                ))
                .child(note(t!("settings-log-note")))
                .into_any_element(),
        ]
    }

    /// Fill the name, status and keyword fields with what the server has,
    /// unless the user is typing in them.
    fn fill_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typing = |field: &Entity<InputState>| field.read(cx).focus_handle(cx).is_focused(window);
        let (in_profile, in_keywords) = (typing(&self.name) || typing(&self.status), typing(&self.keywords));
        if !in_profile && let Some((name, status)) = self.loaded_profile.take() {
            self.name.update(cx, |input, cx| input.set_value(name, window, cx));
            self.status.update(cx, |input, cx| input.set_value(status, window, cx));
        }
        if !in_keywords && let Some(keywords) = self.loaded_keywords.take() {
            self.keywords.update(cx, |input, cx| input.set_value(keywords, window, cx));
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        self.fill_fields(window, cx);
        let section = self.section;
        let page = self.page(window, cx);
        let content = v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                ui::header_bar()
                    .h(px(HEADER_HEIGHT))
                    .px_6()
                    .child(div().text_title().font_weight(FontWeight::SEMIBOLD).child(section.title())),
            )
            .child(
                v_flex()
                    // Its own scroll for each section, starting at the top.
                    .id(("settings-page", section as usize))
                    .flex_1()
                    .overflow_y_scroll()
                    .px_6()
                    .py_5()
                    .gap_5()
                    // At their own height: a page taller than the window scrolls
                    // rather than squeezing them.
                    .children(page.into_iter().map(|block| div().flex_none().child(block))),
            );
        let body = h_flex()
            .size_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &CloseSettings, window, _| window.remove_window())
            .child(self.sidebar(cx))
            .child(content);
        // Dialogs, each over the whole window, the newest on top; then the
        // notice.
        let link_device = self.link_device.clone().map(|panel| {
            Modal::new(
                "settings-link-device",
                modal::call(cx, |this: &mut Self, _, cx| {
                    this.link_device = None;
                    cx.notify();
                }),
            )
            .width(px(400.))
            .px_6()
            .pb_6()
            .child(panel)
        });
        self.frame
            .render(t!("common-settings"), body, window, cx)
            .children(self.chat_picker.clone())
            .children(self.secret.clone())
            .children(link_device)
            .children(self.notice.render())
    }
}

/// The section's icon on its coloured tile.
fn tile(section: Section) -> impl IntoElement {
    div()
        .size(px(24.))
        .flex_none()
        .rounded_md()
        .bg(section.tint())
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(section.icon()).size(px(15.)).text_color(theme::white()))
}

/// A row that does something: its label, then a chevron (none on a
/// dangerous one).
fn link_row(id: &'static str, label: impl Into<SharedString>, danger: bool) -> ListItem {
    ListItem::in_group(id)
        .title(label.into())
        .when(danger, |this| this.text_color(theme::danger()))
        .when(!danger, |this| this.child(ui::chevron()))
}

/// A media cache limit as offered: "512 MB", "2 GB", "No limit".
fn limit_name(limit: Option<u64>) -> String {
    match limit {
        None => t!("settings-cache-no-limit"),
        Some(bytes) if bytes >= 1 << 30 => format!("{} GB", bytes >> 30),
        Some(bytes) => format!("{} MB", bytes >> 20),
    }
}

/// A setting turned on and off, with what it does.
fn toggle(
    id: &'static str,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    checked: bool,
    flip: fn(&mut Settings),
) -> ListItem {
    let label = label.into();
    ListItem::in_group(id)
        .gap_4()
        .wrap()
        .title(label.clone())
        .detail(description.into())
        .on_click(move |_, _, cx| crate::settings::update(cx, flip))
        .child(
            Switch::new(SharedString::from(format!("{id}-switch")))
                .checked(checked)
                // Its label is drawn beside it, by the row.
                .accessibility_label(label)
                // The click is the row's too: flipped there as well, the
                // setting would end where it started.
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    crate::settings::update(cx, flip);
                }),
        )
}

/// What a kind of room change is called in Settings → Appearance.
fn change_kind_name(kind: ChangeKind) -> SharedString {
    match kind {
        ChangeKind::Joins => t!("settings-event-joins"),
        ChangeKind::Invitations => t!("settings-event-invitations"),
        ChangeKind::Removals => t!("settings-event-removals"),
        ChangeKind::Profiles => t!("settings-event-profiles"),
        ChangeKind::RoomDetails => t!("settings-event-room-details"),
        ChangeKind::Pins => t!("settings-event-pins"),
        ChangeKind::RoomSettings => t!("settings-event-room-settings"),
        ChangeKind::LiveLocation => t!("settings-event-live-location"),
    }
    .into()
}

/// A preview's inner size, and its frame's border.
const PREVIEW_WIDTH: f32 = 132.;
const PREVIEW_HEIGHT: f32 = 84.;
const PREVIEW_BORDER: f32 = 2.;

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
        .w(px(PREVIEW_WIDTH))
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
                .child(div().size(px(10.)).rounded_full().bg(theme::accent()))
                .child(div().size(px(10.)).rounded_full().bg(p.link)),
        )
}

/// The few settings worth one click from the rail, then the full window.
pub fn quick_menu(
    menu: gpui_component::menu::PopupMenu,
    emit: impl Fn(SettingsAction, &mut App) + Clone + 'static,
    cx: &App,
) -> gpui_component::menu::PopupMenu {
    use gpui_component::menu::PopupMenuItem;
    let current = crate::settings::get(cx).notifications;
    let mut menu = menu.label(t!("settings-notifications"));
    for (label, value) in notification_choices() {
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(current == value)
                .on_click(move |_, _, cx| crate::settings::update(cx, |s| s.notifications = value)),
        );
    }
    let item = |label: String, icon: Lucide, action: SettingsAction| {
        let emit = emit.clone();
        PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, _, cx| emit(action, cx))
    };
    menu.separator()
        .item(item(t!("quick-edit-name"), Lucide::Pencil, SettingsAction::EditProfile))
        .item(item(t!("quick-devices"), Lucide::Monitor, SettingsAction::Open(Section::Devices)))
        .separator()
        .item(item(t!("quick-all-settings"), Lucide::Settings, SettingsAction::Open(Section::Account)))
        .item(item(t!("common-sign-out"), Lucide::LogOut, SettingsAction::SignOut))
}
