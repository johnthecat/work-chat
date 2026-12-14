//! The room list, spaces, and room/user details.

use std::collections::HashSet;

use anyhow::{Context as _, Result};
use eyeball_im::VectorDiff;
use futures_util::StreamExt as _;
use matrix_sdk::{
    Room, RoomState,
    deserialized_responses::SyncOrStrippedState,
    notification_settings::RoomNotificationMode,
    ruma::{
        OwnedRoomId, OwnedUserId, RoomId, UserId,
        events::{SyncStateEvent, receipt::SyncReceiptEvent, space::parent::SpaceParentEventContent},
    },
};
use matrix_sdk_ui::{
    room_list_service::{
        RoomListItem,
        filters::{new_filter_all, new_filter_deduplicate_versions, new_filter_non_left},
    },
    timeline::{LatestEventValue, LatestEventValueLocalState, RoomExt as _, TimelineDetails},
};

use crate::{
    Feed, Session,
    media::Media,
    timeline::{Person, Summary, content_summary},
};

/// One row of the chat list.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomEntry {
    pub id: OwnedRoomId,
    pub name: String,
    pub avatar: Option<Media>,
    pub is_direct: bool,
    /// For a direct chat, the other person.
    pub direct_target: Option<OwnedUserId>,
    pub is_invite: bool,
    /// The user asked to join and is waiting to be let in.
    pub is_knocked: bool,
    pub is_space: bool,
    pub is_encrypted: bool,
    /// People in the room (joined), from the room summary.
    pub members: u64,
    pub unread: u64,
    pub mentions: u64,
    /// The user flagged the room as unread (shown as a dot without a count).
    pub is_marked_unread: bool,
    /// Pinned to the top of the list (the `m.favourite` tag).
    pub is_pinned: bool,
    /// Kept at the bottom of the list (the `m.lowpriority` tag).
    pub is_low_priority: bool,
    pub is_muted: bool,
    /// Notifies only for mentions and keywords.
    pub is_mentions_only: bool,
    /// Spaces that claim this room through its `m.space.parent` events.
    pub parent_spaces: Vec<OwnedRoomId>,
    pub last_message: Option<LastMessage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LastMessage {
    pub from: Sender,
    pub text: Summary,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
}

/// Whose a chat's latest message is.
#[derive(Clone, Debug, PartialEq)]
pub enum Sender {
    /// The user's own, and how far it got.
    Own(Delivery),
    /// Someone else, by name.
    Other(String),
    /// A room event (a join, a rename, an invitation): the text is the
    /// whole sentence, naming whoever did it.
    Event,
}

/// How far the user's own latest message got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Sending,
    Failed,
    Sent,
    /// Someone else has read it.
    Seen,
}

/// A top-level space, shown as a folder.
#[derive(Clone, Debug)]
pub struct SpaceEntry {
    pub id: OwnedRoomId,
    pub name: String,
    pub avatar: Option<Media>,
    /// Rooms in this space, including those in its sub-spaces.
    pub rooms: HashSet<OwnedRoomId>,
}

/// Details for a room's profile panel.
#[derive(Clone, Debug)]
pub struct RoomDetails {
    pub id: OwnedRoomId,
    pub name: String,
    pub avatar: Option<Media>,
    pub topic: Option<String>,
    pub alias: Option<String>,
    pub member_count: u64,
    pub is_encrypted: bool,
    pub is_direct: bool,
    /// For a direct chat, the other person.
    pub direct_target: Option<OwnedUserId>,
    /// The user may change the name and the topic.
    pub can_edit: bool,
    /// The user may change the room's photo.
    pub can_change_photo: bool,
}

/// Details for a user's profile panel.
#[derive(Clone, Debug)]
pub struct UserDetails {
    pub id: OwnedUserId,
    pub name: Option<String>,
    pub avatar: Option<Media>,
    /// Power level in the room the profile was opened from.
    pub power_level: Option<i64>,
    pub is_verified: Option<bool>,
    /// The user may remove (kick) them from the room the profile was opened in.
    pub can_remove: bool,
    pub can_ban: bool,
    /// The roles (power levels) this user may give them, lowest first;
    /// empty when their role can't be changed.
    pub roles: Vec<i64>,
    /// Giving them a role equal to this user's own can't be undone by this
    /// user afterwards.
    pub own_power_level: Option<i64>,
    /// Their messages and invitations are hidden.
    pub is_ignored: bool,
}

