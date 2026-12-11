//! Message search over what this device has stored.
//!
//! Encrypted rooms cannot be searched on the server, so messages are indexed
//! locally by the SDK as they arrive (see `session::client_builder`). The index
//! lives in the account's store folder, encrypted with the store passphrase,
//! and goes away with it on sign-out. A background sweep fills it with the
//! last few months of history.

use std::collections::HashMap;

use anyhow::Result;
use futures_util::StreamExt as _;
use matrix_sdk::{
    Room,
    deserialized_responses::TimelineEvent,
    ruma::{
        EventId, OwnedEventId, OwnedRoomId, OwnedUserId, RoomId,
        events::{
            AnySyncMessageLikeEvent, AnySyncTimelineEvent,
            room::message::{MessageType, OriginalSyncRoomMessageEvent, Relation},
        },
    },
};

use crate::Session;

/// One message matching a search.
#[derive(Clone, Debug)]
pub struct MessageHit {
    pub room_id: OwnedRoomId,
    pub room_name: String,
    pub event_id: OwnedEventId,
    /// Set when the message is a reply in a thread.
    pub thread_root: Option<OwnedEventId>,
    pub sender: OwnedUserId,
    pub sender_name: String,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
}

impl Session {
    /// Messages containing every word of `query`, the last one as a prefix
    /// so results follow typing, newest first. Searches one room, or all
    /// joined rooms.
    pub async fn search_messages(
        &self,
        query: &str,
        room_id: Option<&RoomId>,
        limit: usize,
    ) -> Result<Vec<MessageHit>> {
        let Some(query) = index_query(query) else { return Ok(Vec::new()) };
        let mut found: Vec<(OwnedRoomId, OwnedEventId)> = Vec::new();
        match room_id {
            Some(id) => {
                let mut pages = Box::pin(self.room(id)?.search_messages(query));
                while found.len() < limit
                    && let Some(page) = pages.next().await
                {
                    found.extend(page?.events.into_iter().map(|(_, event)| (id.to_owned(), event)));
                }
            }
            None => {
                let mut pages = Box::pin(self.client().search_messages(query).build());
                while found.len() < limit
                    && let Some(page) = pages.next().await
                {
                    found.extend(page?.into_iter().map(|(room, _, event)| (room, event)));
                }
            }
        }
        found.truncate(limit);

        // A result not in the local store comes from the server: load a few
        // at a time, keeping their order.
        let client = self.client();
        let loaded: Vec<(OwnedRoomId, Room, FoundMessage)> = futures_util::stream::iter(found)
            .map(|(room_id, event_id)| async move {
                let room = client.get_room(&room_id)?;
                let message = load_message(&room, &event_id).await?;
                Some((room_id, room, message))
            })
            .buffered(8)
            .filter_map(std::future::ready)
            .collect()
            .await;

        let mut rooms: HashMap<OwnedRoomId, RoomNames> = HashMap::new();
        let mut hits = Vec::with_capacity(loaded.len());
        for (room_id, room, message) in loaded {
            let names = rooms.entry(room_id.clone()).or_insert_with(|| RoomNames::new(&room));
            let sender_name = names.member(&room, &message.sender).await;
            hits.push(MessageHit {
                room_id,
                room_name: names.room.clone(),
                event_id: message.event_id,
                thread_root: message.thread_root,
                sender: message.sender,
                sender_name,
                text: message.text,
                timestamp: message.timestamp,
            });
        }
        Ok(hits)
    }
}

/// The words of a search, lowercased, as the index sees them.
pub fn query_words(input: &str) -> Vec<String> {
    input.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_lowercase).collect()
}

/// Turn what the user typed into an index query: every word must match, the
/// last one by prefix. Words are split and lowercased the way the index
/// stores them, so no input can form query syntax.
pub(crate) fn index_query(input: &str) -> Option<String> {
    let words = query_words(input);
    let (last, rest) = words.split_last()?;
    let mut query: Vec<String> = rest.iter().map(|word| format!("+{word}")).collect();
    // A prefix is the range [last, next) where next bumps the final char.
    let mut upper: Vec<char> = last.chars().collect();
    let bumped = upper.last().and_then(|c| char::from_u32(*c as u32 + 1));
    match bumped {
        Some(next) => {
            *upper.last_mut()? = next;
            let upper: String = upper.into_iter().collect();
            query.push(format!("+body:[{last} TO {upper}}}"));
        }
        None => query.push(format!("+{last}")),
    }
    Some(query.join(" "))
}

