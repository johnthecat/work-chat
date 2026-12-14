//! A room's timeline as plain view-model values, plus sending.

use std::{collections::HashSet, path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result};
use eyeball_im::VectorDiff;
use futures_util::StreamExt as _;
use imbl::Vector;
use matrix_sdk::ruma::{
    events::{
        AnySyncStateEvent, AnySyncTimelineEvent, StateEventContentChange, SyncStateEvent,
        room::{
            history_visibility::HistoryVisibility, join_rules::JoinRule, member::MembershipChange as MemberEventChange,
        },
    },
    room_version_rules::RoomVersionRules,
};
use matrix_sdk::{
    Room,
    room::edit::EditedContent,
    ruma::{
        OwnedEventId, OwnedUserId, UserId,
        events::{
            Mentions,
            room::message::{FormattedBody, MessageFormat, MessageType, RoomMessageEventContentWithoutRelation},
        },
    },
};
use matrix_sdk_ui::timeline::{
    AnyOtherStateEventContentChange, EventSendState, EventTimelineItem, MembershipChange, MsgLikeKind, RoomExt as _,
    Timeline, TimelineDetails, TimelineEventItemId, TimelineFocus, TimelineItem, TimelineItemContent, TimelineItemKind,
    TimelineReadReceiptTracking, VirtualTimelineItem,
};
use serde::{Deserialize, Serialize};

use crate::{Feed, Session, activity::act, media::Media, rooms::profile_name};

/// One row of a room's timeline.
#[derive(Clone, Debug)]
pub enum TimelineEntry {
    DateDivider { timestamp: u64 },
    ReadMarker,
    TimelineStart,
    Event(Arc<EventEntry>),
}

impl TimelineEntry {
    pub fn as_event(&self) -> Option<&EventEntry> {
        match self {
            Self::Event(event) => Some(event),
            _ => None,
        }
    }
}

/// Identifies an event for actions (edit, react, delete), including local
/// echoes that have no event ID yet.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemId(TimelineEventItemId);

/// The event's ID, or for one not sent yet its transaction ID: for the log.
impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            TimelineEventItemId::EventId(id) => write!(f, "{id}"),
            TimelineEventItemId::TransactionId(id) => write!(f, "unsent {id}"),
        }
    }
}

/// A file to send: one on disk, or bytes from the clipboard.
#[derive(Clone, Debug)]
pub enum Upload {
    File(PathBuf),
    Data { bytes: Vec<u8>, filename: String },
}

#[derive(Clone, Debug)]
pub struct EventEntry {
    /// Stable across updates of the same item (local echo → remote event).
    pub key: String,
    pub item_id: ItemId,
    /// `None` for a local echo that hasn't reached the server.
    pub event_id: Option<OwnedEventId>,
    pub can_reply: bool,
    pub can_edit: bool,
    pub can_redact: bool,
    /// Set on a thread root: the replies are shown under it.
    pub thread: Option<ThreadSummary>,
    pub sender: OwnedUserId,
    pub sender_name: String,
    pub sender_avatar: Option<Media>,
    pub is_own: bool,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
    pub send_state: SendState,
    pub body: EventBody,
    pub reply_to: Option<ReplyPreview>,
    pub reactions: Vec<Reaction>,
    pub edited: bool,
    /// Other people whose read receipt is on this event (each person's
    /// receipt sits on the latest event they read).
    pub seen_by: Vec<OwnedUserId>,
    /// A warning about where the message came from, in an encrypted room:
    /// sent unencrypted, from an unverified session, and so on.
    pub shield: Option<Shield>,
    /// The AI agent that wrote it for its sender, by the message's own
    /// label ([`crate::agent_messages`]); the label is left out of `body`.
    pub agent: Option<String>,
}

/// Why a message in an encrypted room can't be fully trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shield {
    pub code: ShieldCode,
    /// Red: a real problem (not encrypted, sender mismatch, identity
    /// changed). Grey: only unconfirmed.
    pub red: bool,
}

/// What a [`Shield`] is about; the app words it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldCode {
    SentInClear,
    MismatchedSender,
    VerificationViolation,
    UnverifiedIdentity,
    UnsignedDevice,
    UnknownDevice,
    AuthenticityNotGuaranteed,
}

fn shield(event: &EventTimelineItem) -> Option<Shield> {
    // The demo server sends its encrypted rooms' messages in the clear.
    if cfg!(feature = "demo") {
        return None;
    }
    // A deleted message has nothing left to trust: the server strips its
    // content, encryption included, so it would always read "not encrypted".
    if event.content().is_redacted() {
        return None;
    }
    use matrix_sdk_ui::timeline::{TimelineEventShieldState as State, TimelineEventShieldStateCode as Code};
    let (red, code) = match event.get_shield(false) {
        State::Red { code } => (true, code),
        State::Grey { code } => (false, code),
        State::None => return None,
    };
    let code = match code {
        Code::SentInClear => ShieldCode::SentInClear,
        Code::MismatchedSender => ShieldCode::MismatchedSender,
        Code::VerificationViolation => ShieldCode::VerificationViolation,
        Code::UnverifiedIdentity => ShieldCode::UnverifiedIdentity,
        Code::UnsignedDevice => ShieldCode::UnsignedDevice,
        Code::UnknownDevice => ShieldCode::UnknownDevice,
        Code::AuthenticityNotGuaranteed => ShieldCode::AuthenticityNotGuaranteed,
    };
    Some(Shield { code, red })
}

impl EventEntry {
    /// Service messages (joins, renames, …) render centred, without a bubble.
    pub fn is_service(&self) -> bool {
        matches!(self.body, EventBody::Service(_))
    }

