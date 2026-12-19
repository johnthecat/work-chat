//! The narrow folder column on the far left, like Telegram's chat folders:
//! all chats, direct chats, then one entry per joined space. A view of its
//! own beside the chat list it picks folders for, so it stays in place
//! while the list is a page that slides, in a narrow window.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Icon, IconName,
    button::{Button, ButtonVariants as _},
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::media::Media;

use super::{
    avatar::avatar,
    chat_list::{ChatList, ChatListEvent, Folder},
    float::ContextMenuExt as _,
    room_menu,
    settings::{self, SettingsAction},
    ui,
};
use crate::theme;
use crate::theme::TextScale as _;

/// The rail's width: it shows at every window size.
pub const WIDTH: f32 = 84.;

pub struct Rail {
    list: Entity<ChatList>,
    _observe: Subscription,
}

impl Rail {
    pub fn new(list: Entity<ChatList>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&list, |_, _, cx| cx.notify());
        Self { list, _observe: observe }
    }
}

/// What a folder's entry shows: its picture, its name, whether it is the
/// folder shown, and its unread chats.
struct Entry {
    id: ElementId,
    label: SharedString,
    picture: Picture,
    folder: Folder,
    active: bool,
    unread: usize,
}

enum Picture {
    Icon(IconName),
    /// A space's photo, or its initials: (space ID, photo).
    Avatar(String, Option<Media>),
}

impl Render for Rail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fixed = [
            ("folder-all", t!("common-all-chats"), IconName::Inbox, Folder::All),
            ("folder-people", t!("common-people"), IconName::User, Folder::People),
        ];
        let list = self.list.read(cx);
        let folder_entry = |id: ElementId, label: SharedString, picture, folder: Folder| Entry {
            id,
            label,
            picture,
            active: list.folder() == &folder,
            unread: list.unread_in(&folder),
            folder,
        };
        let mut entries: Vec<Entry> = (fixed.into_iter())
            .map(|(id, label, icon, folder)| folder_entry(id.into(), label.into(), Picture::Icon(icon), folder))
            .collect();
        for (ix, space) in list.spaces().iter().enumerate() {
            let picture = Picture::Avatar(space.id.to_string(), space.avatar.clone());
            let folder = Folder::Space(space.id.clone());
            entries.push(folder_entry(("folder-space", ix).into(), space.name.clone().into(), picture, folder));
        }
        let user_id = list.session_user_id();
        let me = list.me().cloned();
        let items: Vec<AnyElement> = entries.into_iter().map(|entry| item(&self.list, entry, cx)).collect();

        let open_settings = self.list.downgrade();
        v_flex()
            .w(px(WIDTH))
            .h_full()
            .flex_none()
            .bg(theme::rail_bg())
            // A line down its edge, so the folders never read as part of the
            // chat or the list beside them.
            .border_r_1()
            .border_color(theme::divider())
            .pt(px(super::window::BUTTONS_INSET))
            .child(v_flex().flex_1().gap_1().children(items).overflow_y_scrollbar().id("rail-scroll"))
            .child(account_button(&self.list, user_id, me, cx))
            .child(
                entry("rail-settings", Icon::new(Lucide::Settings).size(px(22.)), t!("common-settings"))
                    .py_3()
                    .text_color(theme::text_muted())
                    .hover(|this| this.text_color(theme::text()))
                    .on_click(move |event: &ClickEvent, _, cx| {
                        if event.standard_click() {
                            let action = SettingsAction::Open(settings::Section::Account);
                            open_settings.update(cx, |_, cx| cx.emit(ChatListEvent::Settings(action))).ok();
                        }
                    }),
            )
    }
}

/// The user's own photo, opening the quick menu: notifications, the
/// most used account actions, all settings and signing out.
fn account_button(
    list: &Entity<ChatList>,
    user_id: work_chat_core::OwnedUserId,
    me: Option<work_chat_core::people::Person>,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let weak = list.downgrade();
    let name = me.as_ref().and_then(|me| me.name.clone()).unwrap_or_else(|| user_id.localpart().to_owned());
    let photo = me.and_then(|me| me.avatar);
    let button = Button::new("rail-account")
        .ghost()
        .mx_1()
        .py_2()
        .h_auto()
        .on_hover(super::float::tip(t!("rail-account")))
        .child(v_flex().items_center().gap_1().text_color(theme::text_muted()).child(avatar(
            user_id.as_str(),
            &name,
            photo.as_ref(),
            px(36.),
            cx,
        )));
    super::float::dropdown("rail-account-menu", button, true, move |menu, _, cx| {
        let weak = weak.clone();
        settings::quick_menu(
            menu,
            move |action, cx| {
                weak.update(cx, |_, cx| cx.emit(ChatListEvent::Settings(action))).ok();
            },
            cx,
        )
    })
}

/// One of the rail's entries: its icon over its name, pressable.
fn entry(id: impl Into<ElementId>, icon: impl IntoElement, label: impl Into<SharedString>) -> Stateful<Div> {
    v_flex()
        .id(id)
        .items_center()
        .gap_1()
        .cursor_pointer()
        .child(icon)
        .child(div().text_caption().max_w(px(76.)).truncate().child(label.into()))
}

/// A folder's entry, with a badge for its unread chats.
fn item(list: &Entity<ChatList>, entry_of: Entry, cx: &mut App) -> AnyElement {
    let Entry { id, label, picture, folder, active, unread } = entry_of;
    let icon = match picture {
        Picture::Icon(icon) => Icon::new(icon).size(px(26.)).into_any_element(),
        Picture::Avatar(space, photo) => avatar(&space, &label, photo.as_ref(), px(34.), cx).into_any_element(),
    };
    let (list, weak) = (list.clone(), list.downgrade());
    let menu_folder = folder.clone();
    let color = if active { theme::link() } else { theme::text_muted() };
    entry(id, icon, label)
        .relative()
        .py_2()
        .mx_1()
        .rounded_lg()
        .text_color(color)
        // Not by colour alone: the current folder also sits on a shade.
        .map(theme::selectable(active))
        .when(unread > 0, |this| this.child(ui::badge(unread.to_string()).absolute().top(px(2.)).right(px(12.))))
        .on_click(move |event: &ClickEvent, _, cx| {
            if event.standard_click() {
                list.update(cx, |list, cx| match &folder {
                    Folder::Space(id) => list.open_space(id.clone(), cx),
                    _ => {
                        list.set_folder(folder.clone(), cx);
                        cx.emit(ChatListEvent::ShowList);
                    }
                });
            }
        })
        .float_context_menu(move |menu, _, _| room_menu::folder_menu(menu, &menu_folder, &weak))
        .into_any_element()
}