impl UserDetails {
    /// Their display name, or their user ID's local part.
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or_else(|| self.id.localpart())
    }
}

/// How many rooms the list loads at first; more arrive as it syncs.
const PAGE_SIZE: usize = 500;

impl Session {
    /// All joined and invited rooms, most recent first, kept up to date.
    pub fn room_list(&self) -> Feed<Vec<VectorDiff<RoomEntry>>> {
        let service = self.sync_service().room_list_service();
        let client = self.client().clone();
        Feed::spawn(move |sender| async move {
            let list = match service.all_rooms().await {
                Ok(list) => list,
                Err(error) => {
                    tracing::error!(%error, "could not load the room list");
                    return;
                }
            };
            let (stream, controller) = list.entries_with_dynamic_adapters(PAGE_SIZE);
            controller.set_filter(Box::new(new_filter_all(vec![
                Box::new(new_filter_non_left()),
                Box::new(new_filter_deduplicate_versions()),
            ])));
            let mut stream = std::pin::pin!(stream);
            let mut listening = HashSet::new();
            // Someone reading the user's message changes nothing the list
            // watches, so read receipts redo the row themselves.
            let (read_in, mut read) = tokio::sync::mpsc::unbounded_channel::<OwnedRoomId>();
            let handler = client.add_event_handler(move |_: SyncReceiptEvent, room: Room| {
                let _ = read_in.send(room.room_id().to_owned());
                std::future::ready(())
            });
            let _handler = client.event_handler_drop_guard(handler);
            // The list as sent, to find a row by its room.
            let mut shown = imbl::Vector::new();
            loop {
                let converted = tokio::select! {
                    diffs = stream.next() => {
                        let Some(diffs) = diffs else { break };
                        let mut converted = Vec::with_capacity(diffs.len());
                        for diff in diffs {
                            converted.push(convert_diff(diff, &client, &mut listening).await);
                        }
                        converted
                    }
                    Some(room_id) = read.recv() => {
                        let Some(index) = shown.iter().position(|entry: &RoomEntry| entry.id == room_id && awaits_reading(entry))
                        else {
                            continue;
                        };
                        let Some(room) = client.get_room(&room_id) else { continue };
                        let entry = room_entry(&room).await;
                        if entry == shown[index] {
                            continue;
                        }
                        vec![VectorDiff::Set { index, value: entry }]
                    }
                };
                for diff in &converted {
                    diff.clone().apply(&mut shown);
                }
                if sender.send(converted).is_err() {
                    break;
                }
            }
        })
    }

    /// Top-level joined spaces, kept up to date.
    pub fn spaces(&self) -> Feed<Vec<SpaceEntry>> {
        let session = self.clone();
        Feed::spawn(move |sender| async move {
            let spaces = session.space_service();
            let (_, mut updates) = spaces.subscribe_to_space_filters().await;
            loop {
                // Top-level filters hold only direct children, often just
                // sub-spaces; their second-level filters, which follow each
                // parent in the list, hold everything below. A folder shows
                // the whole tree.
                let mut entries: Vec<SpaceEntry> = Vec::new();
                for filter in spaces.space_filters().await {
                    if filter.level == 0 {
                        entries.push(SpaceEntry {
                            id: filter.space_room.room_id.clone(),
                            name: filter.space_room.display_name.clone(),
                            avatar: filter.space_room.avatar_url.clone().map(Media::from_mxc),
                            rooms: filter.descendants.into_iter().collect(),
                        });
                    } else if let Some(parent) = entries.last_mut() {
                        parent.rooms.extend(filter.descendants);
                    }
                }
                tracing::debug!(
                    spaces = ?entries.iter().map(|s| (s.name.as_str(), s.rooms.len())).collect::<Vec<_>>(),
                    "space folders updated"
                );
                if sender.send(entries).is_err() || updates.next().await.is_none() {
                    break;
                }
            }
        })
    }

