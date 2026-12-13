//! The settings window: a window of its own, its sections listed down the
//! side (the account, appearance, notifications, privacy and security,
//! devices, AI agents, updates), each shown as rounded groups of rows. The
//! rail's quick menu keeps the most used of these.

use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, WindowOptions, div, prelude::FluentBuilder as _, px,
    relative, size,
};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    switch::Switch,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    Session,
    people::Person,
    settings::{NotificationContent, Settings, ThemeChoice},
    status,
};

use super::avatar::avatar;
use super::devices::DevicesList;
use super::window::{self, Frame};
use crate::oklch::{hsla, oklch};
use crate::theme::TextScale as _;
use crate::update::Phase;
use crate::{
    runtime,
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
    Appearance,
    Notifications,
    Privacy,
    Devices,
    Agents,
    Updates,
}

impl Section {
    /// Below the account, in groups divided by a gap.
    const GROUPS: [&[Section]; 2] = [
        &[Section::Appearance, Section::Notifications, Section::Privacy, Section::Devices, Section::Agents],
        &[Section::Updates],
    ];

    fn title(self) -> &'static str {
        match self {
            Section::Account => "Account",
            Section::Appearance => "Appearance",
            Section::Notifications => "Notifications",
            Section::Privacy => "Privacy and security",
            Section::Devices => "Devices",
            Section::Agents => "AI agents",
            Section::Updates => "Updates",
        }
    }

    fn icon(self) -> Lucide {
        match self {
            Section::Account => Lucide::CircleUser,
            Section::Appearance => Lucide::Palette,
            Section::Notifications => Lucide::Bell,
            Section::Privacy => Lucide::Lock,
            Section::Devices => Lucide::Monitor,
            Section::Agents => Lucide::Bot,
            Section::Updates => Lucide::RefreshCw,
        }
    }

    /// The colour of the section's icon tile, the same in every theme.
    fn tint(self) -> Hsla {
        hsla(match self {
            Section::Account | Section::Privacy => oklch(0.60, 0.17, 255.),
            Section::Appearance => oklch(0.60, 0.20, 300.),
            Section::Notifications => oklch(0.63, 0.21, 25.),
            Section::Devices => oklch(0.58, 0.02, 260.),
            Section::Agents => oklch(0.70, 0.16, 55.),
            Section::Updates => oklch(0.64, 0.16, 150.),
        })
    }
}

/// Something picked in the settings window or the quick menu that the main
/// window does: opening a dialog there, or signing out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// The settings window, at a section.
    Open(Section),
    EditProfile,
    ChangePhoto,
    ChangePassword,
    LinkDevice,
    /// "Export message keys…" (true) or "Import message keys…" (false).
    MoveKeys {
        export: bool,
    },
    SignOut,
}

pub enum SettingsEvent {
    Action(SettingsAction),
    /// The name or status was saved.
    ProfileChanged,
}

/// The notification choices, in the order they are offered.
pub const NOTIFICATION_CHOICES: [(&str, NotificationContent); 4] = [
    ("Chat and sender", NotificationContent::Sender),
    ("Chat, sender and message", NotificationContent::Message),
    ("Only \u{201c}New message\u{201d}", NotificationContent::Hidden),
    ("Off", NotificationContent::Off),
];

/// The window's size when it opens, and the least it can be made.
const SIZE: (f32, f32) = (860., 640.);
const MIN_SIZE: (f32, f32) = (680., 460.);
const SIDEBAR_WIDTH: f32 = 232.;
/// The height of a page's header, which lines up with the window buttons.
const HEADER_HEIGHT: f32 = 52.;

