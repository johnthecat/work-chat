//! Right-hand panel with a user's or a room's profile.

use gpui::{
    AnyElement, ClickEvent, Context, Div, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled as _, Task,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use work_chat_core::{
    OwnedRoomId, OwnedUserId, Session,
    media::Media,
    people::{ChatInCommon, Person},
    rooms::{RoomDetails, UserDetails},
};

use super::avatar::avatar;
use super::ui::{self, ListItem};
use crate::theme::TextScale as _;
use crate::{runtime, theme};
use gpui_kit_assets::IconName as Lucide;

use super::layout::PROFILE_WIDTH;

#[derive(Clone, PartialEq)]
pub enum ProfileTarget {
    User { user_id: OwnedUserId, room_id: Option<OwnedRoomId> },
    Room(OwnedRoomId),
}

#[derive(Clone)]
pub enum ProfileEvent {
    Close,
    Open(ProfileTarget),
    Verify(OwnedUserId),
    /// Open (or start) the direct chat with this person.
    Message(OwnedUserId),
    /// Open this chat.
    OpenChat(OwnedRoomId),
    /// Invite people to this room.
    Invite {
        room_id: OwnedRoomId,
        room_name: String,
    },
    /// Change the room's name and description.
    EditRoom {
        room_id: OwnedRoomId,
        name: String,
        topic: String,
    },
    /// Pick a new photo for this room.
    ChangePhoto(OwnedRoomId),
    /// Who can join, history, encryption, address.
    RoomSettings(OwnedRoomId),
    /// Report this person to the server's admins.
    Report(OwnedUserId),
    /// Show the person's or the room's photo whole, in the viewer.
    ViewPhoto {
        photo: Media,
        name: String,
    },
}

/// Members listed before "Show all".
const MEMBERS_SHOWN: usize = 50;

enum Loaded {
    Loading,
    User(UserDetails),
    Room(RoomDetails),
    Failed(SharedString),
}

pub struct ProfilePanel {
    pub target: ProfileTarget,
    own_user: OwnedUserId,
    session: Session,
    /// The last action that failed.
    error: Option<SharedString>,
    loaded: Loaded,
    /// The direct chat this person is the other side of. Such a chat is
    /// shown as the person: the room behind it is a technicality.
    direct_chat: Option<RoomDetails>,
    /// What a person wrote as their status (with their presence).
    status: Option<SharedString>,
    /// The groups shared with the person.
    chats: Vec<ChatInCommon>,
    /// A room's members, once loaded.
    members: Option<Vec<Person>>,
    /// The panel shows the room's members alone, all of them.
    show_all_members: bool,
    /// Where the list of all members is scrolled to.
    members_scroll: UniformListScrollHandle,
    /// It takes the window, in place of the chat, which doesn't fit beside
    /// it: closing it goes back to the chat.
    fills: bool,
    _task: Task<()>,
    /// Loads `status`, once a person is shown.
    _status_task: Option<Task<()>>,
    /// Loads `chats`, too.
    _chats_task: Option<Task<()>>,
    _members_task: Option<Task<()>>,
}

impl EventEmitter<ProfileEvent> for ProfilePanel {}

/// Something done to another person from their profile.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Moderation {
    Remove,
    Ban,
    Ignore,
    Unignore,
}

impl Moderation {
    /// Its button's id, label and icon.
    fn button(self) -> (&'static str, String, Lucide) {
        match self {
            Moderation::Remove => ("remove-from-chat", t!("profile-remove-from-chat"), Lucide::UserMinus),
            Moderation::Ban => ("ban-user", t!("common-ban"), Lucide::Ban),
            Moderation::Ignore => ("ignore-user", t!("common-ignore"), Lucide::EyeOff),
            Moderation::Unignore => ("stop-ignoring", t!("profile-stop-ignoring"), Lucide::Eye),
        }
    }

    /// What its confirmation says, about `name`: title, description, button.
    fn confirmation(self, name: &str) -> (String, String, String) {
        match self {
            Moderation::Remove => {
                (t!("profile-remove-title", name = name), t!("profile-remove-description"), t!("profile-remove-ok"))
            }
            Moderation::Ban => (t!("profile-ban-title", name = name), t!("profile-ban-description"), t!("common-ban")),
            Moderation::Ignore => {
                (t!("profile-ignore-title", name = name), t!("profile-ignore-description"), t!("common-ignore"))
            }
            Moderation::Unignore => (
                t!("profile-unignore-title", name = name),
                t!("profile-unignore-description"),
                t!("profile-unignore-ok"),
            ),
        }
    }
}

