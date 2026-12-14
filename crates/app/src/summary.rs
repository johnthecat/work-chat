//! Core's summaries, room changes and other facts in the user's language.
//! Core hands over what happened ([`Summary`], [`RoomChange`], a
//! [`ShieldCode`]); the words are here and in the .ftl files. (The MCP
//! server words them in English for AI agents: `work_chat_mcp::wording`.)

use work_chat_core::{
    timeline::{Person, RoomChange, RoomEdit, SPOILER, ShieldCode, Summary},
    update::CannotUpdate,
    verification::CancelReason,
};

/// What a message is, in a line.
pub fn summary(summary: &Summary) -> String {
    let spoilers = |text: &str| match text.contains(SPOILER) {
        true => text.replace(SPOILER, &t!("summary-spoiler")),
        false => text.to_owned(),
    };
    match summary {
        Summary::Text(text) => spoilers(text),
        Summary::Emote(text) => t!("summary-emote", text = spoilers(text)),
        Summary::Photo => t!("summary-photo"),
        Summary::Video => t!("summary-video"),
        Summary::Voice => t!("summary-voice"),
        Summary::Audio => t!("summary-audio"),
        Summary::File(name) => t!("summary-file", name = name.as_str()),
        Summary::Location => t!("summary-location"),
        Summary::LiveLocation { live: true } => t!("summary-live-location"),
        Summary::LiveLocation { live: false } => t!("summary-live-location-ended"),
        Summary::Sticker => t!("summary-sticker"),
        Summary::Poll => t!("summary-poll"),
        Summary::Call => t!("summary-call"),
        Summary::Encrypted => t!("summary-encrypted"),
        Summary::Deleted => t!("summary-deleted"),
        Summary::Invitation => t!("summary-invitation"),
        Summary::Change(change) => room_change(change),
        Summary::UnsupportedMessage => t!("summary-unsupported-message"),
        Summary::UnsupportedEvent => t!("summary-unsupported-event"),
        Summary::Unavailable => t!("summary-unavailable"),
        Summary::Message => t!("summary-message"),
    }
}

/// Whether `person` is the user ("yes" or "no", for a message's selector),
/// and their name otherwise.
fn person(person: &Person) -> (&'static str, &str) {
    match person {
        Person::You => ("yes", ""),
        Person::Named(name) => ("no", name),
    }
}

/// A message about what one person did: `$who` goes in as `$you` and
/// `$who`. (The id stays a literal token, for `t!`'s check.)
macro_rules! one {
    ($id:tt, $who:expr $(, $arg:ident = $value:expr)*) => {{
        let (you, who) = person($who);
        t!($id, you = you, who = who $(, $arg = $value)*)
    }};
}

/// A message about what `$by` did to `$whom`.
macro_rules! two {
    ($id:tt, $by:expr, $whom:expr) => {{
        let ((by_you, by), (whom_you, whom)) = (person($by), person($whom));
        t!($id, by_you = by_you, by = by, whom_you = whom_you, whom = whom)
    }};
}

/// A room change as a sentence: "Anna joined", "You renamed the room to …".
pub fn room_change(change: &RoomChange) -> String {
    match change {
        RoomChange::Joined(who) => one!("change-joined", who),
        RoomChange::Left(who) => one!("change-left", who),
        RoomChange::DeclinedInvitation(who) => one!("change-declined-invitation", who),
        RoomChange::AskedToJoin(who) => one!("change-asked-to-join", who),
        RoomChange::NoLongerAsks(who) => one!("change-no-longer-asks", who),
        RoomChange::RemovedName(who) => one!("change-removed-name", who),
        RoomChange::RemovedPhoto(who) => one!("change-removed-photo", who),
        RoomChange::ChangedPhoto(who) => one!("change-changed-photo", who),
        RoomChange::StoppedSharingLocation(who) => one!("change-stopped-sharing-location", who),
        RoomChange::Invited { by, whom } => two!("change-invited", by, whom),
        RoomChange::Removed { by, whom } => two!("change-removed", by, whom),
        RoomChange::Banned { by, whom } => two!("change-banned", by, whom),
        RoomChange::Unbanned { by, whom } => two!("change-unbanned", by, whom),
        RoomChange::WithdrewInvitation { by, whom } => two!("change-withdrew-invitation", by, whom),
        RoomChange::LetIn { by, whom } => two!("change-let-in", by, whom),
        RoomChange::DeclinedRequest { by, whom } => two!("change-declined-request", by, whom),
        RoomChange::NewName { who, name } => one!("change-new-name", who, name = name.as_str()),
        RoomChange::Encrypted => t!("change-encrypted"),
        RoomChange::Room { by, edit } => room_edit(by, edit),
    }
}

