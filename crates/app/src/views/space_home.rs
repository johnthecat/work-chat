//! A space's home page: what the space is about and every room in it, with
//! a way to join the ones the user is not in.

use std::{collections::HashSet, rc::Rc};

use gpui::{
    AnyElement, ClickEvent, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    point, prelude::FluentBuilder as _, px,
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
    OwnedRoomId, OwnedRoomOrAliasId, Session,
    spaces::{Access, SpaceChild, SpaceDirectory},
};

use super::{
    avatar::avatar,
    chat_list::{ChatList, Standing},
};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub enum SpaceHomeEvent {
    /// Open this chat (joined, or just joined).
    Open(OwnedRoomId),
    Failed(String),
}

pub struct SpaceHome {
    session: Session,
    chat_list: Entity<ChatList>,
    pub space: OwnedRoomId,
    /// A room picked in the list, shown on top with its Join button.
    focus: Option<OwnedRoomId>,
    joining: HashSet<OwnedRoomId>,
    scroll: ScrollHandle,
    _observe: Subscription,
}

impl EventEmitter<SpaceHomeEvent> for SpaceHome {}

/// Whether the user is in a room.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Membership {
    Joined,
    Invited,
    /// Asked to join, waiting to be let in.
    Knocked,
    Joining,
    None,
}

impl SpaceHome {
    pub fn new(
        session: Session,
        chat_list: Entity<ChatList>,
        space: OwnedRoomId,
        focus: Option<OwnedRoomId>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The directory and the joined rooms live in the chat list.
        let observe = cx.observe(&chat_list, |_, _, cx| cx.notify());
        Self {
            session,
            chat_list,
            space,
            focus,
            joining: HashSet::new(),
            scroll: ScrollHandle::new(),
            _observe: observe,
        }
    }

    pub fn set_focus(&mut self, focus: Option<OwnedRoomId>, cx: &mut Context<Self>) {
        self.focus = focus;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Join the room, or ask to when it takes knocking.
    fn join(&mut self, child: SpaceChild, cx: &mut Context<Self>) {
        if !self.joining.insert(child.id.clone()) {
            return;
        }
        let session = self.session.clone();
        let target = OwnedRoomOrAliasId::from(child.id.clone());
        let via = child.via.clone();
        let knock = child.access == Access::Knock;
        let room_id = child.id.clone();
        runtime::run(
            cx,
            async move {
                if knock {
                    // Not in yet: the chat list will show the request.
                    session.knock(&room_id, via).await.map(|()| None)
                } else {
                    session.join_by_link(&target, via).await.map(Some)
                }
            },
            move |this, result, cx| {
                this.joining.remove(&child.id);
                match result {
                    Ok(Some(room_id)) => cx.emit(SpaceHomeEvent::Open(room_id)),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(room = %child.id, "could not join: {error:#}");
                        cx.emit(SpaceHomeEvent::Failed(t!(
                            "space-join-failed",
                            name = crate::format::room_name(child.name.as_deref()),
                            error = format!("{error:#}")
                        )));
                    }
                }
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    fn membership(&self, id: &OwnedRoomId, cx: &gpui::App) -> Membership {
        self.membership_with(id, self.chat_list.read(cx).standing(id))
    }

    fn membership_with(&self, id: &OwnedRoomId, standing: Standing) -> Membership {
        if self.joining.contains(id) {
            return Membership::Joining;
        }
        match standing {
            Standing::Invited => Membership::Invited,
            Standing::Knocked => Membership::Knocked,
            Standing::Joined => Membership::Joined,
            Standing::Outside => Membership::None,
        }
    }

    /// Open, Join, or why neither.
    fn action(&self, child: &SpaceChild, membership: Membership, large: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = child.id.clone();
        match membership {
            Membership::Joined | Membership::Invited => Button::new(("open", hash(&id)))
                .ghost()
                .when(!large, |b| b.small())
                .label(if membership == Membership::Joined { t!("common-open") } else { t!("space-view-invitation") })
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(SpaceHomeEvent::Open(id.clone()))))
                .into_any_element(),
            Membership::Joining => h_flex()
                .gap_2()
                .text_small()
                .text_color(theme::text_muted())
                .child(Spinner::new())
                .child(t!("common-joining"))
                .into_any_element(),
            Membership::Knocked => h_flex()
                .gap_1()
                .text_small()
                .text_color(theme::text_muted())
                .child(Icon::new(Lucide::Clock).size(px(14.)))
                .child(t!("space-request-sent"))
                .into_any_element(),
            Membership::None if child.access == Access::Knock => {
                let child = child.clone();
                Button::new(("knock", hash(&id)))
                    .when(!large, |b| b.small())
                    .label(t!("common-ask-to-join"))
                    .on_click(cx.listener(move |this, _, _, cx| this.join(child.clone(), cx)))
                    .into_any_element()
            }
            Membership::None if child.access == Access::Open => {
                let child = child.clone();
                Button::new(("join", hash(&id)))
                    .primary()
                    .when(!large, |b| b.small())
                    .label(t!("common-join"))
                    .on_click(cx.listener(move |this, _, _, cx| this.join(child.clone(), cx)))
                    .into_any_element()
            }
            Membership::None => h_flex()
                .gap_1()
                .text_small()
                .text_color(theme::text_muted())
                .child(Icon::new(Lucide::Lock).size(px(14.)))
                .child(t!("space-invite-only"))
                .into_any_element(),
        }
    }

    /// `joined`: how many of its rooms the user is in.
    fn header(&self, data: &SpaceDirectory, joined: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let space = &data.space;
        let rooms = data.children.iter().filter(|c| !c.is_space).count();
        v_flex()
            .items_center()
            .gap_2()
            .text_center()
            .child(avatar(
                space.id.as_str(),
                &crate::format::room_name(space.name.as_deref()),
                space.avatar.as_ref(),
                px(96.),
                cx,
            ))
            .child(
                div()
                    .text_display()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::format::room_name(space.name.as_deref())),
            )
            .children(space.alias.clone().map(|alias| div().text_small().text_color(theme::text_muted()).child(alias)))
            .child(div().text_small().text_color(theme::text_muted()).child(t!(
                "space-summary",
                members = space.members,
                rooms = rooms,
                joined = joined
            )))
            .children(space.topic.clone().map(|topic| div().max_w(px(560.)).text_small().child(topic)))
            .when(data.can_manage, |this| this.child(self.add_room_button(data, cx)))
    }