impl ProfilePanel {
    /// Report, then remove, ban (with the power to), and ignore.
    fn moderation(&self, user: &UserDetails, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // Nobody is removed from, or banned in, a one-to-one chat.
        let direct = self.direct_chat.is_some();
        let mut actions = Vec::new();
        if user.can_remove && !direct {
            actions.push(Moderation::Remove);
        }
        if user.can_ban && !direct {
            actions.push(Moderation::Ban);
        }
        actions.push(if user.is_ignored { Moderation::Unignore } else { Moderation::Ignore });
        let report = ProfileEvent::Report(user.id.clone());
        let report = ask("report-user", Lucide::ShieldAlert, t!("common-report"), report, cx).ghost();
        v_flex().gap_1().pt_2().child(report.text_color(theme::danger())).children(actions.into_iter().map(|action| {
            let (name, user_id) = (user.display_name().to_owned(), user.id.clone());
            let (id, label, icon) = action.button();
            let danger = action != Moderation::Unignore;
            Button::new(id).ghost().icon(icon).label(label).when(danger, |b| b.text_color(theme::danger())).on_click(
                cx.listener(move |_, _, window, cx| {
                    let (title, description, ok) = action.confirmation(&name);
                    let (panel, user_id) = (cx.entity().downgrade(), user_id.clone());
                    super::confirm(window, cx, panel, title, description, ok, danger, move |panel, _, cx| {
                        panel.moderate(action, user_id.clone(), cx)
                    });
                }),
            )
        }))
    }

    /// Pick another role for them, with a confirmation.
    fn role_menu(&self, user: &UserDetails, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use gpui_component::menu::PopupMenuItem;
        let panel = cx.entity().downgrade();
        let (current, own) = (user.power_level.unwrap_or(0), user.own_power_level);
        let (roles, name, user_id) = (user.roles.clone(), user.display_name().to_owned(), user.id.clone());
        let button = Button::new("change-role").small().dropdown_caret(true);
        let button = button.label(t!("profile-role-with-level", role = role(current), level = current));
        let button = button.tooltip(t!("profile-change-role"));
        super::float::dropdown("change-role-menu", button, false, move |menu, _, _| {
            roles.iter().fold(menu, |menu, &level| {
                let (panel, name, user_id) = (panel.clone(), name.clone(), user_id.clone());
                let item = PopupMenuItem::new(role(level)).checked(level == current).disabled(level == current);
                menu.item(item.on_click(move |_, window, cx| {
                    let (panel, user_id, name) = (panel.clone(), user_id.clone(), name.clone());
                    super::float::in_parent(window, cx, move |window, cx| {
                        let lasting = own == Some(level);
                        let description = if lasting {
                            t!("profile-role-lasting")
                        } else if level < current {
                            t!("profile-role-lower")
                        } else {
                            t!("profile-role-higher")
                        };
                        let title = t!("profile-role-title", name = name.as_str(), role = role_key(level));
                        let ok = t!("profile-change-role-ok");
                        super::confirm(window, cx, panel, title, description, ok, lasting || level < current, {
                            move |panel, _, cx| panel.set_role(user_id.clone(), level, cx)
                        });
                    });
                }))
            })
        })
    }

    fn set_role(&mut self, user_id: OwnedUserId, level: i64, cx: &mut Context<Self>) {
        let ProfileTarget::User { room_id: Some(room_id), .. } = &self.target else { return };
        let (session, room_id, target) = (self.session.clone(), room_id.clone(), user_id.clone());
        let change = async move { session.set_power_level(&room_id, &target, level).await };
        self.change_user("changing the role", user_id, change, cx, move |user| {
            user.power_level = Some(level);
            // After making someone as powerful as oneself, nothing more can
            // be done to them.
            if user.own_power_level.is_some_and(|own| level >= own) {
                user.roles.clear();
                (user.can_remove, user.can_ban) = (false, false);
            }
        });
    }

