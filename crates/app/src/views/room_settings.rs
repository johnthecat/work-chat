//! A room's access settings, changed one at a time: each change is sent at
//! once, after a confirmation for the ones that open the room up or can't
//! be undone.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, Icon,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedRoomId, Session,
    room_settings::{Access, History, RoomSettings},
};

use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub struct RoomSettingsClosed;

pub struct RoomSettingsDialog {
    session: Session,
    room_id: OwnedRoomId,
    settings: Option<RoomSettings>,
    alias: Entity<InputState>,
    busy: bool,
    error: Option<SharedString>,
    _task: Option<Task<()>>,
}

impl EventEmitter<RoomSettingsClosed> for RoomSettingsDialog {}

/// A change, with what it says before it is made.
#[derive(Clone)]
enum Change {
    Access(Access),
    History(History),
    Encrypt,
    Alias(String),
}

impl RoomSettingsDialog {
    pub fn new(session: Session, room_id: OwnedRoomId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let alias = cx.new(|cx| InputState::new(window, cx).placeholder("team-chat"));
        let mut this = Self { session, room_id, settings: None, alias, busy: false, error: None, _task: None };
        this.reload(window, cx);
        this
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (session, room_id) = (self.session.clone(), self.room_id.clone());
        let task = runtime::spawn(cx, async move { session.room_settings(&room_id).await });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await.flatten();
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(settings) => {
                        let localpart = settings
                            .alias
                            .as_deref()
                            .and_then(|alias| alias.strip_prefix('#'))
                            .and_then(|alias| alias.split(':').next())
                            .unwrap_or_default()
                            .to_owned();
                        this.alias.update(cx, |input, cx| input.set_value(localpart, window, cx));
                        this.settings = Some(settings);
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                this.busy = false;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Ask first when the change opens the room up or can't be undone.
    fn request(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let warning = match &change {
            Change::Access(Access::Public) => Some((
                "Let anyone join?",
                "Anyone who finds the room can join and read what members can read. \
                 Think twice for work chats.",
            )),
            Change::History(History::Anyone) => Some((
                "Let anyone read the history?",
                "People who aren\u{2019}t members will be able to read messages without joining.",
            )),
            Change::Encrypt => Some((
                "Turn on encryption?",
                "Messages from now on are end-to-end encrypted. Encryption can\u{2019}t be turned off \
                 again, and bots or bridges that can\u{2019}t decrypt will stop working here.",
            )),
            _ => None,
        };
        let Some((title, description)) = warning else {
            self.apply(change, window, cx);
            return;
        };
        let view = cx.entity().downgrade();
        super::confirm(window, cx, view, title, description, "Change", true, move |this, window, cx| {
            this.apply(change.clone(), window, cx)
        });
    }

    fn apply(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let (session, room_id) = (self.session.clone(), self.room_id.clone());
        self.busy = true;
        self.error = None;
        cx.notify();
        let task = runtime::spawn(cx, async move {
            match change {
                Change::Access(access) => session.set_room_access(&room_id, access).await,
                Change::History(history) => session.set_room_history(&room_id, history).await,
                Change::Encrypt => session.enable_room_encryption(&room_id).await,
                Change::Alias(localpart) => session.set_room_alias(&room_id, &localpart).await,
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.flatten();
            this.update_in(cx, |this, window, cx| match result {
                // Read back what the server now has.
                Ok(()) => this.reload(window, cx),
                Err(error) => {
                    this.busy = false;
                    this.error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn option(
        &self,
        id: &'static str,
        label: &'static str,
        detail: String,
        selected: bool,
        enabled: bool,
        change: Change,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let clickable = enabled && !selected && !self.busy;
        h_flex()
            .id(id)
            .gap_3()
            .px_2()
            .py_1p5()
            .rounded_md()
            .when(clickable, |this| this.cursor_pointer().hover(|this| this.bg(theme::pill_bg())))
            .when(!enabled && !selected, |this| this.opacity(0.5))
            .child(
                Icon::new(if selected { Lucide::CircleCheck } else { Lucide::Circle })
                    .size(px(18.))
                    .text_color(if selected { theme::link() } else { theme::text_muted() }),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().child(label))
                    .child(div().text_caption().text_color(theme::text_muted()).child(detail)),
            )
            .when(clickable, |this| {
                this.on_click(cx.listener(move |this, _, window, cx| this.request(change.clone(), window, cx)))
            })
    }

    fn section(title: &'static str) -> impl IntoElement {
        div().pt_2().text_body().font_weight(FontWeight::SEMIBOLD).child(title)
    }

    fn body(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let space_ids: Vec<OwnedRoomId> = settings.spaces.iter().map(|(id, _)| id.clone()).collect();
        let space_names = settings.spaces.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ");
        let access_ok = settings.can_change_access;
        let history_ok = settings.can_change_history;
        let in_space = matches!(&settings.access, Access::SpaceMembers(_));
        v_flex()
            .gap_1()
            .child(Self::section("Who can join"))
            .child(self.option(
                "access-invite",
                "Only invited people",
                "Members invite whoever should be here.".to_owned(),
                settings.access == Access::Invite,
                access_ok,
                Change::Access(Access::Invite),
                cx,
            ))
            .child(self.option(
                "access-knock",
                "Anyone can ask to join",
                "Members with the right to invite let them in.".to_owned(),
                settings.access == Access::Knock,
                access_ok,
                Change::Access(Access::Knock),
                cx,
            ))
            .when(!space_ids.is_empty() || in_space, |this| {
                this.child(self.option(
                    "access-space",
                    "Members of the space",
                    if space_names.is_empty() {
                        "People in the room\u{2019}s spaces join without an invitation.".to_owned()
                    } else {
                        format!("People in {space_names} join without an invitation.")
                    },
                    in_space,
                    access_ok && !space_ids.is_empty(),
                    Change::Access(Access::SpaceMembers(space_ids.clone())),
                    cx,
                ))
            })
            .child(self.option(
                "access-public",
                "Anyone",
                "Anyone who finds the room can join.".to_owned(),
                settings.access == Access::Public,
                access_ok,
                Change::Access(Access::Public),
                cx,
            ))
            .when_some(
                match &settings.access {
                    Access::Other(rule) => Some(rule.clone()),
                    _ => None,
                },
                |this, rule| {
                    this.child(
                        div()
                            .text_caption()
                            .text_color(theme::text_muted())
                            .child(format!("Now: \u{201c}{rule}\u{201d}, set by another app.")),
                    )
                },
            )
            .child(Self::section("Who can read the history"))
            .child(self.option(
                "history-invited",
                "Members, since they were invited",
                "New members don\u{2019}t see what came before.".to_owned(),
                settings.history == History::SinceInvited,
                history_ok,
                Change::History(History::SinceInvited),
                cx,
            ))
            .child(self.option(
                "history-joined",
                "Members, since they joined",
                "Invited people see nothing until they join.".to_owned(),
                settings.history == History::SinceJoined,
                history_ok,
                Change::History(History::SinceJoined),
                cx,
            ))
            .child(self.option(
                "history-shared",
                "Members, all of it",
                "New members can scroll back to the start.".to_owned(),
                settings.history == History::AllForMembers,
                history_ok,
                Change::History(History::AllForMembers),
                cx,
            ))
            .child(self.option(
                "history-anyone",
                "Anyone",
                "Readable without joining.".to_owned(),
                settings.history == History::Anyone,
                history_ok,
                Change::History(History::Anyone),
                cx,
            ))
            .child(Self::section("Encryption"))
            .child(
                h_flex()
                    .gap_3()
                    .px_2()
                    .child(
                        Icon::new(if settings.encrypted { Lucide::Lock } else { Lucide::ShieldAlert })
                            .size(px(18.))
                            .text_color(if settings.encrypted { theme::link() } else { theme::danger() }),
                    )
                    .child(div().flex_1().text_small().child(if settings.encrypted {
                        "On. Only members\u{2019} devices can read messages."
                    } else {
                        "Off. The server can read messages."
                    }))
                    .when(settings.can_encrypt, |this| {
                        this.child(
                            Button::new("encrypt")
                                .outline()
                                .label("Turn on")
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.request(Change::Encrypt, window, cx)
                                })),
                        )
                    }),
            )
            .child(Self::section("Address"))
            .child(
                h_flex()
                    .gap_2()
                    .px_2()
                    .child(div().text_color(theme::text_muted()).child("#"))
                    .child(div().flex_1().child(Input::new(&self.alias).disabled(!settings.can_change_alias || self.busy)))
                    .child(div().text_color(theme::text_muted()).child(format!(":{}", settings.server_name)))
                    .when(settings.can_change_alias, |this| {
                        this.child(
                            Button::new("save-alias")
                                .outline()
                                .label("Save")
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let localpart = this.alias.read(cx).value().to_string();
                                    this.request(Change::Alias(localpart), window, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .px_2()
                    .text_caption()
                    .text_color(theme::text_muted())
                    .child("Leave it empty to remove the address. An address only makes the room easier to share; who can join is set above."),
            )
    }
}

impl Render for RoomSettingsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.settings.clone() {
            Some(settings) => self.body(&settings, cx).into_any_element(),
            None if self.error.is_none() => h_flex().justify_center().p_4().child(Spinner::new()).into_any_element(),
            None => div().into_any_element(),
        };
        Modal::new("room-settings", modal::emit(cx, || RoomSettingsClosed))
            .title("Room settings")
            .when(self.busy, |this| this.header_child(Spinner::new()))
            .width(px(480.))
            .scrollable()
            .gap_2()
            .child(body)
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_small().text_color(theme::danger()).child(error))
            })
            // Below the scrolling settings, always in reach.
            .footer(
                h_flex().justify_end().child(
                    Button::new("close-room-settings")
                        .primary()
                        .label("Done")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(RoomSettingsClosed))),
                ),
            )
    }
}
