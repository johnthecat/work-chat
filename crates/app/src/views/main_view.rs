//! The signed-in screen: chat list, open chat, profile panel, media viewer.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Context, DispatchPhase, Entity, EventEmitter, HitboxBehavior,
    IntoElement, MouseButton, MouseDownEvent, NavigationDirection, ParentElement as _, Render, ScrollDelta,
    ScrollEvent, SharedString, StyleRefinement, Styled as _, Task, TouchPhase, WeakEntity, Window, canvas, div,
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
    links::{Permalink, RoomTarget},
    settings::NotificationContent,
    timeline::MediaItem,
    verification::Verification,
};

use super::swipe::{Moved, Swipe, Toward};
use super::{
    chat::{CallsAvailable, ChatEvent, ChatView, ScrollSpot},
    chat_list::{ChatList, ChatListEvent, Folder},
    edit_dialog::{EditDialog, EditEvent, Field},
    forward::{ForwardDialog, ForwardEvent},
    layout::{self, Columns, ListMode},
    leave_space::{LeaveSpaceDialog, LeaveSpaceEvent},
    live_share::{LiveShareFailed, LiveShares},
    modal::{self, Modal},
    people_picker::{PeoplePicker, PickerEvent, PickerMode},
    profile::{ProfileEvent, ProfilePanel, ProfileTarget},
    qr_login::{QrMode, QrOutcome, QrPanel},
    recovery::{RecoveryDialog, RecoveryEvent, RecoveryMode},
    room_preview::{PreviewEvent, PreviewSource, RoomPreview},
    settings::{self, Section, SettingsAction, SettingsEvent, SettingsView},
    space_home::{SpaceHome, SpaceHomeEvent},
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
    Password,
    ExportKeys(std::path::PathBuf),
    ImportKeys(std::path::PathBuf),
}

pub struct SignedOut {
    pub notice: Option<String>,
}

/// The one column a narrow window shows: how deep it is, and its view.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Depth {
    List,
    Chat,
    Info,
}

/// A column pushed onto a narrow window, sliding in over the one under it,
/// or taken off it, sliding out to show the one under it.
struct Slide {
    view: AnyView,
    depth: Depth,
    out: bool,
    /// How far from its place it starts, in pixels: a column let go of
    /// mid-swipe goes on from where the fingers left it.
    from: f32,
    start: Instant,
}

/// How far a column must be pulled for letting go to take it off.
const BACK_DISTANCE: f32 = 120.;

pub struct MainView {
    session: Session,
    chat_list: Entity<ChatList>,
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
    /// Showing a code for a new device to sign in with, while it runs.
    link_device: Option<Entity<QrPanel<()>>>,
    room_settings: Option<Entity<super::room_settings::RoomSettingsDialog>>,
    /// Someone is calling, until answered, declined or it stops ringing.
    incoming_call: Option<(work_chat_core::call::IncomingCall, Task<()>)>,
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
    /// A chat to pick for something other than forwarding ([`Self::pick_chats`]).
    chat_picker: Option<Entity<ForwardDialog>>,
    verify_busy: bool,
    last_alert: HashMap<OwnedRoomId, Instant>,
    /// Where each chat left was scrolled to, while this session lasts.
    scroll_spots: HashMap<OwnedRoomId, ScrollSpot>,
    /// A message to jump to once its room opens: (room, event, thread root).
    pending_reveal: Option<(OwnedRoomId, OwnedEventId, Option<OwnedEventId>)>,
    /// A short-lived message at the bottom (errors of background actions).
    notice: Option<SharedString>,
    /// Hides the notice; a newer notice replaces it, and so its timer.
    notice_timer: Option<Task<()>>,
    signing_out: bool,
    /// The one column shown as of the last frame, when only one fits: a
    /// change to a deeper or shallower one slides.
    single: Option<(Depth, AnyView)>,
    slide: Option<Slide>,
    /// What fills the right side, and since when: each new one fades in.
    pane_shown: (Option<gpui::EntityId>, Instant),
    /// When the info panel opened: beside the chat, it slides in.
    profile_opened: Instant,
    /// A two-finger swipe to the right over a column pushed onto a narrow
    /// window, taking it off as on a phone: the column follows the
    /// fingers, showing the one under it.
    back_swipe: Option<Swipe>,
    /// Set when a swipe takes a column off: where its slide out starts.
    release_from: Option<f32>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<SignedOut> for MainView {}

impl MainView {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chat_list = cx.new(|cx| ChatList::new(&session, window, cx));
        cx.subscribe_in(&chat_list, window, Self::on_chat_list).detach();
        let live_shares = cx.new(|_| LiveShares::new(session.clone()));
        cx.subscribe(&live_shares, |this, _, LiveShareFailed(message), cx| {
            this.show_notice(message.clone(), cx);
        })
        .detach();