    pub async fn room_details(&self, room_id: &RoomId) -> Result<RoomDetails> {
        let room = self.room(room_id)?;
        let is_direct = room.is_direct().await.unwrap_or(false);
        let direct_target = direct_target(&room, is_direct);
        use matrix_sdk::ruma::events::StateEventType;
        let own = room.get_member_no_sync(&self.user_id()).await.ok().flatten();
        Ok(RoomDetails {
            id: room.room_id().to_owned(),
            name: display_name(&room),
            avatar: room.avatar_url().map(Media::from_mxc),
            topic: room.topic(),
            alias: room.canonical_alias().map(|alias| alias.to_string()),
            member_count: room.joined_members_count(),
            is_encrypted: room.encryption_state().is_encrypted(),
            is_direct,
            direct_target,
            can_edit: own.as_ref().is_some_and(|own| {
                own.can_send_state(StateEventType::RoomName) && own.can_send_state(StateEventType::RoomTopic)
            }),
            can_change_photo: own.as_ref().is_some_and(|own| own.can_send_state(StateEventType::RoomAvatar)),
        })
    }

    /// Change a room's name and topic (only what differs is sent).
    pub async fn update_room(&self, room_id: &RoomId, name: &str, topic: &str) -> Result<()> {
        crate::activity::act(format!("edit name and topic: room {room_id}"), async move {
            let room = self.room(room_id)?;
            let (name, topic) = (name.trim(), topic.trim());
            if room.name().as_deref().unwrap_or_default() != name {
                room.set_name(name.to_owned()).await.context("renaming the room")?;
            }
            if room.topic().as_deref().unwrap_or_default() != topic {
                room.set_room_topic(topic).await.context("changing the description")?;
            }
            Ok(())
        })
        .await
    }

    /// The user's own display name, as the server has it.
    pub async fn own_display_name(&self) -> Result<Option<String>> {
        self.client().account().get_display_name().await.context("loading your name")
    }

    /// The user's own name and photo, as the server has them.
    pub async fn own_profile(&self) -> Result<crate::people::Person> {
        let account = self.client().account();
        let (name, avatar) = tokio::join!(account.get_display_name(), account.get_avatar_url());
        Ok(crate::people::Person {
            user_id: self.user_id(),
            name: name.context("loading your name")?,
            avatar: avatar.context("loading your photo")?.map(Media::from_mxc),
            power_level: None,
        })
    }

    /// Set the user's photo, or the room's when `room_id` is given, from an
    /// image file. Photos are not encrypted: anyone who can see the profile
    /// or room can see them.
    pub async fn set_photo(&self, room_id: Option<&RoomId>, path: &std::path::Path) -> Result<()> {
        crate::activity::act(
            room_id
                .map_or_else(|| "change own photo".to_owned(), |room_id| format!("change room photo: room {room_id}")),
            async move {
                const MAX_BYTES: u64 = 10 * 1024 * 1024;
                let mime = mime_guess::from_path(path).first_or_octet_stream();
                anyhow::ensure!(mime.type_() == mime_guess::mime::IMAGE, "pick an image file");
                let size = tokio::fs::metadata(path).await.context("reading the image")?.len();
                anyhow::ensure!(size <= MAX_BYTES, "the image is larger than 10 MB");
                let data = tokio::fs::read(path).await.context("reading the image")?;
                match room_id {
                    Some(room_id) => {
                        self.room(room_id)?
                            .upload_avatar(&mime, data, None)
                            .await
                            .context("changing the room photo")?;
                    }
                    None => {
                        self.client().account().upload_avatar(&mime, data).await.context("changing your photo")?;
                    }
                }
                Ok(())
            },
        )
        .await
    }

    /// Set the user's name and status, written into the display name as
    /// "Name | Status" (see [`crate::status`]).
    pub async fn set_display_name(&self, name: &str, status: &str) -> Result<()> {
        crate::activity::act(
            format!("change own name and status: status set {}", !status.trim().is_empty()),
            async move {
                let name = name.trim();
                anyhow::ensure!(!name.is_empty(), "the name can't be empty");
                anyhow::ensure!(
                    !name.contains('|'),
                    "the name can't have \u{201c}|\u{201d} in it: it sets off the status"
                );
                let full = crate::status::join(name, status);
                self.client().account().set_display_name(Some(&full)).await.context("changing your name")?;
                Ok(())
            },
        )
        .await
    }

    /// Give someone a role (power level) in a room.
    pub async fn set_power_level(&self, room_id: &RoomId, user_id: &UserId, level: i64) -> Result<()> {
        crate::activity::act(format!("change role to level {level}: {user_id}, room {room_id}"), async move {
            let level = matrix_sdk::ruma::Int::new(level).context("that role level is out of range")?;
            self.room(room_id)?.update_power_levels(vec![(user_id, level)]).await.context("changing the role")?;
            Ok(())
        })
        .await
    }

