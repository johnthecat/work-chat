//! A room's threads, newest activity first, as the server lists them.

use anyhow::{Context as _, Result};
use matrix_sdk::{
    room::ListThreadsOptions,
    ruma::{EventId, OwnedEventId, OwnedUserId, RoomId, UInt},
};

use crate::Session;

/// One thread: its first message and how far it has gone.
#[derive(Clone, Debug)]
pub struct ThreadInfo {
    pub root: OwnedEventId,
    pub sender_id: OwnedUserId,
    pub sender_name: String,
    pub sender_avatar: Option<crate::media::Media>,
    pub text: crate::timeline::Summary,
    pub replies: u32,
    /// When the thread last moved, in milliseconds since the Unix epoch.
    pub last_activity: u64,
}

/// One page of threads, and where the next starts.
#[derive(Clone, Debug, Default)]
pub struct ThreadPage {
    pub threads: Vec<ThreadInfo>,
    pub next: Option<String>,
}

const PAGE: u32 = 30;

impl Session {
    /// The thread a message is a reply in, if any: links and pins name
    /// only the message, but a thread reply shows under its root.
    pub async fn thread_root(&self, room_id: &RoomId, event_id: &EventId) -> Result<Option<OwnedEventId>> {
        let room = self.room(room_id)?;
        let event = room.load_or_fetch_event(event_id, None).await.context("loading the message")?;
        Ok(matrix_sdk::serde_helpers::extract_thread_root(event.raw()))
    }

    /// The room's threads, newest activity first. Pass the last page's
    /// `next` to continue.
    pub async fn threads(&self, room_id: &RoomId, from: Option<String>) -> Result<ThreadPage> {
        let room = self.room(room_id)?;
        let options = ListThreadsOptions { from, limit: Some(UInt::from(PAGE)), ..Default::default() };
        let roots = room.list_threads(options).await.context("loading the threads")?;
        let mut threads = Vec::with_capacity(roots.chunk.len());
        for event in &roots.chunk {
            let Some(root) = event.event_id() else { continue };
            let Some((sender_id, text)) = crate::pins::summarize(event) else { continue };
            let (replies, last_activity) = match event.thread_summary_with_latest_event() {
                Some((summary, latest)) => (summary.num_replies, timestamp(&latest)),
                None => (0, None),
            };
            let member = room.get_member_no_sync(&sender_id).await.ok().flatten();
            threads.push(ThreadInfo {
                root: root.to_owned(),
                sender_name: member
                    .as_ref()
                    .and_then(crate::rooms::member_name)
                    .unwrap_or_else(|| sender_id.to_string()),
                sender_avatar: member
                    .as_ref()
                    .and_then(|member| member.avatar_url())
                    .map(|uri| crate::media::Media::from_mxc(uri.to_owned())),
                sender_id,
                text,
                replies,
                last_activity: last_activity.or_else(|| timestamp(event)).unwrap_or_default(),
            });
        }
        Ok(ThreadPage { threads, next: roots.prev_batch_token })
    }
}

fn timestamp(event: &matrix_sdk::deserialized_responses::TimelineEvent) -> Option<u64> {
    event
        .raw()
        .get_field::<matrix_sdk::ruma::MilliSecondsSinceUnixEpoch>("origin_server_ts")
        .ok()
        .flatten()
        .map(|ts| ts.0.into())
}

/// One version of an edited message.
#[derive(Clone, Debug)]
pub struct MessageVersion {
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
}

impl Session {
    /// Every version of a message, oldest first: the original, then each
    /// edit its sender made. Edits by anyone else are not real edits and are
    /// left out.
    pub async fn edit_history(
        &self,
        room_id: &RoomId,
        event_id: &matrix_sdk::ruma::EventId,
    ) -> Result<Vec<MessageVersion>> {
        use matrix_sdk::{
            room::{IncludeRelations, RelationsOptions},
            ruma::events::relation::RelationType,
        };
        let room = self.room(room_id)?;
        let original = room.load_or_fetch_event(event_id, None).await.context("loading the message")?;
        let (author, first) = version_of(&original, false).context("this message has no text")?;
        let mut versions = vec![first];
        let mut from = None;
        // A few pages: messages are rarely edited more than a handful of times.
        for _ in 0..5 {
            let options = RelationsOptions {
                from: from.take(),
                include_relations: IncludeRelations::RelationsOfType(RelationType::Replacement),
                limit: Some(UInt::from(50u32)),
                ..Default::default()
            };
            let page = room.relations(event_id.to_owned(), options).await.context("loading the edits")?;
            versions.extend(
                page.chunk
                    .iter()
                    .filter_map(|edit| version_of(edit, true))
                    .filter(|(sender, _)| *sender == author)
                    .map(|(_, version)| version),
            );
            match page.next_batch_token {
                Some(next) => from = Some(next),
                None => break,
            }
        }
        versions[1..].sort_by_key(|version| version.timestamp);
        Ok(versions)
    }
}

/// The sender and text of a message, or of the new text an edit carries.
fn version_of(
    event: &matrix_sdk::deserialized_responses::TimelineEvent,
    edit: bool,
) -> Option<(OwnedUserId, MessageVersion)> {
    use matrix_sdk::ruma::events::{
        AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent, room::message::Relation,
    };
    let AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(SyncMessageLikeEvent::Original(
        message,
    ))) = event.raw().deserialize().ok()?
    else {
        return None;
    };
    let body = if edit {
        match &message.content.relates_to {
            Some(Relation::Replacement(replacement)) => replacement.new_content.msgtype.body().to_owned(),
            _ => return None,
        }
    } else {
        message.content.msgtype.body().to_owned()
    };
    Some((message.sender, MessageVersion { text: body, timestamp: message.origin_server_ts.0.into() }))
}
