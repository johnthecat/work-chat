//! Right-hand panel with a user's or a room's profile.

use gpui::{
    Context, EventEmitter, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::{
    Icon, IconName,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use work_chat_core::{
    OwnedRoomId, OwnedUserId, Session,
    people::Person,
    rooms::{RoomDetails, UserDetails},
};

use super::avatar::avatar;
use crate::theme::TextScale as _;
use crate::{runtime, theme};
use gpui_kit_assets::IconName as Lucide;

use super::layout::PROFILE_WIDTH;

#[derive(Clone, PartialEq)]
pub enum ProfileTarget {
    User { user_id: OwnedUserId, room_id: Option<OwnedRoomId> },
    Room(OwnedRoomId),
}

pub enum ProfileEvent {
    Close,
    Open(ProfileTarget),
    Verify(OwnedUserId),
    /// Open (or start) the direct chat with this person.
    Message(OwnedUserId),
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
    /// A room's members, once loaded.
    members: Option<Vec<Person>>,
    /// The panel shows the room's members alone, all of them.
    show_all_members: bool,
    /// It takes the window, in place of the chat, which doesn't fit beside
    /// it: closing it goes back to the chat.
    fills: bool,
    _task: Task<()>,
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

impl ProfilePanel {
    /// Remove, ban (with the power to), and ignore.
    fn moderation(&self, user: &UserDetails, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut actions = Vec::new();
        // Nobody is removed from, or banned in, a one-to-one chat.
        let direct = self.direct_chat.is_some();
        if user.can_remove && !direct {
            actions.push(("remove-from-chat", t!("profile-remove-from-chat"), Lucide::UserMinus, Moderation::Remove));
        }
        if user.can_ban && !direct {
            actions.push(("ban-user", t!("common-ban"), Lucide::Ban, Moderation::Ban));
        }
        actions.push(if user.is_ignored {
            ("stop-ignoring", t!("profile-stop-ignoring"), Lucide::Eye, Moderation::Unignore)
        } else {
            ("ignore-user", t!("common-ignore"), Lucide::EyeOff, Moderation::Ignore)
        });
        let name = user.display_name().to_owned();
        let report_id = user.id.clone();
        v_flex()
            .gap_1()
            .pt_2()
            .child(
                Button::new("report-user")
                    .ghost()
                    .icon(Lucide::ShieldAlert)
                    .label(t!("common-report"))
                    .text_color(theme::danger())
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(ProfileEvent::Report(report_id.clone())))),
            )
            .children(actions.into_iter().map(|(id, label, icon, action)| {
                let name = name.clone();
                let user_id = user.id.clone();
                Button::new(id)
                    .ghost()
                    .icon(icon)
                    .label(label)
                    .when(action != Moderation::Unignore, |b| b.text_color(theme::danger()))
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let (title, description, ok) = match action {
                            Moderation::Remove => (
                                t!("profile-remove-title", name = name.as_str()),
                                t!("profile-remove-description"),
                                t!("profile-remove-ok"),
                            ),
                            Moderation::Ban => (
                                t!("profile-ban-title", name = name.as_str()),
                                t!("profile-ban-description"),
                                t!("common-ban"),
                            ),
                            Moderation::Ignore => (
                                t!("profile-ignore-title", name = name.as_str()),
                                t!("profile-ignore-description"),
                                t!("common-ignore"),
                            ),
                            Moderation::Unignore => (
                                t!("profile-unignore-title", name = name.as_str()),
                                t!("profile-unignore-description"),
                                t!("profile-unignore-ok"),
                            ),
                        };
                        let panel = cx.entity().downgrade();
                        let user_id = user_id.clone();
                        let danger = action != Moderation::Unignore;
                        super::confirm(window, cx, panel, title, description, ok, danger, move |panel, _, cx| {
                            panel.moderate(action, user_id.clone(), cx)
                        });
                    }))
            }))
    }

    /// Pick another role for them, with a confirmation.
    fn role_menu(&self, user: &UserDetails, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use gpui_component::menu::PopupMenuItem;
        let panel = cx.entity().downgrade();
        let current = user.power_level.unwrap_or(0);
        let roles = user.roles.clone();
        let own = user.own_power_level;
        let name = user.display_name().to_owned();
        let user_id = user.id.clone();
        let button = Button::new("change-role").ghost().icon(Lucide::Shield).label(t!("profile-change-role"));
        super::float::dropdown("change-role-menu", button, false, move |menu, _, _| {
            roles.iter().fold(menu, |menu, level| {
                let level = *level;
                let (panel, name, user_id) = (panel.clone(), name.clone(), user_id.clone());
                menu.item(
                    PopupMenuItem::new(role(level)).checked(level == current).disabled(level == current).on_click(
                        move |_, window, cx| {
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
                                let danger = lasting || level < current;
                                super::confirm(
                                    window,
                                    cx,
                                    panel,
                                    title,
                                    description,
                                    t!("profile-change-role-ok"),
                                    danger,
                                    move |panel, _, cx| panel.set_role(user_id.clone(), level, cx),
                                );
                            });
                        },
                    ),
                )
            })
        })
    }

    fn set_role(&mut self, user_id: OwnedUserId, level: i64, cx: &mut Context<Self>) {
        let ProfileTarget::User { room_id: Some(room_id), .. } = &self.target else { return };
        let (session, room_id, target) = (self.session.clone(), room_id.clone(), user_id.clone());
        runtime::run(
            cx,
            async move { session.set_power_level(&room_id, &target, level).await },
            move |this, result, cx| {
                match result {
                    Ok(()) => {
                        if let Loaded::User(user) = &mut this.loaded {
                            user.power_level = Some(level);
                            if this_own_level_reached(user, level) {
                                user.roles.clear();
                                user.can_remove = false;
                                user.can_ban = false;
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(user = %user_id, "changing the role failed: {error:#}");
                        this.error = Some(format!("{error:#}").into());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn moderate(&mut self, action: Moderation, user_id: OwnedUserId, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let room_id = match &self.target {
            ProfileTarget::User { room_id, .. } => room_id.clone(),
            ProfileTarget::Room(_) => None,
        };
        let target = user_id.clone();
        runtime::run(
            cx,
            async move {
                match (action, room_id) {
                    (Moderation::Remove, Some(room)) => session.remove_from_room(&room, &target, None).await,
                    (Moderation::Ban, Some(room)) => session.ban(&room, &target, None).await,
                    (Moderation::Ignore, _) => session.set_ignored(&target, true).await,
                    (Moderation::Unignore, _) => session.set_ignored(&target, false).await,
                    _ => Ok(()),
                }
            },
            move |this, result, cx| {
                match result {
                    Ok(()) => {
                        if let Loaded::User(user) = &mut this.loaded {
                            match action {
                                Moderation::Remove => user.can_remove = false,
                                Moderation::Ban => {
                                    user.can_remove = false;
                                    user.can_ban = false;
                                }
                                Moderation::Ignore => user.is_ignored = true,
                                Moderation::Unignore => user.is_ignored = false,
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(user = %user_id, "moderation failed: {error:#}");
                        this.error = Some(format!("{error:#}").into());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }
}

impl ProfilePanel {
    pub fn new(session: Session, target: ProfileTarget, cx: &mut Context<Self>) -> Self {
        let own_user = session.user_id();
        let session_for_actions = session.clone();
        let members_task = match &target {
            ProfileTarget::Room(room_id) => {
                let session = session.clone();
                let room_id = room_id.clone();
                let members = async move { session.room_members(&room_id).await };
                Some(runtime::run(cx, members, |this, result, cx| {
                    this.members = Some(result.unwrap_or_else(|error| {
                        tracing::warn!("could not load members: {error:#}");
                        Vec::new()
                    }));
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
            cx.notify();
        });
        Self {
            session: session_for_actions,
            error: None,
            target,
            own_user,
            loaded: Loaded::Loading,
            direct_chat: None,
            members: None,
            show_all_members: false,
            fills: false,
            _task: task,
            _members_task: members_task,
        }
    }

    fn members_section(&self, room_id: &OwnedRoomId, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(members) = &self.members else {
            return v_flex()
                .gap_2()
                .child(section_title(t!("common-members")))
                .child(h_flex().justify_center().py_2().child(Spinner::new()));
        };
        let shown = members.len().min(MEMBERS_SHOWN);
        let hidden = members.len() - shown;
        v_flex()
            .gap_1()
            .child(section_title(crate::format::members(members.len() as u64)))
            .children(members.iter().take(shown).enumerate().map(|(ix, person)| member_row(person, room_id, ix, cx)))
            .when(hidden > 0, |this| {
                this.child(
                    Button::new("show-all-members").ghost().label(t!("profile-show-all", count = hidden)).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.show_all_members = true;
                            cx.notify();
                        }),
                    ),
                )
            })
    }

    /// Every member of the room, filling the panel; only the rows on
    /// screen are built.
    fn all_members(&self, room_id: &OwnedRoomId, cx: &mut Context<Self>) -> impl IntoElement {
        let room_id = room_id.clone();
        uniform_list(
            "all-members",
            self.members.as_ref().map_or(0, Vec::len),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let members = this.members.as_deref().unwrap_or_default();
                range.filter_map(|ix| Some(member_row(members.get(ix)?, &room_id, ix, cx))).collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .px_4()
        .py_2()
    }
}

/// A member of the room: opens their profile.
fn member_row(
    person: &Person,
    room_id: &OwnedRoomId,
    ix: usize,
    cx: &mut Context<ProfilePanel>,
) -> gpui::Stateful<gpui::Div> {
    let target = ProfileTarget::User { user_id: person.user_id.clone(), room_id: Some(room_id.clone()) };
    h_flex()
        .id(("member", ix))
        .w_full()
        .gap_3()
        .px_2()
        .py_1p5()
        .rounded_lg()
        .cursor_pointer()
        .hover(|this| this.bg(theme::hover()))
        .child(avatar(person.user_id.as_str(), person.display_name(), person.avatar.as_ref(), px(32.), cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div().text_body().truncate().child(super::name::label(person.display_name(), theme::text_muted())),
                )
                .child(div().text_small().truncate().text_color(theme::text_muted()).child(person.user_id.to_string())),
        )
        .when_some(person.power_level.filter(|level| *level >= 50), |this, level| {
            this.child(div().text_small().text_color(theme::text_muted()).child(role(level)))
        })
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ProfileEvent::Open(target.clone()))))
}

fn section_title(text: String) -> impl IntoElement {
    div().pt_2().text_small().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_muted()).child(text)
}

fn field(label: impl Into<SharedString>, value: impl Into<SharedString>) -> impl IntoElement {
    v_flex()
        .gap_0p5()
        .child(div().text_body().child(value.into()))
        .child(div().text_small().text_color(theme::text_muted()).child(label.into()))
}

/// After making someone as powerful as oneself, nothing more can be done
/// to them.
fn this_own_level_reached(user: &UserDetails, level: i64) -> bool {
    user.own_power_level.is_some_and(|own| level >= own)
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
    pub fn set_fills(&mut self, fills: bool, cx: &mut Context<Self>) {
        if self.fills != fills {
            self.fills = fills;
            cx.notify();
        }
    }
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
        let header = h_flex()
            .relative()
            .child(super::window::drag::area())
            .h(px(super::layout::HEADER_HEIGHT))
            .flex_none()
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(theme::divider())
            .map(|this| {
                let title = div().flex_1().font_weight(FontWeight::SEMIBOLD).child(title);
                let back = if all_members.is_some() {
                    Some(super::layout::back_button("profile-members-back").on_click(cx.listener(|this, _, _, cx| {
                        this.show_all_members = false;
                        cx.notify();
                    })))
                } else if self.fills {
                    Some(
                        super::layout::back_button("profile-back")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::Close))),
                    )
                } else {
                    None
                };
                if let Some(back) = back {
                    this.pl_2().gap_1().child(back).child(title)
                } else {
                    let close = div()
                        .id("profile-close")
                        .cursor_pointer()
                        .text_color(theme::text_muted())
                        .hover(|this| this.text_color(theme::text()))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::Close)));
                    this.child(title).child(close.child(Icon::new(IconName::Close)))
                }
            });

        // The room's details are built only when they show.
        let body = if let Some(room_id) = all_members {
            self.all_members(&room_id, cx).into_any_element()
        } else {
            let direct = self.direct_chat.is_some();
            let chat_encryption = self.direct_chat.as_ref().map(|room| encryption(room.is_encrypted));
            let content =
                match &self.loaded {
                    Loaded::Loading => div().p_8().flex().justify_center().child(Spinner::new()).into_any_element(),
                    Loaded::Failed(error) => {
                        div().p_4().text_color(theme::danger()).child(error.clone()).into_any_element()
                    }
                    Loaded::User(user) => {
                        let name = user.display_name().to_owned();
                        v_flex()
                            .gap_4()
                            .p_4()
                            .child(
                                v_flex()
                                    .items_center()
                                    .gap_2()
                                    .py_4()
                                    .child(avatar(user.id.as_str(), &name, user.avatar.as_ref(), px(110.), cx))
                                    .child(
                                        div()
                                            .text_heading()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(super::name::short(&name)),
                                    )
                                    .children(super::name::status(&name).map(|status| {
                                        div().text_body().text_color(theme::text_muted()).child(status.to_owned())
                                    })),
                            )
                            .child(field(t!("profile-matrix-id"), user.id.to_string()))
                            // Roles mean nothing between two people.
                            .when_some(user.power_level.filter(|_| !direct), |this, level| {
                                this.child(field(
                                    t!("profile-role-in-chat"),
                                    t!("profile-role-with-level", role = role(level), level = level),
                                ))
                            })
                            .when(!user.roles.is_empty() && !direct, |this| this.child(self.role_menu(user, cx)))
                            .child(field(
                                t!("profile-identity"),
                                match user.is_verified {
                                    Some(true) => t!("common-verified"),
                                    Some(false) => t!("common-not-verified"),
                                    None => t!("profile-identity-unknown"),
                                },
                            ))
                            .when_some(chat_encryption, |this, encryption| {
                                this.child(field(t!("profile-chat"), encryption))
                            })
                            // Already in the chat with them.
                            .when(user.id != self.own_user && !direct, |this| {
                                let user_id = user.id.clone();
                                this.child(
                                    Button::new("message-user")
                                        .primary()
                                        .icon(Lucide::MessageSquare)
                                        .label(t!("profile-send-message"))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(ProfileEvent::Message(user_id.clone()))
                                        })),
                                )
                            })
                            .when(user.is_verified == Some(false), |this| {
                                let user_id = user.id.clone();
                                this.child(
                                    Button::new("verify-user")
                                        .outline()
                                        .icon(Lucide::ShieldCheck)
                                        .label(t!("common-verify"))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(ProfileEvent::Verify(user_id.clone()))
                                        })),
                                )
                            })
                            .when(user.id != self.own_user, |this| this.child(self.moderation(user, cx)))
                            .when_some(self.error.clone(), |this, error| {
                                this.child(div().text_small().text_color(theme::danger()).child(error))
                            })
                            .into_any_element()
                    }
                    Loaded::Room(room) => v_flex()
                        .gap_4()
                        .p_4()
                        .child(
                            v_flex()
                                .items_center()
                                .gap_2()
                                .py_4()
                                .child(avatar(room.id.as_str(), &room.name, room.avatar.as_ref(), px(110.), cx))
                                .child(div().text_heading().font_weight(FontWeight::SEMIBOLD).child(room.name.clone()))
                                .child(
                                    div()
                                        .text_small()
                                        .text_color(theme::text_muted())
                                        .child(crate::format::members(room.member_count)),
                                ),
                        )
                        .when_some(room.topic.clone(), |this, topic| this.child(field(t!("common-description"), topic)))
                        .when_some(room.alias.clone(), |this, alias| this.child(field(t!("common-address"), alias)))
                        .child(field(t!("common-encryption"), encryption(room.is_encrypted)))
                        .child(field(t!("profile-room-id"), room.id.to_string()))
                        .when(!room.is_direct, |this| {
                            let room_id = room.id.clone();
                            let room_name = room.name.clone();
                            this.child(
                                Button::new("invite-people")
                                    .outline()
                                    .icon(Icon::new(Lucide::Mail))
                                    .label(t!("profile-invite-people"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(ProfileEvent::Invite {
                                            room_id: room_id.clone(),
                                            room_name: room_name.clone(),
                                        })
                                    })),
                            )
                        })
                        .when(room.can_change_photo && !room.is_direct, |this| {
                            let photo_room = room.id.clone();
                            this.child(
                                Button::new("room-photo")
                                    .outline()
                                    .icon(Icon::new(Lucide::Camera))
                                    .label(t!("profile-change-photo"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(ProfileEvent::ChangePhoto(photo_room.clone()))
                                    })),
                            )
                        })
                        .when(room.can_edit && !room.is_direct, |this| {
                            let (room_id, name, topic) =
                                (room.id.clone(), room.name.clone(), room.topic.clone().unwrap_or_default());
                            this.child(
                                Button::new("edit-room")
                                    .outline()
                                    .icon(Icon::new(Lucide::Pencil))
                                    .label(t!("profile-edit-room"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(ProfileEvent::EditRoom {
                                            room_id: room_id.clone(),
                                            name: name.clone(),
                                            topic: topic.clone(),
                                        })
                                    })),
                            )
                        })
                        .when(!room.is_direct, |this| {
                            let room_id = room.id.clone();
                            this.child(
                                Button::new("room-settings")
                                    .outline()
                                    .icon(Icon::new(Lucide::Settings))
                                    .label(t!("common-room-settings"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(ProfileEvent::RoomSettings(room_id.clone()))
                                    })),
                            )
                        })
                        .child(self.members_section(&room.id, cx))
                        .into_any_element(),
                };

            // Filling the window, the content keeps to a readable width.
            div()
                .id("profile-scroll")
                .flex_1()
                .overflow_y_scroll()
                .child(div().w_full().when(self.fills, |this| this.max_w(px(560.)).mx_auto()).child(content))
                .into_any_element()
        };
        v_flex()
            .h_full()
            .bg(theme::panel_bg())
            .border_l_1()
            .border_color(theme::divider())
            .map(|this| if self.fills { this.flex_1().min_w_0() } else { this.w(px(PROFILE_WIDTH)).flex_none() })
            .child(header)
            .child(body)
    }
}

/// How a chat is protected, in words.
fn encryption(is_encrypted: bool) -> String {
    if is_encrypted { t!("common-encrypted") } else { t!("common-not-encrypted") }
}