    /// The plain text of a text message, for copying and editing.
    pub fn text(&self) -> Option<&str> {
        match &self.body {
            EventBody::Text { body, .. } => Some(body),
            EventBody::Image(item) | EventBody::Video(item) | EventBody::File(item) => item.caption.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ThreadSummary {
    pub replies: u32,
    /// The newest reply, once loaded.
    pub latest: Option<ThreadLatest>,
}

#[derive(Clone, Debug)]
pub struct ThreadLatest {
    pub sender: OwnedUserId,
    pub sender_name: String,
    pub text: Summary,
    pub timestamp: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendState {
    Sending,
    Sent,
    Failed,
}

#[derive(Clone, Debug)]
pub enum TextKind {
    Normal,
    Notice,
    Emote,
}

#[derive(Clone, Debug)]
pub enum EventBody {
    Text {
        kind: TextKind,
        body: String,
        html: Option<String>,
    },
    Image(MediaItem),
    Video(MediaItem),
    Sticker(MediaItem),
    Audio(MediaItem),
    /// A voice message: the audio, and its loudness over time (0 to 1).
    Voice {
        item: MediaItem,
        waveform: Vec<f32>,
    },
    File(MediaItem),
    Redacted,
    /// This message cannot be decrypted, for the reason given.
    Undecryptable(Undecryptable),
    /// A centred service line, e.g. "Alice joined".
    Service(RoomChange),
    Poll(Poll),
    /// A shared location: what the sender wrote and a `geo:` URI.
    Location {
        description: String,
        geo_uri: String,
    },
    /// Someone sharing where they are for a while (MSC3489).
    LiveLocation(LiveLocation),
    /// A call was started in the room.
    Call(Call),
    /// Something the app can't show, summed up.
    Unsupported(Summary),
}

/// A call, as the room last told about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub video: bool,
    /// Still going: someone is in it.
    pub active: bool,
    /// How many people are in it now.
    pub members: usize,
    /// This user is in it (on any device).
    pub joined: bool,
    /// This user declined to join.
    pub declined: bool,
    /// An old-style 1:1 call (`m.call.invite`), which this app can't join.
    pub legacy: bool,
}

/// A live location share, as last heard.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveLocation {
    pub description: Option<String>,
    /// The latest position, a `geo:` URI; none until the first update.
    pub geo_uri: Option<String>,
    /// When the latest position was sent (ms since the epoch).
    pub updated: Option<u64>,
    /// Still sharing: not stopped, and not past `until`.
    pub live: bool,
    /// When the share ends (ms since the epoch).
    pub until: u64,
}

#[derive(Clone, Debug)]
pub struct Poll {
    pub question: String,
    pub answers: Vec<PollAnswer>,
    pub total_votes: usize,
    /// How many answers one person may pick.
    pub max_selections: usize,
    pub ended: bool,
    /// Results are visible while the poll runs (else only once it ends).
    pub disclosed: bool,
}

#[derive(Clone, Debug)]
pub struct PollAnswer {
    pub id: String,
    pub text: String,
    pub votes: usize,
    /// The user picked it.
    pub mine: bool,
}

fn poll(state: &matrix_sdk_ui::timeline::PollState, own: &OwnedUserId) -> Poll {
    use matrix_sdk::ruma::events::poll::start::PollKind;
    let results = state.results();
    let answers: Vec<PollAnswer> = results
        .answers
        .iter()
        .map(|answer| {
            let voters = results.votes.get(&answer.id);
            PollAnswer {
                id: answer.id.clone(),
                text: answer.text.clone(),
                votes: voters.map_or(0, Vec::len),
                mine: voters.is_some_and(|v| v.contains(own)),
            }
        })
        .collect();
    let mut voters: Vec<&OwnedUserId> = results.votes.values().flatten().collect();
    voters.sort();
    voters.dedup();
    Poll {
        question: results.question,
        answers,
        total_votes: voters.len(),
        max_selections: (results.max_selections as usize).max(1),
        ended: results.end_time.is_some(),
        disclosed: results.kind == PollKind::Disclosed,
    }
}

#[derive(Clone, Debug)]
pub struct MediaItem {
    pub media: Media,
    pub thumbnail: Option<Media>,
    pub filename: String,
    /// The file's type as the sender gave it (`image/png`).
    pub mimetype: Option<String>,
    pub caption: Option<String>,
    /// Pixel dimensions, when the sender included them.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size_bytes: Option<u64>,
    pub duration_secs: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ReplyPreview {
    pub event_id: OwnedEventId,
    /// `None` until the replied-to event has been loaded.
    pub sender_name: Option<String>,
    pub text: Option<Summary>,
    /// The replied-to event could not be loaded: deleted, or from before
    /// one could see the room.
    pub failed: bool,
}

#[derive(Clone, Debug)]
pub struct Reaction {
    pub key: String,
    pub count: usize,
    pub by_me: bool,
    /// Who reacted with it, and when (milliseconds since the Unix epoch).
    pub senders: Vec<(OwnedUserId, u64)>,
}

/// An open room timeline, or one thread of it. Dropping it stops live updates.
pub struct RoomTimeline {
    room: Room,
    context: Arc<ConvertContext>,
    thread_root: Option<OwnedEventId>,
    pub(crate) timeline: Arc<Timeline>,
}

/// What converting an item needs to know besides the item.
struct ConvertContext {
    own_user_id: OwnedUserId,
    /// Moderators may delete other people's messages.
    can_redact_others: bool,
}

impl Session {
    /// The room's main timeline. Thread replies are left out of it; each
    /// thread root carries a summary, and [`RoomTimeline::open_thread`]
    /// loads the replies.
    pub async fn open_timeline(&self, room_id: &matrix_sdk::ruma::RoomId) -> Result<RoomTimeline> {
        self.subscribe_to_room(room_id).await;
        let room = self.room(room_id)?;
        let timeline = room
            .timeline_builder()
            .with_focus(TimelineFocus::Live { hide_threaded_events: true })
            .event_filter(shown_in_timeline)
            .add_failed_to_parse(false)
            .track_read_marker_and_receipts(TimelineReadReceiptTracking::MessageLikeEvents)
            .build()
            .await
            .context("opening the room")?;
        let own_user_id = self.user_id();
        let can_redact_others =
            room.power_levels().await.is_ok_and(|levels| levels.user_can_redact_event_of_other(&own_user_id));
        Ok(RoomTimeline {
            room,
            context: Arc::new(ConvertContext { own_user_id, can_redact_others }),
            thread_root: None,
            timeline: Arc::new(timeline),
        })
    }
}

impl Session {
    /// A room's timeline around one message, with up to `context` events on
    /// each side; it pages both ways from there. A message in a thread
    /// opens that thread.
    pub async fn open_timeline_at(
        &self,
        room_id: &matrix_sdk::ruma::RoomId,
        event_id: OwnedEventId,
        context: u16,
    ) -> Result<RoomTimeline> {
        use matrix_sdk_ui::timeline::TimelineEventFocusThreadMode;
        let room = self.room(room_id)?;
        let timeline = room
            .timeline_builder()
            .with_focus(TimelineFocus::Event {
                target: event_id,
                num_context_events: context,
                thread_mode: TimelineEventFocusThreadMode::Automatic { hide_threaded_events: true },
            })
            .event_filter(shown_in_timeline)
            .add_failed_to_parse(false)
            .build()
            .await
            .context("loading the message")?;
        let own_user_id = self.user_id();
        let can_redact_others =
            room.power_levels().await.is_ok_and(|levels| levels.user_can_redact_event_of_other(&own_user_id));
        Ok(RoomTimeline {
            room,
            context: Arc::new(ConvertContext { own_user_id, can_redact_others }),
            thread_root: None,
            timeline: Arc::new(timeline),
        })
    }
}

impl RoomTimeline {
    pub fn room_id(&self) -> &matrix_sdk::ruma::RoomId {
        self.room.room_id()
    }

    /// The replies of the thread started by `root`. Sending on the returned
    /// timeline posts into the thread.
    pub async fn open_thread(&self, root: OwnedEventId) -> Result<RoomTimeline> {
        let timeline = self
            .room
            .timeline_builder()
            .with_focus(TimelineFocus::Thread { thread_id: root.clone() })
            .event_filter(shown_in_timeline)
            .add_failed_to_parse(false)
            .build()
            .await
            .context("opening the thread")?;
        Ok(RoomTimeline {
            room: self.room.clone(),
            context: self.context.clone(),
            thread_root: Some(root),
            timeline: Arc::new(timeline),
        })
    }

    pub fn thread_root(&self) -> Option<&OwnedEventId> {
        self.thread_root.as_ref()
    }

    /// Where an action happens, for the log: the room, and the thread.
    pub(crate) fn place(&self) -> String {
        match &self.thread_root {
            Some(root) => format!("room {}, thread {root}", self.room.room_id()),
            None => format!("room {}", self.room.room_id()),
        }
    }

    /// The current items and a feed of changes to them.
    pub async fn subscribe(&self) -> (Vector<TimelineEntry>, Feed<Vec<VectorDiff<TimelineEntry>>>) {
        let (items, stream) = self.timeline.subscribe().await;
        let own = self.context.clone();
        let initial: Vector<TimelineEntry> = items.iter().map(|item| convert(item, &own)).collect();
        let timeline = self.timeline.clone();
        let pending_replies: Vec<OwnedEventId> = items.iter().filter_map(unloaded_reply).collect();
        let feed = Feed::spawn(move |sender| async move {
            // The messages replied to that the timeline lacks are asked for
            // a few at a time, and no longer once the chat closes.
            let (wanted, unloaded) = tokio::sync::mpsc::unbounded_channel();
            let fetch = fetch_replies(&timeline, unloaded);
            let follow = async {
                let mut requested = HashSet::new();
                let mut want = |replies: Vec<OwnedEventId>| {
                    for event_id in replies {
                        if requested.insert(event_id.clone()) {
                            wanted.send(event_id).ok();
                        }
                    }
                };
                want(pending_replies);
                let mut stream = std::pin::pin!(stream);
                while let Some(diffs) = stream.next().await {
                    let mut replies = Vec::new();
                    let converted = diffs
                        .into_iter()
                        .map(|diff| {
                            diff.map(|item| {
                                replies.extend(unloaded_reply(&item));
                                convert(&item, &own)
                            })
                        })
                        .collect();
                    want(replies);
                    if sender.send(converted).is_err() {
                        break;
                    }
                }
            };
            tokio::select! {
                () = follow => {}
                () = fetch => {}
            }
        });
        (initial, feed)
    }

    /// The server's reply count for a thread. The SDK counts only replies it
    /// has stored, and decryption drops the count the server bundles with the
    /// root event, so read it from the raw event.
    pub async fn fetch_thread_count(&self, root: &OwnedEventId) -> Result<Option<u32>> {
        use matrix_sdk::ruma::api::client::room::get_room_event::v3::Request;

        #[derive(serde::Deserialize)]
        struct Root {
            unsigned: Unsigned,
        }
        #[derive(serde::Deserialize)]
        struct Unsigned {
            #[serde(rename = "m.relations")]
            relations: Relations,
        }
        #[derive(serde::Deserialize)]
        struct Relations {
            #[serde(rename = "m.thread")]
            thread: Thread,
        }
        #[derive(serde::Deserialize)]
        struct Thread {
            count: u32,
        }

        let request = Request::new(self.room.room_id().to_owned(), root.clone());
        let response = self.room.client().send(request).await.context("fetching thread root")?;
        Ok(response.event.deserialize_as_unchecked::<Root>().ok().map(|root| root.unsigned.relations.thread.count))
    }

    /// Send a file, with an optional caption, through the send queue (it
    /// shows up at once and uploads in the background).
    pub async fn send_attachment(
        &self,
        upload: Upload,
        caption: Option<String>,
        reply_to: Option<OwnedEventId>,
    ) -> Result<()> {
        let from = match &upload {
            Upload::File(_) => "a file",
            Upload::Data { .. } => "the clipboard",
        };
        let what = format!(
            "send file from {from}: caption {}, reply {}, {}",
            caption.is_some(),
            reply_to.is_some(),
            self.place()
        );
        act(what, self.send_upload(upload, caption, reply_to)).await
    }

    async fn send_upload(&self, upload: Upload, caption: Option<String>, reply_to: Option<OwnedEventId>) -> Result<()> {
        use matrix_sdk::attachment::{AttachmentInfo, BaseAudioInfo, BaseFileInfo, BaseImageInfo, BaseVideoInfo};
        use matrix_sdk::ruma::{UInt, events::room::message::TextMessageEventContent};
        use matrix_sdk_ui::timeline::{AttachmentConfig, AttachmentSource};

        let (bytes, filename) = match upload {
            Upload::File(path) => {
                let filename = path.file_name().and_then(|name| name.to_str()).unwrap_or("file").to_owned();
                // Not the path in the error: it names the user's files.
                let bytes = tokio::fs::read(&path).await.context("reading the file")?;
                (bytes, filename)
            }
            Upload::Data { bytes, filename } => (bytes, filename),
        };
        let mime = mime_guess::from_path(&filename).first_or_octet_stream();
        tracing::info!(target: crate::activity::TARGET, "the file: {mime}, {} bytes", bytes.len());
        let size = UInt::new(bytes.len() as u64);
        let info = match mime.type_() {
            mime_guess::mime::IMAGE => {
                let dims = imagesize::blob_size(&bytes).ok();
                AttachmentInfo::Image(BaseImageInfo {
                    width: dims.and_then(|d| UInt::new(d.width as u64)),
                    height: dims.and_then(|d| UInt::new(d.height as u64)),
                    size,
                    ..Default::default()
                })
            }
            mime_guess::mime::VIDEO => AttachmentInfo::Video(BaseVideoInfo { size, ..Default::default() }),
            mime_guess::mime::AUDIO => AttachmentInfo::Audio(BaseAudioInfo { size, ..Default::default() }),
            _ => AttachmentInfo::File(BaseFileInfo { size }),
        };
        let config = AttachmentConfig {
            info: Some(info),
            caption: caption.map(TextMessageEventContent::markdown),
            in_reply_to: reply_to,
            ..Default::default()
        };
        self.timeline
            .send_attachment(AttachmentSource::Data { bytes, filename }, mime, config)
            .use_send_queue()
            .await
            .context("sending the file")
    }

    /// Load older messages. Returns true once the start of the room is reached.
    pub async fn paginate_backwards(&self, count: u16) -> Result<bool> {
        self.timeline.paginate_backwards(count).await.context("loading older messages")
    }

    /// Load newer messages, on a timeline opened at a message. Returns true
    /// once the newest is reached (a live timeline always has it).
    pub async fn paginate_forwards(&self, count: u16) -> Result<bool> {
        self.timeline.paginate_forwards(count).await.context("loading newer messages")
    }

    /// Load what the message `event_id` replies to, when the timeline
    /// hasn't yet.
    pub async fn load_reply(&self, event_id: &matrix_sdk::ruma::EventId) -> Result<()> {
        self.timeline.fetch_details_for_event(event_id).await.context("loading the message replied to")
    }

    /// What the timeline holds now, oldest first, without following it.
    pub async fn entries(&self) -> Vec<TimelineEntry> {
        self.timeline.items().await.iter().map(|item| convert(item, &self.context)).collect()
    }

    /// Send a message, optionally as a reply; Markdown is converted to HTML.
    /// On a thread timeline the message goes into the thread. `mentions`
    /// are the people picked while typing, as `@Name` in `text`.
    pub async fn send_text(&self, text: &str, reply_to: Option<OwnedEventId>, mentions: &[Mention]) -> Result<()> {
        let what = format!(
            "send message: {} characters, {} mentions, reply {}, {}",
            text.chars().count(),
            mentions.len(),
            reply_to.is_some(),
            self.place()
        );
        act(what, async {
            let content = message_content(text, mentions);
            match reply_to {
                Some(event_id) => {
                    self.timeline.send_reply(content, event_id).await.context("sending the reply")?;
                }
                None => {
                    let content = content.with_relation(None);
                    self.timeline.send(content.into()).await.context("sending the message")?;
                }
            }
            Ok(())
        })
        .await
    }

    /// Send a copy of a message to another room. Messages from an
    /// encrypted room only go to encrypted rooms: a copy carries the text
    /// and the keys of its files, which would otherwise reach the server in
    /// the clear.
    pub async fn forward(&self, event_id: &matrix_sdk::ruma::EventId, to: &Room) -> Result<()> {
        let what = format!("forward {event_id}: from {} to room {}", self.place(), to.room_id());
        act(what, self.forward_to(event_id, to)).await
    }

    async fn forward_to(&self, event_id: &matrix_sdk::ruma::EventId, to: &Room) -> Result<()> {
        let item = self.timeline.item_by_event_id(event_id).await.context("the message is no longer loaded")?;
        let message = item.content().as_message().context("only messages can be forwarded")?;
        let from_encrypted = !matches!(
            self.room.latest_encryption_state().await.context("checking the room's encryption")?,
            matrix_sdk::EncryptionState::NotEncrypted
        );
        let to_encrypted = to.latest_encryption_state().await.context("checking the room's encryption")?.is_encrypted();
        anyhow::ensure!(
            !from_encrypted || to_encrypted,
            "messages from an encrypted chat can only be forwarded to encrypted chats"
        );
        let content = RoomMessageEventContentWithoutRelation::new(message.msgtype().clone()).with_relation(None);
        to.send_queue().send(content.into()).await.context("forwarding the message")?;
        Ok(())
    }

    /// Replace the text of one of our messages.
    pub async fn edit(&self, item: &ItemId, text: &str) -> Result<()> {
        act(format!("edit message {item}: {} characters, {}", text.chars().count(), self.place()), async {
            let content = RoomMessageEventContentWithoutRelation::text_markdown(text);
            self.timeline.edit(&item.0, EditedContent::RoomMessage(content)).await.context("editing the message")
        })
        .await
    }

    /// Add our reaction, or remove it if it's there.
    pub async fn toggle_reaction(&self, item: &ItemId, key: &str) -> Result<()> {
        act(format!("toggle reaction on {item}: {}", self.place()), async {
            self.timeline.toggle_reaction(&item.0, key).await.context("reacting")?;
            Ok(())
        })
        .await
    }

    /// Vote in a poll: `answers` replaces the user's earlier vote.
    pub async fn vote(&self, poll: &matrix_sdk::ruma::EventId, answers: Vec<String>) -> Result<()> {
        use matrix_sdk::ruma::events::poll::unstable_response::UnstablePollResponseEventContent;
        act(format!("vote in poll {poll}: {} answers, {}", answers.len(), self.place()), async {
            let content = UnstablePollResponseEventContent::new(answers, poll.to_owned());
            self.timeline.send(content.into()).await.context("voting")?;
            Ok(())
        })
        .await
    }

    /// Start a poll. `multiple`: people may pick several answers. `hidden`:
    /// results show only once the poll is ended, else as votes come in.
    pub async fn create_poll(&self, question: &str, answers: &[String], multiple: bool, hidden: bool) -> Result<()> {
        let what = format!(
            "start poll: {} options, multiple {multiple}, hidden results {hidden}, {}",
            answers.len(),
            self.place()
        );
        act(what, self.send_poll(question, answers, multiple, hidden)).await
    }

    async fn send_poll(&self, question: &str, answers: &[String], multiple: bool, hidden: bool) -> Result<()> {
        use matrix_sdk::ruma::events::poll::{
            start::PollKind,
            unstable_start::{
                NewUnstablePollStartEventContent, UnstablePollAnswer, UnstablePollAnswers,
                UnstablePollStartContentBlock, UnstablePollStartEventContent,
            },
        };
        let question = question.trim();
        anyhow::ensure!(!question.is_empty(), "the poll needs a question");
        let answers: Vec<UnstablePollAnswer> = answers
            .iter()
            .map(|answer| answer.trim())
            .filter(|answer| !answer.is_empty())
            .enumerate()
            .map(|(ix, text)| UnstablePollAnswer::new(format!("option-{ix}"), text))
            .collect();
        let count = answers.len();
        let answers =
            UnstablePollAnswers::try_from(answers).map_err(|_| anyhow::anyhow!("a poll needs 2 to 20 options"))?;
        let mut block = UnstablePollStartContentBlock::new(question, answers);
        block.kind = if hidden { PollKind::Undisclosed } else { PollKind::Disclosed };
        if multiple {
            block.max_selections = matrix_sdk::ruma::UInt::try_from(count).unwrap_or_default();
        }
        let fallback = format!("Poll: {question}");
        let content = UnstablePollStartEventContent::New(NewUnstablePollStartEventContent::plain_text(fallback, block));
        self.timeline.send(content.into()).await.context("sending the poll")?;
        Ok(())
    }

    /// End a poll the user started; its results then show to everyone.
    pub async fn end_poll(&self, poll: &matrix_sdk::ruma::EventId) -> Result<()> {
        use matrix_sdk::ruma::events::poll::unstable_end::UnstablePollEndEventContent;
        act(format!("end poll {poll}: {}", self.place()), async {
            let content = UnstablePollEndEventContent::new("The poll has ended.", poll.to_owned());
            self.timeline.send(content.into()).await.context("ending the poll")?;
            Ok(())
        })
        .await
    }

    /// Send again a message the server refused or that could not go out.
    pub async fn retry_send(&self, item: &ItemId) -> Result<()> {
        act(format!("send again {item}: {}", self.place()), async {
            self.timeline
                .retry_send(&item.0, matrix_sdk_ui::timeline::SendTarget::Event)
                .await
                .context("sending the message again")?;
            Ok(())
        })
        .await
    }

    /// Drop a message that hasn't gone out; nobody else ever sees it.
    pub async fn discard_unsent(&self, item: &ItemId) -> Result<()> {
        act(format!("discard unsent {item}: {}", self.place()), async {
            self.timeline
                .abort_send(&item.0, matrix_sdk_ui::timeline::SendTarget::Event)
                .await
                .context("discarding the message")?;
            Ok(())
        })
        .await
    }

    /// Delete a message for everyone.
    pub async fn redact(&self, item: &ItemId) -> Result<()> {
        act(format!("delete message {item}: {}", self.place()), async {
            self.timeline.redact(&item.0, None).await.context("deleting the message")
        })
        .await
    }

    /// Tell the server (and other devices) everything up to now has been
    /// read. On the main timeline that includes thread replies, which count
    /// toward the room's unread badge; on a thread, only that thread.
    /// Move the room's "unread messages" line past everything.
    pub async fn mark_fully_read(&self) {
        if let Err(error) = crate::actions::mark_fully_read(&self.room).await {
            tracing::debug!("could not move the read marker: {error:#}");
        }
    }

    pub async fn mark_as_read(&self) {
        use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
        let result = match self.thread_root {
            Some(_) => self.timeline.mark_as_read(ReceiptType::Read).await.map(|_| ()).map_err(Into::into),
            None => crate::actions::mark_all_read(&self.room).await,
        };
        if let Err(error) = result {
            tracing::debug!("could not send read receipt: {error:#}");
        }
    }
}

/// Fetch the messages that the replies `event_ids` quote, a few at a time.
async fn fetch_replies(timeline: &Timeline, event_ids: tokio::sync::mpsc::UnboundedReceiver<OwnedEventId>) {
    const AT_ONCE: usize = 4;
    futures_util::stream::unfold(event_ids, |mut ids| async move { Some((ids.recv().await?, ids)) })
        .for_each_concurrent(AT_ONCE, |event_id| async move {
            // Type-erased: the SDK's future is too deep for the compiler's
            // `Send` check nested in the feed.
            let _ = futures_util::FutureExt::boxed(timeline.fetch_details_for_event(&event_id)).await;
        })
        .await;
}

/// The reply in `item` whose quoted message isn't loaded yet: the reply's
/// own ID, which is what `fetch_details_for_event` takes.
fn unloaded_reply(item: &Arc<TimelineItem>) -> Option<OwnedEventId> {
    let event = item.as_event()?;
    let reply = event.content().as_msglike()?.in_reply_to.as_ref()?;
    matches!(reply.event, TimelineDetails::Unavailable).then(|| event.event_id()).flatten().map(ToOwned::to_owned)
}

/// The state events a chat shows, by type. The rest are left out: they
/// say nothing to people in the chat (call members joining device by
/// device, widgets, bridges, bots' settings) or have no words here.
const SHOWN_STATE_EVENTS: &[&str] = &[
    "m.room.member",
    "m.room.create",
    "m.room.name",
    "m.room.topic",
    "m.room.avatar",
    "m.room.encryption",
    "m.room.pinned_events",
    "m.room.power_levels",
    "m.room.join_rules",
    "m.room.history_visibility",
    "m.room.guest_access",
    "m.room.canonical_alias",
    "m.room.server_acl",
    "m.room.tombstone",
    "m.room.third_party_invite",
    "m.space.child",
    "m.space.parent",
    "m.policy.rule.user",
    "m.policy.rule.room",
    "m.policy.rule.server",
    // Live location: the shared location's card.
    "m.beacon_info",
    "org.matrix.msc3672.beacon_info",
];

/// Which events get a row in a chat: the SDK's choice, less state events
/// with nothing to tell (see [`SHOWN_STATE_EVENTS`]) and member events that
/// change nothing.
fn shown_in_timeline(event: &AnySyncTimelineEvent, rules: &RoomVersionRules) -> bool {
    if !matrix_sdk_ui::timeline::default_event_filter(event, rules) {
        return false;
    }
    let AnySyncTimelineEvent::State(state) = event else { return true };
    if let AnySyncStateEvent::RoomMember(SyncStateEvent::Original(member)) = state {
        return !matches!(
            member.membership_change(),
            MemberEventChange::None
                | MemberEventChange::Error
                | MemberEventChange::NotImplemented
                | MemberEventChange::ProfileChanged { displayname_change: None, avatar_url_change: None }
        );
    }
    SHOWN_STATE_EVENTS.contains(&state.event_type().to_string().as_str())
}

fn convert(item: &Arc<TimelineItem>, context: &ConvertContext) -> TimelineEntry {
    match item.kind() {
        TimelineItemKind::Virtual(VirtualTimelineItem::DateDivider(ts)) => {
            TimelineEntry::DateDivider { timestamp: ts.0.into() }
        }
        TimelineItemKind::Virtual(VirtualTimelineItem::ReadMarker) => TimelineEntry::ReadMarker,
        TimelineItemKind::Virtual(VirtualTimelineItem::TimelineStart) => TimelineEntry::TimelineStart,
        TimelineItemKind::Event(event) => {
            TimelineEntry::Event(Arc::new(convert_event(item.unique_id().0.clone(), event, context)))
        }
    }
}

fn convert_event(key: String, event: &EventTimelineItem, context: &ConvertContext) -> EventEntry {
    let own_user_id = &context.own_user_id;
    let sender = event.sender().to_owned();
    let sender_name = profile_name(event.sender_profile(), &sender);
    let sender_avatar = match event.sender_profile() {
        TimelineDetails::Ready(profile) => profile.avatar_url.clone().map(Media::from_mxc),
        _ => None,
    };
    let content = event.content();
    let msglike = content.as_msglike();
    let send_state = match event.send_state() {
        None | Some(EventSendState::Sent { .. }) => SendState::Sent,
        Some(EventSendState::NotSentYet { .. }) => SendState::Sending,
        Some(EventSendState::SendingFailed { .. }) => SendState::Failed,
    };
    let reply_to = msglike.and_then(|m| m.in_reply_to.as_ref()).map(|reply| match &reply.event {
        TimelineDetails::Ready(embedded) => {
            let name = profile_name(&embedded.sender_profile, &embedded.sender);
            ReplyPreview {
                event_id: reply.event_id.clone(),
                text: Some(content_summary(&embedded.content, Person::Named(name.clone()), None)),
                sender_name: Some(name),
                failed: false,
            }
        }
        details => ReplyPreview {
            event_id: reply.event_id.clone(),
            sender_name: None,
            text: None,
            failed: matches!(details, TimelineDetails::Error(_)),
        },
    });
    let reactions = event
        .reactions()
        .iter()
        .map(|(key, senders)| Reaction {
            key: key.clone(),
            count: senders.len(),
            by_me: senders.contains_key(own_user_id),
            senders: senders.iter().map(|(user, info)| (user.clone(), info.timestamp.0.into())).collect(),
        })
        .collect();
    let thread = msglike.and_then(|m| m.thread_summary.as_ref()).map(|summary| ThreadSummary {
        // Only the replies stored locally: 0 for a thread not opened here
        // yet. See `RoomTimeline::fetch_thread_count`.
        replies: summary.num_replies,
        latest: match &summary.latest_event {
            TimelineDetails::Ready(latest) => {
                let sender_name = profile_name(&latest.sender_profile, &latest.sender);
                Some(ThreadLatest {
                    sender: latest.sender.clone(),
                    text: content_summary(&latest.content, Person::Named(sender_name.clone()), None),
                    sender_name,
                    timestamp: latest.timestamp.0.into(),
                })
            }
            _ => None,
        },
    });
    let is_redacted = matches!(msglike.map(|m| &m.kind), Some(MsgLikeKind::Redacted));
    let is_message = msglike.is_some();
    let agent = event.original_json().and_then(crate::agent_messages::agent_of);
    let mut body = event_body(content, &sender_name, &context.own_user_id);
    if let (Some(agent), EventBody::Text { body, html, .. }) = (&agent, &mut body) {
        *body = crate::agent_messages::without_label(body, agent);
        *html = html.as_deref().map(|html| crate::agent_messages::html_without_label(html, agent));
    }
    EventEntry {
        key,
        item_id: ItemId(event.identifier()),
        event_id: event.event_id().map(ToOwned::to_owned),
        can_reply: event.can_be_replied_to(),
        can_edit: event.is_editable(),
        can_redact: is_message && !is_redacted && (event.is_own() || context.can_redact_others),
        thread,
        body,
        edited: content.as_message().is_some_and(|m| m.is_edited()),
        sender,
        sender_name,
        sender_avatar,
        is_own: event.is_own(),
        timestamp: event.timestamp().0.into(),
        send_state,
        reply_to,
        reactions,
        seen_by: event.read_receipts().keys().filter(|user| **user != context.own_user_id).cloned().collect(),
        shield: shield(event),
        agent,
    }
}

fn event_body(content: &TimelineItemContent, sender_name: &str, own: &OwnedUserId) -> EventBody {
    if let Some(change) = room_change(content, Person::Named(sender_name.to_owned()), None) {
        return EventBody::Service(change);
    }
    match content {
        TimelineItemContent::RtcNotification { call_intent, declined_by, active_call_info } => {
            let video = matches!(call_intent, Some(matrix_sdk::ruma::events::rtc::notification::CallIntent::Video));
            return EventBody::Call(Call {
                video,
                active: active_call_info.is_some(),
                members: active_call_info.as_ref().map_or(0, |info| info.active_members.len()),
                joined: active_call_info.as_ref().is_some_and(|info| info.is_joined),
                declined: declined_by.contains(own),
                legacy: false,
            });
        }
        TimelineItemContent::CallInvite => {
            return EventBody::Call(Call {
                video: false,
                active: false,
                members: 0,
                joined: false,
                declined: false,
                legacy: true,
            });
        }
        _ => {}
    }
    let Some(msglike) = content.as_msglike() else {
        return EventBody::Unsupported(content_summary(content, Person::Named(sender_name.to_owned()), None));
    };
    match &msglike.kind {
        MsgLikeKind::Message(message) => match message.msgtype() {
            MessageType::Text(text) => text_body(TextKind::Normal, &text.body, text.formatted.as_ref()),
            MessageType::Notice(text) => text_body(TextKind::Notice, &text.body, text.formatted.as_ref()),
            MessageType::Emote(text) => text_body(TextKind::Emote, &text.body, text.formatted.as_ref()),
            MessageType::Image(image) => {
                let info = image.info.as_deref();
                EventBody::Image(MediaItem {
                    media: Media::new(image.source.clone()),
                    thumbnail: info.and_then(|i| i.thumbnail_source.clone()).map(Media::new),
                    filename: image.filename().to_owned(),
                    mimetype: info.and_then(|i| i.mimetype.clone()),
                    caption: image.caption().map(ToOwned::to_owned),
                    width: info.and_then(|i| i.width).map(uint),
                    height: info.and_then(|i| i.height).map(uint),
                    size_bytes: info.and_then(|i| i.size).map(Into::into),
                    duration_secs: None,
                })
            }
            MessageType::Video(video) => {
                let info = video.info.as_deref();
                EventBody::Video(MediaItem {
                    media: Media::new(video.source.clone()),
                    thumbnail: info.and_then(|i| i.thumbnail_source.clone()).map(Media::new),
                    filename: video.filename().to_owned(),
                    mimetype: info.and_then(|i| i.mimetype.clone()),
                    caption: video.caption().map(ToOwned::to_owned),
                    width: info.and_then(|i| i.width).map(uint),
                    height: info.and_then(|i| i.height).map(uint),
                    size_bytes: info.and_then(|i| i.size).map(Into::into),
                    duration_secs: info.and_then(|i| i.duration).map(|d| d.as_secs()),
                })
            }
            MessageType::Audio(audio) => {
                let info = audio.info.as_deref();
                let item = MediaItem {
                    media: Media::new(audio.source.clone()),
                    thumbnail: None,
                    filename: audio.filename().to_owned(),
                    mimetype: info.and_then(|i| i.mimetype.clone()),
                    caption: audio.caption().map(ToOwned::to_owned),
                    width: None,
                    height: None,
                    size_bytes: info.and_then(|i| i.size).map(Into::into),
                    duration_secs: info
                        .and_then(|i| i.duration)
                        .or_else(|| audio.audio.as_ref().map(|a| a.duration))
                        .map(|d| d.as_secs()),
                };
                if audio.voice.is_some() {
                    let waveform = audio.audio.as_ref().map_or_default(|a| {
                        a.waveform
                            .iter()
                            .map(|v| f32::from(u16::try_from(u64::from(v.get())).unwrap_or(u16::MAX)) / 1024.0)
                            .map(|v| v.clamp(0.0, 1.0))
                            .collect()
                    });
                    EventBody::Voice { item, waveform }
                } else {
                    EventBody::Audio(item)
                }
            }
            MessageType::File(file) => {
                let info = file.info.as_deref();
                EventBody::File(MediaItem {
                    media: Media::new(file.source.clone()),
                    thumbnail: info.and_then(|i| i.thumbnail_source.clone()).map(Media::new),
                    filename: file.filename().to_owned(),
                    mimetype: info.and_then(|i| i.mimetype.clone()),
                    caption: file.caption().map(ToOwned::to_owned),
                    width: None,
                    height: None,
                    size_bytes: info.and_then(|i| i.size).map(Into::into),
                    duration_secs: None,
                })
            }
            MessageType::Location(location) => {
                EventBody::Location { description: location.body.clone(), geo_uri: location.geo_uri.clone() }
            }
            other => EventBody::Text { kind: TextKind::Normal, body: other.body().to_owned(), html: None },
        },
        MsgLikeKind::Poll(state) => EventBody::Poll(poll(state, own)),
        MsgLikeKind::LiveLocation(state) => live_location(state, sender_name),
        MsgLikeKind::Sticker(sticker) => {
            let content = sticker.content();
            EventBody::Sticker(MediaItem {
                media: Media::new(content.source.clone().into()),
                thumbnail: None,
                filename: content.body.clone(),
                mimetype: content.info.mimetype.clone(),
                caption: None,
                width: content.info.width.map(uint),
                height: content.info.height.map(uint),
                size_bytes: None,
                duration_secs: None,
            })
        }
        MsgLikeKind::Redacted => EventBody::Redacted,
        MsgLikeKind::UnableToDecrypt(message) => EventBody::Undecryptable(undecryptable(message)),
        _ => EventBody::Unsupported(content_summary(content, Person::Named(sender_name.to_owned()), None)),
    }
}

fn live_location(state: &matrix_sdk_ui::timeline::LiveLocationState, sender_name: &str) -> EventBody {
    let latest = state.latest_location();
    if !state.is_live() && latest.is_none() {
        // The event that ends a share gets its own item.
        return EventBody::Service(RoomChange::StoppedSharingLocation(Person::Named(sender_name.to_owned())));
    }
    let started: u64 = state.ts().get().into();
    EventBody::LiveLocation(LiveLocation {
        description: state.description().map(ToOwned::to_owned),
        geo_uri: latest.map(|location| location.geo_uri().to_owned()),
        updated: latest.map(|location| location.ts().get().into()),
        live: state.is_live(),
        until: started.saturating_add(u64::try_from(state.timeout().as_millis()).unwrap_or(u64::MAX)),
    })
}

fn text_body(
    kind: TextKind,
    body: &str,
    formatted: Option<&matrix_sdk::ruma::events::room::message::FormattedBody>,
) -> EventBody {
    let html = formatted.filter(|f| f.format == MessageFormat::Html).map(|f| f.body.clone());
    EventBody::Text { kind, body: body.to_owned(), html }
}

fn uint(value: matrix_sdk::ruma::UInt) -> u32 {
    u32::try_from(u64::from(value)).unwrap_or(u32::MAX)
}

/// A message's text for previews (chat list, notifications, pins). Other
/// apps keep a spoiler's text in the plain body; it is taken from the
/// formatted body instead, with each spoiler as [`SPOILER`].
pub(crate) fn preview_body(msgtype: &MessageType) -> String {
    let formatted = match msgtype {
        MessageType::Text(text) => text.formatted.as_ref(),
        MessageType::Notice(notice) => notice.formatted.as_ref(),
        MessageType::Emote(emote) => emote.formatted.as_ref(),
        _ => None,
    };
    match formatted.filter(|f| f.body.contains("data-mx-spoiler")) {
        Some(html) => html_without_spoilers(&html.body),
        None => msgtype.body().to_owned(),
    }
}

/// The text of HTML, spoilers replaced by [`SPOILER`] and line breaks kept.
fn html_without_spoilers(html: &str) -> String {
    let mut out = String::new();
    // How deep inside spans we are, and the depth a spoiler began at.
    let mut depth = 0usize;
    let mut hidden_at: Option<usize> = None;
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        if hidden_at.is_none() {
            out.push_str(&rest[..lt]);
        }
        let Some(gt) = rest[lt..].find('>').map(|i| lt + i) else {
            rest = "";
            break;
        };
        let tag = rest[lt + 1..gt].to_ascii_lowercase();
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        let closing = tag.starts_with('/');
        match (name.as_str(), closing) {
            ("span", false) => {
                depth += 1;
                if hidden_at.is_none() && tag.contains("data-mx-spoiler") {
                    hidden_at = Some(depth);
                    out.push(SPOILER);
                }
            }
            ("span", true) => {
                if hidden_at == Some(depth) {
                    hidden_at = None;
                }
                depth = depth.saturating_sub(1);
            }
            ("br" | "p" | "li" | "div" | "blockquote", _)
                if hidden_at.is_none() && !out.ends_with('\n') && !out.is_empty() =>
            {
                out.push('\n');
            }
            _ => {}
        }
        rest = &rest[gt + 1..];
    }
    if hidden_at.is_none() {
        out.push_str(rest);
    }
    out.trim()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// What a message is: its text (each spoiler as [`SPOILER`]), or what kind
/// of file it is. The one summary of the chat list, notifications and pins.
pub(crate) fn message_summary(msgtype: &MessageType) -> Summary {
    match msgtype {
        MessageType::Image(_) => Summary::Photo,
        MessageType::Video(_) => Summary::Video,
        MessageType::Audio(audio) if audio.voice.is_some() => Summary::Voice,
        MessageType::Audio(_) => Summary::Audio,
        MessageType::File(file) => Summary::File(file.filename().to_owned()),
        MessageType::Location(_) => Summary::Location,
        MessageType::Emote(_) => Summary::Emote(preview_body(msgtype)),
        other => Summary::Text(preview_body(other)),
    }
}

/// What an event straight from the server is, summed up as
/// [`content_summary`] sums up a timeline item; `None` for events that are
/// no message, such as reactions.
pub(crate) fn event_summary(event: &matrix_sdk::ruma::events::AnySyncMessageLikeEvent) -> Option<Summary> {
    use matrix_sdk::ruma::events::AnySyncMessageLikeEvent as Event;
    if event.original_content().is_none() {
        return Some(Summary::Deleted);
    }
    Some(match event {
        Event::RoomMessage(message) => message_summary(&message.as_original()?.content.msgtype),
        Event::Sticker(_) => Summary::Sticker,
        Event::UnstablePollStart(_) | Event::PollStart(_) => Summary::Poll,
        Event::RoomEncrypted(_) => Summary::Encrypted,
        _ => return None,
    })
}

/// A timeline item in a line. `sender` did it; `own`, when given, is the
/// user, who is then [`Person::You`] in room changes.
pub(crate) fn content_summary(content: &TimelineItemContent, sender: Person, own: Option<&UserId>) -> Summary {
    if let Some(change) = room_change(content, sender, own) {
        return Summary::Change(change);
    }
    if matches!(content, TimelineItemContent::RtcNotification { .. } | TimelineItemContent::CallInvite) {
        return Summary::Call;
    }
    let Some(msglike) = content.as_msglike() else { return Summary::UnsupportedEvent };
    match &msglike.kind {
        MsgLikeKind::Message(message) => message_summary(message.msgtype()).first_line(),
        MsgLikeKind::Sticker(_) => Summary::Sticker,
        MsgLikeKind::Poll(_) => Summary::Poll,
        MsgLikeKind::LiveLocation(state) => Summary::LiveLocation { live: state.is_live() },
        MsgLikeKind::Redacted => Summary::Deleted,
        MsgLikeKind::UnableToDecrypt(_) => Summary::Encrypted,
        _ => Summary::UnsupportedMessage,
    }
}

/// Stands for each hidden spoiler in a [`Summary`]'s text, for whoever
/// words it to put its own word there.
pub const SPOILER: char = '\u{e000}';

/// What a message or event is, in a line: for the chat list, replies,
/// threads, pins and notifications. The app words it in the user's
/// language, the MCP server in English for AI agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Summary {
    /// A message's text, each spoiler as [`SPOILER`].
    Text(String),
    /// An action ("/me waves"): the text after the sender's name.
    Emote(String),
    Photo,
    Video,
    Voice,
    Audio,
    /// A file, by name.
    File(String),
    Location,
    LiveLocation {
        live: bool,
    },
    Sticker,
    Poll,
    Call,
    Encrypted,
    Deleted,
    /// The user is invited to the room.
    Invitation,
    Change(RoomChange),
    UnsupportedMessage,
    UnsupportedEvent,
    /// A message that couldn't be loaded.
    Unavailable,
    /// A message with nothing more to say about it.
    Message,
}

impl Summary {
    /// Its words changed by `change`: the text, the action or the file name.
    pub fn map_text(self, change: impl FnOnce(&str) -> String) -> Self {
        match self {
            Self::Text(text) => Self::Text(change(&text)),
            Self::Emote(text) => Self::Emote(change(&text)),
            Self::File(name) => Self::File(change(&name)),
            other => other,
        }
    }

    /// Only the first line of its words.
    pub fn first_line(self) -> Self {
        self.map_text(|text| text.lines().next().unwrap_or_default().to_owned())
    }
}

/// Someone in a [`RoomChange`]: the user, or someone else by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Person {
    You,
    Named(String),
}

impl Person {
    fn new(name: String, user_id: &UserId, own: Option<&UserId>) -> Self {
        if own == Some(user_id) { Self::You } else { Self::Named(name) }
    }
}

/// A room event (a join, a rename, a new photo): who did what. The app
/// words it as a sentence, the MCP server in English for AI agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomChange {
    Joined(Person),
    Left(Person),
    Invited {
        by: Person,
        whom: Person,
    },
    Removed {
        by: Person,
        whom: Person,
    },
    Banned {
        by: Person,
        whom: Person,
    },
    Unbanned {
        by: Person,
        whom: Person,
    },
    DeclinedInvitation(Person),
    /// `by` took back `whom`'s invitation.
    WithdrewInvitation {
        by: Person,
        whom: Person,
    },
    AskedToJoin(Person),
    LetIn {
        by: Person,
        whom: Person,
    },
    NoLongerAsks(Person),
    /// `by` turned down `whom`'s request to join.
    DeclinedRequest {
        by: Person,
        whom: Person,
    },
    /// `who` (by their old name) took a new display name.
    NewName {
        who: Person,
        name: String,
    },
    RemovedName(Person),
    RemovedPhoto(Person),
    ChangedPhoto(Person),
    /// Their live location is no longer shared.
    StoppedSharingLocation(Person),
    /// The room turned on end-to-end encryption.
    Encrypted,
    /// `by` changed one of the room's settings.
    Room {
        by: Person,
        edit: RoomEdit,
    },
}