/// The settings window's options, centred over `parent`.
pub fn window_options(parent: &Window) -> WindowOptions {
    window::options(
        "Settings",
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
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Your name"));
        let status = cx.new(|cx| InputState::new(window, cx).placeholder("OOO, on leave, back Monday…"));
        let keywords = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. release, outage, my-team"));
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
            focus: cx.focus_handle(),
            frame: Frame::default(),
            _save: None,
        };
        this.set_profile(me, cx);
        this
    }

    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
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
            self.profile_error = Some("Your name can\u{2019}t be empty.".into());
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
        let keywords: Vec<String> = typed.split(',').map(str::to_owned).collect();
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

    fn emit_on_click(
        action: SettingsAction,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |_, event: &ClickEvent, _, cx| {
            if event.standard_click() {
                cx.emit(SettingsEvent::Action(action));
            }
        })
    }

    /// A row that opens a dialog in the main window.
    fn action_row(
        &self,
        id: &'static str,
        label: &'static str,
        action: SettingsAction,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        link_row(id, label, false).on_click(Self::emit_on_click(action, cx)).into_any_element()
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

    fn nav_row(&self, section: Section, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let selected = self.section == section;
        h_flex()
            .id(("settings-nav", section as usize))
            .gap_2p5()
            .px_2()
            .py_1p5()
            .rounded_lg()
            .cursor_pointer()
            // Selected as a chat in the list is: the accent is for actions.
            .when(selected, |this| this.bg(theme::selected()).text_color(theme::on_selected()))
            .when(!selected, |this| this.hover(|this| this.bg(theme::hover())))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show(section, cx)))
    }

    fn nav_item(&self, section: Section, cx: &mut Context<Self>) -> impl IntoElement {
        self.nav_row(section, cx).child(tile(section)).child(div().flex_1().min_w_0().truncate().child(section.title()))
    }

    /// The user, standing for the Account section.
    fn account_item(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let user_id = self.session.user_id();
        let name = self.name_and_status().map_or_else(|| user_id.localpart().to_owned(), |(name, _)| name);
        let photo = self.profile.as_ref().and_then(|p| p.avatar.clone());
        self.nav_row(Section::Account, cx)
            .py_2()
            .child(avatar(user_id.as_str(), &name, photo.as_ref(), px(36.), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(div().truncate().text_small().text_color(theme::text_muted()).child(user_id.to_string())),
            )
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.section {
            Section::Account => self.account(cx),
            Section::Appearance => self.appearance(cx),
            Section::Notifications => self.notifications(cx),
            Section::Privacy => self.privacy(cx),
            Section::Devices => self.devices(window, cx),
            Section::Agents => self.agents(cx),
            Section::Updates => self.updates(cx),
        }
    }

    fn account(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let user_id = self.session.user_id();
        let name = self.name_and_status().map_or_else(|| user_id.localpart().to_owned(), |(name, _)| name);
        let photo = self.profile.as_ref().and_then(|p| p.avatar.clone());
        let field = |label: &'static str, input: &Entity<InputState>| {
            h_flex()
                .gap_4()
                .px_4()
                .py_2()
                .child(div().w(px(64.)).flex_none().child(label))
                .child(div().flex_1().child(Input::new(input)))
                .into_any_element()
        };
        vec![
            h_flex()
                .gap_4()
                .child(avatar(user_id.as_str(), &name, photo.as_ref(), px(72.), cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_heading().font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                        .child(
                            div().text_small().text_color(theme::text_muted()).truncate().child(user_id.to_string()),
                        ),
                )
                .child(
                    Button::new("settings-photo")
                        .small()
                        .label("Change Photo\u{2026}")
                        .on_click(Self::emit_on_click(SettingsAction::ChangePhoto, cx)),
                )
                .into_any_element(),
            v_flex()
                .gap_1p5()
                .child(group([field("Name", &self.name), field("Status", &self.status)]))
                .children(self.profile_error.clone().map(error_note))
                .child(note("Your status shows after your name, everywhere people see it."))
                .into_any_element(),
            group([link_row("settings-sign-out", "Sign Out", true)
                .on_click(Self::emit_on_click(SettingsAction::SignOut, cx))
                .into_any_element()])
            .into_any_element(),
        ]
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            titled("Theme", group([self.themes(cx).into_any_element()])),
            group([toggle(
                "settings-mention-chips",
                "Mentions as blocks",
                "A person you pick after @ goes in as one block, deleted as a whole, instead of text you can edit.",
                crate::settings::get(cx).mention_chips,
                |settings| settings.mention_chips = !settings.mention_chips,
            )])
            .into_any_element(),
        ]
    }

    /// A preview of each theme, drawn in its own colours: the chat
    /// background with an incoming and an own message. System shows Day
    /// and Night side by side.
    fn themes(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                        .child(choice.name()),
                )
                .on_click(move |event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        crate::settings::update(cx, |s| s.theme = choice);
                    }
                })
        }))
    }

    fn notifications(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let current = crate::settings::get(cx).notifications;
        let choices = NOTIFICATION_CHOICES.iter().enumerate().map(|(ix, (label, value))| {
            let value = *value;
            let checked = current == value;
            h_flex()
                .id(("notify", ix))
                .gap_3()
                .px_4()
                .py_2p5()
                .cursor_pointer()
                .hover(|this| this.bg(theme::hover()))
                .child(div().flex_1().child(*label))
                .child(radio(checked))
                .on_click(move |_, _, cx| crate::settings::update(cx, |s| s.notifications = value))
                .into_any_element()
        });
        vec![
            titled("Show in notifications", group(choices)),
            titled(
                "Alert keywords",
                v_flex()
                    .gap_1p5()
                    .child(group([div().px_4().py_2().child(Input::new(&self.keywords)).into_any_element()]))
                    .children(self.keywords_error.clone().map(error_note))
                    .child(note(
                        "Messages containing any of these words, separated by commas, notify you like a mention, \
                         even in chats set to mentions only.",
                    )),
            ),
        ]
    }

    fn privacy(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = crate::settings::get(cx);
        vec![
            group([
                toggle(
                    "settings-previews",
                    "Link previews",
                    "Your server fetches every link to preview it, so it learns what was shared, even in encrypted chats.",
                    settings.link_previews,
                    |s| s.link_previews = !s.link_previews,
                ),
                toggle(
                    "settings-verified-only",
                    "Verified sessions only",
                    "Share keys only with verified sessions, and refuse messages from unverified ones. Applies after a restart.",
                    settings.verified_sessions_only,
                    |s| s.verified_sessions_only = !s.verified_sessions_only,
                ),
            ])
            .into_any_element(),
            titled(
                "Message keys",
                group([
                    self.action_row(
                        "settings-export",
                        "Export Message Keys\u{2026}",
                        SettingsAction::MoveKeys { export: true },
                        cx,
                    ),
                    self.action_row(
                        "settings-import",
                        "Import Message Keys\u{2026}",
                        SettingsAction::MoveKeys { export: false },
                        cx,
                    ),
                ]),
            ),
            group([self.action_row("settings-password", "Change Password\u{2026}", SettingsAction::ChangePassword, cx)])
                .into_any_element(),
        ]
    }

    fn devices(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let session = self.session.clone();
        let list = self.devices.get_or_insert_with(|| cx.new(|cx| DevicesList::new(session, window, cx))).clone();
        vec![
            list.into_any_element(),
            group([self.action_row("settings-link", "Link a New Device\u{2026}", SettingsAction::LinkDevice, cx)])
                .into_any_element(),
        ]
    }

    /// The switch, then while it is on, what agents may do and who is
    /// connected.
    fn agents(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut page = vec![
            group([toggle(
                "settings-ai-agents",
                "AI agents",
                "Lets AI apps that support MCP, once you approve each, read your chats, messages and files, and \
                 open them here. The server runs on this computer only. What they read may go to the AI service \
                 behind them.",
                crate::settings::get(cx).ai_agents,
                |s| s.ai_agents = !s.ai_agents,
            )])
            .into_any_element(),
        ];
        for (title, blocks) in [("Security", crate::mcp::security(cx)), ("Connections", crate::mcp::connections(cx))] {
            if !blocks.is_empty() {
                page.push(titled(title, v_flex().gap_3().children(blocks)));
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
                Button::new("settings-update-restart").small().primary().label("Restart to Update").on_click({
                    let updater = updater.clone();
                    move |_, _, cx| updater.update(cx, |updater, cx| updater.restart(cx))
                })
            }
            Phase::Available { .. } => {
                Button::new("settings-update-page").small().label("Open Release Page").on_click(move |_, _, _| {
                    if let Some(page) = &page {
                        crate::external::open_web(page.as_str());
                    }
                })
            }
            _ => Button::new("settings-update-check")
                .small()
                .label("Check Now")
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
                .child(group([h_flex()
                    .gap_4()
                    .px_4()
                    .py_2p5()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().child(format!("Work Chat {}", crate::update::VERSION)))
                            .child(div().text_small().text_color(theme::text_muted()).child(status)),
                    )
                    .child(button)
                    .into_any_element()]))
                .children(why.map(note))
                .into_any_element(),
            group([toggle(
                "settings-auto-update",
                "Check for updates automatically",
                "Downloads new versions in the background, checks they are signed by the project, and installs them \
                 when you restart.",
                crate::settings::get(cx).check_for_updates,
                |s| s.check_for_updates = !s.check_for_updates,
            )])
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
                h_flex()
                    .relative()
                    .flex_none()
                    .h(px(HEADER_HEIGHT))
                    .px_6()
                    .border_b_1()
                    .border_color(theme::divider())
                    .child(window::drag::area())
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
        self.frame.render("Settings", body, window, cx)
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

