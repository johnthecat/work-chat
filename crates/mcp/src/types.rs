//! What the tools take and return. The JSON schemas agents see are derived
//! from these types, and their doc comments become the descriptions.
//!
//! Rooms, people and messages are named by Matrix links
//! (`https://matrix.to/#/…`); every result carries one, and every input
//! that names something takes one back (or a `matrix:` URI or bare ID).
//! Optional fields are always present, as `null` when empty. Times are
//! RFC 3339 in the computer's time zone.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// Inputs.

/// No arguments.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoInput {}

/// Text to look for, and how many results to return.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    /// Text to look for (case doesn't matter).
    #[schemars(length(min = 1, max = 200))]
    pub query: String,
    /// Most results to return: 1 to 50, 10 when left out.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoomFilter {
    /// Every room the user is in or invited to.
    All,
    /// Rooms with unread messages, or marked unread.
    Unread,
    /// Rooms where the user is mentioned in an unread message.
    Mentions,
    /// Invitations.
    Invites,
    /// Direct chats.
    Direct,
    /// Group chats.
    Groups,
    /// Spaces.
    Spaces,
    /// Rooms marked as favourites.
    Favourites,
    /// Rooms marked as low priority.
    LowPriority,
}

/// Which rooms to list, a page at a time.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRoomsInput {
    /// Which rooms; `all` when left out.
    pub filter: Option<RoomFilter>,
    /// Only rooms in this space (and its sub-spaces): its Matrix link or ID.
    pub space: Option<String>,
    /// Most rooms to return: 1 to 200, 50 when left out.
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u32>,
    /// Rooms to skip, for the next page: the previous result's `next_offset`.
    pub offset: Option<u32>,
}

/// A room.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomInput {
    /// The room's Matrix link (https://matrix.to/#/!id:server or #alias:server), or its ID or address.
    pub room: String,
}

/// A room's members.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MembersInput {
    /// The room's Matrix link, ID or address.
    pub room: String,
    /// Only members whose name or Matrix ID contains this.
    pub query: Option<String>,
    /// Most members to return: 1 to 1000, 200 when left out.
    #[schemars(range(min = 1, max = 1000))]
    pub limit: Option<u32>,
}

/// A person.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UserInput {
    /// Their Matrix link (https://matrix.to/#/@name:server) or ID.
    pub user: String,
    /// A room, to also get their name and role there: its Matrix link, ID or address.
    pub room: Option<String>,
}

/// Messages of a room, a page at a time.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadMessagesInput {
    /// The room's Matrix link, ID or address; the newest messages. Or a message's link
    /// (https://matrix.to/#/!room:server/$event): the messages around it.
    pub room: String,
    /// Messages older than this one: an event ID, such as the previous page's `older`.
    pub before: Option<String>,
    /// Messages newer than this one: an event ID, such as the previous page's `newer`.
    pub after: Option<String>,
    /// Most messages to return: 1 to 100, 30 when left out.
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    /// Also return room events (joins, leaves, renames and the like); false when left out.
    pub include_events: Option<bool>,
}

/// A thread's messages, a page at a time.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadThreadInput {
    /// The link of the thread's first message, or of any reply in it.
    pub message: String,
    /// Replies older than this one: an event ID, such as the previous page's `older`.
    pub before: Option<String>,
    /// Most messages to return: 1 to 100, 30 when left out.
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
}

/// A room's threads, a page at a time.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListThreadsInput {
    /// The room's Matrix link, ID or address.
    pub room: String,
    /// Where the page starts: the previous result's `cursor`.
    pub cursor: Option<String>,
}

/// A message.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MessageInput {
    /// The message's Matrix link: https://matrix.to/#/!room:server/$event (or a matrix: URI).
    pub message: String,
}

/// Messages to find.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchMessagesInput {
    /// Words the messages contain, all of them; the last one may be the start of a word.
    #[schemars(length(min = 1, max = 200))]
    pub query: String,
    /// Only this room: its Matrix link, ID or address. Every room the user is in when left out.
    pub room: Option<String>,
    /// Most results to return: 1 to 50, 20 when left out.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<u32>,
}

/// Public rooms to find.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublicRoomsInput {
    /// Text in the room's name, address or topic; every public room when left out or empty.
    #[schemars(length(max = 200))]
    pub query: Option<String>,
    /// Most rooms to return: 1 to 50, 20 when left out.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<u32>,
}