    /// A user's profile, as seen in `room` when given (room-specific name and
    /// power level), else their global profile.
    pub async fn user_details(&self, user_id: &UserId, room_id: Option<&RoomId>) -> Result<UserDetails> {
        let mut details = UserDetails {
            id: user_id.to_owned(),
            name: None,
            avatar: None,
            power_level: None,
            is_verified: None,
            can_remove: false,
            can_ban: false,
            roles: Vec::new(),
            own_power_level: None,
            is_ignored: self.client().is_user_ignored(user_id).await,
        };
        if let Some(room) = room_id.and_then(|id| self.client().get_room(id))
            && let Ok(Some(member)) = room.get_member(user_id).await
        {
            details.name = member.display_name().map(ToOwned::to_owned);
            details.avatar = member.avatar_url().map(|uri| Media::from_mxc(uri.to_owned()));
            details.power_level = crate::people::power_level(member.normalized_power_level());
            // Only over people with less power, and only those still there.
            let own_id = self.user_id();
            if own_id != user_id
                && let Ok(Some(own)) = room.get_member_no_sync(&own_id).await
                && own.power_level() > member.power_level()
            {
                use matrix_sdk::ruma::events::room::member::MembershipState;
                let present = matches!(member.membership(), MembershipState::Join | MembershipState::Invite);
                details.can_remove = present && own.can_kick();
                details.can_ban = *member.membership() != MembershipState::Ban && own.can_ban();
                use matrix_sdk::ruma::{
                    Int,
                    events::{StateEventType, room::power_levels::UserPowerLevel},
                };
                if own.can_send_state(StateEventType::RoomPowerLevels) {
                    details.roles = [0i64, 50, 100]
                        .into_iter()
                        .filter(|level| UserPowerLevel::Int(Int::from(*level as i32)) <= own.power_level())
                        .collect();
                }
                details.own_power_level = crate::people::power_level(own.power_level());
            }
        }
        if (details.name.is_none() || details.avatar.is_none())
            && let Ok(profile) = self.client().account().fetch_user_profile_of(user_id).await
        {
            let profile = profile.data;
            if details.name.is_none() {
                details.name = profile.get("displayname").and_then(|v| v.as_str()).map(ToOwned::to_owned);
            }
            if details.avatar.is_none() {
                details.avatar =
                    profile.get("avatar_url").and_then(|v| v.as_str()).map(|uri| Media::from_mxc(uri.into()));
            }
        }
        if let Ok(Some(identity)) = self.client().encryption().get_user_identity(user_id).await {
            details.is_verified = Some(identity.is_verified());
        }
        Ok(details)
    }

    pub(crate) fn room(&self, room_id: &RoomId) -> Result<Room> {
        self.client().get_room(room_id).context("unknown room")
    }
}

/// The user's own latest message, which nobody else has read yet.
fn awaits_reading(entry: &RoomEntry) -> bool {
    matches!(&entry.last_message, Some(LastMessage { from: Sender::Own(Delivery::Sending | Delivery::Sent), .. }))
}

