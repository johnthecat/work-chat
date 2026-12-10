//! Pinned messages: the room's `m.room.pinned_events`, shown as a bar on
//! top of the chat.

use std::collections::HashMap;

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::{
    Room,
    deserialized_responses::TimelineEvent,
    ruma::{
        EventId, OwnedEventId, RoomId,
        events::{AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent, room::message::MessageType},
    },
};

use crate::{Feed, Session};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedMessage {
    pub event_id: OwnedEventId,
    pub sender_name: String,
    /// One line for the bar.
    pub text: String,
}

impl Session {
    /// The room's pinned messages, oldest pin first, as they change.
    pub fn pinned_messages(&self, room_id: &RoomId) -> Feed<Vec<PinnedMessage>> {
        let room = self.client().get_room(room_id);
        Feed::spawn(move |sender| async move {
            let Some(room) = room else { return };
            let mut known: HashMap<OwnedEventId, PinnedMessage> = HashMap::new();
            let mut ids = room.pinned_event_ids().unwrap_or_default();
            let mut updates = std::pin::pin!(room.pinned_event_ids_stream());
            loop {
                let mut messages = Vec::with_capacity(ids.len());
                for id in &ids {
                    if !known.contains_key(id) {
                        let message = describe(&room, id).await;
                        known.insert(id.clone(), message);
                    }
                    messages.push(known[id].clone());
                }
                if sender.send(messages).is_err() {
                    break;
                }
                match updates.next().await {
                    Some(next) if next != ids => ids = next,
                    Some(_) => continue,
                    None => break,
                }
            }
        })
    }

    pub async fn set_message_pinned(&self, room_id: &RoomId, event_id: &EventId, pinned: bool) -> Result<()> {
        let room = self.room(room_id)?;
        if pinned {
            room.pin_event(event_id).await.context("pinning the message")?;
        } else {
            room.unpin_event(event_id).await.context("unpinning the message")?;
        }
        Ok(())
    }

    /// Whether the user may pin and unpin messages in the room.
    pub async fn can_pin(&self, room_id: &RoomId) -> bool {
        let Ok(room) = self.room(room_id) else { return false };
        match room.get_member_no_sync(&self.user_id()).await {
            Ok(Some(member)) => member.can_pin_or_unpin_event(),
            _ => false,
        }
    }
}

async fn describe(room: &Room, event_id: &EventId) -> PinnedMessage {
    let unknown = || PinnedMessage {
        event_id: event_id.to_owned(),
        sender_name: String::new(),
        text: "Message not available".to_owned(),
    };
    let Ok(event) = room.load_or_fetch_event(event_id, None).await else { return unknown() };
    let Some((sender, text)) = summarize(&event) else { return unknown() };
    let sender_name = match room.get_member_no_sync(&sender).await {
        Ok(Some(member)) => crate::rooms::member_name(&member),
        _ => None,
    }
    .unwrap_or_else(|| sender.localpart().to_owned());
    PinnedMessage { event_id: event_id.to_owned(), sender_name, text }
}

pub(crate) fn summarize(event: &TimelineEvent) -> Option<(matrix_sdk::ruma::OwnedUserId, String)> {
    let event = event.raw().deserialize().ok()?;
    let sender = event.sender().to_owned();
    let text = match event {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(
            message,
        ))) => match &message.content.msgtype {
            MessageType::Image(_) => "🖼 Photo".to_owned(),
            MessageType::Video(_) => "🎬 Video".to_owned(),
            MessageType::Audio(_) => "🎵 Audio".to_owned(),
            MessageType::File(file) => format!("📎 {}", file.filename()),
            MessageType::Location(_) => "📍 Location".to_owned(),
            other => crate::timeline::preview_body(other).split_whitespace().collect::<Vec<_>>().join(" "),
        },
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomEncrypted(_)) => "Encrypted message".to_owned(),
        AnySyncTimelineEvent::MessageLike(other) if other.original_content().is_none() => "Message deleted".to_owned(),
        _ => "Message".to_owned(),
    };
    Some((sender, text))
}