/// What a [`RoomChange::Room`] changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomEdit {
    Created,
    RemovedName,
    Renamed(String),
    ChangedName,
    RemovedTopic,
    ChangedTopic,
    RemovedPhoto,
    ChangedPhoto,
    Pinned,
    Unpinned,
    ChangedPins,
    ChangedPermissions,
    MadePublic,
    MadeInviteOnly,
    LetAsk,
    LetSpaceMembers,
    LetSpaceMembersAndAsk,
    ChangedJoinRule,
    HistoryToMembers,
    HistorySinceInvited,
    HistorySinceJoined,
    HistoryToAnyone,
    ChangedHistory,
    LetGuests,
    StoppedGuests,
    ChangedGuests,
    SetAddress(String),
    RemovedAddress,
    ChangedAddress,
    ChangedServers,
    Upgraded,
    /// Invited someone by email or the like, by the name given.
    InvitedByName(String),
    ChangedInvitation,
    RemovedRoomFromSpace,
    AddedRoomToSpace,
    RemovedFromSpace,
    AddedToSpace,
    ChangedBanList,
    /// Some other setting.
    ChangedSettings,
}

impl RoomChange {
    /// Which kind of room change it is, for the user to hide by kind.
    pub fn kind(&self) -> ChangeKind {
        match self {
            Self::Joined(_) | Self::Left(_) => ChangeKind::Joins,
            Self::Invited { .. }
            | Self::DeclinedInvitation(_)
            | Self::WithdrewInvitation { .. }
            | Self::AskedToJoin(_)
            | Self::LetIn { .. }
            | Self::NoLongerAsks(_)
            | Self::DeclinedRequest { .. } => ChangeKind::Invitations,
            Self::Removed { .. } | Self::Banned { .. } | Self::Unbanned { .. } => ChangeKind::Removals,
            Self::NewName { .. } | Self::RemovedName(_) | Self::RemovedPhoto(_) | Self::ChangedPhoto(_) => {
                ChangeKind::Profiles
            }
            Self::StoppedSharingLocation(_) => ChangeKind::LiveLocation,
            Self::Encrypted => ChangeKind::RoomSettings,
            Self::Room { edit, .. } => match edit {
                RoomEdit::RemovedName
                | RoomEdit::Renamed(_)
                | RoomEdit::ChangedName
                | RoomEdit::RemovedTopic
                | RoomEdit::ChangedTopic
                | RoomEdit::RemovedPhoto
                | RoomEdit::ChangedPhoto => ChangeKind::RoomDetails,
                RoomEdit::Pinned | RoomEdit::Unpinned | RoomEdit::ChangedPins => ChangeKind::Pins,
                RoomEdit::InvitedByName(_) | RoomEdit::ChangedInvitation => ChangeKind::Invitations,
                _ => ChangeKind::RoomSettings,
            },
        }
    }
}

