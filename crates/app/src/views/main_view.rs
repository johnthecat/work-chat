//! The signed-in screen: chat list, open chat, profile panel, media viewer.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _,
    Render, SharedString, StyleRefinement, Styled as _, Task, WeakEntity, Window, WindowHandle, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use work_chat_core::{
    OwnedEventId, OwnedRoomId, OwnedUserId, RecoveryStatus, Session,
    alerts::{Alert, AlertKind},
    call::{CallIntent, IncomingCall},
    links::{Permalink, RoomTarget},
    settings::NotificationContent,
    timeline::MediaItem,
    verification::Verification,
};

use super::navigation::{self, Navigation, Page};
use super::notice::Notice;
use super::rail::{self, Rail};
use super::{
    chat::{CallsAvailable, ChatEvent, ChatView},
    chat_list::{ChatList, ChatListEvent, Folder},
    edit_dialog::{EditDialog, EditEvent, Field},
    forward::{ForwardDialog, ForwardEvent},
    layout::{self, Arrangement, Column},
    leave_space::{LeaveSpaceDialog, LeaveSpaceEvent},
    live_share::{LiveShareFailed, LiveShares},
    people_picker::{PeoplePicker, PickerEvent, PickerMode},
    profile::{ProfileEvent, ProfilePanel, ProfileTarget},
    recovery::{RecoveryDialog, RecoveryEvent, RecoveryMode},
    room_preview::{PreviewEvent, PreviewSource, RoomPreview},
    room_settings::{RoomSettingsClosed, RoomSettingsDialog},
    settings::{self, Section, SettingsAction, SettingsEvent, SettingsView},
    space_home::{SpaceHome, SpaceHomeEvent},
    timeline::ScrollSpot,
    ui::{self, ListItem},
    verification::{VerificationDialog, VerificationEvent},
    viewer::{self, GalleryItem, MediaViewer, ViewerEvent},
    window,
};
use gpui_kit_assets::IconName as Lucide;

use crate::theme::TextScale as _;
use crate::{
    motion,
    notify::{self, DesktopNotification, NotificationClicked},
    runtime, theme,
};
use work_chat_mcp::{CallPlace, CallRequest};

/// At most one notification per chat in this window, so a burst of
/// messages makes one sound.
const ALERT_COOLDOWN: Duration = Duration::from_secs(3);
/// How many people of recent direct chats a new message or group suggests.
const RECENT_PEOPLE: usize = 30;

#[derive(Clone)]
enum EditTarget {
    Room(OwnedRoomId),
    NewSpace,
    ReportMessage(OwnedRoomId, OwnedEventId),
    ReportUser(OwnedUserId),
    Profile,
}

pub struct SignedOut {
    pub notice: Option<String>,
}

/// What the right side shows with no chat open.
struct Placeholder {
    text: String,
}

impl Placeholder {
    fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.text != text {
            self.text = text;
            cx.notify();
        }
    }
}

impl Render for Placeholder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The window moves by its top, as by the headers beside it.
        let top = div().absolute().top_0().left_0().right_0().h(px(layout::HEADER_HEIGHT)).child(window::drag::area());
        div()
            .relative()
            .size_full()
            .bg(theme::chat_bg())
            .child(top)
            .child(ui::centered(ui::pill(self.text.clone())).size_full())
    }
}

pub struct MainView {
    session: Session,
    rail: Entity<Rail>,
    chat_list: Entity<ChatList>,
    /// The columns that don't fit side by side, as pages over one another.
    navigation: Entity<Navigation>,
    placeholder: Entity<Placeholder>,
    /// How the columns stood as of the last frame.
    arrangement: Arrangement,
    chat: Option<Entity<ChatView>>,
    /// Shown when no chat is open and its space's folder is.
    space_home: Option<Entity<SpaceHome>>,
    /// A room the user is not in: invitation, pending request, search, link.
    preview: Option<Entity<RoomPreview>>,
    profile: Option<Entity<ProfilePanel>>,
    /// The media viewer's window, while open: its view goes with it.
    viewer: Option<(AnyWindowHandle, WeakEntity<MediaViewer>)>,
    viewer_opening: bool,
    recovery: RecoveryStatus,
    recovery_key: Entity<InputState>,
    recovery_busy: bool,
    recovery_error: Option<SharedString>,
    /// Whether this device is verified; `None` while unknown.
    device_verified: Option<bool>,
    verification: Option<Entity<VerificationDialog>>,
    /// The settings window, while open: its view goes with it.
    settings: Option<(AnyWindowHandle, WeakEntity<SettingsView>)>,
    settings_opening: bool,
    room_settings: Option<Entity<RoomSettingsDialog>>,
    /// Someone is calling, until answered, declined or it stops ringing.
    incoming_call: Option<(IncomingCall, Task<()>)>,
    /// Setting up key backup, or resetting the identity.
    recovery_dialog: Option<Entity<RecoveryDialog>>,
    /// This user's live location shares, kept going across chats.
    live_shares: Entity<LiveShares>,
    leave_space: Option<Entity<LeaveSpaceDialog>>,
    /// Renaming a room or the user, and what is being edited.
    edit: Option<(Entity<EditDialog>, EditTarget)>,
    /// The chat picker for forwarding, with the message: (event, thread).
    forward: Option<(Entity<ForwardDialog>, OwnedEventId, Option<OwnedEventId>)>,
    /// New message, new group, or invite.
    picker: Option<Entity<PeoplePicker>>,
    verify_busy: bool,
    last_alert: HashMap<OwnedRoomId, Instant>,
    /// Where each chat left was scrolled to, while this session lasts.
    scroll_spots: HashMap<OwnedRoomId, ScrollSpot>,
    /// A message to jump to once its room opens: (room, event, thread root).
    pending_reveal: Option<(OwnedRoomId, OwnedEventId, Option<OwnedEventId>)>,
    /// A short-lived message at the bottom (errors of background actions).
    notice: Notice,
    signing_out: bool,
    /// When the info panel opened: beside the chat, it slides in.
    profile_opened: Instant,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<SignedOut> for MainView {}

impl MainView {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chat_list = cx.new(|cx| ChatList::new(&session, window, cx));
        cx.subscribe_in(&chat_list, window, Self::on_chat_list).detach();
        let rail = cx.new(|cx| Rail::new(chat_list.clone(), cx));
        let navigation = cx.new(|_| Navigation::default());
        cx.subscribe(&navigation, |this, _, navigation::Back, cx| this.go_back(cx)).detach();
        let placeholder = cx.new(|_| Placeholder { text: t!("main-no-chat") });
        let live_shares = cx.new(|_| LiveShares::new(session.clone()));
        cx.subscribe(&live_shares, |this, _, LiveShareFailed(message), cx| this.show_notice(message.clone(), cx))
            .detach();

