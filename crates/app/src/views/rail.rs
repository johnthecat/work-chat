//! The narrow folder column on the far left, like Telegram's chat folders:
//! all chats, direct chats, then one entry per joined space.

use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, IconName,
    button::{Button, ButtonVariants as _},
    menu::{ContextMenuExt as _, DropdownMenu as _},
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;

use super::{
    avatar::avatar,
    chat_list::{ChatList, ChatListEvent, Folder},
    room_menu,
    settings::{self, SettingsAction},
};
use crate::theme;
use crate::theme::TextScale as _;

/// Room above the first folder: for the window buttons on macOS, which
/// sit over the content; elsewhere the title bar holds them.
const TOP_INSET: f32 = if cfg!(target_os = "macos") { 38. } else { 8. };

/// The rail's width: it shows at every window size.
pub const WIDTH: f32 = 84.;

pub fn render(list: &ChatList, _: &mut Window, cx: &mut Context<ChatList>) -> impl IntoElement {
    let current = list.folder().clone();
    let mut items: Vec<AnyElement> = vec![
        item(
            "folder-all",
            "All chats",
            Icon::new(IconName::Inbox).size(px(26.)).into_any_element(),
            Folder::All,
            &current,
            list.unread_in(&Folder::All),
            cx,
        ),
        item(
            "folder-people",
            "People",
            Icon::new(IconName::User).size(px(26.)).into_any_element(),
            Folder::People,
            &current,
            list.unread_in(&Folder::People),
            cx,
        ),
    ];
    for (ix, space) in list.spaces().iter().enumerate() {
        let folder = Folder::Space(space.id.clone());
        let unread = list.unread_in(&folder);
        let icon = avatar(space.id.as_str(), &space.name, space.avatar.as_ref(), px(34.), cx).into_any_element();
        items.push(item(("folder-space", ix), &space.name, icon, folder, &current, unread, cx));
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
        .pt(px(TOP_INSET))
        .child(v_flex().id("rail-scroll").flex_1().overflow_y_scroll().gap_1().children(items))
        .child(account_button(list, cx))
        .child(
            v_flex()
                .id("rail-settings")
                .items_center()
                .gap_1()
                .py_3()
                .cursor_pointer()
                .text_color(theme::text_muted())
                .hover(|this| this.text_color(theme::text()))
                .child(Icon::new(Lucide::Settings).size(px(22.)))
                .child(div().text_caption().child("Settings"))
                .on_click(cx.listener(|_, event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        cx.emit(ChatListEvent::Settings(SettingsAction::Open));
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
    Button::new("rail-account")
        .ghost()
        .mx_1()
        .py_2()
        .h_auto()
        .tooltip("Your account")
        .child(v_flex().items_center().gap_1().text_color(theme::text_muted()).child(avatar(
            user_id.as_str(),
            &name,
            photo.as_ref(),
            px(36.),
            cx,
        )))
        .dropdown_menu_with_anchor(gpui::Anchor::BottomLeft, move |menu, _, cx| {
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

fn item(
    id: impl Into<gpui::ElementId>,
    label: &str,
    icon: AnyElement,
    folder: Folder,
    current: &Folder,
    unread: usize,
    cx: &mut Context<ChatList>,
) -> AnyElement {
    let active = &folder == current;
    let list = cx.entity().downgrade();
    let menu_folder = folder.clone();
    let color = if active { theme::link() } else { theme::text_muted() };
    let label: SharedString = label.to_owned().into();
    v_flex()
        .id(id.into())
        .relative()
        .items_center()
        .gap_1()
        .py_2()
        .mx_1()
        .rounded_lg()
        .cursor_pointer()
        .text_color(color)
        .hover(|this| this.bg(theme::hover()))
        .child(icon)
        .child(div().text_caption().max_w(px(76.)).truncate().child(label))
        .when(unread > 0, |this| {
            this.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(12.))
                    .min_w(px(18.))
                    .h(px(18.))
                    .px_1()
                    .rounded_full()
                    .bg(theme::accent())
                    .text_color(theme::on_accent())
                    .text_caption()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(unread.to_string()),
            )
        })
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
        .context_menu(move |menu, _, _| room_menu::folder_menu(menu, &menu_folder, &list))
        .into_any_element()
}
