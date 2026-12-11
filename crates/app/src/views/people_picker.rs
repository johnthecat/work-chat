//! Pick people: to message one, to start a group, or to invite to a room.

use std::time::Duration;

use gpui::{
    AppContext as _, ClickEvent, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, Icon,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{OwnedRoomId, OwnedUserId, Session, people::Person};

use super::avatar::avatar;
use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const RESULTS: usize = 20;
const ROW_HEIGHT: f32 = 56.;

#[derive(Clone)]
pub enum PickerMode {
    /// Open (or start) a direct chat with one person.
    Message,
    /// Create an encrypted group.
    Group,
    /// Invite people to a room.
    Invite { room_id: OwnedRoomId, room_name: String },
}

pub enum PickerEvent {
    Close,
    /// A chat to open: the direct chat or the new group.
    Open(OwnedRoomId),
    /// Invitations went out; the people who could not be invited.
    Invited {
        failed: Vec<OwnedUserId>,
    },
}

pub struct PeoplePicker {
    session: Session,
    mode: PickerMode,
    /// The group's name (groups only).
    name: Option<Entity<InputState>>,
    query: Entity<InputState>,
    /// The people of the latest direct chats, shown until a search starts.
    recent: Vec<Person>,
    results: Vec<Person>,
    searched: String,
    loading: bool,
    selected: Vec<Person>,
    busy: bool,
    error: Option<SharedString>,
    focused: bool,
    _search: Option<Task<()>>,
}

impl EventEmitter<PickerEvent> for PeoplePicker {}

impl PeoplePicker {
    pub fn new(
        session: Session,
        mode: PickerMode,
        recent: Vec<Person>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = matches!(mode, PickerMode::Group)
            .then(|| cx.new(|cx| InputState::new(window, cx).placeholder("Group name")));
        if let Some(name) = &name {
            cx.subscribe(name, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search by name or @user:server"));
        cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.search(cx),
            InputEvent::PressEnter { .. } => {
                let shown = if this.searched.is_empty() { &this.recent } else { &this.results };
                if let Some(person) =
                    shown.iter().find(|p| !this.selected.iter().any(|s| s.user_id == p.user_id)).cloned()
                {
                    this.toggle(person, window, cx);
                }
            }
            _ => {}
        })
        .detach();
        Self {
            session,
            mode,
            name,
            query,
            recent,
            results: Vec::new(),
            searched: String::new(),
            loading: false,
            selected: Vec::new(),
            busy: false,
            error: None,
            focused: false,
            _search: None,
        }
    }

    fn title(&self) -> String {
        match &self.mode {
            PickerMode::Message => "New message".to_owned(),
            PickerMode::Group => "New group".to_owned(),
            PickerMode::Invite { room_name, .. } => format!("Invite to {room_name}"),
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_owned();
        if query == self.searched {
            return;
        }
        self.searched = query.clone();
        if query.is_empty() {
            self.results.clear();
            self.loading = false;
            self._search = None;
            cx.notify();
            return;
        }
        self.loading = true;
        cx.notify();
        let session = self.session.clone();
        self._search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let Ok(task) = this
                .update(cx, |_, cx| runtime::spawn(cx, async move { session.search_people(&query, RESULTS).await }))
            else {
                return;
            };
            let people = task.await.and_then(|r| r);
            this.update(cx, |this, cx| {
                this.loading = false;
                match people {
                    Ok(people) => this.results = people,
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Pick or unpick a person. Messaging someone needs just one pick.
    fn toggle(&mut self, person: Person, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.mode, PickerMode::Message) {
            self.selected = vec![person];
            self.confirm(cx);
            return;
        }
        if let Some(ix) = self.selected.iter().position(|p| p.user_id == person.user_id) {
            self.selected.remove(ix);
        } else {
            self.selected.push(person);
            self.query.update(cx, |query, cx| query.clean(window, cx));
        }
        cx.notify();
    }

    fn can_confirm(&self, cx: &gpui::App) -> bool {
        if self.busy {
            return false;
        }
        match &self.mode {
            PickerMode::Message | PickerMode::Invite { .. } => !self.selected.is_empty(),
            PickerMode::Group => self.name.as_ref().is_some_and(|name| !name.read(cx).value().trim().is_empty()),
        }
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if !self.can_confirm(cx) {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let session = self.session.clone();
        let people: Vec<OwnedUserId> = self.selected.iter().map(|p| p.user_id.clone()).collect();
        let task = match self.mode.clone() {
            PickerMode::Message => runtime::spawn(cx, async move {
                let user_id = people.first().cloned().ok_or_else(|| anyhow::anyhow!("pick someone"))?;
                session.direct_chat_with(&user_id).await.map(PickerEvent::Open)
            }),
            PickerMode::Group => {
                let name = self.name.as_ref().map(|name| name.read(cx).value().to_string()).unwrap_or_default();
                runtime::spawn(cx, async move { session.create_group(&name, people).await.map(PickerEvent::Open) })
            }
            PickerMode::Invite { room_id, .. } => runtime::spawn(cx, async move {
                session.invite(&room_id, people).await.map(|failed| PickerEvent::Invited { failed })
            }),
        };
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r);
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(event) => cx.emit(event),
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn person_row(
        &self,
        id: (&'static str, usize),
        person: &Person,
        picked: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let toggle = person.clone();
        h_flex()
            .id(id)
            .flex_none()
            .h(px(ROW_HEIGHT))
            .pl_4()
            .gap_3()
            .cursor_pointer()
            .hover(|this| this.bg(theme::hover()))
            .child(div().flex_none().child(avatar(
                person.user_id.as_str(),
                person.display_name(),
                person.avatar.as_ref(),
                px(40.),
                cx,
            )))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_2()
                    .pr_4()
                    .border_b_1()
                    .border_color(theme::divider())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(person.display_name().to_owned()))
                            .child(
                                div()
                                    .text_small()
                                    .truncate()
                                    .text_color(theme::text_muted())
                                    .child(person.user_id.to_string()),
                            ),
                    )
                    .when(picked, |this| {
                        this.child(Icon::new(Lucide::X).size(px(16.)).text_color(theme::text_muted()))
                    }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    this.toggle(toggle.clone(), window, cx);
                }
            }))
    }
}

impl Render for PeoplePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focused = true;
            let first = self.name.clone().unwrap_or_else(|| self.query.clone());
            first.update(cx, |input, cx| input.focus(window, cx));
        }
        let picked: Vec<_> = self
            .selected
            .iter()
            .enumerate()
            .map(|(ix, person)| self.person_row(("picked", ix), person, true, cx).into_any_element())
            .collect();
        let results: Vec<_> = self
            .results
            .iter()
            .filter(|person| !self.selected.iter().any(|p| p.user_id == person.user_id))
            .enumerate()
            .map(|(ix, person)| self.person_row(("result", ix), person, false, cx).into_any_element())
            .collect();
        let nothing = results.is_empty() && !self.loading && !self.searched.is_empty();
        let recent: Vec<_> = if self.searched.is_empty() {
            self.recent
                .iter()
                .filter(|person| !self.selected.iter().any(|p| p.user_id == person.user_id))
                .enumerate()
                .map(|(ix, person)| self.person_row(("recent", ix), person, false, cx).into_any_element())
                .collect()
        } else {
            Vec::new()
        };
        let confirm_label = match self.mode {
            PickerMode::Message => None,
            PickerMode::Group => Some("Create"),
            PickerMode::Invite { .. } => Some("Invite"),
        };
        Modal::new("people-picker", modal::emit(cx, || PickerEvent::Close))
            .title(self.title())
            .width(px(440.))
            .height(px(600.))
            .when(confirm_label.is_none(), |this| this.pb_2())
            .when(matches!(self.mode, PickerMode::Group), |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_caption()
                        .text_color(theme::text_muted())
                        .child("Groups are private and end-to-end encrypted."),
                )
            })
            .children(self.name.as_ref().map(|name| Input::new(name).flex_none()))
            .child(Input::new(&self.query).flex_none())
            .child(
                v_flex()
                    .id("picker-people")
                    .flex_auto()
                    .min_h(px(120.))
                    // Edge to edge, out of the dialog's side padding.
                    .mx(px(-16.))
                    .overflow_y_scroll()
                    .children(picked)
                    .when(!recent.is_empty(), |this| this.child(section("Recent")).children(recent))
                    .children(results)
                    .when(self.loading, |this| this.child(h_flex().justify_center().py_3().child(Spinner::new())))
                    .when(nothing, |this| {
                        this.child(div().p_4().text_small().text_color(theme::text_muted()).child("Nobody found"))
                    }),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(div().flex_none().text_caption().text_color(theme::danger()).child(error))
            })
            .when_some(confirm_label, |this, label| {
                this.child(
                    h_flex().flex_none().justify_end().child(
                        Button::new("picker-confirm")
                            .primary()
                            .label(label)
                            .loading(self.busy)
                            .disabled(!self.can_confirm(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    ),
                )
            })
    }
}

/// A heading across the list, e.g. "Recent".
fn section(label: &'static str) -> impl IntoElement {
    div()
        .flex_none()
        .px_4()
        .py_1()
        .bg(theme::hover())
        .text_caption()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .child(label)
}
