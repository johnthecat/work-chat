//! Messages that should alert the user, as decided by the account's push
//! rules (muted rooms, mentions-only rooms and keywords all apply).
//!
//! The SDK evaluates push rules on decrypted events during sync; a handler
//! registered once per session forwards the ones that ask to notify. The UI
//! decides how much of an alert to show: by default no message text leaves
//! the app, because desktop notification centers store what they display.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use matrix_sdk::{
    Client, Room,
    deserialized_responses::RawAnySyncOrStrippedTimelineEvent,
    ruma::{
        OwnedEventId, OwnedRoomId,
        events::{
            AnySyncMessageLikeEvent, AnySyncTimelineEvent,
            room::message::{MessageType, Relation},
        },
    },
    sync::Notification,
};

use crate::{Feed, Session};

/// One message the user should hear about.
#[derive(Clone, Debug)]
pub struct Alert {
    pub room_id: OwnedRoomId,
    pub event_id: Option<OwnedEventId>,
    pub room_name: String,
    pub sender_name: String,
    pub is_direct: bool,
    /// The message mentions the user (or matches one of their keywords).
    pub is_highlight: bool,
    /// A short, single-line summary of the message, when it could be read.
    pub text: Option<String>,
    pub kind: AlertKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    Message,
    Invite,
}

/// Events older than this when they arrive are catch-up after being offline,
/// not something happening now.
const MAX_AGE: Duration = Duration::from_secs(120);

pub(crate) fn channel() -> tokio::sync::broadcast::Sender<Alert> {
    tokio::sync::broadcast::channel(64).0
}

pub(crate) async fn register(client: &Client, alerts: tokio::sync::broadcast::Sender<Alert>) {
    // Invitations carry no time, and every start's first sync reports them
    // again. Those already in the store were seen in an earlier run; the
    // rest alert once.
    let seen_invites: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<matrix_sdk::ruma::OwnedRoomId>>> =
        std::sync::Arc::new(std::sync::Mutex::new(
            client.invited_rooms().iter().map(|room| room.room_id().to_owned()).collect(),
        ));
    client
        .register_notification_handler(move |notification, room, client| {
            let alerts = alerts.clone();
            let seen_invites = seen_invites.clone();
            async move {
                let is_invite = matches!(notification.event, RawAnySyncOrStrippedTimelineEvent::Stripped(_));
                if is_invite {
                    let mut seen = seen_invites.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !seen.insert(room.room_id().to_owned()) {
                        return;
                    }
                }
                if let Some(alert) = to_alert(notification, room, &client).await {
                    let _ = alerts.send(alert);
                }
            }
        })
        .await;
}

impl Session {
    /// Messages that should notify the user, as they arrive.
    pub fn alerts(&self) -> Feed<Alert> {
        let mut alerts = self.alert_sender().subscribe();
        Feed::spawn(move |sender| async move {
            loop {
                match alerts.recv().await {
                    Ok(alert) => {
                        if sender.send(alert).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }
}

async fn to_alert(notification: Notification, room: Room, client: &Client) -> Option<Alert> {
    let own_user = client.user_id()?;
    let is_highlight = notification.actions.iter().any(|action| action.is_highlight());
    let room_name =
        room.cached_display_name().map(|name| name.to_string()).unwrap_or_else(|| room.room_id().to_string());
    let is_direct = room.is_direct().await.unwrap_or(false);

    let (sender, timestamp, event_id, text, kind) = match notification.event {
        RawAnySyncOrStrippedTimelineEvent::Sync(raw) => {
            let event = raw.deserialize().ok()?;
            let text = message_text(&event)?;
            (
                event.sender().to_owned(),
                Some(event.origin_server_ts()),
                Some(event.event_id().to_owned()),
                text,
                AlertKind::Message,
            )
        }
        RawAnySyncOrStrippedTimelineEvent::Stripped(raw) => {
            let event = raw.deserialize().ok()?;
            if event.state_key() != own_user.as_str() {
                return None;
            }
            (event.sender().to_owned(), None, None, None, AlertKind::Invite)
        }
    };
    if sender == own_user {
        return None;
    }
    if let Some(timestamp) = timestamp {
        let sent = UNIX_EPOCH + Duration::from_millis(timestamp.get().into());
        if SystemTime::now().duration_since(sent).is_ok_and(|age| age > MAX_AGE) {
            return None;
        }
    }
    let sender_name = match room.get_member_no_sync(&sender).await {
        Ok(Some(member)) => crate::rooms::member_name(&member),
        _ => None,
    }
    .unwrap_or_else(|| sender.localpart().to_owned());

    Some(Alert {
        room_id: room.room_id().to_owned(),
        event_id,
        room_name,
        sender_name,
        is_direct,
        is_highlight,
        text,
        kind,
    })
}

/// `None` for events that should not alert at all (edits, reactions, state);
/// `Some(None)` for messages whose content could not be read.
fn message_text(event: &AnySyncTimelineEvent) -> Option<Option<String>> {
    let AnySyncTimelineEvent::MessageLike(event) = event else { return None };
    let text = match event {
        AnySyncMessageLikeEvent::RoomMessage(message) => {
            let content = &message.as_original()?.content;
            if matches!(content.relates_to, Some(Relation::Replacement(_))) {
                return None;
            }
            match &content.msgtype {
                MessageType::Image(_) => "🖼 Photo".to_owned(),
                MessageType::Video(_) => "🎬 Video".to_owned(),
                MessageType::Audio(_) => "🎵 Audio".to_owned(),
                MessageType::File(file) => format!("📎 {}", file.filename()),
                MessageType::Location(_) => "📍 Location".to_owned(),
                MessageType::Emote(emote) => format!("* {}", emote.body),
                MessageType::VerificationRequest(_) => return None,
                other => crate::timeline::preview_body(other).lines().next().unwrap_or_default().to_owned(),
            }
        }
        AnySyncMessageLikeEvent::Sticker(_) => "Sticker".to_owned(),
        AnySyncMessageLikeEvent::UnstablePollStart(_) | AnySyncMessageLikeEvent::PollStart(_) => "📊 Poll".to_owned(),
        AnySyncMessageLikeEvent::RoomEncrypted(_) => return Some(None),
        _ => return None,
    };
    Some(Some(text))
}
