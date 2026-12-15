//! The narrow folder column on the far left, like Telegram's chat folders:
//! all chats, direct chats, then one entry per joined space.

use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Icon, IconName,
    button::{Button, ButtonVariants as _},
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;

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

pub fn render(list: &ChatList, _: &mut Window, cx: &mut Context<ChatList>) -> impl IntoElement {
    let fixed = [
        ("folder-all", t!("common-all-chats"), IconName::Inbox, Folder::All),
        ("folder-people", t!("common-people"), IconName::User, Folder::People),
    ];
    let mut items: Vec<AnyElement> = (fixed.into_iter())
        .map(|(id, label, icon, folder)| item(list, id, label, Icon::new(icon).size(px(26.)), folder, cx))
        .collect();
    for (ix, space) in list.spaces().iter().enumerate() {
        let icon = avatar(space.id.as_str(), &space.name, space.avatar.as_ref(), px(34.), cx);
        items.push(item(list, ("folder-space", ix), &space.name, icon, Folder::Space(space.id.clone()), cx));
    }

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
        .child(account_button(list, cx))
        .child(
            entry("rail-settings", Icon::new(Lucide::Settings).size(px(22.)), t!("common-settings"))
                .py_3()
                .text_color(theme::text_muted())
                .hover(|this| this.text_color(theme::text()))
                .on_click(cx.listener(|_, event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        cx.emit(ChatListEvent::Settings(SettingsAction::Open(settings::Section::Account)));
                    }
                })),
        )
}

/// The user's own photo, opening the quick menu: notifications, the
/// most used account actions, all settings and signing out.
fn account_button(list: &ChatList, cx: &mut Context<ChatList>) -> impl IntoElement {
    let weak = cx.entity().downgrade();
    let user_id = list.session_user_id();
    let name = list.me().and_then(|me| me.name.clone()).unwrap_or_else(|| user_id.localpart().to_owned());
    let photo = list.me().and_then(|me| me.avatar.clone());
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
fn item(
    list: &ChatList,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: impl IntoElement,
    folder: Folder,
    cx: &mut Context<ChatList>,
) -> AnyElement {
    let (active, unread) = (list.folder() == &folder, list.unread_in(&folder));
    let list = cx.entity().downgrade();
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
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if event.standard_click() {
                match &folder {
                    Folder::Space(id) => this.open_space(id.clone(), cx),
                    _ => {
                        this.set_folder(folder.clone(), cx);
                        cx.emit(ChatListEvent::ShowList);
                    }
                }
            }
        }))
        .float_context_menu(move |menu, _, _| room_menu::folder_menu(menu, &menu_folder, &list))
        .into_any_element()
}
