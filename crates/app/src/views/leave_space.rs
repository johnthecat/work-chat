//! Leaving a space: which of its rooms to leave along with it.

use std::collections::HashSet;

use gpui::{
    Context, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    spinner::Spinner,
    v_flex,
};
use work_chat_core::{OwnedRoomId, Session, spaces::LeaveChoice};

use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub enum LeaveSpaceEvent {
    Close,
    /// The space was left.
    Left(OwnedRoomId),
}

pub struct LeaveSpaceDialog {
    session: Session,
    space: OwnedRoomId,
    name: String,
    /// Sub-spaces' rooms first, the space itself last.
    rooms: Vec<LeaveChoice>,
    /// Rooms to leave besides the space.
    picked: HashSet<OwnedRoomId>,
    loading: bool,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<LeaveSpaceEvent> for LeaveSpaceDialog {}

impl LeaveSpaceDialog {
    pub fn new(session: Session, space: OwnedRoomId, name: String, cx: &mut Context<Self>) -> Self {
        let load_session = session.clone();
        let load_space = space.clone();
        runtime::run(cx, async move { load_session.rooms_to_leave(&load_space).await }, move |this, result, cx| {
            this.loading = false;
            match result {
                Ok(rooms) => {
                    // Everything is picked to start with, like Element:
                    // leaving a space usually means leaving its rooms.
                    this.picked = rooms.iter().map(|room| room.id.clone()).collect();
                    this.rooms = rooms;
                }
                Err(error) => this.error = Some(format!("{error:#}").into()),
            }
            cx.notify();
        })
        .detach();
        Self {
            session,
            space,
            name,
            rooms: Vec::new(),
            picked: HashSet::new(),
            loading: true,
            busy: false,
            error: None,
        }
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        // The space goes last, so its rooms are left while it still lists them.
        let mut rooms: Vec<OwnedRoomId> = self
            .rooms
            .iter()
            .filter(|room| room.id != self.space && self.picked.contains(&room.id))
            .map(|room| room.id.clone())
            .collect();
        rooms.push(self.space.clone());
        self.busy = true;
        self.error = None;
        let session = self.session.clone();
        runtime::run(cx, async move { session.leave_rooms(&rooms).await }, move |this, result, cx| {
            this.busy = false;
            match result {
                Ok(()) => cx.emit(LeaveSpaceEvent::Left(this.space.clone())),
                Err(error) => this.error = Some(format!("{error:#}").into()),
            }
            cx.notify();
        })
        .detach();
        cx.notify();
    }
}

impl Render for LeaveSpaceDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let others: Vec<LeaveChoice> = self.rooms.iter().filter(|room| room.id != self.space).cloned().collect();
        let space_last_admin = self.rooms.iter().any(|room| room.id == self.space && room.is_last_admin);
        let rows = others.iter().enumerate().map(|(ix, room)| {
            let id = room.id.clone();
            let checked = self.picked.contains(&room.id);
            let label = if room.is_space { format!("{} (space)", room.name) } else { room.name.clone() };
            v_flex()
                .py_1()
                .child(Checkbox::new(("leave-room", ix)).checked(checked).label(label).on_click(cx.listener(
                    move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.picked.insert(id.clone());
                        } else {
                            this.picked.remove(&id);
                        }
                        cx.notify();
                    },
                )))
                .when(room.is_last_admin, |this| {
                    this.child(
                        div()
                            .pl_6()
                            .text_caption()
                            .text_color(theme::danger())
                            .child("You are its only admin: nobody will be able to manage it."),
                    )
                })
        });
        let picked = others.iter().filter(|room| self.picked.contains(&room.id)).count();
        let all = picked == others.len();
        Modal::new("leave-space", modal::emit(cx, || LeaveSpaceEvent::Close))
            .title(format!("Leave \u{201c}{}\u{201d}?", self.name))
            .width(px(460.))
            .max_height(px(600.))
            .when(space_last_admin, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_small()
                        .text_color(theme::danger())
                        .child("You are the space's only admin: nobody will be able to manage it."),
                )
            })
            .when(self.loading, |this| this.child(h_flex().flex_none().justify_center().py_3().child(Spinner::new())))
            .when(!self.loading && !others.is_empty(), |this| {
                this.child(
                    h_flex()
                        .flex_none()
                        .child(
                            div()
                                .flex_1()
                                .text_small()
                                .text_color(theme::text_muted())
                                .child("Also leave these rooms:"),
                        )
                        .child(
                            Button::new("leave-toggle-all")
                                .ghost()
                                .label(if all { "Keep all" } else { "Pick all" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if all {
                                        this.picked.clear();
                                    } else {
                                        this.picked = this.rooms.iter().map(|room| room.id.clone()).collect();
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(v_flex().id("leave-space-rooms").flex_auto().min_h_0().overflow_y_scroll().children(rows))
            })
            .when(!self.loading && others.is_empty() && self.error.is_none(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_small()
                        .text_color(theme::text_muted())
                        .child("You are in none of its rooms."),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().flex_none().text_small().text_color(theme::danger()).child(error))
            })
            .child(
                h_flex()
                    .flex_none()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("leave-space-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(LeaveSpaceEvent::Close))),
                    )
                    .child(
                        Button::new("leave-space-confirm")
                            .danger()
                            .label(match picked {
                                0 => "Leave space".to_owned(),
                                1 => "Leave space and 1 room".to_owned(),
                                n => format!("Leave space and {n} rooms"),
                            })
                            .loading(self.busy)
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
                    ),
            )
    }
}
