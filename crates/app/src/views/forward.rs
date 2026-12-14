//! Pick a chat: to forward a message to, or for anything else (the title
//! says what for); or several at once, ticked, then confirmed.

use std::collections::HashSet;

use gpui::{
    AppContext as _, ClickEvent, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Window, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use work_chat_core::{OwnedRoomId, rooms::RoomEntry};

use super::avatar::avatar;
use super::modal::{self, Modal};
use super::ui::{self, ListItem};
use crate::theme;

/// Rows shown at once; the search narrows the rest down.
const ROWS_SHOWN: usize = 200;

pub enum ForwardEvent {
    Pick(Box<RoomEntry>),
    /// The chats ticked, when several may be ([`ForwardDialog::pick_many`]).
    PickMany(Vec<RoomEntry>),
    Close,
}

pub struct ForwardDialog {
    rooms: Vec<RoomEntry>,
    /// Set when only encrypted chats are offered.
    encrypted_only: bool,
    filter: Entity<InputState>,
    title: SharedString,
    /// When several chats may be picked: the button that confirms them.
    confirm: Option<SharedString>,
    picked: HashSet<OwnedRoomId>,
    /// Takes keyboard focus on its first frame.
    focused: bool,
}

impl EventEmitter<ForwardEvent> for ForwardDialog {}

impl ForwardDialog {
    pub fn new(rooms: Vec<RoomEntry>, encrypted_only: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t!("forward-search")));
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                let first = this.matching(cx).next().cloned();
                if let Some(room) = first {
                    this.choose(room, cx);
                }
            }
            _ => {}
        })
        .detach();
        Self {
            rooms,
            encrypted_only,
            filter,
            title: t!("forward-title").into(),
            confirm: None,
            picked: HashSet::new(),
            focused: false,
        }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    /// Let several chats be ticked, then confirmed with a button labelled
    /// `confirm` (and the count).
    pub fn pick_many(mut self, confirm: impl Into<SharedString>) -> Self {
        self.confirm = Some(confirm.into());
        self
    }

    /// A chat clicked: picked, or ticked when several may be.
    fn choose(&mut self, room: RoomEntry, cx: &mut Context<Self>) {
        if self.confirm.is_none() {
            cx.emit(ForwardEvent::Pick(Box::new(room)));
        } else if !self.picked.remove(&room.id) {
            self.picked.insert(room.id);
        }
        cx.notify();
    }

    /// The chats whose name has the search text in it.
    fn matching<'a>(&'a self, cx: &gpui::App) -> impl Iterator<Item = &'a RoomEntry> + use<'a> {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        self.rooms.iter().filter(move |room| query.is_empty() || room.name.to_lowercase().contains(&query))
    }
}

impl Render for ForwardDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focused = true;
            self.filter.update(cx, |filter, cx| filter.focus(window, cx));
        }
        let rooms: Vec<RoomEntry> = self.matching(cx).take(ROWS_SHOWN).cloned().collect();
        let empty = rooms.is_empty();
        let many = self.confirm.is_some();
        Modal::new("forward", modal::emit(cx, || ForwardEvent::Close))
            .title(self.title.clone())
            .width(px(420.))
            .height(px(560.))
            .when(self.encrypted_only, |this| this.child(ui::caption(t!("forward-encrypted-only"))))
            .child(theme::search_field(Input::new(&self.filter)))
            .list(
                v_flex()
                    .children(rooms.into_iter().enumerate().map(|(ix, room)| {
                        let pick = room.clone();
                        let ticked = self.picked.contains(&room.id);
                        ListItem::new(("forward-room", ix))
                            .px_4()
                            .py_1p5()
                            .leading(
                                h_flex()
                                    .gap_3()
                                    .when(many, |this| this.child(Checkbox::new(("forward-tick", ix)).checked(ticked)))
                                    .child(avatar(room.id.as_str(), &room.name, room.avatar.as_ref(), px(36.), cx)),
                            )
                            .title(room.name.clone())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.choose(pick.clone(), cx)))
                    }))
                    .when(empty, |this| this.child(ui::empty(t!("forward-none")))),
            )
            .footer(
                ui::buttons()
                    .child(
                        ui::cancel_button("forward-cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ForwardEvent::Close))),
                    )
                    .children(self.confirm.clone().map(|confirm| {
                        let count = self.picked.len();
                        let label = if count == 0 {
                            confirm
                        } else {
                            t!("forward-confirm-count", label = confirm.as_ref(), count = count).into()
                        };
                        Button::new("forward-confirm").primary().label(label).disabled(count == 0).on_click(
                            cx.listener(|this, _, _, cx| {
                                let picked =
                                    this.rooms.iter().filter(|room| this.picked.contains(&room.id)).cloned().collect();
                                cx.emit(ForwardEvent::PickMany(picked));
                            }),
                        )
                    })),
            )
    }
}