/// A message's file.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachmentInput {
    /// The link of a message with a file, image, video, audio or sticker.
    pub message: String,
    /// The image's or video's thumbnail instead of the file; false when left out.
    pub thumbnail: Option<bool>,
}

/// Something to show.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenInput {
    /// Matrix link (https://matrix.to/#/...) or matrix: URI of a room, a message or a person.
    #[schemars(length(min = 1))]
    pub link: String,
}

/// A message to send.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendMessageInput {
    /// The room: its Matrix link, ID or address; the user must be in it. Or a person: their Matrix link
    /// (https://matrix.to/#/@name:server) or ID, for the direct chat with them, created if there is none.
    #[schemars(length(min = 1))]
    pub room: String,
    /// The message, in Markdown. Your name is put in front of it for everyone to see.
    #[schemars(length(min = 1, max = 10000))]
    pub text: String,
    /// A message of the room to answer: its link or event ID. A reply to a message in a thread stays in
    /// that thread.
    pub reply_to: Option<String>,
    /// Post into `reply_to`'s thread (starting one if it has none) as a plain message of it, not as a
    /// reply. False when left out.
    pub in_thread: Option<bool>,
}

/// A call to start or join.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartCallInput {
    /// Whom to call: a person's Matrix link (https://matrix.to/#/@name:server) or ID, for a call in the
    /// direct chat with them, created if there is none. Or a room's link, ID or address, to call everyone in it.
    #[schemars(length(min = 1))]
    pub room: String,
}

// Results.

/// The signed-in user.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CurrentUserResult {
    pub user: CurrentUser,
}

/// The signed-in user.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct CurrentUser {
    /// Matrix ID, `@name:server`.
    pub user_id: String,
    /// Display name, without the status.
    pub display_name: Option<String>,
    /// The status kept in the display name ("Anna | OOO" gives "OOO").
    pub status: Option<String>,
    /// Homeserver URL.
    pub homeserver: String,
    /// This session's device ID.
    pub device_id: Option<String>,
    /// Matrix link to the user.
    pub link: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoomKind {
    Direct,
    Group,
    Space,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Membership {
    Joined,
    Invited,
}

/// Rooms found.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoomsResult {
    pub rooms: Vec<Room>,
}

/// One page of rooms.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoomList {
    /// Most recently active first.
    pub rooms: Vec<Room>,
    /// How many rooms match, on all pages.
    pub total: u32,
    /// The `offset` of the next page; null on the last.
    pub next_offset: Option<u32>,
}

/// A room the user is in or is invited to.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Room {
    /// Room ID, `!id:server`.
    pub room_id: String,
    /// Display name; the room ID if it has none.
    pub name: String,
    pub kind: RoomKind,
    pub membership: Membership,
    /// For a direct chat, the other person's Matrix ID.
    pub direct_user: Option<String>,
    /// Main address, `#name:server`.
    pub alias: Option<String>,
    /// Topic, cut at 500 characters.
    pub topic: Option<String>,
    /// Joined members.
    pub members: u64,
    /// End-to-end encrypted.
    pub encrypted: bool,
    /// Unread messages.
    pub unread: u64,
    /// Unread mentions of the user.
    pub mentions: u64,
    /// The user marked it unread.
    pub marked_unread: bool,
    /// The user marked it a favourite.
    pub favourite: bool,
    /// The user marked it low priority.
    pub low_priority: bool,
    /// When something last happened in it, as far as known.
    pub last_activity: Option<String>,
    /// Matrix link: by address when the room has one, else by ID.
    pub link: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Only people who are invited.
    Invite,
    /// Anyone may ask to join; members let them in.
    Knock,
    /// Members of the spaces in `access_spaces` may join.
    SpaceMembers,
    /// Anyone who finds it may join.
    Public,
    /// Another rule.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoryVisibility {
    /// Members see messages from when they were invited.
    SinceInvited,
    /// Members see messages from when they joined.
    SinceJoined,
    /// Members see all messages.
    Members,
    /// Anyone sees all messages, without joining.
    Anyone,
}

