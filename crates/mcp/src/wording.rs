//! Core's summaries and room changes in English, for AI agents. People get
//! them in their own language from the app; the app's tests check that its
//! English matches these.

use work_chat_core::timeline::{Person, RoomChange, RoomEdit, SPOILER, Summary};

/// What a message is, in a line.
pub fn summary(summary: &Summary) -> String {
    let spoilers = |text: &str| text.replace(SPOILER, "[Spoiler]");
    match summary {
        Summary::Text(text) => spoilers(text),
        Summary::Emote(text) => format!("* {}", spoilers(text)),
        Summary::File(name) => format!("📎 {name}"),
        Summary::Change(change) => room_change(change),
        Summary::Photo => "🖼 Photo".to_owned(),
        Summary::Video => "🎬 Video".to_owned(),
        Summary::Voice => "🎤 Voice message".to_owned(),
        Summary::Audio => "🎵 Audio".to_owned(),
        Summary::Location => "📍 Location".to_owned(),
        Summary::LiveLocation { live: true } => "📍 Live location".to_owned(),
        Summary::LiveLocation { live: false } => "📍 Live location ended".to_owned(),
        Summary::Sticker => "Sticker".to_owned(),
        Summary::Poll => "📊 Poll".to_owned(),
        Summary::Call => "📞 Call".to_owned(),
        Summary::Encrypted => "🔒 Encrypted message".to_owned(),
        Summary::Deleted => "Message deleted".to_owned(),
        Summary::Invitation => "Invitation".to_owned(),
        Summary::UnsupportedMessage => "Unsupported message".to_owned(),
        Summary::UnsupportedEvent => "Unsupported event".to_owned(),
        Summary::Unavailable => "Message not available".to_owned(),
        Summary::Message => "Message".to_owned(),
    }
}

/// Someone as the subject of a sentence.
fn subject(person: &Person) -> &str {
    match person {
        Person::You => "You",
        Person::Named(name) => name,
    }
}

/// Someone as the object of a sentence.
fn object(person: &Person) -> &str {
    match person {
        Person::You => "you",
        Person::Named(name) => name,
    }
}

/// Whose, by name: "Anna’s", "your".
fn whose(person: &Person) -> String {
    match person {
        Person::You => "your".to_owned(),
        Person::Named(name) => format!("{name}\u{2019}s"),
    }
}

/// Their own: "their", "your".
fn their(person: &Person) -> &str {
    match person {
        Person::You => "your",
        Person::Named(_) => "their",
    }
}

/// A room change as a sentence: "Anna joined".
pub fn room_change(change: &RoomChange) -> String {
    match change {
        RoomChange::Joined(who) => format!("{} joined", subject(who)),
        RoomChange::Left(who) => format!("{} left", subject(who)),
        RoomChange::Invited { by, whom } => format!("{} invited {}", subject(by), object(whom)),
        RoomChange::Removed { by, whom } => format!("{} removed {}", subject(by), object(whom)),
        RoomChange::Banned { by, whom } => format!("{} banned {}", subject(by), object(whom)),
        RoomChange::Unbanned { by, whom } => format!("{} unbanned {}", subject(by), object(whom)),
        RoomChange::DeclinedInvitation(who) => format!("{} declined the invitation", subject(who)),
        RoomChange::WithdrewInvitation { by, whom } => format!("{} withdrew {} invitation", subject(by), whose(whom)),
        RoomChange::AskedToJoin(who) => format!("{} asked to join", subject(who)),
        RoomChange::LetIn { by, whom } => format!("{} let {} in", subject(by), object(whom)),
        RoomChange::NoLongerAsks(Person::You) => "You no longer ask to join".to_owned(),
        RoomChange::NoLongerAsks(who) => format!("{} no longer asks to join", subject(who)),
        RoomChange::DeclinedRequest { by, whom } => {
            format!("{} declined {} request to join", subject(by), whose(whom))
        }
        RoomChange::NewName { who: Person::You, name } => format!("You are now known as {name}"),
        RoomChange::NewName { who, name } => format!("{} is now known as {name}", subject(who)),
        RoomChange::RemovedName(who) => format!("{} removed {} display name", subject(who), their(who)),
        RoomChange::RemovedPhoto(who) => format!("{} removed {} photo", subject(who), their(who)),
        RoomChange::ChangedPhoto(who) => format!("{} changed {} photo", subject(who), their(who)),
        RoomChange::StoppedSharingLocation(who) => {
            format!("{} stopped sharing {} live location", subject(who), their(who))
        }
        RoomChange::Encrypted => "Messages are end-to-end encrypted".to_owned(),
        RoomChange::Room { by, edit } => format!("{} {}", subject(by), room_edit(edit)),
    }
}

/// What a room setting change did, after its subject.
fn room_edit(edit: &RoomEdit) -> String {
    match edit {
        RoomEdit::Renamed(name) => return format!("renamed the room to “{name}”"),
        RoomEdit::SetAddress(alias) => return format!("set the room address to {alias}"),
        RoomEdit::InvitedByName(name) => return format!("invited {name}"),
        RoomEdit::Created => "created the room",
        RoomEdit::RemovedName => "removed the room name",
        RoomEdit::ChangedName => "changed the room name",
        RoomEdit::RemovedTopic => "removed the topic",
        RoomEdit::ChangedTopic => "changed the topic",
        RoomEdit::RemovedPhoto => "removed the room photo",
        RoomEdit::ChangedPhoto => "changed the room photo",
        RoomEdit::Pinned => "pinned a message",
        RoomEdit::Unpinned => "unpinned a message",
        RoomEdit::ChangedPins => "changed the pinned messages",
        RoomEdit::ChangedPermissions => "changed permissions",
        RoomEdit::MadePublic => "made the room public",
        RoomEdit::MadeInviteOnly => "made the room invite-only",
        RoomEdit::LetAsk => "let people ask to join",
        RoomEdit::LetSpaceMembers => "let members of the space join",
        RoomEdit::LetSpaceMembersAndAsk => "let members of the space join and others ask to",
        RoomEdit::ChangedJoinRule => "changed who can join",
        RoomEdit::HistoryToMembers => "made the history visible to all members",
        RoomEdit::HistorySinceInvited => "made new messages visible to members from when they were invited",
        RoomEdit::HistorySinceJoined => "made new messages visible to members from when they joined",
        RoomEdit::HistoryToAnyone => "made the history visible to anyone",
        RoomEdit::ChangedHistory => "changed who can see the history",
        RoomEdit::LetGuests => "let guests join",
        RoomEdit::StoppedGuests => "stopped guests from joining",
        RoomEdit::ChangedGuests => "changed guest access",
        RoomEdit::RemovedAddress => "removed the room address",
        RoomEdit::ChangedAddress => "changed the room address",
        RoomEdit::ChangedServers => "changed which servers may take part",
        RoomEdit::Upgraded => "upgraded the room",
        RoomEdit::ChangedInvitation => "changed an invitation",
        RoomEdit::RemovedRoomFromSpace => "removed a room from the space",
        RoomEdit::AddedRoomToSpace => "added a room to the space",
        RoomEdit::RemovedFromSpace => "removed the room from a space",
        RoomEdit::AddedToSpace => "added the room to a space",
        RoomEdit::ChangedBanList => "changed a ban list rule",
        RoomEdit::ChangedSettings => "changed the room settings",
    }
    .to_owned()
}