    fn moderate(&mut self, action: Moderation, user_id: OwnedUserId, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let room_id = match &self.target {
            ProfileTarget::User { room_id, .. } => room_id.clone(),
            ProfileTarget::Room(_) => None,
        };
        let target = user_id.clone();
        let change = async move {
            match (action, room_id) {
                (Moderation::Remove, Some(room)) => session.remove_from_room(&room, &target, None).await,
                (Moderation::Ban, Some(room)) => session.ban(&room, &target, None).await,
                (Moderation::Ignore, _) => session.set_ignored(&target, true).await,
                (Moderation::Unignore, _) => session.set_ignored(&target, false).await,
                _ => Ok(()),
            }
        };
        self.change_user("moderation", user_id, change, cx, move |user| match action {
            Moderation::Remove => user.can_remove = false,
            Moderation::Ban => (user.can_remove, user.can_ban) = (false, false),
            Moderation::Ignore => user.is_ignored = true,
            Moderation::Unignore => user.is_ignored = false,
        });
    }

    /// Make `change` to the person shown; once it is made, `apply` it to
    /// what the panel shows. `what` names it in the log when it fails.
    fn change_user(
        &mut self,
        what: &'static str,
        user_id: OwnedUserId,
        change: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut UserDetails) + 'static,
    ) {
        runtime::run(cx, change, move |this, result, cx| {
            match result {
                Ok(()) => {
                    if let Loaded::User(user) = &mut this.loaded {
                        apply(user);
                    }
                }
                Err(error) => {
                    tracing::warn!(user = %user_id, "{what} failed: {error:#}");
                    this.error = Some(format!("{error:#}").into());
                }
            }
            cx.notify();
        })
        .detach();
    }

    /// The space the panel takes. It is drawn as a cached view, redrawn
    /// only when it changes rather than with everything else in the window
    /// (the chat beside it, whose cursor blinks), and such a view must be
    /// given its size.
    pub fn layout(&self) -> StyleRefinement {
        let style = StyleRefinement::default().h_full();
        if self.fills { style.flex_1().min_w_0() } else { style.w(px(PROFILE_WIDTH)).flex_none() }
    }

    pub fn set_fills(&mut self, fills: bool, cx: &mut Context<Self>) {
        if self.fills != fills {
            self.fills = fills;
            cx.notify();
        }
    }

    pub fn new(session: Session, target: ProfileTarget, cx: &mut Context<Self>) -> Self {
        // Cached: its photos and the members' faces redraw it as they arrive.
        cx.observe(&crate::media::MediaCache::global(cx), |_, _, cx| cx.notify()).detach();
        let own_user = session.user_id();
        let session_for_actions = session.clone();
        let members_task = match &target {
            ProfileTarget::Room(room_id) => {
                let session = session.clone();
                let room_id = room_id.clone();
                let members = move || session.watch_members(&room_id);
                Some(runtime::follow(cx, members, |this, members, cx| {
                    match members {
                        Ok(members) => this.members = Some(members),
                        Err(error) => {
                            tracing::warn!("could not load members: {error:#}");
                            // Those shown stay, if any.
                            this.members.get_or_insert_default();
                        }
                    }
                    cx.notify();
                }))
            }
            ProfileTarget::User { .. } => None,
        };
        let load_target = target.clone();
        let load = async move {
            match load_target {
                ProfileTarget::User { user_id, room_id } => {
                    let user = session.user_details(&user_id, room_id.as_deref()).await?;
                    let direct = match &room_id {
                        Some(room_id) => session.room_details(room_id).await.ok().filter(|room| room.is_direct),
                        None => None,
                    };
                    anyhow::Ok((Loaded::User(user), direct))
                }
                ProfileTarget::Room(room_id) => {
                    let room = session.room_details(&room_id).await?;
                    match room.direct_target.clone().filter(|_| room.is_direct) {
                        Some(user_id) => {
                            let user = session.user_details(&user_id, Some(&room_id)).await?;
                            Ok((Loaded::User(user), Some(room)))
                        }
                        None => Ok((Loaded::Room(room), None)),
                    }
                }
            }
        };
        let task = runtime::run(cx, load, |this, result, cx| {
            (this.loaded, this.direct_chat) =
                result.unwrap_or_else(|error| (Loaded::Failed(format!("{error:#}").into()), None));
            this.load_about(cx);
            cx.notify();
        });
        Self {
            session: session_for_actions,
            error: None,
            target,
            own_user,
            loaded: Loaded::Loading,
            direct_chat: None,
            status: None,
            chats: Vec::new(),
            members: None,
            show_all_members: false,
            members_scroll: UniformListScrollHandle::new(),
            fills: false,
            _task: task,
            _status_task: None,
            _chats_task: None,
            _members_task: members_task,
        }
    }

    /// What only the server knows of the person shown, after the rest: it
    /// may take a while, or not be told at all.
    fn load_about(&mut self, cx: &mut Context<Self>) {
        let Loaded::User(user) = &self.loaded else { return };
        if user.id == self.own_user {
            return;
        }
        let (session, user_id) = (self.session.clone(), user.id.clone());
        let status = async move { Ok(session.presence(&user_id).await.message) };
        self._status_task = Some(runtime::run(cx, status, |this, status, cx| {
            this.status = status.ok().flatten().map(Into::into);
            cx.notify();
        }));
        let (session, user_id) = (self.session.clone(), user.id.clone());
        let chats = async move { session.chats_in_common(&user_id).await };
        self._chats_task = Some(runtime::run(cx, chats, |this, chats, cx| {
            match chats {
                Ok(chats) => this.chats = chats,
                Err(error) => tracing::warn!("could not load the chats in common: {error:#}"),
            }
            cx.notify();
        }));
    }

    fn chats_section(&self, cx: &mut Context<Self>) -> Div {
        let rows = self.chats.iter().enumerate().map(|(ix, chat)| {
            let event = ProfileEvent::OpenChat(chat.id.clone());
            ListItem::in_group(("chat-in-common", ix))
                .leading(avatar(chat.id.as_str(), &chat.name, chat.avatar.as_ref(), px(32.), cx))
                .title(div().text_body().child(chat.name.clone()))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone())))
        });
        v_flex().gap_2().child(ui::section_title(t!("profile-chats-in-common")).pt_2()).child(well(rows))
    }

    fn members_section(&self, room_id: &OwnedRoomId, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(members) = &self.members else {
            return v_flex().gap_2().child(ui::section_title(t!("common-members")).pt_2()).child(ui::spinner_row());
        };
        let shown = members.len().min(MEMBERS_SHOWN);
        let hidden = members.len() - shown;
        let show_all = Button::new("show-all-members").ghost().label(t!("profile-show-all", count = hidden));
        let show_all = show_all.on_click(cx.listener(|this, _, _, cx| {
            this.show_all_members = true;
            cx.notify();
        }));
        v_flex()
            .gap_1()
            .child(ui::section_title(crate::format::members(members.len() as u64)).pt_2())
            .children(members.iter().take(shown).enumerate().map(|(ix, person)| member_row(person, room_id, ix, cx)))
            .when(hidden > 0, |this| this.child(show_all))
    }

    /// Every member of the room, filling the panel; only the rows on
    /// screen are built.
    fn all_members(&self, room_id: &OwnedRoomId, cx: &mut Context<Self>) -> impl IntoElement {
        let room_id = room_id.clone();
        let list = uniform_list(
            "all-members",
            self.members.as_ref().map_or(0, Vec::len),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let members = this.members.as_deref().unwrap_or_default();
                range.filter_map(|ix| Some(member_row(members.get(ix)?, &room_id, ix, cx))).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.members_scroll)
        .size_full()
        .px_4()
        .py_2();
        div().relative().flex_1().min_h_0().child(list).vertical_scrollbar(&self.members_scroll)
    }
}