/// Rows in a rounded box, divided by lines.
pub(crate) fn group(rows: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    let mut group = v_flex().rounded_xl().bg(theme::list_bg()).overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        if ix > 0 {
            group = group.child(div().mx_4().h(px(1.)).bg(theme::divider()));
        }
        group = group.child(row);
    }
    group
}

/// `content` under a small heading.
fn titled(title: &'static str, content: impl IntoElement) -> AnyElement {
    v_flex()
        .gap_1p5()
        .child(div().px_1().text_small().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_muted()).child(title))
        .child(content)
        .into_any_element()
}

/// A line explaining what is above it.
pub(crate) fn note(text: impl Into<SharedString>) -> gpui::Div {
    div().px_1().text_small().text_color(theme::text_muted()).child(text.into())
}

fn error_note(text: SharedString) -> gpui::Div {
    note(text).text_color(theme::danger())
}

/// A row that does something: its label, then a chevron (none on a
/// dangerous one).
fn link_row(id: &'static str, label: &'static str, danger: bool) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .gap_3()
        .px_4()
        .py_2p5()
        .cursor_pointer()
        .hover(|this| this.bg(theme::hover()))
        .when(danger, |this| this.text_color(theme::danger()))
        .child(div().flex_1().child(label))
        .when(!danger, |this| this.child(Icon::new(Lucide::ChevronRight).size(px(16.)).text_color(theme::text_muted())))
}

