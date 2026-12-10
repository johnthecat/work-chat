//! A room the user is not in yet: an invitation, a request to join that is
//! waiting, a public room from search, or a room from a link. Shows what the
//! room is about and the one way in.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedRoomId, OwnedRoomOrAliasId, OwnedServerName, Session,
    spaces::{Access, SpaceChild},
};

use super::{avatar::avatar, chat_list::ChatList, room_menu::RoomAction};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub enum PreviewEvent {
    /// The user is in the room now: open the chat.
    Open(OwnedRoomId),
}

/// Where the preview came from.
pub enum PreviewSource {
    /// Already described (public room search).
    Card(SpaceChild),
    /// A room in the chat list: an invitation or a pending request.
    Room(OwnedRoomId),
    /// A link: the server is asked about it.
    Link { room: OwnedRoomOrAliasId, via: Vec<OwnedServerName> },
}

/// Where the user stands with the room.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    Outside,
    Invited,
    Knocked,
    Joined,
}

pub struct RoomPreview {
    session: Session,
    chat_list: Entity<ChatList>,
    card: Option<SpaceChild>,
    inviter: Option<String>,
    loading: bool,
    busy: Option<&'static str>,
    error: Option<SharedString>,
    opened: bool,
    _observe: Subscription,
}

impl EventEmitter<PreviewEvent> for RoomPreview {}

impl RoomPreview {
    pub fn new(session: Session, chat_list: Entity<ChatList>, source: PreviewSource, cx: &mut Context<Self>) -> Self {
        // Accepting or joining shows up in the chat list; open the chat then.
        let observe = cx.observe(&chat_list, |this, _, cx| {
            if this.standing(cx) == Standing::Joined
                && !this.opened
                && let Some(id) = this.room_id()
            {
                this.opened = true;
                cx.emit(PreviewEvent::Open(id));
            }
            cx.notify();
        });
        let mut this = Self {
            session,
            chat_list,
            card: None,
            inviter: None,
            loading: true,
            busy: None,
            error: None,
            opened: false,
            _observe: observe,
        };
        match source {
            PreviewSource::Card(card) => {
                this.card = Some(card);
                this.loading = false;
            }
            PreviewSource::Room(room_id) => this.load_invitation(room_id, cx),
            PreviewSource::Link { room, via } => this.load_link(room, via, cx),
        }
        this
    }

    pub fn room_id(&self) -> Option<OwnedRoomId> {
        self.card.as_ref().map(|card| card.id.clone())
    }

    fn load_invitation(&mut self, room_id: OwnedRoomId, cx: &mut Context<Self>) {
        let session = self.session.clone();
        runtime::run(cx, async move { session.invitation(&room_id).await }, move |this, result, cx| {
            this.loading = false;
            match result {
                Ok(invitation) => {
                    this.inviter = invitation.inviter_name.or_else(|| invitation.inviter_id.map(|id| id.to_string()));
                    this.card = Some(invitation.room);
                }
                Err(error) => this.error = Some(format!("{error:#}").into()),
            }
            cx.notify();
        })
        .detach();
    }

    fn load_link(&mut self, room: OwnedRoomOrAliasId, via: Vec<OwnedServerName>, cx: &mut Context<Self>) {
        let session = self.session.clone();
        runtime::run(cx, async move { session.room_card(&room, via).await }, move |this, result, cx| {
            this.loading = false;
            match result {
                Ok(card) => this.card = Some(card),
                Err(error) => this.error = Some(format!("{error:#}").into()),
            }
            cx.notify();
        })
        .detach();
    }

    fn standing(&self, cx: &gpui::App) -> Standing {
        let Some(card) = &self.card else { return Standing::Outside };
        match self.chat_list.read(cx).known_room(&card.id) {
            Some(room) if room.is_invite => Standing::Invited,
            Some(room) if room.is_knocked => Standing::Knocked,
            Some(_) => Standing::Joined,
            None => Standing::Outside,
        }
    }