    /// Pick one of the user's chats to put into the space.
    fn add_room_button(&self, data: &SpaceDirectory, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use gpui_component::menu::PopupMenuItem;
        let mut inside: HashSet<OwnedRoomId> = data.children.iter().map(|c| c.id.clone()).collect();
        inside.insert(self.space.clone());
        let (home, chat_list) = (cx.entity().downgrade(), self.chat_list.clone());
        let button = Button::new("space-add-room").outline().icon(Icon::new(Lucide::Plus)).label(t!("space-add-room"));
        // The user's rooms are listed only once the menu opens.
        super::float::dropdown("space-add-room-menu", button, false, move |menu, _, cx| {
            let candidates: Vec<(OwnedRoomId, String)> = chat_list
                .read(cx)
                .forward_targets(false)
                .into_iter()
                .filter(|room| !inside.contains(&room.id) && !room.is_direct)
                .map(|room| (room.id, room.name))
                .collect();
            let menu = menu.scrollable(true).max_h(px(360.)).min_w(px(260.));
            if candidates.is_empty() {
                return menu.label(t!("space-no-rooms-to-add"));
            }
            candidates.iter().fold(menu, |menu, (id, name)| {
                let (home, id) = (home.clone(), id.clone());
                menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                    home.update(cx, |home, cx| home.change_rooms(id.clone(), true, cx)).ok();
                }))
            })
        })
    }

    /// Put a room into the space, or take it out.
    fn change_rooms(&mut self, room_id: OwnedRoomId, add: bool, cx: &mut Context<Self>) {
        let (session, space) = (self.session.clone(), self.space.clone());
        runtime::run(
            cx,
            async move {
                if add {
                    session.add_to_space(&space, &room_id).await
                } else {
                    session.remove_from_space(&space, &room_id).await
                }
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    let space = this.space.clone();
                    this.chat_list.update(cx, |list, cx| list.load_directory(space, cx));
                }
                Err(error) => cx.emit(SpaceHomeEvent::Failed(format!("{error:#}"))),
            },
        )
        .detach();
    }

    /// The room picked in the chat list, large, with its Join button.
    fn focus_card(&self, child: &SpaceChild, cx: &mut Context<Self>) -> impl IntoElement {
        let membership = self.membership(&child.id, cx);
        v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded_xl()
            .bg(theme::panel_bg())
            .border_1()
            .border_color(theme::divider())
            .child(
                h_flex()
                    .gap_3()
                    .child(avatar(
                        child.id.as_str(),
                        &crate::format::room_name(child.name.as_deref()),
                        child.avatar.as_ref(),
                        px(56.),
                        cx,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_title()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(crate::format::room_name(child.name.as_deref())),
                            )
                            .child(div().text_small().text_color(theme::text_muted()).child(about(child))),
                    )
                    .child(self.action(child, membership, true, cx)),
            )
            .children(child.topic.clone().map(|topic| div().text_body().child(topic)))
    }

    fn room_row(
        &self,
        child: &SpaceChild,
        membership: Membership,
        can_manage: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let indent = px(16. * child.depth.saturating_sub(1) as f32);
        if child.is_space {
            return h_flex()
                .pl(indent)
                .pt_4()
                .pb_1()
                .gap_2()
                .child(avatar(
                    child.id.as_str(),
                    &crate::format::room_name(child.name.as_deref()),
                    child.avatar.as_ref(),
                    px(24.),
                    cx,
                ))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::format::room_name(child.name.as_deref())))
                .into_any_element();
        }
        let focused = self.focus.as_ref() == Some(&child.id);
        let open_id = child.id.clone();
        h_flex()
            .id(("space-room", hash(&child.id)))
            .ml(indent)
            .px_2()
            .py_1p5()
            .gap_3()
            .rounded_lg()
            .cursor_pointer()
            .when(focused, |this| this.bg(theme::hover()))
            .when(!focused, |this| this.hover(|this| this.bg(theme::hover())))
            .child(avatar(
                child.id.as_str(),
                &crate::format::room_name(child.name.as_deref()),
                child.avatar.as_ref(),
                px(40.),
                cx,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(crate::format::room_name(child.name.as_deref())),
                    )
                    .child(div().truncate().text_small().text_color(theme::text_muted()).child(match &child.topic {
                        Some(topic) => crate::format::one_line(topic),
                        None => about(child),
                    })),
            )
            .child(self.action(child, membership, false, cx))
            .when(can_manage && child.parent.as_ref() == Some(&self.space), |this| {
                let (room_id, name) = (child.id.clone(), crate::format::room_name(child.name.as_deref()));
                let home = cx.entity().downgrade();
                this.child(
                    Button::new(("space-remove", hash(&child.id)))
                        .ghost()
                        .small()
                        .icon(Icon::new(Lucide::X))
                        .on_hover(super::float::tip(t!("space-take-out-tip")))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let room_id = room_id.clone();
                            super::confirm(
                                window,
                                cx,
                                home.clone(),
                                t!("space-take-out-title", name = name.as_str()),
                                t!("space-take-out-description"),
                                t!("space-take-out-ok"),
                                false,
                                move |home, _, cx| home.change_rooms(room_id.clone(), false, cx),
                            );
                        }),
                )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if !event.standard_click() {
                    return;
                }
                if this.membership(&open_id, cx) == Membership::None {
                    this.set_focus(Some(open_id.clone()), cx);
                } else {
                    cx.emit(SpaceHomeEvent::Open(open_id.clone()));
                }
            }))
            .into_any_element()
    }
}