/// A member of the room: opens their profile.
fn member_row(person: &Person, room_id: &OwnedRoomId, ix: usize, cx: &mut Context<ProfilePanel>) -> ListItem {
    let target = ProfileTarget::User { user_id: person.user_id.clone(), room_id: Some(room_id.clone()) };
    ListItem::new(("member", ix))
        .w_full()
        .px_2()
        .py_1p5()
        .rounded_lg()
        .leading(avatar(person.user_id.as_str(), person.display_name(), person.avatar.as_ref(), px(32.), cx))
        .title(div().text_body().child(super::name::label(person.display_name(), theme::text_muted())))
        .detail(person.user_id.to_string())
        .when_some(person.power_level.filter(|level| *level >= 50), |this, level| this.child(ui::muted(role(level))))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ProfileEvent::Open(target.clone()))))
}

fn role(power_level: i64) -> String {
    t!("profile-role", role = role_key(power_level))
}

/// The role, for the selectors of messages that name it.
fn role_key(power_level: i64) -> &'static str {
    match power_level {
        100.. => "admin",
        50..=99 => "moderator",
        _ => "member",
    }
}

impl ProfilePanel {
    fn user_details(&self, user: &UserDetails, cx: &mut Context<Self>) -> Div {
        let direct = self.direct_chat.is_some();
        let name = user.display_name().to_owned();
        let identity = match user.is_verified {
            Some(true) => t!("common-verified"),
            Some(false) => t!("common-not-verified"),
            None => t!("profile-identity-unknown"),
        };
        // Kept in the name, as most do here, or set as such.
        let status = super::name::status(&name).map(|status| SharedString::from(status.to_owned()));
        let status = status.or_else(|| self.status.clone());
        let (message, verify) = (ProfileEvent::Message(user.id.clone()), ProfileEvent::Verify(user.id.clone()));
        let mut facts = vec![ui::value_row(t!("profile-matrix-id"), user.id.to_string())];
        // Roles mean nothing between two people.
        if let Some(level) = user.power_level.filter(|_| !direct) {
            let label = t!("profile-role-in-chat");
            facts.push(if user.roles.is_empty() {
                ui::value_row(label, t!("profile-role-with-level", role = role(level), level = level))
            } else {
                ui::value_row(label, h_flex().justify_end().child(self.role_menu(user, cx))).items_center().py_1p5()
            });
        }
        facts.push(ui::value_row(t!("profile-identity"), identity));
        if let Some(room) = &self.direct_chat {
            facts.push(ui::value_row(t!("profile-chat"), encryption(room.is_encrypted)));
        }
        v_flex()
            .gap_4()
            .p_4()
            .child(
                // A panel, not a page: the name at heading size.
                ui::hero(
                    photo(user.id.as_str(), &name, user.avatar.as_ref(), cx),
                    div().text_heading().child(super::name::short(&name)),
                )
                .py_4()
                .children(status.map(|status| ui::muted(status).text_body())),
            )
            .child(well(facts))
            // Already in the chat with them.
            .when(user.id != self.own_user && !direct, |this| {
                this.child(
                    ask("message-user", Lucide::MessageSquare, t!("profile-send-message"), message, cx).primary(),
                )
            })
            .when(user.is_verified == Some(false), |this| {
                this.child(ask("verify-user", Lucide::ShieldCheck, t!("common-verify"), verify, cx).outline())
            })
            .when(user.id != self.own_user, |this| this.child(self.moderation(user, cx)))
            .children(self.error.clone().map(ui::error))
            // Last, as in Telegram: it can be long, and it comes in late.
            .when(!self.chats.is_empty(), |this| this.child(self.chats_section(cx)))
    }