fn room_edit(by: &Person, edit: &RoomEdit) -> String {
    match edit {
        RoomEdit::Created => one!("change-room-created", by),
        RoomEdit::RemovedName => one!("change-room-removed-name", by),
        RoomEdit::Renamed(name) => one!("change-room-renamed", by, name = name.as_str()),
        RoomEdit::ChangedName => one!("change-room-changed-name", by),
        RoomEdit::RemovedTopic => one!("change-room-removed-topic", by),
        RoomEdit::ChangedTopic => one!("change-room-changed-topic", by),
        RoomEdit::RemovedPhoto => one!("change-room-removed-photo", by),
        RoomEdit::ChangedPhoto => one!("change-room-changed-photo", by),
        RoomEdit::Pinned => one!("change-room-pinned", by),
        RoomEdit::Unpinned => one!("change-room-unpinned", by),
        RoomEdit::ChangedPins => one!("change-room-changed-pins", by),
        RoomEdit::ChangedPermissions => one!("change-room-changed-permissions", by),
        RoomEdit::MadePublic => one!("change-room-made-public", by),
        RoomEdit::MadeInviteOnly => one!("change-room-made-invite-only", by),
        RoomEdit::LetAsk => one!("change-room-let-ask", by),
        RoomEdit::LetSpaceMembers => one!("change-room-let-space-members", by),
        RoomEdit::LetSpaceMembersAndAsk => one!("change-room-let-space-members-and-ask", by),
        RoomEdit::ChangedJoinRule => one!("change-room-changed-join-rule", by),
        RoomEdit::HistoryToMembers => one!("change-room-history-to-members", by),
        RoomEdit::HistorySinceInvited => one!("change-room-history-since-invited", by),
        RoomEdit::HistorySinceJoined => one!("change-room-history-since-joined", by),
        RoomEdit::HistoryToAnyone => one!("change-room-history-to-anyone", by),
        RoomEdit::ChangedHistory => one!("change-room-changed-history", by),
        RoomEdit::LetGuests => one!("change-room-let-guests", by),
        RoomEdit::StoppedGuests => one!("change-room-stopped-guests", by),
        RoomEdit::ChangedGuests => one!("change-room-changed-guests", by),
        RoomEdit::SetAddress(address) => {
            one!("change-room-set-address", by, address = address.as_str())
        }
        RoomEdit::RemovedAddress => one!("change-room-removed-address", by),
        RoomEdit::ChangedAddress => one!("change-room-changed-address", by),
        RoomEdit::ChangedServers => one!("change-room-changed-servers", by),
        RoomEdit::Upgraded => one!("change-room-upgraded", by),
        RoomEdit::InvitedByName(name) => one!("change-room-invited-by-name", by, name = name.as_str()),
        RoomEdit::ChangedInvitation => one!("change-room-changed-invitation", by),
        RoomEdit::RemovedRoomFromSpace => one!("change-room-removed-room-from-space", by),
        RoomEdit::AddedRoomToSpace => one!("change-room-added-room-to-space", by),
        RoomEdit::RemovedFromSpace => one!("change-room-removed-from-space", by),
        RoomEdit::AddedToSpace => one!("change-room-added-to-space", by),
        RoomEdit::ChangedBanList => one!("change-room-changed-ban-list", by),
        RoomEdit::ChangedSettings => one!("change-room-changed-settings", by),
    }
}