/// A setting turned on and off, with what it does.
fn toggle(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    checked: bool,
    flip: fn(&mut Settings),
) -> AnyElement {
    h_flex()
        .id(id)
        .gap_4()
        .px_4()
        .py_2p5()
        .cursor_pointer()
        .on_click(move |event: &ClickEvent, _, cx| {
            if event.standard_click() {
                crate::settings::update(cx, flip);
            }
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().child(label))
                .child(div().text_small().text_color(theme::text_muted()).child(description)),
        )
        .child(
            Switch::new(SharedString::from(format!("{id}-switch")))
                .checked(checked)
                // The click is the row's too: flipped there as well, the
                // setting would end where it started.
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    crate::settings::update(cx, flip);
                }),
        )
        .into_any_element()
}

/// A radio button's circle.
pub(crate) fn radio(checked: bool) -> impl IntoElement {
    div()
        .size(px(18.))
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if checked { theme::accent() } else { theme::text_muted() })
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |this| this.child(div().size(px(8.)).rounded_full().bg(theme::accent())))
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
                .child(div().size(px(10.)).rounded_full().bg(p.accent))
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
        .item(item("Devices\u{2026}", Lucide::Monitor, SettingsAction::Open(Section::Devices)))
        .separator()
        .item(item("All settings\u{2026}", Lucide::Settings, SettingsAction::Open(Section::Account)))
        .item(item("Sign out", Lucide::LogOut, SettingsAction::SignOut))
}