/// A matched message, as shown in results: an edit's text under the
/// original's id, time, sender and thread.
struct FoundMessage {
    event_id: OwnedEventId,
    thread_root: Option<OwnedEventId>,
    sender: OwnedUserId,
    text: String,
    timestamp: u64,
}

async fn load_message(room: &Room, event_id: &EventId) -> Option<FoundMessage> {
    let event = room_message(&load(room, event_id).await?)?;
    let Some(Relation::Replacement(replacement)) = &event.content.relates_to else {
        return found(&event, searchable_text(&event.content.msgtype)?);
    };
    // The index points at the latest edit; show it as the message it edits.
    let text = searchable_text(&replacement.new_content.msgtype)?;
    let original = room_message(&load(room, &replacement.event_id).await?)?;
    found(&original, text)
}

async fn load(room: &Room, event_id: &EventId) -> Option<TimelineEvent> {
    room.load_or_fetch_event(event_id, None)
        .await
        .inspect_err(|error| tracing::debug!(%error, %event_id, "could not load a search result"))
        .ok()
}

fn room_message(event: &TimelineEvent) -> Option<OriginalSyncRoomMessageEvent> {
    match event.raw().deserialize().ok()? {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(message)) => {
            message.as_original().cloned()
        }
        _ => None,
    }
}

fn found(event: &OriginalSyncRoomMessageEvent, text: String) -> Option<FoundMessage> {
    let thread_root = match &event.content.relates_to {
        Some(Relation::Thread(thread)) => Some(thread.event_id.clone()),
        _ => None,
    };
    Some(FoundMessage {
        event_id: event.event_id.clone(),
        thread_root,
        sender: event.sender.clone(),
        text,
        timestamp: event.origin_server_ts.get().into(),
    })
}

/// Room and member names, looked up once per room in a search.
struct RoomNames {
    room: String,
    members: HashMap<OwnedUserId, String>,
}

impl RoomNames {
    fn new(room: &Room) -> Self {
        Self { room: crate::rooms::display_name(room), members: HashMap::new() }
    }

    async fn member(&mut self, room: &Room, user: &OwnedUserId) -> String {
        if let Some(name) = self.members.get(user) {
            return name.clone();
        }
        let name = match room.get_member_no_sync(user).await {
            Ok(Some(member)) => crate::rooms::member_name(&member),
            _ => None,
        }
        .unwrap_or_else(|| user.localpart().to_owned());
        self.members.insert(user.clone(), name.clone());
        name
    }
}

fn searchable_text(msgtype: &MessageType) -> Option<String> {
    let text = match msgtype {
        MessageType::Text(text) => text.body.clone(),
        MessageType::Notice(notice) => notice.body.clone(),
        MessageType::Emote(emote) => emote.body.clone(),
        MessageType::File(file) => file.filename().to_owned(),
        MessageType::Image(image) => image.caption().unwrap_or(image.filename()).to_owned(),
        MessageType::Video(video) => video.caption().unwrap_or(video.filename()).to_owned(),
        MessageType::Audio(audio) => audio.caption().unwrap_or(audio.filename()).to_owned(),
        MessageType::Location(location) => location.body.clone(),
        _ => return None,
    };
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use matrix_sdk::{
        Room,
        ruma::{event_id, room_id, user_id},
        test_utils::mocks::MatrixMockServer,
    };
    use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};

    use super::index_query;

    #[test]
    fn query_requires_every_word_and_prefixes_the_last() {
        assert_eq!(index_query("Deploy  Fini").as_deref(), Some("+deploy +body:[fini TO finj}"));
        assert_eq!(index_query("body:x OR \"y\"*").as_deref(), Some("+body +x +or +body:[y TO z}"));
        assert_eq!(index_query(" -- "), None);
    }

    async fn count(room: &Room, input: &str) -> usize {
        room.search(&index_query(input).unwrap(), 10, None).await.unwrap().events.len()
    }

    #[tokio::test]
    async fn the_index_matches_words_and_a_typed_prefix() {
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!room:localhost");
        server.sync_joined_room(&client, room_id).await;
        let f = EventFactory::new().room(room_id).sender(user_id!("@alice:localhost"));
        server
            .sync_room(
                &client,
                JoinedRoomBuilder::new(room_id)
                    .add_timeline_event(f.text_msg("The deployment finished at noon").event_id(event_id!("$one"))),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let room = client.get_room(room_id).unwrap();

        assert_eq!(count(&room, "deployment").await, 1);
        assert_eq!(count(&room, "Deplo").await, 1);
        assert_eq!(count(&room, "finished deplo").await, 1);
        assert_eq!(count(&room, "noon deploys").await, 0);
        assert_eq!(count(&room, "midnight").await, 0);
    }
}