        let recovery_key =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("main-recovery-placeholder")).masked(true));
        cx.subscribe(&recovery_key, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.recover(cx);
            }
        })
        .detach();

        let mut revoked = runtime::enter(cx, || session.revoked());
        let calls_available = {
            let session = session.clone();
            async move { Ok(session.calls_available().await) }
        };
        let tasks = vec![
            runtime::follow(
                cx,
                || session.recovery_status(),
                |this, status, cx| {
                    this.recovery = status;
                    cx.notify();
                },
            ),
            cx.spawn(async move |this, cx| {
                if revoked.next().await.is_some() {
                    notify::clear_all();
                    this.update(cx, |_, cx| cx.emit(SignedOut { notice: Some(t!("main-signed-out-by-server")) })).ok();
                }
            }),
            runtime::follow(
                cx,
                || session.device_verified(),
                |this, verified, cx| {
                    this.device_verified = verified;
                    cx.notify();
                },
            ),
            runtime::follow_in(window, cx, || session.verification_requests(), Self::incoming_verification),
            // When the homeserver can't be asked, calls are offered anyway: a
            // call that fails says why, a missing button doesn't.
            runtime::run(cx, calls_available, |_, available, cx| {
                cx.set_global(CallsAvailable(available.ok().flatten().unwrap_or(true)))
            }),
            runtime::follow_in(window, cx, || session.incoming_calls(), Self::ring),
            runtime::follow_in(window, cx, || session.alerts(), Self::alert),
        ];

        cx.subscribe_in(&notify::clicks(cx), window, |this, _, NotificationClicked(room_id), window, cx| {
            cx.activate(true);
            window.activate_window();
            this.open_room(room_id, cx);
        })
        .detach();
        // The settings and viewer windows go with this screen: closed with
        // the main window (off macOS), or on signing out.
        cx.on_release(|this, cx| {
            this.close_settings(cx);
            this.close_viewer(cx);
        })
        .detach();

        Self {
            session,
            rail,
            chat_list,
            navigation,
            placeholder,
            arrangement: Arrangement { beside: Vec::new(), stack: vec![Column::List] },
            chat: None,
            space_home: None,
            preview: None,
            profile: None,
            viewer: None,
            viewer_opening: false,
            recovery: RecoveryStatus::Unknown,
            recovery_key,
            recovery_busy: false,
            recovery_error: None,
            device_verified: None,
            verification: None,
            settings: None,
            settings_opening: false,
            incoming_call: None,
            room_settings: None,
            recovery_dialog: None,
            live_shares,
            leave_space: None,
            edit: None,
            forward: None,
            picker: None,
            verify_busy: false,
            last_alert: HashMap::new(),
            scroll_spots: HashMap::new(),
            pending_reveal: None,
            notice: Notice::default(),
            signing_out: false,
            profile_opened: Instant::now(),
            _tasks: tasks,
        }
    }

    fn on_chat_list(
        this: &mut Self,
        list: &Entity<ChatList>,
        event: &ChatListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ChatListEvent::OpenRoom(room) => {
                if room.is_invite || room.is_knocked {
                    this.show_preview(PreviewSource::Room(room.id.clone()), cx);
                    return;
                }
                this.preview = None;
                if let Some(current) = &this.chat
                    && current.read(cx).room.id == room.id
                {
                    this.reveal_pending(cx);
                    return;
                }
                this.close_chat(cx);
                this.space_home = None;
                let (session, shares, room) = (this.session.clone(), this.live_shares.clone(), room.clone());
                let draft = this.chat_list.update(cx, |list, cx| list.take_draft(&room.id, cx));
                // A link to a message goes to it; otherwise back to where
                // the chat was left.
                let linked = this.pending_reveal.as_ref().is_some_and(|(id, ..)| id == &room.id);
                let spot = this.scroll_spots.remove(&room.id).filter(|_| !linked);
                let chat = cx.new(|cx| ChatView::new(session, room, shares, window, cx));
                if let Some(draft) = draft {
                    chat.update(cx, |chat, cx| chat.set_draft(draft, window, cx));
                }
                if let Some(spot) = spot {
                    chat.update(cx, |chat, cx| chat.restore(spot, cx));
                }
                cx.subscribe_in(&chat, window, |this, chat, event, window, cx| {
                    this.on_chat_event(chat, event, window, cx)
                })
                .detach();
                this.chat = Some(chat);
                this.profile = None;
                this.reveal_pending(cx);
                cx.notify();
            }
            ChatListEvent::OpenPublicRoom(card) => this.show_preview(PreviewSource::Card(card.clone()), cx),
            ChatListEvent::OpenSpaceHome { space, focus } => {
                this.close_chat(cx);
                this.preview = None;
                this.profile = None;
                match &this.space_home {
                    Some(home) if &home.read(cx).space == space => {
                        home.update(cx, |home, cx| home.set_focus(focus.clone(), cx));
                    }
                    _ => {
                        let (session, list) = (this.session.clone(), this.chat_list.clone());
                        let (space, focus) = (space.clone(), focus.clone());
                        let home = cx.new(|cx| SpaceHome::new(session, list, space, focus, cx));
                        cx.subscribe(&home, |this, _, event: &SpaceHomeEvent, cx| match event {
                            SpaceHomeEvent::Open(room_id) => this.open_room(room_id, cx),
                            SpaceHomeEvent::Failed(message) => this.show_notice(message.clone(), cx),
                        })
                        .detach();
                        this.space_home = Some(home);
                    }
                }
                cx.notify();
            }
            ChatListEvent::LeaveSpace(space) => {
                let name = list
                    .read(cx)
                    .spaces()
                    .iter()
                    .find(|entry| &entry.id == space)
                    .map_or_else(|| space.to_string(), |entry| entry.name.clone());
                let (session, space) = (this.session.clone(), space.clone());
                let dialog = cx.new(|cx| LeaveSpaceDialog::new(session, space, name, cx));
                this.show_dialog(
                    |this| &mut this.leave_space,
                    dialog,
                    cx,
                    |this, event, cx| {
                        let LeaveSpaceEvent::Left(space) = event else { return };
                        if this.space_home.as_ref().is_some_and(|home| &home.read(cx).space == space) {
                            this.space_home = None;
                        }
                        this.chat_list.update(cx, |list, cx| {
                            if *list.folder() == Folder::Space(space.clone()) {
                                list.set_folder(Folder::All, cx);
                            }
                        });
                    },
                );
            }
            ChatListEvent::ShowList => {
                if !this.arrange(window, cx).shows(Column::List) {
                    this.back_to_list(cx);
                }
            }
            ChatListEvent::NewSpace => {
                this.open_edit(EditTarget::NewSpace, vec![Field::text(t!("common-name"), String::new())], window, cx);
            }
            ChatListEvent::StartChat(mode) => this.open_picker(mode.clone(), window, cx),
            ChatListEvent::OpenPerson(user_id) => this.open_person(user_id.clone(), window, cx),
            ChatListEvent::OpenMessage(hit) => {
                this.pending_reveal = Some((hit.room_id.clone(), hit.event_id.clone(), hit.thread_root.clone()));
                this.open_room(&hit.room_id, cx);
            }
            ChatListEvent::Settings(action) => Self::settings_action(this, *action, window, cx),
            ChatListEvent::ShowRoomInfo(room_id) => this.open_profile(ProfileTarget::Room(room_id.clone()), window, cx),
            ChatListEvent::MeChanged => {
                if let Some(settings) = this.settings.as_ref().and_then(|(_, view)| view.upgrade()) {
                    let me = list.read(cx).me().cloned();
                    settings.update(cx, |settings, cx| settings.set_profile(me, cx));
                }
            }
            ChatListEvent::RoomsChanged => {
                // The open chat shows the room as the list now has it.
                if let Some(chat) = &this.chat {
                    let shown = &chat.read(cx).room;
                    if let Some(room) = list.read(cx).known_room(&shown.id).filter(|room| *room != shown).cloned() {
                        chat.update(cx, |chat, cx| chat.set_room(room, cx));
                    }
                }
            }
            ChatListEvent::LeftRoom(room_id) => {
                if this.preview.as_ref().is_some_and(|preview| preview.read(cx).room_id().as_ref() == Some(room_id)) {
                    this.preview = None;
                    cx.notify();
                }
                if this.chat.as_ref().is_some_and(|chat| &chat.read(cx).room.id == room_id) {
                    this.chat = None;
                    this.profile = None;
                    cx.notify();
                }
            }
        }
    }

    /// Something picked in the rail's quick menu.
    fn settings_action(this: &mut Self, action: SettingsAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            SettingsAction::Open(section) => this.open_settings_at(Some(section), window, cx),
            SettingsAction::SignOut => this.confirm_sign_out(window, cx),
            SettingsAction::EditProfile => {
                let session = this.session.clone();
                let name = async move { session.own_display_name().await };
                runtime::run_in(window, cx, name, |this, result, window, cx| {
                    let full = result.ok().flatten().unwrap_or_default();
                    let name = work_chat_core::status::split(&full);
                    let fields = vec![
                        Field::text(t!("common-name"), name.name),
                        Field::text(t!("settings-status"), name.status.unwrap_or_default())
                            .placeholder(t!("settings-status-placeholder")),
                    ];
                    this.open_edit(EditTarget::Profile, fields, window, cx);
                })
                .detach();
            }
        }
    }

    /// Shows `dialog` in its `slot` until it says anything; it goes then,
    /// and `then` hears what it said.
    fn show_dialog<D: EventEmitter<E>, E: 'static>(
        &mut self,
        slot: fn(&mut Self) -> &mut Option<Entity<D>>,
        dialog: Entity<D>,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &E, &mut Context<Self>) + 'static,
    ) {
        cx.subscribe(&dialog, move |this, _, event, cx| {
            *slot(this) = None;
            then(this, event, cx);
            cx.notify();
        })
        .detach();
        *slot(self) = Some(dialog);
        cx.notify();
    }

    fn open_room(&mut self, room_id: &OwnedRoomId, cx: &mut Context<Self>) {
        self.chat_list.update(cx, |list, cx| list.open_room(room_id, cx));
    }

    fn open_edit(&mut self, target: EditTarget, fields: Vec<Field>, window: &mut Window, cx: &mut Context<Self>) {
        let (title, description, save) = match target {
            EditTarget::Room(_) => (t!("main-edit-chat-title"), None, t!("common-save")),
            EditTarget::ReportMessage(..) => {
                (t!("main-report-message-title"), Some(t!("main-report-message-description")), t!("main-report"))
            }
            EditTarget::ReportUser(_) => {
                (t!("main-report-person-title"), Some(t!("main-report-person-description")), t!("main-report"))
            }
            EditTarget::NewSpace => {
                (t!("common-new-space"), Some(t!("main-new-space-description")), t!("common-create"))
            }
            EditTarget::Profile => (t!("main-edit-profile-title"), None, t!("common-save")),
        };
        let dialog = cx.new(|cx| {
            let dialog = EditDialog::with_fields(title, fields, window, cx).save_label(save);
            match description {
                Some(description) => dialog.description(description),
                None => dialog,
            }
        });
        cx.subscribe(&dialog, |this, dialog, event: &EditEvent, cx| match event {
            EditEvent::Close => {
                this.edit = None;
                cx.notify();
            }
            EditEvent::Save(values) => {
                let Some((_, target)) = &this.edit else { return };
                let (session, target, values) = (this.session.clone(), target.clone(), values.clone());
                let own_profile = matches!(target, EditTarget::Profile);
                runtime::run(
                    cx,
                    async move {
                        match target {
                            EditTarget::Room(room_id) => session.update_room(&room_id, &values[0], &values[1]).await,
                            EditTarget::Profile => session.set_display_name(&values[0], &values[1]).await,
                            EditTarget::NewSpace => session.create_space(&values[0]).await.map(|_| ()),
                            EditTarget::ReportMessage(room_id, event_id) => {
                                session.report_message(&room_id, &event_id, &values[0]).await
                            }
                            EditTarget::ReportUser(user_id) => session.report_user(&user_id, &values[0]).await,
                        }
                    },
                    move |this, result, cx| {
                        match result {
                            Ok(()) => {
                                // Only this dialog: the user may have closed
                                // it and opened another meanwhile.
                                if this.edit.as_ref().is_some_and(|(open, _)| *open == dialog) {
                                    this.edit = None;
                                }
                                if own_profile {
                                    this.own_profile_changed(cx);
                                }
                            }
                            Err(error) => dialog.update(cx, |dialog, cx| dialog.fail(format!("{error:#}"), cx)),
                        }
                        cx.notify();
                    },
                )
                .detach();
            }
        })
        .detach();
        self.edit = Some((dialog, target));
        cx.notify();
    }

    fn report(&mut self, target: EditTarget, window: &mut Window, cx: &mut Context<Self>) {
        let reason = Field::text(t!("main-report-reason"), String::new()).placeholder(t!("common-optional"));
        self.open_edit(target, vec![reason], window, cx);
    }

    fn chat_or_preview(&self) -> Option<AnyView> {
        self.chat.clone().map(AnyView::from).or_else(|| self.preview.clone().map(AnyView::from))
    }

    /// How the columns stand in the window as it is now.
    fn arrange(&self, window: &Window, cx: &gpui::App) -> Arrangement {
        let viewport = window.viewport_size().width;
        let width = f32::from(viewport - px(rail::WIDTH));
        let list_width = f32::from(self.chat_list.read(cx).column_width(viewport));
        let chat_open = self.chat.is_some() || self.preview.is_some();
        layout::arrange(width, list_width, chat_open, self.profile.is_some())
    }

    /// Takes the page showing off the stack, as its back button does.
    fn go_back(&mut self, cx: &mut Context<Self>) {
        match self.arrangement.stack.last() {
            Some(&Column::Info) if self.arrangement.stacked_over(Column::Info) => {
                self.profile = None;
                cx.notify();
            }
            Some(&Column::Pane) if self.arrangement.stacked_over(Column::Pane) => self.back_to_list(cx),
            _ => {}
        }
    }

    /// From the chat or a room's preview back to the list, in a window too
    /// narrow for both.
    fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.close_chat(cx);
        self.preview = None;
        self.profile = None;
        self.chat_list.update(cx, ChatList::clear_selection);
        cx.notify();
    }

    /// Closes the open chat, keeping its unsent text.
    fn close_chat(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.take() else { return };
        let (id, draft, spot) = {
            let chat = chat.read(cx);
            (chat.room.id.clone(), chat.draft(cx), chat.scroll_spot(cx))
        };
        match spot {
            Some(spot) => self.scroll_spots.insert(id.clone(), spot),
            None => self.scroll_spots.remove(&id),
        };
        chat.update(cx, |chat, cx| chat.leave(cx));
        self.chat_list.update(cx, |list, cx| list.set_draft(id, draft, cx));
    }

    fn on_chat_event(
        &mut self,
        chat: &Entity<ChatView>,
        event: &ChatEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ChatEvent::Back => self.back_to_list(cx),
            ChatEvent::OpenUser(user_id) => self.open_user(user_id.clone(), window, cx),
            ChatEvent::OpenRoomInfo => {
                if let Some(room_id) = self.open_room_id(cx) {
                    self.open_profile(ProfileTarget::Room(room_id), window, cx);
                }
            }
            ChatEvent::OpenMedia { item, is_video } => {
                let mut gallery = chat.read(cx).media_gallery(cx);
                let index = gallery.iter().position(|g| g.item.media.uri() == item.media.uri()).unwrap_or_else(|| {
                    let (item, is_video) = (item.clone(), *is_video);
                    gallery = vec![GalleryItem { item, is_video, sender_name: String::new(), timestamp: 0 }];
                    0
                });
                self.open_viewer(gallery, index, window, cx);
            }
            ChatEvent::VerifyUser(user_id) => self.verify_user(user_id.clone(), cx),
            ChatEvent::Report(event_id) => {
                self.report(EditTarget::ReportMessage(chat.read(cx).room.id.clone(), event_id.clone()), window, cx)
            }
            ChatEvent::Call(intent) => {
                let room = chat.read(cx).room.clone();
                self.open_call(room.id, room.name, *intent, cx);
            }
            ChatEvent::OpenLink(link) => self.open_link(link.clone(), window, cx),
            ChatEvent::Forward { event_id, thread } => {
                let room = &chat.read(cx).room;
                let (encrypted_only, source) = (room.is_encrypted, room.id.clone());
                let targets = self.chat_list.read(cx).forward_targets(encrypted_only);
                let rooms: Vec<_> = targets.into_iter().filter(|room| room.id != source).collect();
                let dialog = cx.new(|cx| ForwardDialog::new(rooms, encrypted_only, window, cx));
                cx.subscribe(&dialog, |this, _, event, cx| this.on_forward_event(event, cx)).detach();
                self.forward = Some((dialog, event_id.clone(), thread.clone()));
                cx.notify();
            }
        }
    }

    /// Show `gallery` from `index` in the viewer, full screen in a window of
    /// its own on this window's display, in place of one already open.
    fn open_viewer(&mut self, gallery: Vec<GalleryItem>, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewer_opening {
            return;
        }
        self.close_viewer(cx);
        self.viewer_opening = true;
        let session = self.session.clone();
        let main = cx.entity().downgrade();
        let main_window = window.window_handle();
        let opening = window::open(
            viewer::window_options(window, cx),
            move |window, cx| {
                let view = cx.new(|cx| MediaViewer::new(session, gallery, index, window, cx));
                let own = window.window_handle();
                let (on_event, on_release) = (main.clone(), main.clone());
                cx.subscribe(&view, move |_, event, cx| Self::on_viewer_event(&on_event, main_window, event, cx))
                    .detach();
                // However the window goes: closed here, by the system, or
                // as another window came forward.
                cx.observe_release(&view, move |_, cx| {
                    on_release.update(cx, |this, _| this.viewer.take_if(|(handle, _)| *handle == own)).ok();
                })
                .detach();
                main.update(cx, |this, _| this.viewer = Some((own, view.downgrade()))).ok();
                view
            },
            cx,
        );
        Self::opened(opening, |this| &mut this.viewer_opening, "the media viewer", Some(window::fullscreen), cx);
    }

    /// Once the window `opening` opens, or fails to: no longer opening
    /// (`flag`), and `then` on it.
    fn opened<R: 'static>(
        opening: Task<anyhow::Result<WindowHandle<R>>>,
        flag: fn(&mut Self) -> &mut bool,
        what: &'static str,
        then: Option<fn(&Window)>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |this, cx| {
                *flag(this) = false;
                match opened {
                    Ok(handle) => {
                        if let Some(then) = then {
                            handle.update(cx, |_, window, _| then(window)).ok();
                        }
                    }
                    Err(error) => tracing::warn!("could not open {what}: {error:#}"),
                }
            })
            .ok();
        })
        .detach();
    }

    /// What the viewer asks for, done in the main window.
    fn on_viewer_event(main: &WeakEntity<Self>, main_window: AnyWindowHandle, event: &ViewerEvent, cx: &mut App) {
        main_window
            .update(cx, |_, window, cx| {
                main.update(cx, |this, cx| match event {
                    ViewerEvent::Close => {
                        this.close_viewer(cx);
                        // Back to typing in the chat.
                        window.activate_window();
                        if let Some(chat) = &this.chat {
                            chat.update(cx, |chat, cx| chat.focus_composer(window, cx));
                        }
                    }
                    ViewerEvent::OpenExternally(item, decrypted) => {
                        this.open_externally(item.clone(), decrypted.clone(), cx)
                    }
                })
            })
            .ok();
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(None, window, cx);
    }

    /// Bring the settings window to the front, at `section` if given;
    /// opened over this window if it isn't open.
    fn open_settings_at(&mut self, section: Option<Section>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((handle, view)) = &self.settings
            && let Some(view) = view.upgrade()
        {
            if let Some(section) = section {
                view.update(cx, |view, cx| view.show(section, cx));
            }
            handle.update(cx, |_, window, _| window.activate_window()).ok();
            return;
        }
        if self.settings_opening {
            return;
        }
        self.settings_opening = true;
        let section = section.unwrap_or(Section::Account);
        let session = self.session.clone();
        let me = self.chat_list.read(cx).me().cloned();
        let main = cx.entity().downgrade();
        let opening = window::open(
            settings::window_options(window),
            move |window, cx| {
                let view = cx.new(|cx| SettingsView::new(session, me, section, window, cx));
                let own = window.window_handle();
                let on_event = main.clone();
                cx.subscribe(&view, move |_, event, cx| Self::on_settings_event(&on_event, own, event, cx)).detach();
                main.update(cx, |this, _| this.settings = Some((own, view.downgrade()))).ok();
                view
            },
            cx,
        );
        Self::opened(opening, |this| &mut this.settings_opening, "the settings window", None, cx);
    }

    /// What the settings window asks for: signing out, confirmed over it, or
    /// showing the user's new name or photo.
    fn on_settings_event(
        main: &WeakEntity<Self>,
        settings_window: AnyWindowHandle,
        event: &SettingsEvent,
        cx: &mut App,
    ) {
        match event {
            SettingsEvent::SignOut => {
                settings_window
                    .update(cx, |_, window, cx| main.update(cx, |this, cx| this.confirm_sign_out(window, cx)))
                    .ok();
            }
            SettingsEvent::ProfileChanged => {
                main.update(cx, |this, cx| this.own_profile_changed(cx)).ok();
            }
        }
    }

    /// Ask, over `window`, before signing out: what is lost depends on
    /// whether keys are backed up.
    fn confirm_sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let description = if self.recovery == RecoveryStatus::Ready {
            t!("main-sign-out-backed-up")
        } else {
            t!("main-sign-out-no-backup")
        };
        let (view, title, ok) = (cx.entity().downgrade(), t!("main-sign-out-title"), t!("common-sign-out"));
        super::confirm(window, cx, view, title, description, ok, true, |this, _, cx| {
            this.close_settings(cx);
            this.sign_out(cx);
        });
    }

    fn close_settings(&mut self, cx: &mut App) {
        close_window(self.settings.take(), cx);
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_list.update(cx, |list, cx| list.focus_search(window, cx));
    }

    pub fn find_in_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.chat {
            Some(chat) => chat.update(cx, |chat, cx| chat.open_find(window, cx)),
            None => self.focus_search(window, cx),
        }
    }

    pub fn switch_chat(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.chat_list.update(cx, |list, cx| list.select_relative(delta, cx));
    }

    fn open_picker(&mut self, mode: PickerMode, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        // Someone to invite may already be in the room: no suggestions there.
        let recent = match mode {
            PickerMode::Message | PickerMode::Group => self.chat_list.read(cx).recent_people(RECENT_PEOPLE),
            PickerMode::Invite { .. } => Vec::new(),
        };
        let picker = cx.new(|cx| PeoplePicker::new(session, mode, recent, window, cx));
        self.show_dialog(
            |this| &mut this.picker,
            picker,
            cx,
            |this, event, cx| match event {
                PickerEvent::Close => {}
                PickerEvent::Open(room_id) => this.open_room(room_id, cx),
                PickerEvent::Invited { failed } if failed.is_empty() => {
                    this.show_notice(t!("main-invitations-sent"), cx)
                }
                PickerEvent::Invited { failed } => {
                    let names: Vec<String> = failed.iter().map(ToString::to_string).collect();
                    this.show_notice(t!("main-invite-failed", names = names.join(", ")), cx)
                }
            },
        );
    }

    /// The chats one could pick, as the chat list has them: for a picker in
    /// another window.
    pub fn chat_rooms(&self, cx: &App) -> Vec<work_chat_core::rooms::RoomEntry> {
        self.chat_list.read(cx).forward_targets(false)
    }

    fn on_forward_event(&mut self, event: &ForwardEvent, cx: &mut Context<Self>) {
        let Some((_, event_id, thread)) = self.forward.take() else { return };
        cx.notify();
        let ForwardEvent::Pick(room) = event else { return };
        let Some(chat) = self.chat.clone() else { return };
        let task = chat.update(cx, |chat, cx| chat.forward(event_id, thread, room.id.clone(), cx));
        let name = room.name.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await.flatten();
            this.update(cx, |this, cx| match result {
                Ok(()) => this.show_notice(t!("main-forwarded", name = name), cx),
                Err(error) => this.show_notice(t!("main-forward-failed", error = format!("{error:#}")), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Jump to the message asked for, if its room is the open one.
    fn reveal_pending(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.clone() else { return };
        let Some((room_id, event_id, thread_root)) = self.pending_reveal.clone() else {
            return;
        };
        if chat.read(cx).room.id != room_id {
            return;
        }
        self.pending_reveal = None;
        chat.update(cx, |chat, cx| chat.reveal(event_id, thread_root, cx));
    }

    fn open_room_id(&self, cx: &App) -> Option<OwnedRoomId> {
        self.chat.as_ref().map(|chat| chat.read(cx).room.id.clone())
    }

    fn open_user(&mut self, user_id: OwnedUserId, window: &mut Window, cx: &mut Context<Self>) {
        let room_id = self.open_room_id(cx);
        self.open_profile(ProfileTarget::User { user_id, room_id }, window, cx);
    }

    /// A person picked in search: their direct chat if there is one,
    /// otherwise their profile (with "Send message").
    fn open_person(&mut self, user_id: OwnedUserId, window: &mut Window, cx: &mut Context<Self>) {
        match self.session.existing_direct_chat(&user_id) {
            Some(room_id) => self.open_room(&room_id, cx),
            None => self.open_profile(ProfileTarget::User { user_id, room_id: None }, window, cx),
        }
    }

    /// Open the direct chat with someone, creating it if needed.
    fn message_person(&mut self, user_id: OwnedUserId, cx: &mut Context<Self>) {
        if let Some(room_id) = self.session.existing_direct_chat(&user_id) {
            return self.open_room(&room_id, cx);
        }
        let session = self.session.clone();
        runtime::run(
            cx,
            async move { session.direct_chat_with(&user_id).await },
            move |this, result, cx| match result {
                Ok(room_id) => this.open_room(&room_id, cx),
                Err(error) => {
                    tracing::warn!("could not start the chat: {error:#}");
                    this.show_notice(t!("main-start-chat-failed", error = format!("{error:#}")), cx);
                }
            },
        )
        .detach();
    }

    /// A Matrix link: people open their profile, rooms open (or offer to
    /// join), messages open their room and scroll to them.
    pub(crate) fn open_link(&mut self, link: Permalink, window: &mut Window, cx: &mut Context<Self>) {
        match link {
            Permalink::User(user_id) => self.open_user(user_id, window, cx),
            Permalink::Room { room, event, via } => {
                let (session, target, target_via) = (self.session.clone(), room.clone(), via.clone());
                runtime::run(
                    cx,
                    async move { session.resolve_room(&target, target_via).await },
                    move |this, result, cx| match result {
                        Ok(RoomTarget::Joined(room_id)) => {
                            if let Some(event) = event {
                                this.pending_reveal = Some((room_id.clone(), event, None));
                            }
                            this.open_room(&room_id, cx);
                        }
                        Ok(RoomTarget::Other { .. }) => this.show_preview(PreviewSource::Link { room, via }, cx),
                        Err(error) => this.show_notice(format!("{error:#}"), cx),
                    },
                )
                .detach();
            }
        }
    }

    fn own_profile_changed(&mut self, cx: &mut Context<Self>) {
        self.chat_list.update(cx, ChatList::reload_me);
    }

    /// Show a room the user is not in, in place of a chat.
    fn show_preview(&mut self, source: PreviewSource, cx: &mut Context<Self>) {
        self.close_chat(cx);
        self.profile = None;
        let preview = super::room_preview::preview(&self.session, &self.chat_list, source, cx);
        cx.subscribe(&preview, |this, _, event, cx| match event {
            PreviewEvent::Open(room_id) => this.open_room(room_id, cx),
            PreviewEvent::Back => this.back_to_list(cx),
        })
        .detach();
        self.preview = Some(preview);
        cx.notify();
    }

    fn show_notice(&mut self, message: String, cx: &mut Context<Self>) {
        self.notice.show(message, |this: &mut Self| &mut this.notice, cx);
    }

    fn open_profile(&mut self, target: ProfileTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.as_ref().is_some_and(|p| p.read(cx).target == target) {
            return;
        }
        let session = self.session.clone();
        let panel = cx.new(|cx| ProfilePanel::new(session, target, cx));
        cx.subscribe_in(&panel, window, |this, _, event, window, cx| match event {
            ProfileEvent::Close => {
                this.profile = None;
                cx.notify();
            }
            ProfileEvent::Open(target) => this.open_profile(target.clone(), window, cx),
            ProfileEvent::Verify(user_id) => this.verify_user(user_id.clone(), cx),
            ProfileEvent::Message(user_id) => this.message_person(user_id.clone(), cx),
            ProfileEvent::OpenChat(room_id) => this.open_room(room_id, cx),
            ProfileEvent::ChangePhoto(room_id) => {
                super::change_photo(this.session.clone(), Some(room_id.clone()), cx, |this, _, notice, cx| {
                    this.show_notice(notice, cx)
                })
            }
            ProfileEvent::Report(user_id) => this.report(EditTarget::ReportUser(user_id.clone()), window, cx),
            ProfileEvent::ViewPhoto { photo, name } => {
                let item = MediaItem::picture(photo.clone(), name.clone());
                let photo = GalleryItem { item, is_video: false, sender_name: name.clone(), timestamp: 0 };
                this.open_viewer(vec![photo], 0, window, cx);
            }
            ProfileEvent::RoomSettings(room_id) => {
                let (session, room_id) = (this.session.clone(), room_id.clone());
                let dialog = cx.new(|cx| RoomSettingsDialog::new(session, room_id, window, cx));
                this.show_dialog(|this| &mut this.room_settings, dialog, cx, |_, _: &RoomSettingsClosed, _| {});
            }
            ProfileEvent::EditRoom { room_id, name, topic } => {
                let fields = vec![
                    Field::text(t!("common-name"), name.clone()),
                    Field::text(t!("common-description"), topic.clone()),
                ];
                this.open_edit(EditTarget::Room(room_id.clone()), fields, window, cx);
            }
            ProfileEvent::Invite { room_id, room_name } => {
                let mode = PickerMode::Invite { room_id: room_id.clone(), room_name: room_name.clone() };
                this.open_picker(mode, window, cx);
            }
        })
        .detach();
        self.profile = Some(panel);
        self.profile_opened = Instant::now();
        cx.notify();
    }

    /// Open a picture or video from the viewer in the default app for its
    /// type, from its copy in the private temp folder if `decrypted` names
    /// one. That copy is named for what it holds and is only ever a picture
    /// or video (`decrypt_media_to_private_file`), whatever name it was
    /// sent under, so no other kind of app is ever started this way.
    fn open_externally(&mut self, item: MediaItem, decrypted: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        if let Some(path) = decrypted {
            return crate::external::open_file(&path);
        }
        let session = self.session.clone();
        let decrypt = async move { session.decrypt_media_to_private_file(&item.media).await };
        runtime::run(cx, decrypt, |_, result, _| match result {
            Ok(path) => crate::external::open_file(&path),
            Err(error) => tracing::warn!("could not export file: {error:#}"),
        })
        .detach();
    }

    fn recover(&mut self, cx: &mut Context<Self>) {
        let key = self.recovery_key.read(cx).value().to_string();
        if key.trim().is_empty() || self.recovery_busy {
            return;
        }
        self.recovery_busy = true;
        self.recovery_error = None;
        cx.notify();
        let session = self.session.clone();
        runtime::run(cx, async move { session.recover(&key).await }, move |this, result, cx| {
            this.recovery_busy = false;
            if let Err(error) = result {
                this.recovery_error = Some(format!("{error:#}").into());
            }
            cx.notify();
        })
        .detach();
    }

    pub fn close_viewer(&mut self, cx: &mut App) {
        close_window(self.viewer.take(), cx);
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        if self.signing_out {
            return;
        }
        self.signing_out = true;
        notify::clear_all();
        self.verification = None;
        self.chat = None;
        self.profile = None;
        self.close_viewer(cx);
        cx.notify();
        let session = self.session.clone();
        runtime::run(cx, async move { session.logout().await }, |_, result, cx| {
            let notice = result.err().map(|error| {
                tracing::error!("sign-out did not finish cleanly: {error:#}");
                t!("main-sign-out-incomplete", error = format!("{error:#}"))
            });
            cx.emit(SignedOut { notice });
        })
        .detach();
    }

    /// A message arrived that the push rules say should notify.
    fn alert(&mut self, alert: Alert, window: &mut Window, cx: &mut Context<Self>) {
        let content = crate::settings::get(cx).notifications;
        if content == NotificationContent::Off {
            return;
        }
        // Already on screen.
        if window.is_window_active() && self.open_room_id(cx).as_ref() == Some(&alert.room_id) {
            return;
        }
        let now = Instant::now();
        if self.last_alert.get(&alert.room_id).is_some_and(|last| now.duration_since(*last) < ALERT_COOLDOWN) {
            return;
        }
        self.last_alert.insert(alert.room_id.clone(), now);
        notify::show(describe_alert(&alert, content));
    }

    fn ring(&mut self, call: IncomingCall, window: &mut Window, cx: &mut Context<Self>) {
        if self.incoming_call.is_some() {
            // One ringing call at a time; the other still shows in its chat.
            return;
        }
        let content = crate::settings::get(cx).notifications;
        if content != NotificationContent::Off {
            notify::show(DesktopNotification {
                title: if content == NotificationContent::Hidden {
                    t!("notification-incoming-call")
                } else {
                    t!("main-calling", name = call.caller_name.as_str())
                },
                body: call_kind(call.video),
                room: Some(call.room_id.clone()),
            });
        }
        let wait = call.until.saturating_sub(crate::format::now_ms());
        let expire = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            this.update(cx, |this, cx| {
                this.incoming_call = None;
                cx.notify();
            })
            .ok();
        });
        self.incoming_call = Some((call, expire));
        window.activate_window();
        cx.notify();
    }

    /// Open a room's call, in its own window.
    pub(crate) fn open_call(&self, room_id: OwnedRoomId, name: String, intent: CallIntent, cx: &mut Context<Self>) {
        super::call::open(self.session.clone(), room_id, name, intent, cx);
    }

    /// The call an agent asked for, which the user agreed to; with someone
    /// new, in a chat created for it.
    pub(crate) fn agent_call(&mut self, request: CallRequest, cx: &mut Context<Self>) {
        let CallRequest { place, name, intent, reply, .. } = request;
        let user_id = match place {
            CallPlace::Room(room_id) => {
                self.open_call(room_id.clone(), name, intent, cx);
                reply.send(Ok(Some(room_id))).ok();
                return;
            }
            CallPlace::NewChat(user_id) => user_id,
        };
        let session = self.session.clone();
        let create = async move { session.direct_chat_with(&user_id).await };
        runtime::run(cx, create, move |this, result, cx| {
            match &result {
                Ok(room_id) => this.open_call(room_id.clone(), name, intent, cx),
                Err(error) => this.show_notice(t!("main-start-chat-failed", error = format!("{error:#}")), cx),
            }
            reply.send(result.map(Some)).ok();
        })
        .detach();
    }

    fn answer_call(&mut self, join: bool, cx: &mut Context<Self>) {
        let Some((call, _)) = self.incoming_call.take() else { return };
        cx.notify();
        if join {
            return self.open_call(call.room_id, call.room_name, CallIntent::Join, cx);
        }
        let session = self.session.clone();
        let decline = async move { session.decline_call(&call.room_id, call.event_id).await };
        runtime::run(cx, decline, |this, result, cx| {
            if let Err(error) = result {
                this.show_notice(format!("{error:#}"), cx);
            }
        })
        .detach();
    }

    fn incoming_call_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (call, _) = self.incoming_call.as_ref()?;
        let icon = gpui_component::Icon::new(if call.video { Lucide::Video } else { Lucide::Phone });
        let caller = t!("main-calling", name = call.caller_name.as_str());
        let row = ListItem::new("incoming-call-row")
            .leading(icon.size(px(24.)).text_color(theme::link()))
            .title(div().font_weight(gpui::FontWeight::SEMIBOLD).child(caller))
            .detail(call_kind(call.video));
        let answer = |id: &'static str, label: String, join: bool| {
            Button::new(id).label(label).on_click(cx.listener(move |this, _, _, cx| this.answer_call(join, cx)))
        };
        let buttons = ui::buttons()
            .child(answer("decline-call", t!("common-decline"), false).danger())
            .child(answer("join-incoming-call", t!("common-join"), true).primary());
        Some(
            div()
                .absolute()
                .top_4()
                .right_4()
                .child(v_flex().w(px(320.)).p_4().gap_3().map(theme::card).child(row).child(buttons)),
        )
    }

    fn incoming_verification(&mut self, verification: Verification, window: &mut Window, cx: &mut Context<Self>) {
        if self.verification.is_some() {
            // One at a time; the other request times out on its own.
            return;
        }
        let content = crate::settings::get(cx).notifications;
        if !window.is_window_active() && content != NotificationContent::Off {
            notify::show(DesktopNotification {
                title: t!("notification-verification-title"),
                // "Hidden" names nobody, as for messages.
                body: if verification.is_self_verification() {
                    t!("notification-verification-own-device")
                } else if content == NotificationContent::Hidden {
                    t!("notification-verification-someone")
                } else {
                    t!("notification-verification-user", user = verification.other_user_id().to_string())
                },
                room: None,
            });
        }
        self.show_verification(verification, cx);
    }

    fn show_verification(&mut self, verification: Verification, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| VerificationDialog::new(verification, cx));
        self.show_dialog(|this| &mut this.verification, dialog, cx, |_, _: &VerificationEvent, _| {});
    }

    /// Ask this account's other devices to verify this one.
    fn verify_this_device(&mut self, cx: &mut Context<Self>) {
        let session = self.session.clone();
        self.start_verification(cx, async move { session.verify_this_device().await });
    }

    fn verify_user(&mut self, user_id: OwnedUserId, cx: &mut Context<Self>) {
        let session = self.session.clone();
        self.start_verification(cx, async move { session.verify_user(&user_id).await });
    }

    fn start_verification(
        &mut self,
        cx: &mut Context<Self>,
        request: impl Future<Output = anyhow::Result<Verification>> + Send + 'static,
    ) {
        if self.verify_busy || self.verification.is_some() {
            return;
        }
        self.verify_busy = true;
        self.recovery_error = None;
        cx.notify();
        runtime::run(cx, request, move |this, result, cx| {
            this.verify_busy = false;
            match result {
                Ok(verification) => this.show_verification(verification, cx),
                Err(error) => {
                    this.recovery_error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            }
        })
        .detach();
    }

    fn open_recovery(&mut self, mode: RecoveryMode, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let dialog = cx.new(|cx| RecoveryDialog::new(session, mode, window, cx));
        self.show_dialog(
            |this| &mut this.recovery_dialog,
            dialog,
            cx,
            |this, RecoveryEvent::Close(made_key), cx| {
                if *made_key {
                    this.show_notice(t!("main-backup-on"), cx);
                }
            },
        );
    }

    fn recovery_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let needs_key = self.recovery == RecoveryStatus::NeedsRecoveryKey;
        let unverified = self.device_verified == Some(false);
        let no_backup = self.recovery == RecoveryStatus::NotSetUp && !unverified;
        (needs_key || unverified || no_backup).then(|| {
            let (title, description) = match (unverified, needs_key) {
                (true, true) => (t!("main-verify-title"), t!("main-verify-or-unlock-description")),
                (true, false) => (t!("main-verify-title"), t!("main-verify-description")),
                _ if no_backup => (t!("common-back-up-keys"), t!("main-backup-description")),
                _ => (t!("main-unlock-title"), t!("main-unlock-description")),
            };
            ui::banner("recovery-banner")
                .wrap()
                .title(div().text_body().child(title))
                // A failed unlock says why in place of the description.
                .detail(match self.recovery_error.clone() {
                    Some(error) => ui::error(error).text_caption(),
                    None => ui::caption(description),
                })
                .when(unverified, |this| {
                    let verify =
                        Button::new("verify-device").icon(Lucide::ShieldCheck).label(t!("main-verify-with-device"));
                    this.child(
                        verify
                            .map(|button| if needs_key { button.outline() } else { button.primary() })
                            .loading(self.verify_busy)
                            .disabled(self.verify_busy || self.verification.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.verify_this_device(cx))),
                    )
                })
                .when(needs_key, |this| {
                    let busy = self.recovery_busy;
                    let recover =
                        Button::new("recover").primary().label(t!("main-unlock")).loading(busy).disabled(busy);
                    let lost = Button::new("lost-key").ghost().label(t!("main-lost-key")).disabled(busy);
                    this.child(div().w(px(280.)).child(Input::new(&self.recovery_key).disabled(busy)))
                        .child(recover.on_click(cx.listener(|this, _, _, cx| this.recover(cx))))
                        .child(lost.on_click(
                            cx.listener(|this, _, window, cx| this.open_recovery(RecoveryMode::Reset, window, cx)),
                        ))
                })
                .when(no_backup, |this| {
                    let set_up = cx.listener(|this, _, window, cx| this.open_recovery(RecoveryMode::SetUp, window, cx));
                    this.child(Button::new("set-up-backup").primary().label(t!("common-set-up")).on_click(set_up))
                })
        })
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let home = self
            .space_home
            .clone()
            .filter(|home| *self.chat_list.read(cx).folder() == Folder::Space(home.read(cx).space.clone()));
        // What fills the right side. A space's home stands in for the
        // placeholder: it shows only where that would.
        let text = if self.signing_out { t!("main-signing-out") } else { t!("main-no-chat") };
        self.placeholder.update(cx, |placeholder, cx| placeholder.set_text(text, cx));
        let pane = self
            .chat_or_preview()
            .or_else(|| home.map(AnyView::from))
            .unwrap_or_else(|| self.placeholder.clone().into());

        let viewport = window.viewport_size().width;
        let arrangement = self.arrange(window, cx);
        let pane_back = arrangement.stacked_over(Column::Pane);
        if let Some(chat) = &self.chat {
            chat.update(cx, |chat, cx| chat.set_back(pane_back, cx));
        }
        if let Some(preview) = &self.preview {
            preview.update(cx, |preview, cx| preview.set_back(pane_back, cx));
        }
        if let Some(profile) = &self.profile {
            profile.update(cx, |profile, cx| profile.set_fills(arrangement.stacked_over(Column::Info), cx));
        }
        self.chat_list.update(cx, |list, cx| list.set_mode(arrangement.list_mode(), cx));

        // Each column as a view. Cached ones are redrawn only when they
        // change, not whenever the window is; such a view must be given
        // its size.
        //
        // Not a chat, though: it is drawn again whenever its composer's
        // cursor blinks, and a cached view drawn again draws everything
        // cached inside it again too. Its messages and its composer are
        // the cached views, beside each other, under a chat drawn as usual.
        let full = || StyleRefinement::default().size_full();
        let list_layout = self.chat_list.read(cx).layout(viewport);
        let pane_is_chat = self.chat.as_ref().is_some_and(|chat| chat.entity_id() == pane.entity_id());
        let page = |column: &Column| match column {
            Column::List => Some(Page::cached(self.chat_list.clone())),
            Column::Pane if pane_is_chat => Some(Page::new(pane.clone())),
            Column::Pane => Some(Page::cached(pane.clone())),
            Column::Info => self.profile.clone().map(Page::cached),
        };
        let pages = arrangement.stack.iter().filter_map(page).collect();
        let beside: Vec<(Column, gpui::AnyElement)> = (arrangement.beside.iter())
            .filter_map(|column| {
                let view = match column {
                    Column::List => self.chat_list.clone().cached(list_layout.clone()).into_any_element(),
                    Column::Pane if pane_is_chat => pane.clone().into_any_element(),
                    Column::Pane => pane.clone().cached(full()).into_any_element(),
                    Column::Info => {
                        let profile = self.profile.clone()?;
                        let layout = profile.read(cx).layout();
                        profile.cached(layout).into_any_element()
                    }
                };
                Some((*column, view))
            })
            .collect();
        self.navigation.update(cx, |navigation, cx| navigation.set_pages(pages, cx));

        // Over the chat, or over everything when the chat doesn't show.
        let pane_shown = arrangement.shows(Column::Pane);
        let banner = self.recovery_banner(cx);
        let (mut pane_banner, top_banner) = if pane_shown { (banner, None) } else { (None, banner) };
        let mut row = h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.rail.clone().cached(StyleRefinement::default().h_full().w(px(rail::WIDTH)).flex_none()));
        for (column, view) in beside {
            row = match column {
                Column::Pane => row.child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .children(pane_banner.take())
                        .child(div().flex_1().min_h_0().child(view)),
                ),
                _ => row.child(view),
            };
        }
        let stack =
            v_flex().h_full().children(pane_banner).child(div().flex_1().min_h_0().child(self.navigation.clone()));
        // The info panel alone in the stack keeps its own width, and slides
        // in beside the chat as it opens.
        let stack = if arrangement.stack == [Column::Info] {
            let slid = motion::progress(self.profile_opened, motion::SOFT, window);
            motion::slid_in(stack.flex_none().w(px(layout::PROFILE_WIDTH)), slid)
        } else {
            stack.flex_1().min_w_0()
        };
        self.arrangement = arrangement;

        div()
            .size_full()
            .relative()
            .child(v_flex().size_full().children(top_banner).child(row.child(stack)))
            .children(self.notice.render())
            .children(
                self.incoming_call_card(cx)
                    .map(|card| motion::fade_in("incoming-call", motion::SOFT, div().absolute().inset_0().child(card))),
            )
            // Modals: each lays itself over the whole window, the newest on top.
            .children(self.forward.as_ref().map(|(dialog, _, _)| dialog.clone()))
            .children(self.picker.clone())
            .children(self.verification.clone())
            .children(self.leave_space.clone())
            .children(self.room_settings.clone())
            .children(self.recovery_dialog.clone())
            .children(self.edit.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

fn call_kind(video: bool) -> String {
    if video { t!("common-video-call") } else { t!("common-voice-call") }
}

fn close_window<T>(open: Option<(AnyWindowHandle, T)>, cx: &mut App) {
    if let Some((handle, _)) = open {
        handle.update(cx, |_, window, _| window.remove_window()).ok();
    }
}

/// The text of a desktop notification, revealing only what the user allowed.
fn describe_alert(alert: &Alert, content: NotificationContent) -> DesktopNotification {
    let room = Some(alert.room_id.clone());
    if content == NotificationContent::Hidden {
        let body = match alert.kind {
            AlertKind::Invite => t!("notification-new-invitation"),
            AlertKind::Message => t!("common-new-message"),
        };
        return DesktopNotification { title: crate::APP_NAME.to_owned(), body, room };
    }
    let what = match (alert.kind, &alert.text) {
        (AlertKind::Invite, _) => t!("notification-invited-you"),
        (_, Some(text)) if content == NotificationContent::Message => truncate(&crate::summary::summary(text), 140),
        _ if alert.is_highlight => t!("notification-mentioned-you"),
        _ => t!("common-new-message"),
    };
    if alert.is_direct {
        DesktopNotification { title: super::name::short(&alert.sender_name), body: what, room }
    } else {
        DesktopNotification {
            title: alert.room_name.clone(),
            body: super::name::sender_line(&alert.sender_name, &what),
            room,
        }
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// What the screenshot run (crate::demo) needs to move between screens.
#[cfg(feature = "demo")]
impl MainView {
    /// Every demo chat and the space folder have loaded.
    pub(crate) fn demo_ready(&self, cx: &gpui::App) -> bool {
        let list = self.chat_list.read(cx);
        list.room_count() >= 13 && !list.spaces().is_empty()
    }

    /// Back to the chat list alone: no chat, panel or dialog open.
    pub(crate) fn demo_reset(&mut self, cx: &mut Context<Self>) {
        self.back_to_list(cx);
        self.scroll_spots.clear();
        self.space_home = None;
        self.close_settings(cx);
        self.close_viewer(cx);
        self.chat_list.update(cx, |list, cx| list.set_folder(Folder::All, cx));
    }

    /// The open chat's last photo, in the viewer.
    pub(crate) fn demo_open_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = &self.chat else { return };
        let gallery = chat.read(cx).media_gallery(cx);
        if let Some(index) = gallery.iter().rposition(|item| !item.is_video) {
            self.open_viewer(gallery, index, window, cx);
        }
    }

    pub(crate) fn demo_viewer_window(&self) -> Option<AnyWindowHandle> {
        self.viewer.as_ref().map(|(handle, _)| *handle)
    }

    pub(crate) fn demo_open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(Some(section), window, cx);
    }

    pub(crate) fn demo_settings_to_bottom(&self, cx: &mut Context<Self>) {
        if let Some((_, view)) = &self.settings {
            view.update(cx, |view, cx| view.demo_scroll_to_bottom(cx)).ok();
        }
    }

    pub(crate) fn demo_settings_window(&self) -> Option<AnyWindowHandle> {
        self.settings.as_ref().map(|(handle, _)| *handle)
    }

    pub(crate) fn demo_open_room(&mut self, room_id: OwnedRoomId, cx: &mut Context<Self>) {
        self.open_room(&room_id, cx);
    }

    pub(crate) fn demo_focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = &self.chat {
            chat.update(cx, |chat, cx| chat.focus_composer(window, cx));
        }
    }

    pub(crate) fn demo_open_info(&mut self, room_id: OwnedRoomId, window: &mut Window, cx: &mut Context<Self>) {
        self.open_profile(ProfileTarget::Room(room_id), window, cx);
    }

    pub(crate) fn demo_open_space(&mut self, space: OwnedRoomId, cx: &mut Context<Self>) {
        self.chat_list.update(cx, |list, cx| list.open_space(space, cx));
    }
}