    /// Join, ask to join, or accept: whichever the room allows.
    fn enter(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.card.clone() else { return };
        let standing = self.standing(cx);
        let session = self.session.clone();
        let (busy, task) = match (standing, card.access) {
            (Standing::Invited, _) => {
                let id = card.id.clone();
                ("Joining\u{2026}", runtime::spawn(cx, async move { session.join_room(&id).await }))
            }
            (Standing::Outside, Access::Open) => {
                let target = OwnedRoomOrAliasId::from(card.id.clone());
                let via = card.via.clone();
                (
                    "Joining\u{2026}",
                    runtime::spawn(cx, async move { session.join_by_link(&target, via).await.map(drop) }),
                )
            }
            (Standing::Outside, Access::Knock) => {
                let id = card.id.clone();
                let via = card.via.clone();
                ("Sending request\u{2026}", runtime::spawn(cx, async move { session.knock(&id, via).await }))
            }
            _ => return,
        };
        self.busy = Some(busy);
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r);
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Err(error) = result {
                    tracing::warn!(room = %card.id, "could not get into the room: {error:#}");
                    this.error = Some(format!("{error:#}").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Decline the invitation or withdraw the request (asks first).
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.card else { return };
        let Some(room) = self.chat_list.read(cx).known_room(&card.id).cloned() else { return };
        let action = if room.is_invite { RoomAction::Decline } else { RoomAction::Leave };
        self.chat_list.update(cx, |list, cx| list.run(action, room, window, cx));
    }

    fn actions(&self, standing: Standing, cx: &mut Context<Self>) -> gpui::AnyElement {
        if let Some(busy) = self.busy {
            return h_flex()
                .gap_2()
                .text_small()
                .text_color(theme::text_muted())
                .child(Spinner::new())
                .child(busy)
                .into_any_element();
        }
        let access = self.card.as_ref().map_or(Access::InviteOnly, |card| card.access);
        let primary = |label: &'static str| Button::new("preview-enter").primary().large().label(label);
        let secondary = |label: &'static str| Button::new("preview-leave").ghost().large().label(label);
        match (standing, access) {
            (Standing::Invited, _) => h_flex()
                .gap_2()
                .child(secondary("Decline").on_click(cx.listener(|this, _, window, cx| this.leave(window, cx))))
                .child(primary("Accept").on_click(cx.listener(|this, _, _, cx| this.enter(cx))))
                .into_any_element(),
            (Standing::Knocked, _) => v_flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_small()
                        .text_color(theme::text_muted())
                        .child("Request sent. A member of the room has to let you in."),
                )
                .child(
                    secondary("Withdraw request").on_click(cx.listener(|this, _, window, cx| this.leave(window, cx))),
                )
                .into_any_element(),
            (Standing::Joined, _) => div().into_any_element(),
            (Standing::Outside, Access::Open) => {
                primary("Join").on_click(cx.listener(|this, _, _, cx| this.enter(cx))).into_any_element()
            }
            (Standing::Outside, Access::Knock) => {
                primary("Ask to join").on_click(cx.listener(|this, _, _, cx| this.enter(cx))).into_any_element()
            }
            (Standing::Outside, Access::InviteOnly) => h_flex()
                .gap_1()
                .text_small()
                .text_color(theme::text_muted())
                .child(Icon::new(Lucide::Lock).size(px(14.)))
                .child("Invite only: ask a member to invite you")
                .into_any_element(),
        }
    }
}

impl Render for RoomPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let centered = || v_flex().size_full().items_center().justify_center().gap_3().p_6();
        let Some(card) = self.card.clone() else {
            return centered()
                .text_small()
                .text_color(theme::text_muted())
                .when(self.loading, |this| this.child(Spinner::new()).child("Loading\u{2026}"))
                .when_some(self.error.clone().filter(|_| !self.loading), |this, error| {
                    this.child(format!("Could not show this room: {error}"))
                })
                .into_any_element();
        };
        let standing = self.standing(cx);
        let kind = match (card.is_space, card.access) {
            (true, _) => "Space",
            (false, Access::Open) => "Public room",
            (false, Access::Knock) => "Room you can ask to join",
            (false, Access::InviteOnly) => "Private room",
        };
        let members = match card.members {
            0 => None,
            1 => Some("1 member".to_owned()),
            n => Some(format!("{n} members")),
        };
        let about = std::iter::once(kind.to_owned()).chain(members).collect::<Vec<_>>().join(" \u{b7} ");
        let inviter = self.inviter.clone().filter(|_| standing == Standing::Invited);
        let actions = self.actions(standing, cx);
        centered()
            .child(
                v_flex()
                    .max_w(px(520.))
                    .items_center()
                    .gap_2()
                    .text_center()
                    .children(inviter.map(|name| {
                        div()
                            .pb_2()
                            .text_small()
                            .text_color(theme::text_muted())
                            .child(format!("{name} invited you to join"))
                    }))
                    .child(avatar(card.id.as_str(), &card.name, card.avatar.as_ref(), px(96.), cx))
                    .child(div().text_display().font_weight(FontWeight::SEMIBOLD).child(card.name.clone()))
                    .children(
                        card.alias.clone().map(|alias| div().text_small().text_color(theme::text_muted()).child(alias)),
                    )
                    .child(div().text_small().text_color(theme::text_muted()).child(about))
                    .children(card.topic.clone().map(|topic| div().pt_2().text_small().child(topic)))
                    .child(div().pt_4().child(actions))
                    .children(
                        self.error
                            .clone()
                            .map(|error| div().pt_2().text_small().text_color(theme::danger()).child(error)),
                    ),
            )
            .into_any_element()
    }
}

/// Make a preview entity for a source.
pub fn preview(
    session: &Session,
    chat_list: &Entity<ChatList>,
    source: PreviewSource,
    cx: &mut gpui::App,
) -> Entity<RoomPreview> {
    let (session, list) = (session.clone(), chat_list.clone());
    cx.new(|cx| RoomPreview::new(session, list, source, cx))
}