    fn room_details(&self, room: &RoomDetails, cx: &mut Context<Self>) -> Div {
        let (id, name, topic) = (room.id.clone(), room.name.clone(), room.topic.clone().unwrap_or_default());
        let actions = [
            (true, "invite-people", Lucide::Mail, t!("profile-invite-people")),
            (room.can_change_photo, "room-photo", Lucide::Camera, t!("profile-change-photo")),
            (room.can_edit, "edit-room", Lucide::Pencil, t!("profile-edit-room")),
            (true, "room-settings", Lucide::Settings, t!("common-room-settings")),
        ];
        let events = [
            ProfileEvent::Invite { room_id: id.clone(), room_name: name.clone() },
            ProfileEvent::ChangePhoto(id.clone()),
            ProfileEvent::EditRoom { room_id: id.clone(), name, topic },
            ProfileEvent::RoomSettings(id),
        ];
        let actions = actions.into_iter().zip(events).filter(|((shown, ..), _)| *shown && !room.is_direct);
        v_flex()
            .gap_4()
            .p_4()
            .child(
                ui::hero(
                    photo(room.id.as_str(), &room.name, room.avatar.as_ref(), cx),
                    div().text_heading().child(room.name.clone()),
                )
                .py_4()
                .child(ui::muted(crate::format::members(room.member_count))),
            )
            .children(room.topic.clone().map(|topic| ui::field(t!("common-description"), topic)))
            .children(room.alias.clone().map(|alias| ui::field(t!("common-address"), alias)))
            .child(ui::field(t!("common-encryption"), encryption(room.is_encrypted)))
            .child(ui::field(t!("profile-room-id"), room.id.to_string()))
            .children(actions.map(|((_, id, icon, label), event)| ask(id, icon, label, event, cx).outline()))
            .child(self.members_section(&room.id, cx))
    }
}