/// Everything about a room.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoomDetails {
    pub room: Room,
    /// Who may join; null when unknown (an invitation).
    pub access: Option<Access>,
    /// For `space_members` access, the spaces' IDs.
    pub access_spaces: Vec<String>,
    /// Who can read the history; null when unknown (an invitation).
    pub history_visibility: Option<HistoryVisibility>,
    /// The spaces the room is in.
    pub spaces: Vec<SpaceRef>,
    /// The user's power level in the room (100 admin, 50 moderator, 0 member).
    pub power_level: Option<i64>,
    /// Pinned messages.
    pub pinned_messages: u32,
    /// For an invitation, who sent it.
    pub invited_by: Option<String>,
    /// The room's photo, as an `mxc://` URI.
    pub avatar: Option<String>,
}

/// A space a room is in.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SpaceRef {
    pub room_id: String,
    pub name: String,
    pub link: String,
}

/// A room's members.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MembersResult {
    pub room_id: String,
    /// Members matching the query, on all pages; the list holds the first `limit`.
    pub total: u32,
    /// Moderators first, then by name.
    pub members: Vec<Member>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Power level 100 or more.
    Admin,
    /// Power level 50 to 99.
    Moderator,
    /// Below 50.
    Member,
}

/// A member of a room.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Member {
    pub user_id: String,
    pub display_name: Option<String>,
    pub status: Option<String>,
    pub power_level: i64,
    pub role: Role,
    pub link: String,
}

/// People found.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UsersResult {
    pub users: Vec<User>,
}

/// A person from the user's direct chats or the server's user directory.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct User {
    /// Matrix ID, `@name:server`.
    pub user_id: String,
    /// Display name, without the status.
    pub display_name: Option<String>,
    /// The status kept in the display name.
    pub status: Option<String>,
    /// The direct chat with them, when there is one.
    pub direct_room_id: Option<String>,
    pub link: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Online,
    Away,
    Offline,
}

/// Whether someone is around, as the server shares it.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Presence {
    pub state: PresenceState,
    /// For `offline`, how long ago they were last active, in seconds.
    pub last_active_seconds_ago: Option<u64>,
}

/// A person's profile.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UserDetails {
    pub user_id: String,
    /// Display name (in the room, when one was given), without the status.
    pub display_name: Option<String>,
    pub status: Option<String>,
    /// Their photo, as an `mxc://` URI.
    pub avatar: Option<String>,
    /// Null when the server doesn't share presence.
    pub presence: Option<Presence>,
    /// The user verified them; null when their keys are unknown.
    pub verified: Option<bool>,
    /// The user ignores them (hides their messages).
    pub ignored: bool,
    /// The direct chat with them, when there is one.
    pub direct_room_id: Option<String>,
    /// Their power level in the room given; null without one.
    pub power_level: Option<i64>,
    pub link: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    /// Sent by a bot or service.
    Notice,
    /// `/me` action.
    Emote,
    Image,
    Video,
    Audio,
    Voice,
    File,
    Sticker,
    Poll,
    Location,
    LiveLocation,
    Call,
    /// Deleted.
    Redacted,
    /// Can't be decrypted; `text` says why.
    Undecryptable,
    /// A room event (join, leave, rename…), described in `text`.
    Event,
    /// Something this app doesn't show; `text` says what.
    Unsupported,
}

/// A message, or a room event.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Message {
    pub event_id: String,
    /// Matrix link to the message.
    pub link: String,
    /// Sender's Matrix ID.
    pub sender: String,
    /// The sender's display name now, which may differ from the one they had when they sent it.
    pub sender_name: String,
    /// Sent by the user.
    pub own: bool,
    pub time: String,
    pub kind: MessageKind,
    /// The text; a file's caption; a poll's question; a location's description; for an event or
    /// an undecryptable message, what it is.
    pub text: Option<String>,
    /// For images, videos, audio, voice messages, files and stickers: what the file is, not its
    /// content. To see an image or read a file, call `get_attachment` with this message's link.
    pub attachment: Option<AttachmentMeta>,
    pub poll: Option<Poll>,
    pub location: Option<Location>,
    /// The message this one replies to.
    pub reply_to: Option<ReplyTo>,
    /// For the first message of a thread, how many replies it has (`read_thread` reads them).
    pub thread_replies: Option<u32>,
    pub reactions: Vec<Reaction>,
    /// Edited since it was sent (`get_message` has the versions).
    pub edited: bool,
    /// Other people whose latest read receipt is on this message.
    pub seen_by: Vec<String>,
    /// In an encrypted room, why the message can't be fully trusted; null for room events and deleted
    /// messages.
    pub warning: Option<Warning>,
    /// The AI agent that wrote it for its sender, by the message's own label (anyone can write one).
    pub agent: Option<String>,
}