async fn convert_diff(
    diff: VectorDiff<RoomListItem>,
    client: &matrix_sdk::Client,
    listening: &mut HashSet<OwnedRoomId>,
) -> VectorDiff<RoomEntry> {
    /// The SDK computes a room's latest event only once asked to.
    async fn listen(room: &Room, client: &matrix_sdk::Client, listening: &mut HashSet<OwnedRoomId>) {
        if listening.insert(room.room_id().to_owned())
            && let Some(latest_events) = client.latest_events().await
        {
            let _ = latest_events.listen_to_room(room.room_id()).await;
        }
    }
    async fn one(item: RoomListItem, client: &matrix_sdk::Client, listening: &mut HashSet<OwnedRoomId>) -> RoomEntry {
        let room = item.into_inner();
        listen(&room, client, listening).await;
        room_entry(&room).await
    }
    async fn many(
        items: imbl::Vector<RoomListItem>,
        client: &matrix_sdk::Client,
        listening: &mut HashSet<OwnedRoomId>,
    ) -> imbl::Vector<RoomEntry> {
        use futures_util::StreamExt as _;
        let rooms: Vec<Room> = items.into_iter().map(RoomListItem::into_inner).collect();
        for room in &rooms {
            listen(room, client, listening).await;
        }
        // Read from the local store a few rooms at a time, in order.
        futures_util::stream::iter(&rooms).map(room_entry).buffered(8).collect().await
    }
    match diff {
        VectorDiff::Append { values } => VectorDiff::Append { values: many(values, client, listening).await },
        VectorDiff::Clear => VectorDiff::Clear,
        VectorDiff::PushFront { value } => VectorDiff::PushFront { value: one(value, client, listening).await },
        VectorDiff::PushBack { value } => VectorDiff::PushBack { value: one(value, client, listening).await },
        VectorDiff::PopFront => VectorDiff::PopFront,
        VectorDiff::PopBack => VectorDiff::PopBack,
        VectorDiff::Insert { index, value } => VectorDiff::Insert { index, value: one(value, client, listening).await },
        VectorDiff::Set { index, value } => VectorDiff::Set { index, value: one(value, client, listening).await },
        VectorDiff::Remove { index } => VectorDiff::Remove { index },
        VectorDiff::Truncate { length } => VectorDiff::Truncate { length },
        VectorDiff::Reset { values } => VectorDiff::Reset { values: many(values, client, listening).await },
    }
}

/// When something last happened in `room` (milliseconds since the Unix
/// epoch), as far as the app knows.
pub async fn last_activity(room: &Room) -> Option<u64> {
    match room.latest_event().await {
        LatestEventValue::Remote { timestamp, .. }
        | LatestEventValue::Local { timestamp, .. }
        | LatestEventValue::RemoteInvite { timestamp, .. } => Some(timestamp.0.into()),
        LatestEventValue::None => None,
    }
}

async fn room_entry(room: &Room) -> RoomEntry {
    let last_message = match room.latest_event().await {
        LatestEventValue::Remote { timestamp, is_own, profile, sender, content } => {
            let name = profile_name(&profile, &sender);
            let who = if is_own { Person::You } else { Person::Named(name.clone()) };
            let text = content_summary(&content, who, Some(room.own_user_id()));
            let from = match &text {
                Summary::Change(_) => Sender::Event,
                _ if is_own => Sender::Own(own_delivery(room).await),
                _ => Sender::Other(name),
            };
            Some(LastMessage { from, text, timestamp: timestamp.0.into() })
        }
        LatestEventValue::Local { timestamp, content, state, .. } => {
            let delivery = match state {
                LatestEventValueLocalState::IsSending => Delivery::Sending,
                LatestEventValueLocalState::HasBeenSent => Delivery::Sent,
                LatestEventValueLocalState::CannotBeSent => Delivery::Failed,
            };
            Some(LastMessage {
                from: Sender::Own(delivery),
                text: content_summary(&content, Person::You, Some(room.own_user_id())),
                timestamp: timestamp.0.into(),
            })
        }
        LatestEventValue::RemoteInvite { timestamp, .. } => {
            Some(LastMessage { from: Sender::Event, text: Summary::Invitation, timestamp: timestamp.0.into() })
        }
        LatestEventValue::None => None,
    };
    let is_direct = room.is_direct().await.unwrap_or(false);
    let avatar = match room.avatar_url() {
        Some(url) => Some(url),
        None if is_direct => direct_chat_avatar(room).await,
        None => None,
    };
    let direct_target = direct_target(room, is_direct);
    RoomEntry {
        id: room.room_id().to_owned(),
        name: display_name(room),
        avatar: avatar.map(Media::from_mxc),
        is_direct,
        direct_target,
        is_invite: room.state() == RoomState::Invited,
        is_knocked: room.state() == RoomState::Knocked,
        is_space: room.is_space(),
        is_encrypted: room.encryption_state().is_encrypted(),
        members: room.joined_members_count(),
        unread: room.num_unread_messages(),
        mentions: room.num_unread_mentions(),
        is_marked_unread: room.is_marked_unread(),
        is_pinned: room.is_favourite(),
        is_low_priority: room.is_low_priority(),
        is_muted: room.cached_user_defined_notification_mode() == Some(RoomNotificationMode::Mute),
        is_mentions_only: room.cached_user_defined_notification_mode()
            == Some(RoomNotificationMode::MentionsAndKeywordsOnly),
        parent_spaces: parent_spaces(room).await,
        last_message,
    }
}