/// A button that asks the panel's owner for `event`.
fn ask(id: &'static str, icon: Lucide, label: String, event: ProfileEvent, cx: &mut Context<ProfilePanel>) -> Button {
    Button::new(id).icon(Icon::new(icon)).label(label).on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone())))
}

impl Render for ProfilePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every member, in place of the room's details.
        let all_members = match &self.loaded {
            Loaded::Room(room) if self.show_all_members && self.members.is_some() => Some(room.id.clone()),
            _ => None,
        };
        // A direct chat loads as the person.
        let title = match (&self.loaded, &self.target) {
            _ if all_members.is_some() => t!("common-members"),
            (Loaded::User(_), _) | (_, ProfileTarget::User { .. }) => t!("profile-title-user"),
            _ => t!("profile-title-chat"),
        };
        // Filling the window, it goes back to the chat, from the left.
        let title = div().flex_1().font_weight(FontWeight::SEMIBOLD).child(title);
        let close = cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::Close));
        let header = ui::header_bar().px_4().gap_3();
        let header = if all_members.is_some() {
            let back = cx.listener(|this, _, _, cx| {
                this.show_all_members = false;
                cx.notify();
            });
            header.pl_2().gap_1().child(super::layout::back_button("profile-members-back").on_click(back)).child(title)
        } else if self.fills {
            header.pl_2().gap_1().child(super::layout::back_button("profile-back").on_click(close)).child(title)
        } else {
            header.child(title).child(ui::close_button("profile-close").on_click(close))
        };

        // The room's details are built only when they show.
        let body = if let Some(room_id) = all_members {
            self.all_members(&room_id, cx).into_any_element()
        } else {
            let content = match &self.loaded {
                Loaded::Loading => ui::spinner_row().py_8(),
                Loaded::Failed(error) => ui::error(error.clone()).p_4(),
                Loaded::User(user) => self.user_details(user, cx),
                Loaded::Room(room) => self.room_details(room, cx),
            };
            // Filling the window, the content keeps to a readable width.
            div()
                .flex_1()
                .child(div().w_full().when(self.fills, |this| this.max_w(px(560.)).mx_auto()).child(content))
                .overflow_y_scrollbar()
                .id("profile-scroll")
                .into_any_element()
        };
        v_flex()
            .h_full()
            .bg(theme::panel_bg())
            .border_l_1()
            .border_color(theme::divider())
            // Fills the space `layout` gives.
            .size_full()
            .child(header)
            .child(body)
    }
}

/// The photo at the top of the panel. Pressed, it shows whole in the
/// viewer.
fn photo(id: &str, name: &str, media: Option<&Media>, cx: &mut Context<ProfilePanel>) -> AnyElement {
    let picture = avatar(id, name, media, px(110.), cx);
    let Some(media) = media.cloned() else { return picture.into_any_element() };
    let name = name.to_owned();
    div()
        .id("profile-photo")
        .rounded_full()
        .cursor_pointer()
        .child(picture)
        .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
            if event.standard_click() {
                cx.emit(ProfileEvent::ViewPhoto { photo: media.clone(), name: name.clone() });
            }
        }))
        .into_any_element()
}

/// Rows in a box as in the settings, sunk into the panel: on the panel's own
/// colour it wouldn't show.
fn well<E: ui::GroupRow>(rows: impl IntoIterator<Item = E>) -> Div {
    ui::group(rows).bg(theme::chat_bg())
}

/// How a chat is protected, in words.
fn encryption(is_encrypted: bool) -> String {
    if is_encrypted { t!("common-encrypted") } else { t!("common-not-encrypted") }
}