/// The kinds of [`RoomChange`] the user can hide from their chats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// Someone joined or left.
    Joins,
    /// Invitations, and requests to join.
    Invitations,
    /// Someone was removed, banned or let back.
    Removals,
    /// Someone changed their name or photo.
    Profiles,
    /// The room's name, topic or photo changed.
    RoomDetails,
    /// Messages were pinned or unpinned.
    Pins,
    /// Any other room setting: access, history, permissions, encryption.
    RoomSettings,
    /// Someone stopped sharing their live location.
    LiveLocation,
}

impl ChangeKind {
    /// Every kind, in the order they are offered.
    pub const ALL: [Self; 8] = [
        Self::Joins,
        Self::Invitations,
        Self::Removals,
        Self::Profiles,
        Self::RoomDetails,
        Self::Pins,
        Self::RoomSettings,
        Self::LiveLocation,
    ];
}

/// A room event as a [`RoomChange`], or `None` for any other content.
/// `sender` did it; `own`, when given, is the user, who is then
/// [`Person::You`].
fn room_change(content: &TimelineItemContent, sender: Person, own: Option<&UserId>) -> Option<RoomChange> {
    let change = match content {
        TimelineItemContent::MembershipChange(change) => {
            let name = change.display_name().unwrap_or_else(|| short_id(change.user_id()));
            let whom = Person::new(name, change.user_id(), own);
            let by = sender;
            match change.change()? {
                MembershipChange::Joined | MembershipChange::InvitationAccepted => RoomChange::Joined(whom),
                MembershipChange::Left => RoomChange::Left(whom),
                MembershipChange::Invited => RoomChange::Invited { by, whom },
                MembershipChange::Kicked => RoomChange::Removed { by, whom },
                MembershipChange::Banned | MembershipChange::KickedAndBanned => RoomChange::Banned { by, whom },
                MembershipChange::Unbanned => RoomChange::Unbanned { by, whom },
                MembershipChange::InvitationRejected => RoomChange::DeclinedInvitation(whom),
                MembershipChange::InvitationRevoked => RoomChange::WithdrewInvitation { by, whom },
                MembershipChange::Knocked => RoomChange::AskedToJoin(whom),
                MembershipChange::KnockAccepted => RoomChange::LetIn { by, whom },
                MembershipChange::KnockRetracted => RoomChange::NoLongerAsks(whom),
                MembershipChange::KnockDenied => RoomChange::DeclinedRequest { by, whom },
                // Left out of the timeline (`shown_in_timeline`).
                MembershipChange::None | MembershipChange::Error | MembershipChange::NotImplemented => {
                    return None;
                }
            }
        }
        TimelineItemContent::ProfileChange(change) => {
            let who = Person::new(short_id(change.user_id()), change.user_id(), own);
            if let Some(names) = change.displayname_change() {
                match (&names.new, who) {
                    (Some(new), Person::Named(id)) => {
                        RoomChange::NewName { who: Person::Named(names.old.clone().unwrap_or(id)), name: new.clone() }
                    }
                    (Some(new), who) => RoomChange::NewName { who, name: new.clone() },
                    (None, who) => RoomChange::RemovedName(who),
                }
            } else if change.avatar_url_change().is_some_and(|avatar| avatar.new.is_none()) {
                RoomChange::RemovedPhoto(who)
            } else {
                RoomChange::ChangedPhoto(who)
            }
        }
        TimelineItemContent::OtherState(state)
            if matches!(state.content(), AnyOtherStateEventContentChange::RoomEncryption(_)) =>
        {
            RoomChange::Encrypted
        }
        TimelineItemContent::OtherState(state) => RoomChange::Room { by: sender, edit: room_edit(state.content()) },
        _ => return None,
    };
    Some(change)
}