/// A message warning's label: "Not encrypted".
pub fn shield_label(code: ShieldCode) -> String {
    match code {
        ShieldCode::SentInClear => t!("common-not-encrypted"),
        ShieldCode::MismatchedSender => t!("shield-mismatched-sender"),
        ShieldCode::VerificationViolation => t!("shield-identity-changed"),
        ShieldCode::UnverifiedIdentity => t!("shield-unverified-identity"),
        ShieldCode::UnsignedDevice => t!("shield-unsigned-device"),
        ShieldCode::UnknownDevice => t!("shield-unknown-device"),
        ShieldCode::AuthenticityNotGuaranteed => t!("shield-from-backup"),
    }
}

/// What a message warning means, for its tooltip: the label and more.
pub fn shield_tip(code: ShieldCode) -> String {
    let detail = match code {
        ShieldCode::SentInClear => t!("shield-sent-in-clear-detail"),
        ShieldCode::MismatchedSender => t!("shield-mismatched-sender-detail"),
        ShieldCode::VerificationViolation => t!("shield-identity-changed-detail"),
        ShieldCode::UnverifiedIdentity => t!("shield-unverified-identity-detail"),
        ShieldCode::UnsignedDevice => t!("shield-unsigned-device-detail"),
        ShieldCode::UnknownDevice => t!("shield-unknown-device-detail"),
        ShieldCode::AuthenticityNotGuaranteed => t!("shield-from-backup-detail"),
    };
    t!("shield-tip", label = shield_label(code), detail = detail)
}

/// Why a verification stopped, beyond "cancelled": nothing more when
/// someone simply cancelled it.
pub fn cancel_reason(reason: CancelReason) -> Option<String> {
    match reason {
        CancelReason::User => None,
        CancelReason::TimedOut => Some(t!("verify-reason-timed-out")),
        CancelReason::Mismatch => Some(t!("verify-reason-mismatch")),
        CancelReason::AcceptedElsewhere => Some(t!("verify-reason-accepted-elsewhere")),
        CancelReason::Failed => Some(t!("verify-reason-failed")),
    }
}

