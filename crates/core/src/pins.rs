//! Pinned messages: the room's `m.room.pinned_events`, shown as a bar on
//! top of the chat.

use std::collections::HashMap;

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::{
    Room,
    deserialized_responses::TimelineEvent,
    ruma::{EventId, OwnedEventId, RoomId, events::AnySyncTimelineEvent},
};

use crate::{Feed, Session};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedMessage {
    pub event_id: OwnedEventId,
    pub sender_name: String,
    /// One line for the bar.
    pub text: crate::timeline::Summary,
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
        crate::activity::act(format!("pin message ({pinned}) {event_id}: room {room_id}"), async move {
            let room = self.room(room_id)?;
            if pinned {
                room.pin_event(event_id).await.context("pinning the message")?;
            } else {
                room.unpin_event(event_id).await.context("unpinning the message")?;
            }
            Ok(())
        })
        .await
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
        text: crate::timeline::Summary::Unavailable,
    };
    let Ok(event) = room.load_or_fetch_event(event_id, None).await else { return unknown() };
    let Some((sender, text)) = summarize(&event) else { return unknown() };
    let sender_name = crate::rooms::name_in(room, &sender).await;
    PinnedMessage { event_id: event_id.to_owned(), sender_name, text }
}

pub(crate) fn summarize(event: &TimelineEvent) -> Option<(matrix_sdk::ruma::OwnedUserId, crate::timeline::Summary)> {
    let event = event.raw().deserialize().ok()?;
    let sender = event.sender().to_owned();
    let text = match &event {
        AnySyncTimelineEvent::MessageLike(event) => crate::timeline::event_summary(event),
        _ => None,
    }
    .unwrap_or(crate::timeline::Summary::Message);
    Some((sender, text.map_text(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))))
}
