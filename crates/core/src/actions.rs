//! Things the user can do to a room from the chat list: read state, pinning,
//! notifications, membership.

use anyhow::{Context as _, Result};
use matrix_sdk::{
    Room,
    notification_settings::RoomNotificationMode,
    ruma::{RoomId, api::client::receipt::create_receipt::v3::ReceiptType, events::receipt::ReceiptThread},
};

use crate::{Session, activity::act};

impl Session {
    /// Marks everything in the room as read, thread replies included, and
    /// clears the "marked unread" flag.
    pub async fn mark_room_read(&self, room_id: &RoomId) -> Result<()> {
        act(format!("mark read: room {room_id}"), async {
            let room = self.room(room_id)?;
            mark_all_read(&room).await?;
            mark_fully_read(&room).await
        })
        .await
    }

    /// Flags the room as unread (MSC2867), shown as an unread dot until opened.
    pub async fn mark_room_unread(&self, room_id: &RoomId) -> Result<()> {
        act(format!("mark unread: room {room_id}"), async { Ok(self.room(room_id)?.set_unread_flag(true).await?) })
            .await
    }

    /// Pins the room to the top of the list (the `m.favourite` tag).
    pub async fn set_room_pinned(&self, room_id: &RoomId, pinned: bool) -> Result<()> {
        act(format!("pin chat ({pinned}): room {room_id}"), async {
            Ok(self.room(room_id)?.set_is_favourite(pinned, None).await?)
        })
        .await
    }

    /// Moves the room to the bottom of the list (the `m.lowpriority` tag).
    pub async fn set_room_low_priority(&self, room_id: &RoomId, low: bool) -> Result<()> {
        act(format!("low priority ({low}): room {room_id}"), async {
            Ok(self.room(room_id)?.set_is_low_priority(low, None).await?)
        })
        .await
    }

    pub async fn set_room_muted(&self, room_id: &RoomId, muted: bool) -> Result<()> {
        let mode = muted.then_some(RoomNotificationMode::Mute);
        act(format!("mute ({muted}): room {room_id}"), self.set_room_notifications(room_id, mode)).await
    }

    /// Notify only for mentions and keywords, or for everything again.
    pub async fn set_room_mentions_only(&self, room_id: &RoomId, on: bool) -> Result<()> {
        let mode = on.then_some(RoomNotificationMode::MentionsAndKeywordsOnly);
        act(format!("mentions only ({on}): room {room_id}"), self.set_room_notifications(room_id, mode)).await
    }

    /// `None` goes back to the account's default for this kind of room.
    async fn set_room_notifications(&self, room_id: &RoomId, mode: Option<RoomNotificationMode>) -> Result<()> {
        let room = self.room(room_id)?;
        let settings = self.client().notification_settings().await;
        if let Some(mode) = mode {
            settings.set_room_notification_mode(room_id, mode).await?;
        } else {
            let is_encrypted = room.encryption_state().is_encrypted();
            let is_one_to_one = room.active_members_count() == 2;
            settings.unmute_room(room_id, is_encrypted.into(), is_one_to_one.into()).await?;
        }
        // Refreshes the cached mode so the list shows the change right away.
        room.user_defined_notification_mode().await;
        Ok(())
    }

    /// Remove someone from the room; they can come back if the room allows.
    pub async fn remove_from_room(
        &self,
        room_id: &RoomId,
        user_id: &matrix_sdk::ruma::UserId,
        reason: Option<&str>,
    ) -> Result<()> {
        act(format!("remove from room: {user_id}, room {room_id}, reason given: {}", reason.is_some()), async {
            self.room(room_id)?.kick_user(user_id, reason).await.context("removing them")?;
            Ok(())
        })
        .await
    }

    /// Remove someone and keep them out.
    pub async fn ban(&self, room_id: &RoomId, user_id: &matrix_sdk::ruma::UserId, reason: Option<&str>) -> Result<()> {
        act(format!("ban: {user_id}, room {room_id}, reason given: {}", reason.is_some()), async {
            self.room(room_id)?.ban_user(user_id, reason).await.context("banning them")?;
            Ok(())
        })
        .await
    }

    /// Hide (or show again) everything from someone, in every room.
    pub async fn set_ignored(&self, user_id: &matrix_sdk::ruma::UserId, ignored: bool) -> Result<()> {
        act(format!("ignore ({ignored}): {user_id}"), async {
            let account = self.client().account();
            if ignored {
                account.ignore_user(user_id).await.context("ignoring them")?;
            } else {
                account.unignore_user(user_id).await.context("showing them again")?;
            }
            Ok(())
        })
        .await
    }

