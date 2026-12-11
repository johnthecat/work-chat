//! The right-click menus of the chat list (one room) and the folder rail
//! (every room in a folder).

use gpui::{SharedString, WeakEntity};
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
    /// What the action is called in an error message ("Could not …").
    pub fn verb(self) -> &'static str {
        match self {
            Self::Info => "open room info",
            Self::MarkRead => "mark as read",
            Self::MarkUnread => "mark as unread",
            Self::Pin => "pin",
            Self::Unpin => "unpin",
            Self::Mute => "mute",
            Self::Unmute => "unmute",
            Self::MentionsOnly | Self::AllMessages => "change notifications",
            Self::LowPriority | Self::NormalPriority => "change priority",
            Self::CopyLink => "copy link",
            Self::Accept => "accept invitation",
            Self::Decline => "decline invitation",
            Self::Leave => "leave",
        }
    }
}

pub fn room_menu(menu: PopupMenu, room: &RoomEntry, list: &WeakEntity<ChatList>) -> PopupMenu {
    let item = |label: &str, icon: Lucide, action: RoomAction| {
        let list = list.clone();
        let room = room.clone();
        PopupMenuItem::new(SharedString::from(label.to_owned())).icon(icon).on_click(move |_, window, cx| {
            let (list, room) = (list.clone(), room.clone());
            super::float::in_parent(window, cx, move |window, cx| {
                list.update(cx, |list, cx| list.run(action, room, window, cx)).ok();
            });
        })
    };

    if room.is_invite {
        return menu
            .item(item("Accept invitation", Lucide::Check, RoomAction::Accept))
            .item(item("Decline", Lucide::X, RoomAction::Decline).danger());
    }
    if room.is_knocked {
        return menu.item(item("Withdraw request", Lucide::X, RoomAction::Leave).danger());
    }

    let has_unread = room.unread > 0 || room.mentions > 0 || room.is_marked_unread;
    let info = if room.is_direct { "View profile" } else { "Room info" };
    let leave = if room.is_direct { "Leave chat" } else { "Leave room" };
    menu.item(item(info, Lucide::Info, RoomAction::Info))
        .separator()
        .item(if has_unread {
            item("Mark as read", Lucide::CheckCheck, RoomAction::MarkRead)
        } else {
            item("Mark as unread", Lucide::Mail, RoomAction::MarkUnread)
        })
        .item(if room.is_pinned {
            item("Unpin", Lucide::PinOff, RoomAction::Unpin)
        } else {
            item("Pin to top", Lucide::Pin, RoomAction::Pin)
        })
        .item(if room.is_muted {
            item("Unmute", Lucide::Bell, RoomAction::Unmute)
        } else {
            item("Mute", Lucide::BellOff, RoomAction::Mute)
        })
        .item(if room.is_mentions_only {
            item("Notify for all messages", Lucide::Bell, RoomAction::AllMessages)
        } else {
            item("Notify for mentions only", Lucide::AtSign, RoomAction::MentionsOnly)
        })
        .item(if room.is_low_priority {
            item("Remove from low priority", Lucide::ArrowUp, RoomAction::NormalPriority)
        } else {
            item("Move to low priority", Lucide::ArrowDown, RoomAction::LowPriority)
        })
        .separator()
        .item(item("Copy link", Lucide::Link, RoomAction::CopyLink))
        .separator()
        .item(item(leave, Lucide::LogOut, RoomAction::Leave).danger())
}

pub fn folder_menu(menu: PopupMenu, folder: &Folder, list: &WeakEntity<ChatList>) -> PopupMenu {
    let menu = {
        let list = list.clone();
        let folder = folder.clone();
        menu.item(PopupMenuItem::new("Mark all as read").icon(Lucide::CheckCheck).on_click(move |_, window, cx| {
            let (list, folder) = (list.clone(), folder.clone());
            super::float::in_parent(window, cx, move |window, cx| {
                list.update(cx, |list, cx| list.mark_folder_read(&folder, window, cx)).ok();
            });
        }))
    };
    let Folder::Space(space) = folder else { return menu };
    let (list, space) = (list.clone(), space.clone());
    menu.separator().item(PopupMenuItem::new("Leave space\u{2026}").icon(Lucide::LogOut).danger().on_click(
        move |_, _, cx| {
            list.update(cx, |_, cx| cx.emit(super::chat_list::ChatListEvent::LeaveSpace(space.clone()))).ok();
        },
    ))
}