/// Why this copy can't update itself.
pub fn cannot_update(reason: &CannotUpdate) -> String {
    match reason {
        CannotUpdate::Unknown(error) => t!("update-cannot-unknown", error = error.as_str()),
        CannotUpdate::NotInstalled => t!("update-cannot-not-installed"),
        CannotUpdate::NotMoved => t!("update-cannot-not-moved"),
        CannotUpdate::ReadOnly(folder) => t!("update-cannot-read-only", folder = folder.display().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anna() -> Person {
        Person::Named("Anna".into())
    }

    /// Every room change, with the user and others in each part.
    fn all_changes() -> Vec<RoomChange> {
        let edits = [
            RoomEdit::Created,
            RoomEdit::RemovedName,
            RoomEdit::Renamed("Ops".into()),
            RoomEdit::ChangedName,
            RoomEdit::RemovedTopic,
            RoomEdit::ChangedTopic,
            RoomEdit::RemovedPhoto,
            RoomEdit::ChangedPhoto,
            RoomEdit::Pinned,
            RoomEdit::Unpinned,
            RoomEdit::ChangedPins,
            RoomEdit::ChangedPermissions,
            RoomEdit::MadePublic,
            RoomEdit::MadeInviteOnly,
            RoomEdit::LetAsk,
            RoomEdit::LetSpaceMembers,
            RoomEdit::LetSpaceMembersAndAsk,
            RoomEdit::ChangedJoinRule,
            RoomEdit::HistoryToMembers,
            RoomEdit::HistorySinceInvited,
            RoomEdit::HistorySinceJoined,
            RoomEdit::HistoryToAnyone,
            RoomEdit::ChangedHistory,
            RoomEdit::LetGuests,
            RoomEdit::StoppedGuests,
            RoomEdit::ChangedGuests,
            RoomEdit::SetAddress("#ops:example.org".into()),
            RoomEdit::RemovedAddress,
            RoomEdit::ChangedAddress,
            RoomEdit::ChangedServers,
            RoomEdit::Upgraded,
            RoomEdit::InvitedByName("bob@example.org".into()),
            RoomEdit::ChangedInvitation,
            RoomEdit::RemovedRoomFromSpace,
            RoomEdit::AddedRoomToSpace,
            RoomEdit::RemovedFromSpace,
            RoomEdit::AddedToSpace,
            RoomEdit::ChangedBanList,
            RoomEdit::ChangedSettings,
        ];
        let mut changes = vec![RoomChange::Encrypted];
        for who in [Person::You, anna()] {
            changes.extend([
                RoomChange::Joined(who.clone()),
                RoomChange::Left(who.clone()),
                RoomChange::DeclinedInvitation(who.clone()),
                RoomChange::AskedToJoin(who.clone()),
                RoomChange::NoLongerAsks(who.clone()),
                RoomChange::NewName { who: who.clone(), name: "Anya".into() },
                RoomChange::RemovedName(who.clone()),
                RoomChange::RemovedPhoto(who.clone()),
                RoomChange::ChangedPhoto(who.clone()),
                RoomChange::StoppedSharingLocation(who.clone()),
            ]);
            changes.extend(edits.iter().map(|edit| RoomChange::Room { by: who.clone(), edit: edit.clone() }));
        }
        let bob = || Person::Named("Bob".into());
        for (by, whom) in [(Person::You, bob()), (anna(), Person::You), (anna(), bob())] {
            changes.extend([
                RoomChange::Invited { by: by.clone(), whom: whom.clone() },
                RoomChange::Removed { by: by.clone(), whom: whom.clone() },
                RoomChange::Banned { by: by.clone(), whom: whom.clone() },
                RoomChange::Unbanned { by: by.clone(), whom: whom.clone() },
                RoomChange::WithdrewInvitation { by: by.clone(), whom: whom.clone() },
                RoomChange::LetIn { by: by.clone(), whom: whom.clone() },
                RoomChange::DeclinedRequest { by, whom },
            ]);
        }
        changes
    }

    #[test]
    fn english_room_changes_read_as_the_agents_read_them() {
        // The MCP server words them for AI agents; the .ftl for people. In
        // English they are the same sentences.
        for change in all_changes() {
            assert_eq!(room_change(&change), work_chat_mcp::wording::room_change(&change), "{change:?}");
        }
    }

    #[test]
    fn summaries_put_words_in_for_spoilers() {
        let text = Summary::Text(format!("plot: {SPOILER} & more"));
        assert_eq!(summary(&text), "plot: [Spoiler] & more");
        assert_eq!(summary(&Summary::Emote(format!("hides {SPOILER}"))), "* hides [Spoiler]");
        assert_eq!(summary(&Summary::File("a.pdf".into())), "📎 a.pdf");
    }

    #[test]
    fn english_summaries_read_as_the_agents_read_them() {
        let all = [
            Summary::Text(format!("a {SPOILER}")),
            Summary::Emote(format!("waves {SPOILER}")),
            Summary::Photo,
            Summary::Video,
            Summary::Voice,
            Summary::Audio,
            Summary::File("a.pdf".into()),
            Summary::Location,
            Summary::LiveLocation { live: true },
            Summary::LiveLocation { live: false },
            Summary::Sticker,
            Summary::Poll,
            Summary::Call,
            Summary::Encrypted,
            Summary::Deleted,
            Summary::Invitation,
            Summary::Change(RoomChange::Joined(anna())),
            Summary::UnsupportedMessage,
            Summary::UnsupportedEvent,
            Summary::Unavailable,
            Summary::Message,
        ];
        for one in all {
            assert_eq!(summary(&one), work_chat_mcp::wording::summary(&one), "{one:?}");
        }
    }
}