    /// Leaves a joined room, or declines an invitation.
    pub async fn leave_room(&self, room_id: &RoomId) -> Result<()> {
        act(format!("leave: room {room_id}"), async { Ok(self.room(room_id)?.leave().await?) }).await
    }

    /// Accepts an invitation.
    pub async fn join_room(&self, room_id: &RoomId) -> Result<()> {
        act(format!("accept invitation: room {room_id}"), async { Ok(self.room(room_id)?.join().await?) }).await
    }

    /// A `https://matrix.to/#/…` link to the room.
    pub async fn room_link(&self, room_id: &RoomId) -> Result<String> {
        Ok(self.room(room_id)?.matrix_to_permalink().await?.to_string())
    }
}

/// The newest event of the room we have.
async fn latest_event(room: &Room) -> Result<Option<matrix_sdk::ruma::OwnedEventId>> {
    let client = room.client();
    let cache = client.event_cache().context("the event cache is not running")?;
    let (events, _handles) = cache.room(room.room_id()).await?;
    Ok(events.rfind_map_event_in_memory_by(|event| event.event_id().map(ToOwned::to_owned)).await?)
}

/// Move the "unread messages" line past everything. Done when leaving a
/// chat, so the line stays put while the chat is open.
pub(crate) async fn mark_fully_read(room: &Room) -> Result<()> {
    if let Some(latest) = latest_event(room).await? {
        room.send_single_receipt(ReceiptType::FullyRead, ReceiptThread::Unthreaded, latest).await?;
    }
    Ok(())
}

/// Send an unthreaded read receipt (it covers every thread) on the newest
/// event the client has for the room, unless ours is already there.
pub(crate) async fn mark_all_read(room: &Room) -> Result<()> {
    let client = room.client();
    let own_user = client.user_id().context("not signed in")?;
    if let Some(latest) = latest_event(room).await? {
        let current = room
            .load_user_receipt(
                matrix_sdk::ruma::events::receipt::ReceiptType::Read,
                &ReceiptThread::Unthreaded,
                own_user,
            )
            .await?
            .map(|(event_id, _)| event_id);
        tracing::debug!(room = %room.room_id(), ?latest, ?current, "mark all read");
        if current.as_ref() != Some(&latest) {
            room.send_single_receipt(ReceiptType::Read, ReceiptThread::Unthreaded, latest).await?;
        } else if room.num_unread_messages() > 0 || room.num_unread_notifications() > 0 {
            // Our receipt is already there but the count the SDK keeps is
            // stale: it only recounts when a receipt arrives. A private
            // receipt comes back to us alone and makes it recount.
            room.send_single_receipt(ReceiptType::ReadPrivate, ReceiptThread::Unthreaded, latest).await?;
        }
    }
    if room.is_marked_unread() {
        room.set_unread_flag(false).await?;
    }
    Ok(())
}

impl Session {
    /// Loads a little history for a room whose newest synced events are all
    /// hidden ones (membership changes, …), so its list entry gets a preview.
    pub async fn load_room_preview(&self, room_id: &RoomId) -> Result<()> {
        // Many rooms can lack a preview at once; don't flood the server.
        static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = LIMIT.acquire().await?;
        let cache = self.client().event_cache().context("the event cache is not running")?;
        let (room, _handles) = cache.room(room_id).await?;
        // Subscribed while paging, so the SDK lets go of the loaded events
        // once done (it shrinks a room's events in memory when its last
        // subscriber leaves); the list keeps only the preview.
        let (_, _subscriber) = room.subscribe().await?;
        room.pagination().run_backwards_until(20).await?;
        Ok(())
    }

    /// Words that alert like a mention when a message contains them.
    pub async fn alert_keywords(&self) -> Vec<String> {
        self.client().notification_settings().await.enabled_keywords().await.into_iter().collect()
    }

    /// Replace the alert keywords with `keywords` (blank ones are dropped).
    pub async fn set_alert_keywords(&self, keywords: &[String]) -> Result<()> {
        act(format!("set alert keywords: {} of them", keywords.len()), async {
            let settings = self.client().notification_settings().await;
            let current = settings.enabled_keywords().await;
            let wanted: Vec<String> = keywords
                .iter()
                .map(|keyword| keyword.trim().to_owned())
                .filter(|keyword| !keyword.is_empty())
                .collect();
            for old in current.iter().filter(|old| !wanted.contains(old)) {
                settings.remove_keyword(old).await.context("removing a keyword")?;
            }
            for new in wanted.into_iter().filter(|new| !current.contains(new)) {
                settings.add_keyword(new).await.context("adding a keyword")?;
            }
            Ok(())
        })
        .await
    }
}