        let recovery_key =
            cx.new(|cx| InputState::new(window, cx).placeholder("Recovery key or passphrase").masked(true));
        cx.subscribe(&recovery_key, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.recover(cx);
            }
        })
        .detach();

        let recovery_task = runtime::follow(
            cx,
            || session.recovery_status(),
            |this, status, cx| {
                this.recovery = status;
                cx.notify();
            },
        );

        let mut revoked = runtime::enter(cx, || session.revoked());
        let revoked_task = cx.spawn(async move |this, cx| {
            if revoked.next().await.is_some() {
                notify::clear_all();
                this.update(cx, |_, cx| {
                    cx.emit(SignedOut {
                        notice: Some(
                            "This device was signed out by the server. All local data was deleted.".to_owned(),
                        ),
                    })
                })
                .ok();
            }
        });

        let verified_task = runtime::follow(
            cx,
            || session.device_verified(),
            move |this, verified, cx| {
                this.device_verified = verified;
                cx.notify();
            },
        );

        let requests_task =
            runtime::follow_in(window, cx, || session.verification_requests(), Self::incoming_verification);

        // When the homeserver can't be asked, calls are offered anyway: a
        // call that fails says why, a missing button doesn't.
        let calls_available_task = runtime::run(
            cx,
            {
                let session = session.clone();
                async move { Ok(session.calls_available().await) }
            },
            |_, available, cx| cx.set_global(CallsAvailable(available.ok().flatten().unwrap_or(true))),
        );

        let calls_task = runtime::follow_in(window, cx, || session.incoming_calls(), Self::ring);
        let alerts_task = runtime::follow_in(window, cx, || session.alerts(), Self::alert);

        cx.subscribe_in(&notify::clicks(cx), window, |this, _, NotificationClicked(room_id), window, cx| {
            cx.activate(true);
            window.activate_window();
            this.chat_list.update(cx, |list, cx| list.open_room(room_id, cx));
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
            chat_list,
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
            link_device: None,
            incoming_call: None,
            room_settings: None,
            recovery_dialog: None,
            live_shares,
            leave_space: None,
            edit: None,
            forward: None,
            picker: None,
            chat_picker: None,
            verify_busy: false,
            last_alert: HashMap::new(),
            scroll_spots: HashMap::new(),
            pending_reveal: None,
            notice: None,
            notice_timer: None,
            signing_out: false,
            single: None,
            slide: None,
            pane_shown: (None, Instant::now()),
            profile_opened: Instant::now(),
            back_swipe: None,
            release_from: None,
            _tasks: vec![
                recovery_task,
                revoked_task,
                verified_task,
                requests_task,
                alerts_task,
                calls_task,
                calls_available_task,
            ],
        }
    }

    /// Everything the chat list (and the settings menu in the rail) asks for.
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
                let session = this.session.clone();
                let room = room.clone();
                let draft = this.chat_list.update(cx, |list, cx| list.take_draft(&room.id, cx));
                let shares = this.live_shares.clone();
                let chat = cx.new(|cx| ChatView::new(session, room, shares, window, cx));
                if let Some(draft) = draft {
                    chat.update(cx, |chat, cx| chat.set_draft(draft, window, cx));
                }
                // A link to a message goes to it; otherwise back to where
                // the chat was left.
                let room_id = chat.read(cx).room.id.clone();
                let linked = this.pending_reveal.as_ref().is_some_and(|(id, ..)| id == &room_id);
                if let Some(spot) = this.scroll_spots.remove(&room_id).filter(|_| !linked) {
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
            ChatListEvent::OpenPublicRoom(card) => {
                this.show_preview(PreviewSource::Card(card.clone()), cx);
            }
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
                            SpaceHomeEvent::Open(room_id) => {
                                this.chat_list.update(cx, |list, cx| list.open_room(room_id, cx));
                            }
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
                cx.subscribe(&dialog, |this, _, event: &LeaveSpaceEvent, cx| {
                    if let LeaveSpaceEvent::Left(space) = event {
                        if this.space_home.as_ref().is_some_and(|home| &home.read(cx).space == space) {
                            this.space_home = None;
                        }
                        this.chat_list.update(cx, |list, cx| {
                            if *list.folder() == Folder::Space(space.clone()) {
                                list.set_folder(Folder::All, cx);
                            }
                        });
                    }
                    this.leave_space = None;
                    cx.notify();
                })
                .detach();
                this.leave_space = Some(dialog);
                cx.notify();
            }
            ChatListEvent::ShowList => {
                let chat_open = this.chat.is_some() || this.preview.is_some();
                if this.fit(window, cx)(chat_open, this.profile.is_some()).list_mode() == ListMode::Hidden {
                    this.back_to_list(cx);
                }
            }
            ChatListEvent::NewSpace => {
                this.open_edit(EditTarget::NewSpace, vec![Field::text("Name", String::new())], window, cx);
            }
            ChatListEvent::StartChat(mode) => {
                this.open_picker(mode.clone(), window, cx);
            }
            ChatListEvent::OpenPerson(user_id) => {
                this.open_person(user_id.clone(), window, cx);
            }
            ChatListEvent::OpenMessage(hit) => {
                this.pending_reveal = Some((hit.room_id.clone(), hit.event_id.clone(), hit.thread_root.clone()));
                let room_id = hit.room_id.clone();
                this.chat_list.update(cx, |list, cx| list.open_room(&room_id, cx));
            }
            ChatListEvent::Settings(action) => Self::settings_action(this, *action, window, cx),
            ChatListEvent::ShowRoomInfo(room_id) => {
                this.open_profile(ProfileTarget::Room(room_id.clone()), window, cx);
            }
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

    /// Something picked in the settings window or the rail's quick menu.
    fn settings_action(this: &mut Self, action: SettingsAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            SettingsAction::Open(section) => this.open_settings_at(Some(section), window, cx),
            SettingsAction::ChangePhoto => this.pick_photo(None, cx),
            SettingsAction::SignOut => {
                let recovery = this.recovery == RecoveryStatus::Ready;
                let description = if recovery {
                    "Messages and keys stored on this device are deleted. Your key backup lets you read your encrypted messages after signing in again."
                } else {
                    "Messages and keys stored on this device are deleted. Key backup isn\u{2019}t set up, so encrypted messages may become unreadable after signing in again."
                };
                let view = cx.entity().downgrade();
                super::confirm(window, cx, view, "Sign out?", description, "Sign out", true, |this, _, cx| {
                    this.close_settings(cx);
                    this.sign_out(cx);
                });
            }
            SettingsAction::ChangePassword => {
                let session = this.session.clone();
                let page = async move { session.password_page().await };
                runtime::run_in(window, cx, page, |this, result, window, cx| match result {
                    // Accounts that sign in through the browser change it there.
                    Ok(Some(url)) => {
                        cx.open_url(url.as_str());
                        this.show_notice(
                            "Change your password on your account page, opened in the browser.".to_owned(),
                            cx,
                        );
                    }
                    Ok(None) => {
                        let fields = vec![
                            Field::secret("Current password"),
                            Field::secret("New password"),
                            Field::secret("New password again"),
                        ];
                        this.open_edit(EditTarget::Password, fields, window, cx);
                    }
                    Err(error) => this.show_notice(format!("{error:#}"), cx),
                })
                .detach();
            }
            SettingsAction::EditProfile => {
                let session = this.session.clone();
                let name = async move { session.own_display_name().await };
                runtime::run_in(window, cx, name, |this, result, window, cx| {
                    let full = result.ok().flatten().unwrap_or_default();
                    let name = work_chat_core::status::split(&full);
                    let fields = vec![
                        Field::text("Name", name.name),
                        Field::text("Status", name.status.unwrap_or_default())
                            .placeholder("OOO, on leave, back Monday…"),
                    ];
                    this.open_edit(EditTarget::Profile, fields, window, cx);
                })
                .detach();
            }
            SettingsAction::LinkDevice => {
                let session = this.session.clone();
                let panel = cx.new(|cx| QrPanel::new(QrMode::LinkDevice, move || session.link_device(), window, cx));
                cx.subscribe(&panel, |this, _, outcome: &QrOutcome<()>, cx| {
                    this.link_device = None;
                    match outcome {
                        QrOutcome::Done(()) => {
                            this.show_notice("The new device is signed in and verified.".to_owned(), cx)
                        }
                        QrOutcome::Failed(error) => this.show_notice(error.to_string(), cx),
                        QrOutcome::Cancelled => {}
                    }
                    cx.notify();
                })
                .detach();
                this.link_device = Some(panel);
                cx.notify();
            }
            SettingsAction::MoveKeys { export } => {
                let home = std::env::home_dir().unwrap_or_default();
                let start = [home.join("Documents"), home].into_iter().find(|dir| dir.is_dir()).unwrap_or_default();
                let picked = if export {
                    let name = format!("matrix-keys-{}.txt", chrono::Local::now().format("%Y-%m-%d"));
                    let path = cx.prompt_for_new_path(&start, Some(&name));
                    cx.spawn(async move |_, _| path.await.ok().and_then(Result::ok).flatten())
                } else {
                    let picked = pick_one_file(cx, "Import");
                    cx.spawn(async move |_, _| picked.await)
                };
                cx.spawn_in(window, async move |this, cx| {
                    let Some(path) = picked.await else { return };
                    this.update_in(cx, |this, window, cx| {
                        let (target, fields) = if export {
                            (
                                EditTarget::ExportKeys(path),
                                vec![Field::secret("Passphrase"), Field::secret("Repeat passphrase")],
                            )
                        } else {
                            (EditTarget::ImportKeys(path), vec![Field::secret("Passphrase")])
                        };
                        this.open_edit(target, fields, window, cx);
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    fn open_room_settings(&mut self, room_id: OwnedRoomId, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let dialog = cx.new(|cx| super::room_settings::RoomSettingsDialog::new(session, room_id, window, cx));
        cx.subscribe(&dialog, |this, _, _: &super::room_settings::RoomSettingsClosed, cx| {
            this.room_settings = None;
            cx.notify();
        })
        .detach();
        self.room_settings = Some(dialog);
        cx.notify();
    }

    fn open_edit(&mut self, target: EditTarget, fields: Vec<Field>, window: &mut Window, cx: &mut Context<Self>) {
        let (title, description, save) = match target {
            EditTarget::Room(_) => ("Edit chat", None, "Save"),
            EditTarget::ReportMessage(..) => (
                "Report message",
                Some(
                    "Your server\u{2019}s admins get a link to the message and your reason. In an encrypted chat they can\u{2019}t read the message itself. The sender isn\u{2019}t told.",
                ),
                "Report",
            ),
            EditTarget::ReportUser(_) => (
                "Report person",
                Some("Your server\u{2019}s admins get their Matrix ID and your reason. They aren\u{2019}t told."),
                "Report",
            ),
            EditTarget::NewSpace => (
                "New space",
                Some("A space lists rooms together. It starts invite-only; add rooms and invite people from its page."),
                "Create",
            ),
            EditTarget::Profile => ("Edit profile", None, "Save"),
            EditTarget::ExportKeys(_) => (
                "Export message keys",
                Some(
                    "Every message key on this device goes into the file, locked with this passphrase (at least 12 characters). Anyone with the file and the passphrase can read your encrypted messages: keep both safe, and delete the file once you\u{2019}ve used it.",
                ),
                "Export",
            ),
            EditTarget::ImportKeys(_) => (
                "Import message keys",
                Some("The passphrase the file was exported with. Keys this device already has are skipped."),
                "Import",
            ),
            EditTarget::Password => (
                "Change password",
                Some("At least 8 characters. Your other sessions stay signed in."),
                "Change password",
            ),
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
                let session = this.session.clone();
                let target = target.clone();
                let own_profile = matches!(target, EditTarget::Profile);
                let values = values.clone();
                runtime::run(
                    cx,
                    async move {
                        // Some(text): shown once the dialog closes.
                        let done = match target {
                            EditTarget::ExportKeys(path) => {
                                anyhow::ensure!(values[0] == values[1], "the passphrases differ");
                                let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
                                session.export_room_keys(path, &values[0]).await?;
                                return Ok(Some(format!("Keys exported to {name}")));
                            }
                            EditTarget::ImportKeys(path) => {
                                let (new, total) = session.import_room_keys(path, &values[0]).await?;
                                return Ok(Some(format!("Imported {new} new keys of {total}")));
                            }
                            EditTarget::Room(room_id) => session.update_room(&room_id, &values[0], &values[1]).await,
                            EditTarget::Profile => session.set_display_name(&values[0], &values[1]).await,
                            EditTarget::NewSpace => session.create_space(&values[0]).await.map(|_| ()),
                            EditTarget::ReportMessage(room_id, event_id) => {
                                session.report_message(&room_id, &event_id, &values[0]).await
                            }
                            EditTarget::ReportUser(user_id) => session.report_user(&user_id, &values[0]).await,
                            EditTarget::Password => {
                                anyhow::ensure!(values[1] == values[2], "the new passwords differ");
                                session.change_password(&values[0], &values[1]).await
                            }
                        };
                        done.map(|()| None)
                    },
                    move |this, result, cx| {
                        match result {
                            Ok(notice) => {
                                // Only this dialog: the user may have closed
                                // it and opened another meanwhile.
                                if this.edit.as_ref().is_some_and(|(open, _)| *open == dialog) {
                                    this.edit = None;
                                }
                                if let Some(notice) = notice {
                                    this.show_notice(notice, cx);
                                }
                                if own_profile {
                                    this.own_profile_changed(cx);
                                }
                            }
                            Err(error) => dialog.update(cx, |dialog, cx| {
                                dialog.busy = false;
                                dialog.error = Some(format!("{error:#}").into());
                                cx.notify();
                            }),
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

    /// Notes the one column a narrow window shows; a deeper one slides in
    /// over the last, a shallower one is shown under the last sliding out.
    fn track_single(&mut self, columns: Columns, width: f32) {
        let pane = || self.chat.clone().map(AnyView::from).or_else(|| self.preview.clone().map(AnyView::from));
        let single = match columns {
            Columns::Info => self.profile.clone().map(|view| (Depth::Info, view.into())),
            Columns::Chat if self.profile.is_none() => pane().map(|view| (Depth::Chat, view)),
            Columns::List if self.profile.is_none() => Some((Depth::List, self.chat_list.clone().into())),
            _ => None,
        };
        let slide = match (&self.single, &single) {
            (Some((last, _)), Some((depth, view))) if depth > last => Some((view.clone(), *depth, false)),
            (Some((last, view)), Some((depth, _))) if depth < last => Some((view.clone(), *last, true)),
            _ => None,
        };
        self.single = single;
        let release_from = self.release_from.take();
        let Some((view, depth, out)) = slide else { return };
        let from = match out {
            true => release_from.unwrap_or(0.),
            false => width,
        };
        self.start_slide(view, depth, out, from);
    }

    /// Replaces any slide still going; each frame moves it (see
    /// [`Render::render`]), the last one ends it.
    fn start_slide(&mut self, view: AnyView, depth: Depth, out: bool, from: f32) {
        self.slide = Some(Slide { view, depth, out, from, start: Instant::now() });
    }

    /// The columns the window has room for, given whether a chat and the
    /// info panel are open.
    fn fit(&self, window: &Window, cx: &gpui::App) -> impl Fn(bool, bool) -> Columns + use<> {
        let viewport = window.viewport_size().width;
        let width = f32::from(viewport - px(super::rail::WIDTH));
        let list_width = f32::from(self.chat_list.read(cx).column_width(viewport));
        move |chat, profile| layout::columns(width, list_width, chat, profile)
    }

    /// Takes the column a narrow window shows off it, as its back button
    /// does.
    fn go_back(&mut self, cx: &mut Context<Self>) {
        match self.single.as_ref().map(|(depth, _)| *depth) {
            Some(Depth::Info) => {
                self.profile = None;
                cx.notify();
            }
            Some(Depth::Chat) => self.back_to_list(cx),
            Some(Depth::List) | None => {}
        }
    }

    /// Whether the window shows one column with another under it.
    fn can_go_back(&self) -> bool {
        self.single.as_ref().is_some_and(|(depth, _)| *depth > Depth::List)
    }

    /// A trackpad scroll over the columns. Returns whether the swipe took
    /// it, so nothing under it scrolls.
    fn back_swipe_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let ScrollDelta::Pixels(delta) = event.delta else {
            return false;
        };
        match event.touch_phase {
            TouchPhase::Started => {
                // Not while a column is still sliding.
                self.back_swipe =
                    (self.can_go_back() && self.slide.is_none()).then(|| Swipe::new(Toward::Right, BACK_DISTANCE));
                false
            }
            TouchPhase::Moved => {
                // After the fingers lift, the swipe keeps its momentum, which
                // would scroll the list it uncovered sideways.
                let Some(swipe) = self.back_swipe.as_mut() else {
                    return false;
                };
                let moved = swipe.moved(delta);
                if moved == Moved::Pulled {
                    cx.notify();
                }
                moved.taken()
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.back_swipe_release(event.touch_phase, cx);
                false
            }
        }
    }

    /// The fingers lifted: the column goes off if pulled far enough, or
    /// eases back into place.
    fn back_swipe_release(&mut self, phase: TouchPhase, cx: &mut Context<Self>) {
        let Some((from, back)) = self.back_swipe.as_mut().and_then(|swipe| swipe.release(phase)) else {
            return;
        };
        if back {
            self.release_from = Some(from);
            self.go_back(cx);
        } else if let Some((depth, view)) = self.single.clone() {
            self.start_slide(view, depth, false, from);
        }
        cx.notify();
    }

    /// Hears trackpad swipes and the mouse's back button over the columns,
    /// ahead of what's in them; a dialog over them keeps them.
    fn back_swipe_listener(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event({
                    let (view, hitbox) = (view.clone(), hitbox.clone());
                    move |event: &ScrollEvent, phase, window, cx| {
                        // The end comes wherever the pointer is by then.
                        let ended = matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                        if phase != DispatchPhase::Capture || !(ended || hitbox.should_handle_scroll(window)) {
                            return;
                        }
                        let took = view.update(cx, |this, cx| this.back_swipe_scroll(event, cx)).unwrap_or(false);
                        if took {
                            cx.stop_propagation();
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    let back = event.button == MouseButton::Navigate(NavigationDirection::Back);
                    if phase == DispatchPhase::Capture && back && hitbox.is_hovered(window) {
                        view.update(cx, |this, cx| this.go_back(cx)).ok();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(super::rail::WIDTH))
        .right_0()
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
            ChatEvent::OpenUser(user_id) => {
                let room_id = self.chat.as_ref().map(|chat| chat.read(cx).room.id.clone());
                self.open_profile(ProfileTarget::User { user_id: user_id.clone(), room_id }, window, cx);
            }
            ChatEvent::OpenRoomInfo => {
                if let Some(chat) = &self.chat {
                    let room_id = chat.read(cx).room.id.clone();
                    self.open_profile(ProfileTarget::Room(room_id), window, cx);
                }
            }
            ChatEvent::OpenMedia { item, is_video } => {
                let mut gallery = chat.read(cx).media_gallery();
                let index = match gallery.iter().position(|g| g.item.media.uri() == item.media.uri()) {
                    Some(index) => index,
                    None => {
                        gallery = vec![GalleryItem {
                            item: item.clone(),
                            is_video: *is_video,
                            sender_name: String::new(),
                            timestamp: 0,
                        }];
                        0
                    }
                };
                self.open_viewer(gallery, index, window, cx);
            }
            ChatEvent::OpenFile(item) => self.open_externally(item.clone(), None, window, cx),
            ChatEvent::VerifyUser(user_id) => self.verify_user(user_id.clone(), cx),
            ChatEvent::Report(event_id) => {
                let room_id = chat.read(cx).room.id.clone();
                let reason = Field::text("Reason", String::new()).placeholder("Optional");
                self.open_edit(EditTarget::ReportMessage(room_id, event_id.clone()), vec![reason], window, cx);
            }
            ChatEvent::Call(intent) => {
                let room = chat.read(cx).room.clone();
                super::call::open(self.session.clone(), room.id, room.name, *intent, cx);
            }
            ChatEvent::OpenLink(link) => self.open_link(link.clone(), window, cx),
            ChatEvent::Forward { event_id, thread } => {
                let encrypted_only = chat.read(cx).room.is_encrypted;
                let source = chat.read(cx).room.id.clone();
                let rooms: Vec<_> = self
                    .chat_list
                    .read(cx)
                    .forward_targets(encrypted_only)
                    .into_iter()
                    .filter(|room| room.id != source)
                    .collect();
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
                cx.subscribe(&view, {
                    let main = main.clone();
                    move |_, event: &ViewerEvent, cx| Self::on_viewer_event(&main, main_window, event, cx)
                })
                .detach();
                // However the window goes: closed here, by the system, or
                // as another window came forward.
                cx.observe_release(&view, {
                    let main = main.clone();
                    move |_, cx| {
                        main.update(cx, |this, _| {
                            if this.viewer.as_ref().is_some_and(|(handle, _)| *handle == own) {
                                this.viewer = None;
                            }
                        })
                        .ok();
                    }
                })
                .detach();
                main.update(cx, |this, _| this.viewer = Some((own, view.downgrade()))).ok();
                view
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |this, cx| {
                this.viewer_opening = false;
                match opened {
                    Ok(handle) => {
                        handle.update(cx, |_, window, _| window::fullscreen(window)).ok();
                    }
                    Err(error) => tracing::warn!("could not open the media viewer: {error:#}"),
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
                        this.open_externally(item.clone(), decrypted.clone(), window, cx)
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
        let main_window = window.window_handle();
        let opening = window::open(
            settings::window_options(window),
            move |window, cx| {
                let view = cx.new(|cx| SettingsView::new(session, me, section, window, cx));
                let own = window.window_handle();
                cx.subscribe(&view, {
                    let main = main.clone();
                    move |_, event: &SettingsEvent, cx| Self::on_settings_event(&main, main_window, own, event, cx)
                })
                .detach();
                main.update(cx, |this, _| this.settings = Some((own, view.downgrade()))).ok();
                view
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |this, _| {
                this.settings_opening = false;
                if let Err(error) = opened {
                    tracing::warn!("could not open the settings window: {error:#}");
                }
            })
            .ok();
        })
        .detach();
    }

    /// What the settings window asks for. Dialogs open in the main window,
    /// brought to the front; signing out is confirmed where it was asked.
    fn on_settings_event(
        main: &WeakEntity<Self>,
        main_window: AnyWindowHandle,
        settings_window: AnyWindowHandle,
        event: &SettingsEvent,
        cx: &mut App,
    ) {
        let (target, activate) = match event {
            SettingsEvent::Action(SettingsAction::SignOut) => (settings_window, false),
            SettingsEvent::Action(SettingsAction::ChangePhoto) | SettingsEvent::ProfileChanged => (main_window, false),
            SettingsEvent::Action(_) => (main_window, true),
        };
        target
            .update(cx, |_, window, cx| {
                if activate {
                    window.activate_window();
                }
                main.update(cx, |this, cx| match event {
                    SettingsEvent::Action(action) => Self::settings_action(this, *action, window, cx),
                    SettingsEvent::ProfileChanged => this.own_profile_changed(cx),
                })
            })
            .ok();
    }

    fn close_settings(&mut self, cx: &mut App) {
        if let Some((handle, _)) = self.settings.take() {
            handle.update(cx, |_, window, _| window.remove_window()).ok();
        }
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
        cx.subscribe(&picker, |this, _, event, cx| {
            this.picker = None;
            match event {
                PickerEvent::Close => {}
                PickerEvent::Open(room_id) => this.chat_list.update(cx, |list, cx| list.open_room(room_id, cx)),
                PickerEvent::Invited { failed } if failed.is_empty() => {
                    this.show_notice("Invitations sent".to_owned(), cx)
                }
                PickerEvent::Invited { failed } => {
                    let names: Vec<String> = failed.iter().map(ToString::to_string).collect();
                    this.show_notice(format!("Could not invite {}", names.join(", ")), cx)
                }
            }
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
        cx.notify();
    }

    /// Ask for chats (the ones `keep` keeps, no spaces or invitations),
    /// ticked, then confirmed with `confirm`, over everything, Settings
    /// included; `on_pick` gets them.
    pub fn pick_chats(
        &mut self,
        title: &'static str,
        confirm: &'static str,
        keep: impl Fn(&work_chat_core::rooms::RoomEntry) -> bool,
        on_pick: impl Fn(&[work_chat_core::rooms::RoomEntry], &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rooms = self.chat_list.read(cx).forward_targets(false).into_iter().filter(|room| keep(room)).collect();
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
                Ok(()) => this.show_notice(format!("Forwarded to {name}"), cx),
                Err(error) => this.show_notice(format!("Could not forward: {error:#}"), cx),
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

    /// A person picked in search: their direct chat if there is one,
    /// otherwise their profile (with "Send message").
    fn open_person(&mut self, user_id: OwnedUserId, window: &mut Window, cx: &mut Context<Self>) {
        match self.session.existing_direct_chat(&user_id) {
            Some(room_id) => self.chat_list.update(cx, |list, cx| list.open_room(&room_id, cx)),
            None => self.open_profile(ProfileTarget::User { user_id, room_id: None }, window, cx),
        }
    }

    /// Open the direct chat with someone, creating it if needed.
    fn message_person(&mut self, user_id: OwnedUserId, cx: &mut Context<Self>) {
        if let Some(room_id) = self.session.existing_direct_chat(&user_id) {
            self.chat_list.update(cx, |list, cx| list.open_room(&room_id, cx));
            return;
        }
        let session = self.session.clone();
        runtime::run(
            cx,
            async move { session.direct_chat_with(&user_id).await },
            move |this, result, cx| match result {
                Ok(room_id) => this.chat_list.update(cx, |list, cx| list.open_room(&room_id, cx)),
                Err(error) => {
                    tracing::warn!("could not start the chat: {error:#}");
                    this.show_notice(format!("Could not start the chat: {error:#}"), cx);
                }
            },
        )
        .detach();
    }

    /// A Matrix link: people open their profile, rooms open (or offer to
    /// join), messages open their room and scroll to them.
    pub(crate) fn open_link(&mut self, link: Permalink, window: &mut Window, cx: &mut Context<Self>) {
        match link {
            Permalink::User(user_id) => {
                let room_id = self.chat.as_ref().map(|chat| chat.read(cx).room.id.clone());
                self.open_profile(ProfileTarget::User { user_id, room_id }, window, cx);
            }
            Permalink::Room { room, event, via } => {
                let session = self.session.clone();
                let target = room.clone();
                let target_via = via.clone();
                runtime::run(
                    cx,
                    async move { session.resolve_room(&target, target_via).await },
                    move |this, result, cx| match result {
                        Ok(RoomTarget::Joined(room_id)) => {
                            if let Some(event) = event {
                                this.pending_reveal = Some((room_id.clone(), event, None));
                            }
                            this.chat_list.update(cx, |list, cx| list.open_room(&room_id, cx));
                        }
                        Ok(RoomTarget::Other { .. }) => this.show_preview(PreviewSource::Link { room, via }, cx),
                        Err(error) => this.show_notice(format!("{error:#}"), cx),
                    },
                )
                .detach();
            }
        }
    }

    /// Ask for an image and make it the user's photo, or the room's.
    fn pick_photo(&mut self, room_id: Option<OwnedRoomId>, cx: &mut Context<Self>) {
        let picked = pick_one_file(cx, "Use as photo");
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else { return };
            this.update(cx, |this, cx| {
                let session = this.session.clone();
                let own = room_id.is_none();
                let set = async move { session.set_photo(room_id.as_deref(), &path).await };
                runtime::run(cx, set, move |this, result, cx| match result {
                    Ok(()) => {
                        this.show_notice("Photo changed".to_owned(), cx);
                        if own {
                            this.own_profile_changed(cx);
                        }
                    }
                    Err(error) => this.show_notice(format!("Could not change the photo: {error:#}"), cx),
                })
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// The user's name or photo changed: show the new ones.
    fn own_profile_changed(&mut self, cx: &mut Context<Self>) {
        self.chat_list.update(cx, ChatList::reload_me);
    }

    /// Show a room the user is not in, in place of a chat.
    fn show_preview(&mut self, source: PreviewSource, cx: &mut Context<Self>) {
        self.close_chat(cx);
        self.profile = None;
        let preview = super::room_preview::preview(&self.session, &self.chat_list, source, cx);
        cx.subscribe(&preview, |this, _, PreviewEvent::Open(room_id), cx| {
            this.chat_list.update(cx, |list, cx| list.open_room(room_id, cx));
        })
        .detach();
        self.preview = Some(preview);
        cx.notify();
    }

    fn show_notice(&mut self, message: String, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        cx.notify();
        self.notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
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
            ProfileEvent::ChangePhoto(room_id) => this.pick_photo(room_id.clone(), cx),
            ProfileEvent::Report(user_id) => {
                let reason = Field::text("Reason", String::new()).placeholder("Optional");
                this.open_edit(EditTarget::ReportUser(user_id.clone()), vec![reason], window, cx);
            }
            ProfileEvent::RoomSettings(room_id) => this.open_room_settings(room_id.clone(), window, cx),
            ProfileEvent::EditRoom { room_id, name, topic } => {
                let fields = vec![Field::text("Name", name.clone()), Field::text("Description", topic.clone())];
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

    /// Open a received file in the default app for its type, from its
    /// copy in the private temp folder if `decrypted` names one. Types that
    /// could run code (programs, scripts, shortcuts…) need a confirmation.
    fn open_externally(
        &mut self,
        item: MediaItem,
        decrypted: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if work_chat_core::media::opens_safely(&item.filename) {
            self.decrypt_and_open(item, decrypted, cx);
            return;
        }
        let title = format!("Open \u{201c}{}\u{201d}?", crate::format::one_line(&item.filename));
        let text = "Files of this type can run programs or change your computer. Open it only if you \
                    trust the sender and were expecting this file.";
        let view = cx.entity().downgrade();
        super::confirm(window, cx, view, title, text, "Open anyway", true, move |this, _, cx| {
            this.decrypt_and_open(item.clone(), decrypted.clone(), cx)
        });
    }

    /// Decrypt a file into the private temp folder, unless it already is
    /// there, and hand it to the OS.
    fn decrypt_and_open(&mut self, item: MediaItem, decrypted: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        if let Some(path) = decrypted {
            crate::external::open_file(&path);
            return;
        }
        let session = self.session.clone();
        let decrypt = async move { session.decrypt_to_private_file(&item.media, &item.filename).await };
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

    /// Close the photo or video viewer's window, if open.
    pub fn close_viewer(&mut self, cx: &mut App) {
        if let Some((handle, _)) = self.viewer.take() {
            handle.update(cx, |_, window, _| window.remove_window()).ok();
        }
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
                format!("Signed out, but some local data could not be deleted: {error:#}")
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
        let open = self.chat.as_ref().map(|chat| chat.read(cx).room.id.clone());
        if window.is_window_active() && open.as_ref() == Some(&alert.room_id) {
            return;
        }
        let now = Instant::now();
        if self.last_alert.get(&alert.room_id).is_some_and(|last| now.duration_since(*last) < ALERT_COOLDOWN) {
            return;
        }
        self.last_alert.insert(alert.room_id.clone(), now);
        notify::show(describe_alert(&alert, content));
    }

    fn ring(&mut self, call: work_chat_core::call::IncomingCall, window: &mut Window, cx: &mut Context<Self>) {
        if self.incoming_call.is_some() {
            // One ringing call at a time; the other still shows in its chat.
            return;
        }
        let content = crate::settings::get(cx).notifications;
        if content != NotificationContent::Off {
            notify::show(DesktopNotification {
                title: if content == NotificationContent::Hidden {
                    "Incoming call".to_owned()
                } else {
                    format!("{} is calling", call.caller_name)
                },
                body: if call.video { "Video call" } else { "Voice call" }.to_owned(),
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

    fn answer_call(&mut self, join: bool, cx: &mut Context<Self>) {
        let Some((call, _)) = self.incoming_call.take() else { return };
        cx.notify();
        if join {
            super::call::open(
                self.session.clone(),
                call.room_id,
                call.room_name,
                work_chat_core::call::CallIntent::Join,
                cx,
            );
            return;
        }
        let session = self.session.clone();
        runtime::run(
            cx,
            async move { session.decline_call(&call.room_id, call.event_id).await },
            |this, result, cx| {
                if let Err(error) = result {
                    this.show_notice(format!("{error:#}"), cx);
                }
            },
        )
        .detach();
    }

    fn incoming_call_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (call, _) = self.incoming_call.as_ref()?;
        Some(
            div().absolute().top_4().right_4().child(
                v_flex()
                    .w(px(320.))
                    .p_4()
                    .gap_3()
                    .map(theme::card)
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                gpui_component::Icon::new(if call.video {
                                    gpui_kit_assets::IconName::Video
                                } else {
                                    gpui_kit_assets::IconName::Phone
                                })
                                .size(px(24.))
                                .text_color(theme::link()),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(format!("{} is calling", call.caller_name)),
                                    )
                                    .child(div().text_small().text_color(theme::text_muted()).child(if call.video {
                                        "Video call"
                                    } else {
                                        "Voice call"
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                Button::new("decline-call")
                                    .danger()
                                    .label("Decline")
                                    .on_click(cx.listener(|this, _, _, cx| this.answer_call(false, cx))),
                            )
                            .child(
                                Button::new("join-incoming-call")
                                    .primary()
                                    .label("Join")
                                    .on_click(cx.listener(|this, _, _, cx| this.answer_call(true, cx))),
                            ),
                    ),
            ),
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
                title: "Verification request".to_owned(),
                // "Hidden" names nobody, as for messages.
                body: if verification.is_self_verification() {
                    "Another of your devices asks to verify this one.".to_owned()
                } else if content == NotificationContent::Hidden {
                    "Someone asks to verify each other.".to_owned()
                } else {
                    format!("{} asks to verify each other.", verification.other_user_id())
                },
                room: None,
            });
        }
        self.show_verification(verification, cx);
    }

    fn show_verification(&mut self, verification: Verification, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| VerificationDialog::new(verification, cx));
        cx.subscribe(&dialog, |this, _, VerificationEvent::Close, cx| {
            this.verification = None;
            cx.notify();
        })
        .detach();
        self.verification = Some(dialog);
        cx.notify();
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
        cx.subscribe(&dialog, |this, _, RecoveryEvent::Close(made_key), cx| {
            this.recovery_dialog = None;
            if *made_key {
                this.show_notice("Key backup is on.".to_owned(), cx);
            }
            cx.notify();
        })
        .detach();
        self.recovery_dialog = Some(dialog);
        cx.notify();
    }

    fn recovery_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let needs_key = self.recovery == RecoveryStatus::NeedsRecoveryKey;
        let unverified = self.device_verified == Some(false);
        let no_backup = self.recovery == RecoveryStatus::NotSetUp && !unverified;
        (needs_key || unverified || no_backup).then(|| {
            h_flex()
                .flex_none()
                .gap_3()
                .px_4()
                .py_2()
                .map(theme::top_bar)
                .child(
                    v_flex()
                        .flex_1()
                        .child(div().text_body().child(if unverified {
                            "Verify this device"
                        } else if no_backup {
                            "Back up your encryption keys"
                        } else {
                            "Unlock encrypted message history"
                        }))
                        .child(
                            div()
                                .text_caption()
                                .text_color(self.recovery_error.as_ref().map_or(theme::text_muted(), |_| theme::danger()))
                                .child(self.recovery_error.clone().unwrap_or_else(|| {
                                    match (unverified, needs_key) {
                                        (true, true) => "Confirm it's you from another signed-in device, or with the recovery key you saved when you set up secure backup.",
                                        (true, false) => "Confirm it's you from another signed-in device, so others can trust this one.",
                                        _ if no_backup => "Without a backup, losing this device means losing your encrypted message history.",
                                        _ => "Enter the recovery key you saved when you set up secure backup.",
                                    }
                                    .into()
                                })),
                        ),
                )
                .when(unverified, |this| {
                    this.child(
                        Button::new("verify-device")
                            .when(!needs_key, |button| button.primary())
                            .when(needs_key, |button| button.outline())
                            .icon(Lucide::ShieldCheck)
                            .label("Use another device")
                            .loading(self.verify_busy)
                            .disabled(self.verify_busy || self.verification.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.verify_this_device(cx))),
                    )
                })
                .when(needs_key, |this| {
                    this.child(
                        div()
                            .w(px(280.))
                            .child(Input::new(&self.recovery_key).disabled(self.recovery_busy)),
                    )
                    .child(
                        Button::new("recover")
                            .primary()
                            .label("Unlock")
                            .loading(self.recovery_busy)
                            .disabled(self.recovery_busy)
                            .on_click(cx.listener(|this, _, _, cx| this.recover(cx))),
                    )
                    .child(
                        Button::new("lost-key")
                            .ghost()
                            .label("Lost the key?")
                            .disabled(self.recovery_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_recovery(RecoveryMode::Reset, window, cx)
                            })),
                    )
                })
                .when(no_backup, |this| {
                    this.child(
                        Button::new("set-up-backup")
                            .primary()
                            .label("Set up")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_recovery(RecoveryMode::SetUp, window, cx)
                            })),
                    )
                })
        })
    }
}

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

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let home = self
            .space_home
            .clone()
            .filter(|home| *self.chat_list.read(cx).folder() == Folder::Space(home.read(cx).space.clone()));
        // What fills the right side; each new one fades in.
        let pane = (self.chat.clone().map(AnyView::from))
            .or_else(|| self.preview.clone().map(AnyView::from))
            .or_else(|| home.map(AnyView::from));
        let pane_id = pane.as_ref().map(AnyView::entity_id);
        if self.pane_shown.0 != pane_id {
            self.pane_shown = (pane_id, Instant::now());
        }
        // A space's home stands in for the placeholder: it shows only
        // where that would.
        let viewport = window.viewport_size().width;
        let width = viewport - px(super::rail::WIDTH);
        let chat_open = self.chat.is_some() || self.preview.is_some();
        let fit = self.fit(window, cx);
        let columns = fit(chat_open, self.profile.is_some());
        let list_hidden = columns.list_mode() == ListMode::Hidden;
        if let Some(chat) = &self.chat {
            chat.update(cx, |chat, cx| chat.set_back(list_hidden, cx));
        }
        if let Some(profile) = &self.profile {
            profile.update(cx, |profile, cx| profile.set_fills(columns == Columns::Info, cx));
        }
        self.track_single(columns, f32::from(width));
        // A slide's position, and the end of it.
        let slid = self.slide.as_ref().map(|slide| motion::progress(slide.start, motion::PUSH, window));
        if slid == Some(1.) {
            self.slide = None;
        }
        // A column the fingers pull aside, and how far.
        let pulled = self
            .back_swipe
            .as_ref()
            .and_then(Swipe::pull)
            .zip(self.single.clone())
            .map(|(pull, (depth, view))| (depth, view, pull.min(f32::from(width))));
        // While a column slides in (or is pulled aside), the one under it
        // shows as without it.
        let sliding_in = match &pulled {
            Some((depth, _, _)) => Some(*depth),
            None => self.slide.as_ref().filter(|slide| !slide.out).map(|slide| slide.depth),
        };
        let columns = match sliding_in {
            Some(Depth::Chat) => fit(false, false),
            Some(Depth::Info) => fit(chat_open, false),
            _ => columns,
        };
        let profile = self.profile.clone().filter(|_| sliding_in != Some(Depth::Info));
        self.chat_list.update(cx, |list, cx| list.set_mode(columns.list_mode(), cx));
        let column =
            |view: AnyView| div().absolute().top_0().bottom_0().w(width).flex().bg(theme::chat_bg()).child(view);
        let left = px(super::rail::WIDTH);
        let slide = match (pulled, &self.slide) {
            (Some((_, view, dx)), _) => Some(column(view).left(left + px(dx)).into_any_element()),
            (None, Some(slide)) => {
                let away = motion::slide_across(slid.unwrap_or(1.), width, slide.from, slide.out);
                Some(column(slide.view.clone()).left(left + px(away)).into_any_element())
            }
            (None, None) => None,
        };
        let back_listener = (self.can_go_back() || self.back_swipe.is_some()).then(|| self.back_swipe_listener(cx));
        // A preview has no header of its own to go back from.
        let preview_back = (list_hidden && self.chat.is_none() && self.preview.is_some()).then(|| {
            div().absolute().top_2().left_2().child(
                layout::back_button("preview-back").on_click(cx.listener(|this, _, _, cx| this.back_to_list(cx))),
            )
        });
        // Cached: redrawn only when it changes, not whenever the list does.
        let chat = match pane {
            Some(view) => view.cached(StyleRefinement::default().size_full()).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(div().px_3().py_1().rounded_full().bg(theme::pill_bg()).text_body().child(if self.signing_out {
                    "Signing out…"
                } else {
                    "Select a chat to start messaging"
                }))
                .into_any_element(),
        };

        // Over the chat, or over everything when the chat doesn't show.
        let (pane_banner, top_banner) = match self.recovery_banner(cx) {
            banner if columns.pane() => (banner, None),
            banner => (None, banner),
        };
        let verification = self.verification.clone();
        let forward = self.forward.as_ref().map(|(dialog, _, _)| dialog.clone());
        let picker = self.picker.clone();
        let notice = self.notice.clone().map(|notice| {
            let id = SharedString::from(format!("notice-{notice}"));
            div().absolute().bottom(px(90.)).left_0().right_0().flex().justify_center().child(motion::rise_in(
                id,
                div()
                    .max_w(px(520.))
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .bg(theme::pill_bg())
                    .border_1()
                    .border_color(theme::divider())
                    .text_body()
                    .child(notice),
            ))
        });

        div()
            .size_full()
            .relative()
            .children(back_listener)
            .child(
                v_flex().size_full().children(top_banner).child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(self.chat_list.clone().cached(self.chat_list.read(cx).layout(viewport)))
                        .when(columns.pane(), |this| {
                            this.child(
                                v_flex()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .children(pane_banner)
                                    .child({
                                        // Alone in the window it came by sliding (or is
                                        // under one sliding out): fading too would flash.
                                        let fade = match list_hidden {
                                            true => 1.,
                                            false => motion::progress(self.pane_shown.1, motion::QUICK, window),
                                        };
                                        div().flex_1().min_h_0().opacity(fade).child(chat)
                                    })
                                    .children(preview_back),
                            )
                        })
                        .when_some(profile, |this, profile| {
                            if columns == Columns::Info {
                                this.child(div().flex_1().min_w_0().h_full().flex().child(profile))
                            } else {
                                let slid = motion::progress(self.profile_opened, motion::SOFT, window);
                                this.child(motion::slid_in(div().h_full().flex_none().child(profile), slid))
                            }
                        }),
                ),
            )
            .children(slide)
            .children(notice)
            .children(
                self.incoming_call_card(cx)
                    .map(|card| motion::fade_in("incoming-call", motion::SOFT, div().absolute().inset_0().child(card))),
            )
            // Modals: each lays itself over the whole window, the newest on top.
            .children(forward)
            .children(picker)
            .children(self.chat_picker.clone())
            .children(verification)
            .children(self.link_device.clone().map(|panel| {
                Modal::new(
                    "link-device",
                    modal::call(cx, |this, _, cx| {
                        this.link_device = None;
                        cx.notify();
                    }),
                )
                .width(px(400.))
                .px_6()
                .pb_6()
                .child(panel)
            }))
            .children(self.leave_space.clone())
            .children(self.room_settings.clone())
            .children(self.recovery_dialog.clone())
            .children(self.edit.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

/// The text of a desktop notification, revealing only what the user allowed.
fn describe_alert(alert: &Alert, content: NotificationContent) -> DesktopNotification {
    let room = Some(alert.room_id.clone());
    if content == NotificationContent::Hidden {
        let body = match alert.kind {
            AlertKind::Invite => "New invitation",
            AlertKind::Message => "New message",
        };
        return DesktopNotification { title: crate::APP_NAME.to_owned(), body: body.to_owned(), room };
    }
    let what = match (alert.kind, &alert.text) {
        (AlertKind::Invite, _) => "Invited you".to_owned(),
        (_, Some(text)) if content == NotificationContent::Message => truncate(text, 140),
        _ if alert.is_highlight => "Mentioned you".to_owned(),
        _ => "New message".to_owned(),
    };
    if alert.is_direct {
        DesktopNotification { title: super::name::short(&alert.sender_name), body: what, room }
    } else {
        DesktopNotification {
            title: alert.room_name.clone(),
            body: format!("{}: {what}", super::name::short(&alert.sender_name)),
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
        let gallery = chat.read(cx).media_gallery();
        if let Some(index) = gallery.iter().rposition(|item| !item.is_video) {
            self.open_viewer(gallery, index, window, cx);
        }
    }

    /// The viewer's window, once open.
    pub(crate) fn demo_viewer_window(&self) -> Option<AnyWindowHandle> {
        self.viewer.as_ref().map(|(handle, _)| *handle)
    }

    /// The settings window, once open.
    pub(crate) fn demo_settings_window(&self) -> Option<AnyWindowHandle> {
        self.settings.as_ref().map(|(handle, _)| *handle)
    }

    pub(crate) fn demo_open_room(&mut self, room_id: OwnedRoomId, cx: &mut Context<Self>) {
        self.chat_list.update(cx, |list, cx| list.open_room(&room_id, cx));
    }

    pub(crate) fn demo_open_info(&mut self, room_id: OwnedRoomId, window: &mut Window, cx: &mut Context<Self>) {
        self.open_profile(ProfileTarget::Room(room_id), window, cx);
    }

    pub(crate) fn demo_open_space(&mut self, space: OwnedRoomId, cx: &mut Context<Self>) {
        self.chat_list.update(cx, |list, cx| list.open_space(space, cx));
    }
}