/// What a change to the room's state did.
fn room_edit(content: &AnyOtherStateEventContentChange) -> RoomEdit {
    use AnyOtherStateEventContentChange as State;
    use StateEventContentChange::Original;
    match content {
        State::RoomCreate(_) => RoomEdit::Created,
        State::RoomName(Original { content, .. }) if content.name.trim().is_empty() => RoomEdit::RemovedName,
        State::RoomName(Original { content, .. }) => RoomEdit::Renamed(content.name.trim().to_owned()),
        State::RoomName(_) => RoomEdit::ChangedName,
        State::RoomTopic(Original { content, .. }) if content.topic.trim().is_empty() => RoomEdit::RemovedTopic,
        State::RoomTopic(_) => RoomEdit::ChangedTopic,
        State::RoomAvatar(Original { content, .. }) if content.url.is_none() => RoomEdit::RemovedPhoto,
        State::RoomAvatar(_) => RoomEdit::ChangedPhoto,
        State::RoomPinnedEvents(Original { content, prev_content }) => {
            let before = prev_content.as_ref().and_then(|prev| prev.pinned.as_ref()).map_or(0, Vec::len);
            match content.pinned.len().cmp(&before) {
                std::cmp::Ordering::Greater => RoomEdit::Pinned,
                std::cmp::Ordering::Less => RoomEdit::Unpinned,
                std::cmp::Ordering::Equal => RoomEdit::ChangedPins,
            }
        }
        State::RoomPinnedEvents(_) => RoomEdit::ChangedPins,
        State::RoomPowerLevels(_) => RoomEdit::ChangedPermissions,
        State::RoomJoinRules(Original { content, .. }) => match content.join_rule {
            JoinRule::Public => RoomEdit::MadePublic,
            JoinRule::Invite => RoomEdit::MadeInviteOnly,
            JoinRule::Knock => RoomEdit::LetAsk,
            JoinRule::Restricted(_) => RoomEdit::LetSpaceMembers,
            JoinRule::KnockRestricted(_) => RoomEdit::LetSpaceMembersAndAsk,
            _ => RoomEdit::ChangedJoinRule,
        },
        State::RoomJoinRules(_) => RoomEdit::ChangedJoinRule,
        State::RoomHistoryVisibility(Original { content, .. }) => match content.history_visibility {
            HistoryVisibility::Shared => RoomEdit::HistoryToMembers,
            HistoryVisibility::Invited => RoomEdit::HistorySinceInvited,
            HistoryVisibility::Joined => RoomEdit::HistorySinceJoined,
            HistoryVisibility::WorldReadable => RoomEdit::HistoryToAnyone,
            _ => RoomEdit::ChangedHistory,
        },
        State::RoomHistoryVisibility(_) => RoomEdit::ChangedHistory,
        State::RoomGuestAccess(Original { content, .. }) => match content.guest_access {
            matrix_sdk::ruma::events::room::guest_access::GuestAccess::CanJoin => RoomEdit::LetGuests,
            _ => RoomEdit::StoppedGuests,
        },
        State::RoomGuestAccess(_) => RoomEdit::ChangedGuests,
        State::RoomCanonicalAlias(Original { content, .. }) => match &content.alias {
            Some(alias) => RoomEdit::SetAddress(alias.to_string()),
            None => RoomEdit::RemovedAddress,
        },
        State::RoomCanonicalAlias(_) => RoomEdit::ChangedAddress,
        State::RoomServerAcl(_) => RoomEdit::ChangedServers,
        State::RoomTombstone(_) => RoomEdit::Upgraded,
        State::RoomThirdPartyInvite(Original { content, .. }) if !content.display_name.trim().is_empty() => {
            RoomEdit::InvitedByName(content.display_name.trim().to_owned())
        }
        State::RoomThirdPartyInvite(_) => RoomEdit::ChangedInvitation,
        State::SpaceChild(Original { content, .. }) if content.via.is_empty() => RoomEdit::RemovedRoomFromSpace,
        State::SpaceChild(_) => RoomEdit::AddedRoomToSpace,
        State::SpaceParent(Original { content, .. }) if content.via.is_empty() => RoomEdit::RemovedFromSpace,
        State::SpaceParent(_) => RoomEdit::AddedToSpace,
        State::PolicyRuleUser(_) | State::PolicyRuleRoom(_) | State::PolicyRuleServer(_) => RoomEdit::ChangedBanList,
        // Not shown (`shown_in_timeline`), or turning on encryption, which
        // `room_change` takes first; never the raw type if one slips by.
        _ => RoomEdit::ChangedSettings,
    }
}