/// Why a message in an encrypted room can't be fully trusted.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Warning {
    /// Sent unencrypted in an encrypted room.
    NotEncrypted,
    /// The session that sent it doesn't belong to the person shown as its sender.
    SenderMismatch,
    /// The sender was verified before, but their identity has changed since.
    IdentityChanged,
    /// The user hasn't verified the sender. Common; weak on its own.
    SenderUnverified,
    /// The sender hasn't verified the session they sent it from.
    SessionUnverified,
    /// Sent from a session that is unknown or deleted.
    UnknownSession,
    /// Its key came from the key backup, which can't confirm who sent it. Usual for messages from
    /// before this session signed in, the user's own included; not a sign of a problem by itself.
    FromKeyBackup,
}

/// A message's file.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct AttachmentMeta {
    pub filename: String,
    pub mimetype: Option<String>,
    pub size_bytes: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_seconds: Option<u64>,
    /// It has a thumbnail (`get_attachment` with `thumbnail`).
    pub has_thumbnail: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Poll {
    pub question: String,
    pub answers: Vec<PollAnswer>,
    /// People who voted.
    pub total_votes: u32,
    /// How many answers one person may pick.
    pub max_selections: u32,
    pub ended: bool,
    /// Votes show while it runs (else only once it ends).
    pub disclosed: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PollAnswer {
    pub id: String,
    pub text: String,
    pub votes: u32,
    /// The user picked it.
    pub mine: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Location {
    /// A `geo:` URI; null for a live share with no position yet.
    pub geo_uri: Option<String>,
    /// A live share that is still going.
    pub live: bool,
    /// For a live share, when it ends.
    pub until: Option<String>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ReplyTo {
    pub event_id: String,
    /// Null when `unavailable`.
    pub sender_name: Option<String>,
    /// One line of it; null when `unavailable`.
    pub text: Option<String>,
    /// The message replied to couldn't be loaded: deleted for everyone, or out of the user's reach.
    pub unavailable: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Reaction {
    /// The emoji (or text) reacted with.
    pub key: String,
    pub count: u32,
    /// Who reacted with it.
    pub senders: Vec<String>,
}

/// One page of messages, oldest first.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MessagePage {
    pub room_id: String,
    /// For a thread, its first message.
    pub thread_root: Option<String>,
    pub messages: Vec<Message>,
    /// Pass as `before` for older messages; null at the start of the room or thread.
    pub older: Option<String>,
    /// Pass as `after` for newer messages; null when these are known to be the newest, and in
    /// a thread, which is read back from its newest reply.
    pub newer: Option<String>,
    /// Room events (joins, invites, renames…) left out of this stretch of the room, because
    /// `include_events` is off. With no `messages`, a room that has these has no messages there yet.
    pub hidden_events: u32,
}

/// One message, its thread and its versions.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MessageDetails {
    pub room_id: String,
    pub message: Message,
    /// When the message is a reply in a thread, the thread's first message.
    pub thread_root: Option<String>,
    /// For an edited message, every version by its sender, oldest first.
    pub versions: Vec<MessageVersion>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct MessageVersion {
    pub text: String,
    pub time: String,
}

/// One page of threads.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ThreadList {
    pub room_id: String,
    /// Most recent activity first.
    pub threads: Vec<Thread>,
    /// Pass as `cursor` for the next page; null on the last.
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Thread {
    /// The thread's first message.
    pub event_id: String,
    pub link: String,
    pub sender: String,
    pub sender_name: String,
    /// The first message's text.
    pub text: String,
    pub replies: u32,
    pub last_activity: String,
}

/// Messages found.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MessageHits {
    /// Newest first.
    pub messages: Vec<MessageHit>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct MessageHit {
    pub room_id: String,
    pub room_name: String,
    pub event_id: String,
    pub link: String,
    /// When it is a reply in a thread, the thread's first message.
    pub thread_root: Option<String>,
    pub sender: String,
    pub sender_name: String,
    pub text: String,
    pub time: String,
}

/// A room's pinned messages.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PinnedMessages {
    pub room_id: String,
    /// Oldest pin first.
    pub messages: Vec<PinnedMessage>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PinnedMessage {
    pub event_id: String,
    pub link: String,
    pub sender_name: String,
    /// One line of it.
    pub text: String,
}

/// The user's spaces.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SpacesResult {
    /// Top-level spaces the user is in.
    pub spaces: Vec<Space>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Space {
    pub room_id: String,
    pub name: String,
    /// Rooms in it, including those in its sub-spaces.
    pub rooms: u32,
    pub link: String,
}

/// Who may join a room, as its server describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinAccess {
    /// Anyone, or members of a space it is in: the server decides when the user tries.
    Open,
    /// Anyone may ask; a member lets them in.
    Knock,
    /// Only with an invitation.
    InviteOnly,
}

/// A room as its server describes it, whether or not the user is in it.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct RoomCard {
    pub room_id: String,
    pub name: String,
    pub topic: Option<String>,
    pub alias: Option<String>,
    pub members: u64,
    pub is_space: bool,
    pub access: JoinAccess,
    /// The user is in it.
    pub joined: bool,
    /// In a space listing, the space it was found in.
    pub parent: Option<String>,
    /// In a space listing, how deep below the space: its own rooms are at 1.
    pub depth: u32,
    /// In a space listing, the space suggests it.
    pub suggested: bool,
    pub link: String,
}

/// A space and what is under it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SpaceDetails {
    pub space: RoomCard,
    /// Every room and sub-space under it that the server describes, depth first.
    pub children: Vec<RoomCard>,
}