impl Render for SpaceHome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.chat_list.read(cx);
        let (data, loading, error): (Option<Rc<SpaceDirectory>>, bool, Option<String>) =
            match list.directory(&self.space) {
                Some(d) => (d.data.clone(), d.loading, d.error.clone()),
                None => (None, true, None),
            };
        let Some(data) = data else {
            let space = self.space.clone();
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .text_small()
                .text_color(theme::text_muted())
                .when(loading || error.is_none(), |this| this.child(Spinner::new()).child(t!("space-loading")))
                .when_some(error.filter(|_| !loading), |this, error| {
                    this.child(t!("space-load-failed", error = error)).child(
                        Button::new("space-retry").label(t!("space-try-again")).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let space = space.clone();
                                this.chat_list.update(cx, |list, cx| list.load_directory(space, cx));
                            },
                        )),
                    )
                })
                .into_any_element();
        };

        let focus = self
            .focus
            .as_ref()
            .and_then(|id| data.children.iter().find(|c| &c.id == id))
            .filter(|child| self.membership(&child.id, cx) != Membership::Joined)
            .cloned();
        let memberships: Vec<Membership> = {
            let standings = self.chat_list.read(cx).standings();
            data.children
                .iter()
                .map(|child| {
                    let standing = standings.get(&child.id).copied().unwrap_or(Standing::Outside);
                    self.membership_with(&child.id, standing)
                })
                .collect()
        };
        let joined = data
            .children
            .iter()
            .zip(&memberships)
            .filter(|(child, membership)| !child.is_space && **membership == Membership::Joined)
            .count();
        let header = self.header(&data, joined, cx).into_any_element();
        let focus_card = focus.map(|child| self.focus_card(&child, cx).into_any_element());
        let rows: Vec<AnyElement> = data
            .children
            .iter()
            .zip(memberships)
            .map(|(child, membership)| self.room_row(child, membership, data.can_manage, cx))
            .collect();
        let empty = data.children.is_empty();

        div()
            .id("space-home")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(720.))
                    .mx_auto()
                    .px_6()
                    .py_8()
                    .gap_6()
                    .child(header)
                    .children(focus_card)
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_small()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text_muted())
                                    .child(t!("space-rooms")),
                            )
                            .when(empty, |this| {
                                this.child(
                                    div()
                                        .py_2()
                                        .text_small()
                                        .text_color(theme::text_muted())
                                        .child(t!("space-no-rooms")),
                                )
                            })
                            .children(rows),
                    ),
            )
            .into_any_element()
    }
}

fn about(child: &SpaceChild) -> String {
    crate::format::members(child.members)
}

/// A stable element id part for a room.
fn hash(id: &OwnedRoomId) -> usize {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish() as usize
}