/// The user's own latest message, sent: seen once someone else's read
/// receipt is on it. (Each person's receipt sits on the latest event they
/// read, and nothing is later than this one.)
async fn own_delivery(room: &Room) -> Delivery {
    use matrix_sdk::ruma::events::receipt::{ReceiptThread, ReceiptType};
    let matrix_sdk::latest_events::LatestEventValue::Remote(event) = matrix_sdk::BaseRoom::latest_event(room) else {
        return Delivery::Sent;
    };
    let Some(event_id) = event.event_id() else { return Delivery::Sent };
    let own = room.own_user_id();
    for thread in [ReceiptThread::Unthreaded, ReceiptThread::Main] {
        if let Ok(receipts) = room.load_event_receipts(ReceiptType::Read, &thread, event_id).await
            && receipts.iter().any(|(user, _)| user != own)
        {
            return Delivery::Seen;
        }
    }
    Delivery::Sent
}

/// A direct chat without a photo of its own shows the other person's: from
/// the room summary, else from their membership in the room.
async fn direct_chat_avatar(room: &Room) -> Option<matrix_sdk::ruma::OwnedMxcUri> {
    let heroes = room.heroes().await;
    if let [hero] = heroes.as_slice()
        && let Some(url) = &hero.avatar_url
    {
        return Some(url.clone());
    }
    let other = match heroes.as_slice() {
        [hero] => hero.user_id.clone(),
        _ => {
            let targets = room.direct_targets();
            let [target] = targets.iter().collect::<Vec<_>>()[..] else { return None };
            target.as_user_id()?.to_owned()
        }
    };
    let member = room.get_member_no_sync(&other).await.ok().flatten()?;
    member.avatar_url().map(ToOwned::to_owned)
}

/// Spaces named by the room's `m.space.parent` state. Spaces don't always
/// list every room that points at them, so this complements their children.
async fn parent_spaces(room: &Room) -> Vec<OwnedRoomId> {
    let Ok(events) = room.get_state_events_static::<SpaceParentEventContent>().await else {
        return Vec::new();
    };
    events
        .into_iter()
        .filter_map(|event| match event.deserialize().ok()? {
            SyncOrStrippedState::Sync(SyncStateEvent::Original(event)) => Some(event.state_key),
            SyncOrStrippedState::Stripped(event) => Some(event.state_key),
            SyncOrStrippedState::Sync(SyncStateEvent::Redacted(_)) => None,
        })
        .collect()
}

/// The room's name, or its ID when it has none yet.
pub(crate) fn display_name(room: &Room) -> String {
    room.cached_display_name().map(|name| name.to_string()).unwrap_or_else(|| room.room_id().to_string())
}

pub(crate) fn profile_name(profile: &TimelineDetails<matrix_sdk_ui::timeline::Profile>, user_id: &UserId) -> String {
    match profile {
        TimelineDetails::Ready(profile) => match &profile.display_name {
            Some(name) if profile.display_name_ambiguous => disambiguated(name, user_id),
            Some(name) => name.clone(),
            None => user_id.to_string(),
        },
        _ => user_id.localpart().to_owned(),
    }
}

/// A member's display name; when someone else in the room uses the same
/// one, with the user ID added, so nobody can pass as another member.
pub(crate) fn member_name(member: &matrix_sdk::room::RoomMember) -> Option<String> {
    let name = member.display_name()?;
    Some(if member.name_ambiguous() { disambiguated(name, member.user_id()) } else { name.to_owned() })
}

/// What to call a member of `room` so nobody can pass as another:
/// [`member_name`], or the user ID when they have no name.
pub(crate) async fn name_in(room: &Room, user_id: &UserId) -> String {
    match room.get_member_no_sync(user_id).await {
        Ok(Some(member)) => member_name(&member),
        _ => None,
    }
    .unwrap_or_else(|| user_id.to_string())
}

fn disambiguated(name: &str, user_id: &UserId) -> String {
    format!("{name} ({user_id})")
}

/// The other person of a direct chat (`is_direct`); none in any other.
fn direct_target(room: &matrix_sdk::Room, is_direct: bool) -> Option<OwnedUserId> {
    if !is_direct {
        return None;
    }
    room.direct_targets().into_iter().find_map(|target| target.as_user_id().map(ToOwned::to_owned))
}