/// What a room's server tells about it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoomPreview {
    pub room: RoomCard,
}

/// Public rooms found.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PublicRooms {
    /// Most members first.
    pub rooms: Vec<RoomCard>,
}

/// The user's sessions.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DevicesResult {
    /// This one first, then most recently used.
    pub devices: Vec<Device>,
}

/// One of the user's sessions.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Device {
    pub device_id: String,
    pub name: Option<String>,
    pub last_seen: Option<String>,
    pub last_seen_ip: Option<String>,
    /// This session (Work Chat).
    pub current: bool,
    /// Verified by the user; null when its keys are unknown.
    pub verified: Option<bool>,
}

/// How `get_attachment` returned the file, besides this description.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReturnedAs {
    /// An image content block.
    Image,
    /// An audio content block.
    Audio,
    /// A text content block (text files).
    Text,
    /// An embedded resource with the bytes in base64.
    Resource,
}

/// The file downloaded; the file itself follows in the content.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AttachmentInfo {
    pub room_id: String,
    pub event_id: String,
    pub kind: MessageKind,
    pub filename: String,
    pub mimetype: String,
    /// Bytes downloaded (after decryption).
    pub size_bytes: u64,
    /// The thumbnail was returned rather than the file.
    pub thumbnail: bool,
    pub returned_as: ReturnedAs,
}

/// A downloaded file and what it is.
pub struct Attachment {
    pub info: AttachmentInfo,
    pub uri: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenedKind {
    /// A room the user is in.
    Room,
    /// A message, scrolled to, in a room the user is in.
    Message,
    /// A person's profile.
    Profile,
    /// A room the user is not in: what is known about it, and a way to join.
    RoomPreview,
}

/// What the app showed.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Opened {
    pub opened: OpenedKind,
    pub room_id: Option<String>,
    pub event_id: Option<String>,
    pub user_id: Option<String>,
}

/// The message sent.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SentMessage {
    pub room_id: String,
    pub event_id: String,
    /// Matrix link to it.
    pub link: String,
    /// The direct chat was created for this message; the person is invited to it.
    pub chat_created: bool,
}

/// What became of a call the user was asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallAnswer {
    /// The user agreed: the call opens in its own window.
    Started,
    /// The user said no. Don't ask again unless they tell you to.
    Declined,
    /// The user hasn't answered yet; the question stays on their screen.
    Waiting,
}

/// A call the user was asked about.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct StartedCall {
    /// The room of the call; null while a chat with the person doesn't exist.
    pub room_id: Option<String>,
    pub answer: CallAnswer,
    /// A call was already going in the room, so the user was asked to join it.
    pub already_going: bool,
}