fn short_id(user_id: &UserId) -> String {
    user_id.localpart().to_owned()
}

/// Someone picked from the member list while typing a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub name: String,
    pub user_id: OwnedUserId,
}

/// `||hidden||` spans of one line: (start, end) byte ranges including the bars.
fn spoiler_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("||").map(|i| from + i) {
        let after = open + 2;
        let Some(close) = text[after..].find("||").map(|i| after + i) else { break };
        let inner = &text[after..close];
        if inner.trim().is_empty() || inner.contains('\n') {
            // Not a spoiler; look again from the second bars.
            from = after;
            continue;
        }
        spans.push((open, close + 2));
        from = close + 2;
    }
    spans
}

/// Replace each `||x||` with `with(x)`.
fn replace_spoilers(text: &str, with: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in spoiler_spans(text) {
        out.push_str(&text[last..start]);
        out.push_str(&with(&text[start + 2..end - 2]));
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// The message for `text`: Markdown becomes HTML, and every `@Name` of a
/// picked mention becomes a link to the person (shown as a pill by other
/// clients) and notifies them.
fn message_content(text: &str, mentions: &[Mention]) -> RoomMessageEventContentWithoutRelation {
    let used: Vec<&Mention> = mentions.iter().filter(|m| text.contains(&format!("@{}", m.name))).collect();
    let spoilers = !spoiler_spans(text).is_empty();
    if used.is_empty() && !spoilers {
        return RoomMessageEventContentWithoutRelation::text_markdown(text);
    }
    // The plain body never carries a spoiler's text: it is what
    // notifications and clients without formatting show.
    let mut plain = replace_spoilers(text, |_| "[Spoiler]".to_owned());
    let mut markdown = replace_spoilers(text, |inner| format!("<span data-mx-spoiler>{inner}</span>"));
    // Longer names first, so "Ann Lee" is not taken for "Ann".
    let mut ordered = used.clone();
    ordered.sort_by_key(|m| std::cmp::Reverse(m.name.len()));
    for mention in &ordered {
        let token = format!("@{}", mention.name);
        plain = plain.replace(&token, &mention.name);
        let label = mention.name.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
        let link = format!("[{label}](https://matrix.to/#/{})", mention.user_id);
        markdown = markdown.replace(&token, &link);
    }
    let content = match FormattedBody::markdown(&markdown) {
        Some(html) => RoomMessageEventContentWithoutRelation::text_html(plain, html.body),
        None => RoomMessageEventContentWithoutRelation::text_plain(plain),
    };
    let mut ids: Vec<OwnedUserId> = used.iter().map(|m| m.user_id.clone()).collect();
    ids.dedup();
    content.add_mentions(Mentions::with_user_ids(ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_event(kind: &str, content: serde_json::Value, prev: Option<serde_json::Value>) -> AnySyncTimelineEvent {
        // Keyed by user for members, calls and live location; empty for the room's settings.
        let by_user = ["member", "beacon_info"].iter().any(|end| kind.ends_with(end));
        let key = if by_user { "@anna:example.org" } else { "" };
        let mut event = serde_json::json!({
            "type": kind, "state_key": key, "sender": "@anna:example.org",
            "event_id": "$1", "origin_server_ts": 1, "content": content,
        });
        if let Some(prev) = prev {
            event["unsigned"] = serde_json::json!({ "prev_content": prev });
        }
        serde_json::from_value(event).unwrap()
    }

    #[test]
    fn chats_show_only_state_with_something_to_tell() {
        let shown = |kind, content, prev| shown_in_timeline(&state_event(kind, content, prev), &RoomVersionRules::V11);
        let call = serde_json::json!({ "application": "m.call", "call_id": "", "scope": "m.room", "device_id": "D" });
        assert!(!shown("org.matrix.msc3401.call.member", call.clone(), None), "call members");
        assert!(!shown("m.call.member", call, None));
        assert!(!shown("im.vector.modular.widgets", serde_json::json!({ "type": "jitsi", "url": "https://x" }), None));
        assert!(!shown("io.element.functional_members", serde_json::json!({ "service_members": [] }), None));
        assert!(shown("m.room.name", serde_json::json!({ "name": "Ops" }), None));
        let live = serde_json::json!({ "live": true, "timeout": 60000, "org.matrix.msc3488.ts": 1 });
        assert!(shown("org.matrix.msc3672.beacon_info", live.clone(), None), "live location");
        assert!(shown("m.beacon_info", live, None));

        let joined = serde_json::json!({ "membership": "join", "displayname": "Anna" });
        assert!(shown("m.room.member", joined.clone(), None), "joined");
        assert!(!shown("m.room.member", joined.clone(), Some(joined.clone())), "no change");
        let renamed = serde_json::json!({ "membership": "join", "displayname": "Anna K" });
        assert!(shown("m.room.member", renamed, Some(joined)), "new name");
    }

    #[test]
    fn state_changes_read_as_sentences() {
        use AnyOtherStateEventContentChange as State;
        use matrix_sdk::ruma::events::room::{
            join_rules::RoomJoinRulesEventContent, name::RoomNameEventContent,
            pinned_events::RoomPinnedEventsEventContent,
        };
        fn original<C>(content: C) -> StateEventContentChange<C>
        where
            C: matrix_sdk::ruma::events::StaticStateEventContent + matrix_sdk::ruma::events::RedactContent,
        {
            StateEventContentChange::Original { content, prev_content: None }
        }
        let renamed = State::RoomName(original(RoomNameEventContent::new(" Ops ".into())));
        assert_eq!(room_edit(&renamed), RoomEdit::Renamed("Ops".into()));
        let invite_only = State::RoomJoinRules(original(RoomJoinRulesEventContent::new(JoinRule::Invite)));
        assert_eq!(room_edit(&invite_only), RoomEdit::MadeInviteOnly);
        let pinned = RoomPinnedEventsEventContent::new(vec![matrix_sdk::ruma::owned_event_id!("$a")]);
        assert_eq!(room_edit(&State::RoomPinnedEvents(original(pinned))), RoomEdit::Pinned);
        let custom: AnyOtherStateEventContentChange = State::_Custom { event_type: "org.example.x".into() };
        assert_eq!(room_edit(&custom), RoomEdit::ChangedSettings, "never the raw type");
    }

    #[test]
    fn spoilers_are_hidden_in_the_body() {
        let content = message_content("see ||the ending|| and a || b", &[]);
        assert_eq!(html(&content).as_deref(), Some("see <span data-mx-spoiler>the ending</span> and a || b"));
        assert_eq!(content.msgtype.body(), "see [Spoiler] and a || b");
        // Blank or across lines: not spoilers.
        assert!(spoiler_spans("|| ||").is_empty());
        assert!(spoiler_spans("||a\nb||").is_empty());
    }

    #[test]
    fn previews_hide_others_spoilers() {
        let content = RoomMessageEventContentWithoutRelation::text_html(
            "plot: the butler did it",
            "<p>plot: <span data-mx-spoiler=\"film\">the <b>butler</b> did it</span> &amp; more</p>",
        );
        assert_eq!(preview_body(&content.msgtype), format!("plot: {SPOILER} & more"));
        let plain = RoomMessageEventContentWithoutRelation::text_html("hi", "<b>hi</b>");
        assert_eq!(preview_body(&plain.msgtype), "hi");
    }

    #[test]
    fn a_voice_message_reads_the_same_everywhere() {
        let message = |json: serde_json::Value| serde_json::from_value::<MessageType>(json).unwrap();
        let voice = message(serde_json::json!({
            "msgtype": "m.audio", "body": "Voice message", "url": "mxc://a.b/c",
            "org.matrix.msc3245.voice": {},
        }));
        assert_eq!(message_summary(&voice), Summary::Voice);
        let song = message(serde_json::json!({ "msgtype": "m.audio", "body": "song.mp3", "url": "mxc://a.b/d" }));
        assert_eq!(message_summary(&song), Summary::Audio);
        // An emote's spoiler stays hidden too.
        let emote = message(serde_json::json!({
            "msgtype": "m.emote", "body": "hides the ending", "format": "org.matrix.custom.html",
            "formatted_body": "hides <span data-mx-spoiler>the ending</span>",
        }));
        assert_eq!(message_summary(&emote), Summary::Emote(format!("hides {SPOILER}")));
    }

    #[test]
    fn events_from_the_server_read_like_the_timeline() {
        let summary = |kind: &str, content: serde_json::Value| {
            let event = serde_json::json!({
                "type": kind, "event_id": "$1", "sender": "@a:b.c", "origin_server_ts": 1, "content": content,
            });
            event_summary(&serde_json::from_value(event).unwrap())
        };
        let voice = serde_json::json!({
            "msgtype": "m.audio", "body": "Voice message", "url": "mxc://a.b/c", "org.matrix.msc3245.voice": {},
        });
        assert_eq!(summary("m.room.message", voice), Some(Summary::Voice));
        let sticker = serde_json::json!({ "body": "cat", "url": "mxc://a.b/c", "info": {} });
        assert_eq!(summary("m.sticker", sticker), Some(Summary::Sticker));
        let encrypted = serde_json::json!({
            "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "x", "session_id": "s", "device_id": "D", "sender_key": "k",
        });
        assert_eq!(summary("m.room.encrypted", encrypted), Some(Summary::Encrypted));
        let deleted = serde_json::json!({
            "type": "m.room.message", "event_id": "$1", "sender": "@a:b.c", "origin_server_ts": 1, "content": {},
            "unsigned": { "redacted_because": {
                "type": "m.room.redaction", "event_id": "$2", "sender": "@a:b.c", "origin_server_ts": 2,
                "redacts": "$1", "content": {},
            } },
        });
        assert_eq!(event_summary(&serde_json::from_value(deleted).unwrap()), Some(Summary::Deleted));
        let reaction =
            serde_json::json!({ "m.relates_to": { "rel_type": "m.annotation", "event_id": "$0", "key": "👍" } });
        assert_eq!(summary("m.reaction", reaction), None);
    }

    fn mention(name: &str, id: &str) -> Mention {
        Mention { name: name.to_owned(), user_id: id.try_into().unwrap() }
    }

    fn html(content: &RoomMessageEventContentWithoutRelation) -> Option<String> {
        match &content.msgtype {
            MessageType::Text(text) => text.formatted.as_ref().map(|f| f.body.clone()),
            _ => None,
        }
    }

    #[test]
    fn plain_text_without_mentions() {
        let content = message_content("hello", &[]);
        assert_eq!(content.msgtype.body(), "hello");
        assert!(content.mentions.is_none());
    }

    #[test]
    fn mentions_become_links_and_notify() {
        let picked = [mention("Ann Lee", "@ann:example.org"), mention("Ann", "@a:example.org")];
        let content = message_content("hi @Ann Lee and @Ann", &picked);
        assert_eq!(content.msgtype.body(), "hi Ann Lee and Ann");
        let html = html(&content).unwrap();
        assert!(html.contains(r#"<a href="https://matrix.to/#/@ann:example.org">Ann Lee</a>"#), "{html}");
        assert!(html.contains(r#"<a href="https://matrix.to/#/@a:example.org">Ann</a>"#), "{html}");
        let ids = &content.mentions.as_ref().unwrap().user_ids;
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn removed_mentions_are_dropped() {
        let picked = [mention("Bob", "@bob:example.org")];
        let content = message_content("never mind", &picked);
        assert!(content.mentions.is_none());
    }
}

/// Why a message cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undecryptable {
    /// The key has not arrived yet; it may still come.
    Waiting,
    /// Sent before you joined, and the room does not share its history.
    BeforeJoined,
    /// Sent from a session its owner never verified, so it was refused.
    UnverifiedSender,
    /// The sender's identity changed after you had verified them.
    SenderChangedIdentity,
    /// The sender would not share the key with this unverified session.
    ThisSessionUnverified,
    /// Sent before this session existed, and there is no key backup.
    NoBackup,
}

fn undecryptable(message: &matrix_sdk_ui::timeline::EncryptedMessage) -> Undecryptable {
    use matrix_sdk_base::crypto::types::events::UtdCause;
    use matrix_sdk_ui::timeline::EncryptedMessage;
    let EncryptedMessage::MegolmV1AesSha2 { cause, .. } = message else {
        return Undecryptable::Waiting;
    };
    match cause {
        UtdCause::SentBeforeWeJoined => Undecryptable::BeforeJoined,
        UtdCause::UnsignedDevice | UtdCause::UnknownDevice => Undecryptable::UnverifiedSender,
        UtdCause::VerificationViolation => Undecryptable::SenderChangedIdentity,
        UtdCause::WithheldForUnverifiedOrInsecureDevice | UtdCause::HistoricalMessageAndDeviceIsUnverified => {
            Undecryptable::ThisSessionUnverified
        }
        UtdCause::HistoricalMessageAndBackupIsDisabled => Undecryptable::NoBackup,
        _ => Undecryptable::Waiting,
    }
}
