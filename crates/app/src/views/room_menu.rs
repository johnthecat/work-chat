//! The right-click menus of the chat list (one room) and the folder rail
//! (every room in a folder).

use std::rc::Rc;

use gpui::{Context, WeakEntity, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::rooms::RoomEntry;

use super::chat_list::{ChatList, Folder};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomAction {
    Info,
    MarkRead,
    MarkUnread,
    Pin,
    Unpin,
    Mute,
    Unmute,
    MentionsOnly,
    AllMessages,
    LowPriority,
    NormalPriority,
    CopyLink,
    Accept,
    Decline,
    Leave,
}

impl RoomAction {
    /// The notice when the action failed with `error`.
    pub fn failed(self, error: String) -> String {
        match self {
            Self::Info => t!("room-menu-info-failed", error = error),
            Self::MarkRead => t!("room-menu-mark-read-failed", error = error),
            Self::MarkUnread => t!("room-menu-mark-unread-failed", error = error),
            Self::Pin => t!("room-menu-pin-failed", error = error),
            Self::Unpin => t!("room-menu-unpin-failed", error = error),
            Self::Mute => t!("room-menu-mute-failed", error = error),
            Self::Unmute => t!("room-menu-unmute-failed", error = error),
            Self::MentionsOnly | Self::AllMessages => t!("room-menu-notifications-failed", error = error),
            Self::LowPriority | Self::NormalPriority => t!("room-menu-priority-failed", error = error),
            Self::CopyLink => t!("room-menu-copy-link-failed", error = error),
            Self::Accept => t!("room-menu-accept-failed", error = error),
            Self::Decline => t!("room-menu-decline-failed", error = error),
            Self::Leave => t!("room-menu-leave-failed", error = error),
        }
    }
}

pub fn room_menu(menu: PopupMenu, room: &RoomEntry, list: &WeakEntity<ChatList>) -> PopupMenu {
    let item = |label: String, icon: Lucide, action: RoomAction| {
        let room = room.clone();
        list_item(label, icon, list, move |list, window, cx| list.run(action, room.clone(), window, cx))
    };

    if room.is_invite {
        return menu
            .item(item(t!("room-menu-accept"), Lucide::Check, RoomAction::Accept))
            .item(item(t!("common-decline"), Lucide::X, RoomAction::Decline).danger());
    }
    if room.is_knocked {
        return menu.item(item(t!("common-withdraw-request"), Lucide::X, RoomAction::Leave).danger());
    }

    let has_unread = room.unread > 0 || room.mentions > 0 || room.is_marked_unread;
    let info = if room.is_direct { t!("room-menu-view-profile") } else { t!("room-menu-room-info") };
    let leave = if room.is_direct { t!("room-menu-leave-chat") } else { t!("room-menu-leave-room") };
    menu.item(item(info, Lucide::Info, RoomAction::Info))
        .separator()
        .item(if has_unread {
            item(t!("room-menu-mark-read"), Lucide::CheckCheck, RoomAction::MarkRead)
        } else {
            item(t!("room-menu-mark-unread"), Lucide::Mail, RoomAction::MarkUnread)
        })
        .item(if room.is_pinned {
            item(t!("common-unpin"), Lucide::PinOff, RoomAction::Unpin)
        } else {
            item(t!("room-menu-pin"), Lucide::Pin, RoomAction::Pin)
        })
        .item(if room.is_muted {
            item(t!("room-menu-unmute"), Lucide::Bell, RoomAction::Unmute)
        } else {
            item(t!("room-menu-mute"), Lucide::BellOff, RoomAction::Mute)
        })
        .item(if room.is_mentions_only {
            item(t!("room-menu-all-messages"), Lucide::Bell, RoomAction::AllMessages)
        } else {
            item(t!("room-menu-mentions-only"), Lucide::AtSign, RoomAction::MentionsOnly)
        })
        .item(if room.is_low_priority {
            item(t!("room-menu-normal-priority"), Lucide::ArrowUp, RoomAction::NormalPriority)
        } else {
            item(t!("room-menu-low-priority"), Lucide::ArrowDown, RoomAction::LowPriority)
        })
        .separator()
        .item(item(t!("common-copy-link"), Lucide::Link, RoomAction::CopyLink))
        .separator()
        .item(item(leave, Lucide::LogOut, RoomAction::Leave).danger())
}

pub fn folder_menu(menu: PopupMenu, folder: &Folder, list: &WeakEntity<ChatList>) -> PopupMenu {
    let menu = {
        let folder = folder.clone();
        menu.item(list_item(t!("room-menu-mark-all-read"), Lucide::CheckCheck, list, move |list, window, cx| {
            list.mark_folder_read(&folder, window, cx)
        }))
    };
    let Folder::Space(space) = folder else { return menu };
    let (list, space) = (list.clone(), space.clone());
    menu.separator().item(PopupMenuItem::new(t!("room-menu-leave-space")).icon(Lucide::LogOut).danger().on_click(
        move |_, _, cx| {
            list.update(cx, |_, cx| cx.emit(super::chat_list::ChatListEvent::LeaveSpace(space.clone()))).ok();
        },
    ))
}

/// An item that runs `run` on the chat list, in the app window the menu
/// opened from: the menu's own window is closing.
fn list_item(
    label: String,
    icon: Lucide,
    list: &WeakEntity<ChatList>,
    run: impl Fn(&mut ChatList, &mut Window, &mut Context<ChatList>) + 'static,
) -> PopupMenuItem {
    let (list, run) = (list.clone(), Rc::new(run));
    PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| {
        let (list, run) = (list.clone(), run.clone());
        super::float::in_parent(window, cx, move |window, cx| {
            list.update(cx, |list, cx| run(list, window, cx)).ok();
        });
    })
}
