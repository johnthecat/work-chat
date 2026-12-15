//! A room's access settings, changed one at a time: each change is sent at
//! once, after a confirmation for the ones that open the room up or can't
//! be undone.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Task, Window, div, prelude::FluentBuilder as _, px,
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
use super::ui::{self, ListItem};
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
        let alias = cx.new(|cx| InputState::new(window, cx).placeholder(t!("room-alias-placeholder")));
        let mut this = Self { session, room_id, settings: None, alias, busy: false, error: None, _task: None };
        this.reload(window, cx);
        this
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (session, room_id) = (self.session.clone(), self.room_id.clone());
        let load = async move { session.room_settings(&room_id).await };
        self._task = Some(runtime::run_in(window, cx, load, |this, result, window, cx| {
            match result {
                Ok(settings) => {
                    let localpart = settings.alias.as_deref().and_then(|a| a.strip_prefix('#')?.split(':').next());
                    let localpart = localpart.unwrap_or_default().to_owned();
                    this.alias.update(cx, |input, cx| input.set_value(localpart, window, cx));
                    this.settings = Some(settings);
                }
                Err(error) => this.error = Some(format!("{error:#}").into()),
            }
            this.busy = false;
            cx.notify();
        }));
    }

    /// Ask first when the change opens the room up or can't be undone.
    fn request(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let warning = match &change {
            Change::Access(Access::Public) => {
                Some((t!("room-public-confirm-title"), t!("room-public-confirm-description")))
            }
            Change::History(History::Anyone) => {
                Some((t!("room-history-confirm-title"), t!("room-history-confirm-description")))
            }
            Change::Encrypt => Some((t!("room-encrypt-confirm-title"), t!("room-encrypt-confirm-description"))),
            _ => None,
        };
        let Some((title, description)) = warning else {
            self.apply(change, window, cx);
            return;
        };
        let view = cx.entity().downgrade();
        let ok = t!("room-change-ok");
        super::confirm(window, cx, view, title, description, ok, true, move |this, window, cx| {
            this.apply(change.clone(), window, cx)
        });
    }

    fn apply(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let (session, room_id) = (self.session.clone(), self.room_id.clone());
        self.busy = true;
        self.error = None;
        cx.notify();
        let change = async move {
            match change {
                Change::Access(access) => session.set_room_access(&room_id, access).await,
                Change::History(history) => session.set_room_history(&room_id, history).await,
                Change::Encrypt => session.enable_room_encryption(&room_id).await,
                Change::Alias(localpart) => session.set_room_alias(&room_id, &localpart).await,
            }
        };
        runtime::run_in(window, cx, change, |this, result, window, cx| match result {
            // Read back what the server now has.
            Ok(()) => this.reload(window, cx),
            Err(error) => {
                this.busy = false;
                this.error = Some(format!("{error:#}").into());
                cx.notify();
            }
        })
        .detach();
    }

    fn option(
        &self,
        id: &'static str,
        label: String,
        detail: String,
        selected: bool,
        enabled: bool,
        change: Change,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let clickable = enabled && !selected && !self.busy;
        let item = ListItem::new(id).px_2().py_1p5().rounded_md().wrap();
        item.when(!enabled && !selected, |this| this.opacity(0.5))
            .leading(ui::radio(selected))
            .title(label)
            .detail(detail)
            .when(clickable, |this| {
                this.on_click(cx.listener(move |this, _, window, cx| this.request(change.clone(), window, cx)))
            })
    }

    fn body(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let space_ids: Vec<OwnedRoomId> = settings.spaces.iter().map(|(id, _)| id.clone()).collect();
        let space_names = settings.spaces.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ");
        let space_detail = if space_names.is_empty() {
            t!("room-access-space-detail")
        } else {
            t!("room-access-space-detail-named", spaces = space_names.as_str())
        };
        let in_space = matches!(&settings.access, Access::SpaceMembers(_));
        let mut access = vec![
            ("access-invite", t!("room-access-invite"), t!("room-access-invite-detail"), Access::Invite),
            ("access-knock", t!("room-access-knock"), t!("room-access-knock-detail"), Access::Knock),
            ("access-space", t!("room-access-space"), space_detail, Access::SpaceMembers(space_ids.clone())),
            ("access-public", t!("room-access-public"), t!("room-access-public-detail"), Access::Public),
        ];
        // Its spaces' members, offered when it is in a space, or is so.
        if space_ids.is_empty() && !in_space {
            access.remove(2);
        }
        let access: Vec<_> = access
            .into_iter()
            .map(|(id, label, detail, access)| {
                // Space members, whichever spaces they are now.
                let selected = settings.access == access || (in_space && matches!(access, Access::SpaceMembers(_)));
                // Without a space, there are no members to let in.
                let enabled = settings.can_change_access && access != Access::SpaceMembers(Vec::new());
                self.option(id, label, detail, selected, enabled, Change::Access(access), cx)
            })
            .collect();
        let history = [
            ("history-invited", t!("room-history-invited"), t!("room-history-invited-detail"), History::SinceInvited),
            ("history-joined", t!("room-history-joined"), t!("room-history-joined-detail"), History::SinceJoined),
            ("history-shared", t!("room-history-shared"), t!("room-history-shared-detail"), History::AllForMembers),
            ("history-anyone", t!("room-history-anyone"), t!("room-history-anyone-detail"), History::Anyone),
        ];
        let history: Vec<_> = history
            .into_iter()
            .map(|(id, label, detail, history)| {
                let (selected, enabled) = (settings.history == history, settings.can_change_history);
                self.option(id, label, detail, selected, enabled, Change::History(history), cx)
            })
            .collect();
        let (icon, color, state) = match settings.encrypted {
            true => (Lucide::Lock, theme::link(), t!("room-encryption-on")),
            false => (Lucide::ShieldAlert, theme::danger(), t!("room-encryption-off")),
        };
        let encrypt = Button::new("encrypt").outline().label(t!("room-encryption-turn-on")).disabled(self.busy);
        let encrypt = encrypt.on_click(cx.listener(|this, _, window, cx| this.request(Change::Encrypt, window, cx)));
        let save_alias = Button::new("save-alias").outline().label(t!("common-save")).disabled(self.busy);
        let save_alias = save_alias.on_click(cx.listener(|this, _, window, cx| {
            let localpart = this.alias.read(cx).value().to_string();
            this.request(Change::Alias(localpart), window, cx)
        }));
        let other = match &settings.access {
            Access::Other(rule) => Some(ui::caption(t!("room-access-other", rule = rule.clone()))),
            _ => None,
        };
        v_flex()
            .gap_1()
            .child(ui::section_title(t!("room-who-can-join")).pt_2())
            .children(access)
            .children(other)
            .child(ui::section_title(t!("room-who-can-read")).pt_2())
            .children(history)
            .child(ui::section_title(t!("common-encryption")).pt_2())
            .child(
                ListItem::new("encryption")
                    .px_2()
                    .wrap()
                    .leading(Icon::new(icon).size(px(18.)).text_color(color))
                    .title(div().text_small().child(state))
                    .when(settings.can_encrypt, |this| this.child(encrypt)),
            )
            .child(ui::section_title(t!("common-address")).pt_2())
            .child(
                h_flex()
                    .gap_2()
                    .px_2()
                    .child(div().text_color(theme::text_muted()).child("#"))
                    .child(
                        div().flex_1().child(Input::new(&self.alias).disabled(!settings.can_change_alias || self.busy)),
                    )
                    .child(div().text_color(theme::text_muted()).child(format!(":{}", settings.server_name)))
                    .when(settings.can_change_alias, |this| this.child(save_alias)),
            )
            .child(ui::caption(t!("room-address-hint")).px_2())
    }
}

impl Render for RoomSettingsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.settings {
            Some(settings) => self.body(settings, cx).into_any_element(),
            None if self.error.is_none() => ui::spinner_row().into_any_element(),
            None => div().into_any_element(),
        };
        let done = Button::new("close-room-settings").primary().label(t!("room-settings-done"));
        Modal::new("room-settings", modal::emit(cx, || RoomSettingsClosed))
            .title(t!("common-room-settings"))
            .when(self.busy, |this| this.header_child(Spinner::new()))
            .width(px(480.))
            .scrollable()
            .gap_2()
            .child(body)
            .error(self.error.clone())
            // Below the scrolling settings, always in reach.
            .footer(ui::buttons().child(done.on_click(cx.listener(|_, _, _, cx| cx.emit(RoomSettingsClosed)))))
    }
}
