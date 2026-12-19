//! A room the user is not in yet: an invitation, a request to join that is
//! waiting, a public room from search, or a room from a link. Shows what the
//! room is about and the one way in.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedRoomId, OwnedRoomOrAliasId, OwnedServerName, Session,
    spaces::{Access, SpaceChild},
};

use super::{
    avatar::avatar,
    chat_list::{ChatList, Standing},
    room_menu::RoomAction,
    ui,
};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub enum PreviewEvent {
    /// The user is in the room now: open the chat.
    Open(OwnedRoomId),
    /// Its back button, over the chat list: back to the list.
    Back,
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

pub struct RoomPreview {
    session: Session,
    chat_list: Entity<ChatList>,
    card: Option<SpaceChild>,
    inviter: Option<String>,
    loading: bool,
    busy: Option<String>,
    error: Option<SharedString>,
    opened: bool,
    /// Whether it is a page over the chat list, with a back button to it.
    back: bool,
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
            back: false,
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

    pub fn set_back(&mut self, back: bool, cx: &mut Context<Self>) {
        if self.back != back {
            self.back = back;
            cx.notify();
        }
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
        self.chat_list.read(cx).standing(&card.id)
    }

    /// Join, ask to join, or accept: whichever the room allows.
    fn enter(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.card.clone() else { return };
        let standing = self.standing(cx);
        let (busy, knock) = match (standing, card.access) {
            (Standing::Invited, _) | (Standing::Outside, Access::Open) => (t!("common-joining"), false),
            (Standing::Outside, Access::Knock) => (t!("preview-sending-request"), true),
            _ => return,
        };
        let (session, id, via) = (self.session.clone(), card.id.clone(), card.via.clone());
        let invited = standing == Standing::Invited;
        let enter = async move {
            if invited {
                session.join_room(&id).await
            } else if knock {
                session.knock(&id, via).await
            } else {
                session.join_by_link(&OwnedRoomOrAliasId::from(id), via).await.map(drop)
            }
        };
        self.busy = Some(busy);
        self.error = None;
        runtime::run(cx, enter, move |this, result, cx| {
            this.busy = None;
            if let Err(error) = result {
                tracing::warn!(room = %card.id, "could not get into the room: {error:#}");
                this.error = Some(format!("{error:#}").into());
            }
            cx.notify();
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
        if let Some(busy) = self.busy.clone() {
            return ui::waiting(busy).into_any_element();
        }
        let access = self.card.as_ref().map_or(Access::InviteOnly, |card| card.access);
        let primary = |label: String| Button::new("preview-enter").primary().large().label(label);
        let secondary = |label: String| Button::new("preview-leave").ghost().large().label(label);
        match (standing, access) {
            (Standing::Invited, _) => h_flex()
                .gap_2()
                .child(
                    secondary(t!("common-decline")).on_click(cx.listener(|this, _, window, cx| this.leave(window, cx))),
                )
                .child(primary(t!("common-accept")).on_click(cx.listener(|this, _, _, cx| this.enter(cx))))
                .into_any_element(),
            (Standing::Knocked, _) => v_flex()
                .items_center()
                .gap_3()
                .child(ui::muted(t!("preview-request-sent")))
                .child(
                    secondary(t!("common-withdraw-request"))
                        .on_click(cx.listener(|this, _, window, cx| this.leave(window, cx))),
                )
                .into_any_element(),
            (Standing::Joined, _) => div().into_any_element(),
            (Standing::Outside, Access::Open | Access::Knock) => {
                let label = if access == Access::Knock { t!("common-ask-to-join") } else { t!("common-join") };
                primary(label).on_click(cx.listener(|this, _, _, cx| this.enter(cx))).into_any_element()
            }
            (Standing::Outside, Access::InviteOnly) => {
                ui::icon_line(Lucide::Lock, t!("preview-invite-only")).into_any_element()
            }
        }
    }
}

impl Render for RoomPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // It has no header of its own to go back from.
        let back = self.back.then(|| {
            let back = super::layout::back_button("preview-back")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Back)));
            div().absolute().top_2().left_2().child(back)
        });
        let content = self.content(window, cx);
        div().relative().size_full().bg(theme::chat_bg()).child(content).children(back)
    }
}

impl RoomPreview {
    fn content(&mut self, _: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(card) = &self.card else {
            let state = match &self.error {
                _ if self.loading => ui::waiting(t!("common-loading")),
                Some(error) => ui::muted(t!("preview-load-failed", error = error.to_string())),
                None => div(),
            };
            return ui::centered(state).p_6().into_any_element();
        };
        let standing = self.standing(cx);
        let kind = match (card.is_space, card.access) {
            (true, _) => t!("preview-kind-space"),
            (false, Access::Open) => t!("preview-kind-public"),
            (false, Access::Knock) => t!("preview-kind-knock"),
            (false, Access::InviteOnly) => t!("preview-kind-private"),
        };
        let members = (card.members > 0).then(|| crate::format::members(card.members));
        let about = std::iter::once(kind).chain(members).collect::<Vec<_>>().join(" \u{b7} ");
        let inviter = self.inviter.clone().filter(|_| standing == Standing::Invited);
        let actions = self.actions(standing, cx);
        let name = crate::format::room_name(card.name.as_deref());
        let hero = ui::hero(avatar(card.id.as_str(), &name, card.avatar.as_ref(), px(96.), cx), name.clone())
            .children(card.alias.clone().map(ui::muted))
            .child(ui::muted(about))
            .children(card.topic.clone().map(|topic| div().pt_2().text_small().child(topic)))
            .child(div().pt_4().child(actions))
            .children(self.error.clone().map(|error| ui::error(error).pt_2()));
        ui::centered(
            v_flex()
                .max_w(px(520.))
                .items_center()
                .text_center()
                // Who the invitation is from comes before what it is to.
                .children(inviter.map(|name| ui::muted(t!("preview-invited-by", name = name)).pb_4()))
                .child(hero),
        )
        .p_6()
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
