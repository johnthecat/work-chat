//! Pick the chat to forward a message to.

use gpui::{
    AppContext as _, ClickEvent, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use work_chat_core::rooms::RoomEntry;

use super::avatar::avatar;
use super::modal::{self, Modal};
use crate::theme;
use crate::theme::TextScale as _;

/// Rows shown at once; the search narrows the rest down.
const ROWS_SHOWN: usize = 200;

pub enum ForwardEvent {
    Pick(Box<RoomEntry>),
    Close,
}

pub struct ForwardDialog {
    rooms: Vec<RoomEntry>,
    /// Set when only encrypted chats are offered.
    encrypted_only: bool,
    filter: Entity<InputState>,
    /// Takes keyboard focus on its first frame.
    focused: bool,
}

impl EventEmitter<ForwardEvent> for ForwardDialog {}

impl ForwardDialog {
    pub fn new(rooms: Vec<RoomEntry>, encrypted_only: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                if let Some(room) = this.matching(cx).into_iter().next() {
                    cx.emit(ForwardEvent::Pick(Box::new(room)));
                }
            }
            _ => {}
        })
        .detach();
        Self { rooms, encrypted_only, filter, focused: false }
    }

    fn matching(&self, cx: &gpui::App) -> Vec<RoomEntry> {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        self.rooms
            .iter()
            .filter(|room| query.is_empty() || room.name.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }
}

impl Render for ForwardDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focused = true;
            self.filter.update(cx, |filter, cx| filter.focus(window, cx));
        }
        let rooms = self.matching(cx);
        let empty = rooms.is_empty();
        Modal::new("forward", modal::emit(cx, || ForwardEvent::Close))
            .title("Forward to…")
            .width(px(420.))
            .height(px(560.))
            .when(self.encrypted_only, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_caption()
                        .text_color(theme::text_muted())
                        .child("This chat is encrypted, so only encrypted chats are shown."),
                )
            })
            .child(Input::new(&self.filter).flex_none())
            .child(
                v_flex()
                    .id("forward-rooms")
                    .flex_auto()
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .children(rooms.into_iter().take(ROWS_SHOWN).enumerate().map(|(ix, room)| {
                        let pick = room.clone();
                        h_flex()
                            .id(("forward-room", ix))
                            .gap_3()
                            .px_2()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|this| this.bg(theme::hover()))
                            .child(avatar(room.id.as_str(), &room.name, room.avatar.as_ref(), px(36.), cx))
                            .child(div().flex_1().min_w_0().truncate().child(room.name.clone()))
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if event.standard_click() {
                                    cx.emit(ForwardEvent::Pick(Box::new(pick.clone())));
                                }
                            }))
                    }))
                    .when(empty, |this| {
                        this.child(div().p_4().text_small().text_color(theme::text_muted()).child("No chats found"))
                    }),
            )
            .child(
                h_flex().flex_none().justify_end().child(
                    Button::new("forward-cancel")
                        .ghost()
                        .label("Cancel")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ForwardEvent::Close))),
                ),
            )
    }
}
