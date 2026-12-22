//! The tools agents can call: everything Work Chat can read, `open`,
//! which shows something in the app, `send_message`, when the user
//! allows it, and `start_call`, which asks them. Their inputs and results are the
//! types in [`crate::types`], and the schemas agents see are derived from
//! them.

use std::{future::Future, sync::LazyLock};

use anyhow::{Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::{oauth::Agent, types::*};

/// Declares the tools, in the order agents get them. Each is a method of
/// [`Backend`], named as the tool, that takes the tool's input, checked
/// ([`Check`]), and the agent calling; its doc comment is the description
/// agents read.
macro_rules! tools {
    ($($(#[doc = $doc:literal])+ $name:ident($input:ty) -> $output:ty, $kind:ident, $title:literal;)+) => {
        /// What the tools read and do; the app's is [`crate::SessionBackend`].
        pub trait Backend: Send + Sync + 'static {
            $($(#[doc = $doc])+
            fn $name(&self, agent: &Agent, input: $input) -> impl Future<Output = Result<$output>> + Send;)+
        }

        /// The tool list, in a fixed order.
        pub fn definitions() -> &'static [Value] {
            static DEFINITIONS: LazyLock<Vec<Value>> = LazyLock::new(|| {
                vec![$({
                    let description = [$($doc),+].map(str::trim).join(" ");
                    tool::<$input, <$output as Returned>::Schema>(stringify!($name), $title, &description, Kind::$kind)
                }),+]
            });
            &DEFINITIONS
        }

        /// Run tool `name` for `agent`: `None` when there is no such tool, else
        /// its result, or why it failed (for the model to read and correct).
        pub async fn call<B: Backend>(
            backend: &B,
            agent: &Agent,
            name: &str,
            arguments: &Map<String, Value>,
        ) -> Option<Result<Output>> {
            Some(match name {
                $(stringify!($name) => run(arguments, |input| backend.$name(agent, input)).await,)+
                _ => return None,
            })
        }
    };
}

tools! {
    /// The signed-in user: Matrix ID, display name, status, homeserver and a link to them.
    get_current_user(NoInput) -> CurrentUserResult, Read, "Current user";
    /// The rooms the user is in or invited to, most recently active first, a page at a time. Filter for
    /// unread rooms, mentions, invitations, direct chats, groups, spaces, favourites or low priority, or
    /// for the rooms of one space.
    list_rooms(ListRoomsInput) -> RoomList, Read, "List rooms";
    /// Find rooms the user is in or invited to (group chats, direct chats, spaces) by name, address or
    /// Matrix ID; for direct chats also by the other person's ID. Best matches first, then the most
    /// recently active.
    search_rooms(SearchInput) -> RoomsResult, Read, "Search rooms";
    /// Everything about a room the user is in or invited to: its summary, who may join, who can read
    /// the history, its spaces, the user's power level, pinned messages, and who sent an invitation.
    get_room(RoomInput) -> RoomDetails, Read, "Room details";
    /// The joined members of a room, with their power levels: moderators first, then by name.
    /// Optionally only those matching a name or ID.
    get_room_members(MembersInput) -> MembersResult, Read, "Room members";
    /// Find people by name or Matrix ID: the people of the user's direct chats first, then the server's
    /// user directory. A full Matrix ID (@name:server) is always returned.
    search_users(SearchInput) -> UsersResult, ReadOpenWorld, "Search people";
    /// A person's profile: name, status, photo, presence, whether the user verified or ignores them,
    /// their direct chat, and their power level in a room when one is given. Someone on another server
    /// only if they share a room with the user.
    get_user(UserInput) -> UserDetails, ReadOpenWorld, "Person";
    /// Messages of a room, oldest first: the newest ones, those around a message (given its link), or
    /// those before or after a message (paging with `older` and `newer`). Thread replies are not
    /// included; a thread's first message says how many replies it has (read them with read_thread).
    /// Room events (joins, invites, renames…) are left out unless `include_events` is true;
    /// `hidden_events` counts them, so a new room can have no messages and still not be empty.
    read_messages(ReadMessagesInput) -> MessagePage, Read, "Read messages";
    /// The messages of a thread, oldest first, starting with its first message; page back with `older`.
    read_thread(ReadThreadInput) -> MessagePage, Read, "Read thread";
    /// A room's threads, most recent activity first, a page at a time.
    list_threads(ListThreadsInput) -> ThreadList, Read, "List threads";
    /// One message, given its link: its content, the thread it is in, and every version of it if it
    /// was edited.
    get_message(MessageInput) -> MessageDetails, Read, "Get message";
    /// Find messages containing every word of a query (the last may be the start of a word), in one room
    /// or in all of them, newest first. Searches what Work Chat has indexed, encrypted rooms included.
    search_messages(SearchMessagesInput) -> MessageHits, Read, "Search messages";
    /// A room's pinned messages, oldest pin first.
    get_pinned_messages(RoomInput) -> PinnedMessages, Read, "Pinned messages";
    /// The top-level spaces the user is in, with how many of their rooms the user is in.
    list_spaces(NoInput) -> SpacesResult, Read, "List spaces";
    /// A space and every room and sub-space under it that its server describes, including rooms the user
    /// is not in. The space must be one the user is in or one on the user's own server.
    get_space(RoomInput) -> SpaceDetails, ReadOpenWorld, "Space";
    /// What the user's homeserver tells about a room, including rooms the user is not in (private rooms
    /// usually reveal little). Rooms on other servers only if the user is in them, was invited or left.
    preview_room(RoomInput) -> RoomPreview, ReadOpenWorld, "Preview room";
    /// Public rooms on the user's homeserver whose name, address or topic matches, most members first.
    search_public_rooms(PublicRoomsInput) -> PublicRooms, ReadOpenWorld, "Search public rooms";
    /// The user's signed-in sessions (devices): this one first, then by when they were last used.
    list_devices(NoInput) -> DevicesResult, Read, "List sessions";
    /// Download (and decrypt) the file of a message, to look at a screenshot or image or read a document:
    /// an image or audio comes back as such, a text file as text, anything else as an embedded resource
    /// in base64. Up to 10 MiB; for a larger image or video, ask for the thumbnail. Only while the user
    /// allows agents to download files in Work Chat's settings.
    get_attachment(AttachmentInput) -> Attachment, Read, "Get attachment";
    /// Show a room, a message or a person's profile in Work Chat and bring the app forward. Takes a Matrix
    /// link: https://matrix.to/#/!room:server, /#/#alias:server, /#/!room:server/$event (a message) or
    /// /#/@user:server, or the same as a matrix: URI. A room the user is not in shows a preview with a way
    /// to join; nothing is joined or sent. Rooms and people on other servers are found as get_user and
    /// preview_room find them.
    open(OpenInput) -> Opened, Show, "Open in Work Chat";
    /// Post a message (Markdown) to a room the user is in, or to a person, as the user, labelled as
    /// written by you. Given a person, it goes to the user's direct chat with them; if there is none, the
    /// chat is created first, which invites them (`chat_created` says so). The message starts with your name, and goes out as a notice, which clients show apart and which notifies no
    /// one. Optionally a reply to a message, or into its thread. Works only while the user allows agents
    /// to send messages in Work Chat's settings, to the chats they allow (all, direct chats only or group
    /// chats only), and at most 10 a minute. Send only what the user asked for, to the room they meant.
    send_message(SendMessageInput) -> SentMessage, Send, "Send message";
    /// Call a person, or start a call in a room the user is in, or join the one already going there. To
    /// call someone by name, find them with search_users and pass their link: the call is in their direct
    /// chat, which is created if there is none. If several people match, ask the user which one. Work Chat
    /// asks the user first, every time: only when they agree does the call open, in its own window, and
    /// the others get notified. Waits up to 20 seconds for the answer; `answer` says what it was. One
    /// question at a time. Works only while the user allows agents to start calls in Work Chat's settings.
    /// Use it only when the user asked for a call.
    start_call(StartCallInput) -> StartedCall, Send, "Start call";
}

/// Guidance for the model, sent with `server/discover`.
pub const INSTRUCTIONS: &str = "Work Chat is the user's Matrix messenger. These tools read the user's chats, \
messages, threads, people and spaces, download files from messages, and open things in the app for the user to \
see. Rooms, people and messages are identified by Matrix links (https://matrix.to/#/...), the same links people \
share in chats: every result includes one for each item, and the tools take such links back (or a matrix: URI, or \
a bare ID). Start with list_rooms or search_rooms to find a room, then read_messages; follow `older` to page back. \
Messages list their files (images, screenshots, documents, voice messages) by name only: when one matters to the \
task, such as a screenshot in a conversation you are summarizing, look at it with get_attachment (for a large \
image, its thumbnail). Downloading files needs the user's permission in Work Chat's settings; without it, say \
which files you couldn't open. \
send_message posts a message, labelled with your name, when the user has allowed agents to send in Work Chat's \
settings, to the chats they allow (all, direct chats only or group chats only). Give it a person's link to write to \
them: it uses their direct chat, or creates one. Send only what the user asked for. \
start_call calls a person (by their link) or a room, or joins the call going there; Work Chat asks the user, and it opens only if they agree, \
and works only while they allow calls in Work Chat's settings. \
Lookups go only to the user's homeserver: rooms and people on other servers are found only when the user shares a \
room with them. Rooms the user hid from agents can't be seen at all. Nothing here joins rooms or marks anything as \
read.";

/// Most bytes `get_attachment` returns.
pub const MAX_ATTACHMENT: usize = 10 * 1024 * 1024;

/// Checks of an input beyond its types: lengths and ranges.
pub trait Check {
    fn check(&self) -> Result<()> {
        Ok(())
    }
}

fn check_query(query: &str, max: usize) -> Result<()> {
    ensure!(!query.trim().is_empty(), "`query` is empty");
    ensure!(query.trim().chars().count() <= max, "`query` is longer than {max} characters");
    Ok(())
}

fn check_limit(limit: Option<u32>, max: u32) -> Result<()> {
    if let Some(limit) = limit {
        ensure!((1..=max).contains(&limit), "`limit` must be from 1 to {max}");
    }
    Ok(())
}

fn check_link(name: &str, value: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "`{name}` is empty");
    Ok(())
}

impl Check for NoInput {}
impl Check for SearchInput {
    fn check(&self) -> Result<()> {
        check_query(&self.query, 200)?;
        check_limit(self.limit, 50)
    }
}
impl Check for ListRoomsInput {
    fn check(&self) -> Result<()> {
        check_limit(self.limit, 200)
    }
}
impl Check for RoomInput {
    fn check(&self) -> Result<()> {
        check_link("room", &self.room)
    }
}
impl Check for MembersInput {
    fn check(&self) -> Result<()> {
        check_link("room", &self.room)?;
        check_limit(self.limit, 1000)
    }
}
impl Check for UserInput {
    fn check(&self) -> Result<()> {
        check_link("user", &self.user)
    }
}
impl Check for ReadMessagesInput {
    fn check(&self) -> Result<()> {
        check_link("room", &self.room)?;
        ensure!(self.before.is_none() || self.after.is_none(), "give `before` or `after`, not both");
        check_limit(self.limit, 100)
    }
}
impl Check for ReadThreadInput {
    fn check(&self) -> Result<()> {
        check_link("message", &self.message)?;
        check_limit(self.limit, 100)
    }
}
impl Check for ListThreadsInput {
    fn check(&self) -> Result<()> {
        check_link("room", &self.room)
    }
}
impl Check for MessageInput {
    fn check(&self) -> Result<()> {
        check_link("message", &self.message)
    }
}
impl Check for SearchMessagesInput {
    fn check(&self) -> Result<()> {
        check_query(&self.query, 200)?;
        check_limit(self.limit, 50)
    }
}
impl Check for PublicRoomsInput {
    fn check(&self) -> Result<()> {
        ensure!(
            self.query.as_deref().is_none_or(|q| q.chars().count() <= 200),
            "`query` is longer than 200 characters"
        );
        check_limit(self.limit, 50)
    }
}
impl Check for AttachmentInput {
    fn check(&self) -> Result<()> {
        check_link("message", &self.message)
    }
}
impl Check for SendMessageInput {
    fn check(&self) -> Result<()> {
        check_link("room", &self.room)?;
        ensure!(!self.text.trim().is_empty(), "`text` is empty");
        ensure!(self.text.chars().count() <= 10_000, "`text` is longer than 10000 characters");
        if let Some(reply_to) = &self.reply_to {
            check_link("reply_to", reply_to)?;
        }
        ensure!(self.in_thread != Some(true) || self.reply_to.is_some(), "`in_thread` needs `reply_to`");
        Ok(())
    }
}
impl Check for StartCallInput {
    fn check(&self) -> Result<()> {
        check_link("room", &self.room)
    }
}
impl Check for OpenInput {
    fn check(&self) -> Result<()> {
        check_link("link", &self.link)
    }
}

/// A tool's annotations.
#[derive(Clone, Copy)]
enum Kind {
    /// Reads what the app has synced, or asks the user's homeserver.
    Read,
    /// Reads from outside what the user is part of (directories, other servers).
    ReadOpenWorld,
    /// Changes what the app shows (`open`).
    Show,
    /// Reaches other people (`send_message`, `start_call`).
    Send,
}

fn annotations(kind: Kind) -> Value {
    match kind {
        Kind::Read => json!({ "readOnlyHint": true, "openWorldHint": false }),
        Kind::ReadOpenWorld => json!({ "readOnlyHint": true, "openWorldHint": true }),
        Kind::Show => json!({
            "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false,
        }),
        Kind::Send => json!({
            "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true,
        }),
    }
}

/// The JSON schema of `T`, self-contained (no `$ref`).
fn schema<T: JsonSchema>() -> Value {
    let generator = schemars::generate::SchemaSettings::draft2020_12()
        .with(|settings| {
            settings.inline_subschemas = true;
            settings.meta_schema = None;
        })
        .into_generator();
    let mut schema = generator.into_root_schema_for::<T>().to_value();
    if let Some(root) = schema.as_object_mut() {
        root.remove("title");
    }
    schema
}

fn tool<I: JsonSchema, O: JsonSchema>(name: &str, title: &str, description: &str, kind: Kind) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": schema::<I>(),
        "outputSchema": schema::<O>(),
        "annotations": annotations(kind),
    })
}

/// What a tool returned: the structured result, also sent as its JSON
/// text, and for a file, a content block with it.
pub struct Output {
    pub structured: Value,
    pub file: Option<Value>,
}

/// A tool's result as agents get it.
trait Returned {
    /// What its structured result is, for the output schema.
    type Schema: JsonSchema;
    fn output(self) -> Result<Output>;
}

impl<T: Serialize + JsonSchema> Returned for T {
    type Schema = T;
    fn output(self) -> Result<Output> {
        Ok(Output { structured: serde_json::to_value(self)?, file: None })
    }
}

/// The file follows its description, as a content block of its kind.
impl Returned for Attachment {
    type Schema = AttachmentInfo;
    fn output(self) -> Result<Output> {
        let Attachment { info, uri, bytes } = self;
        ensure!(
            bytes.len() <= MAX_ATTACHMENT,
            "the file is {} bytes, over the {MAX_ATTACHMENT} this returns; ask for the thumbnail",
            bytes.len()
        );
        let mimetype = info.mimetype.clone();
        let block = match info.returned_as {
            ReturnedAs::Image => json!({ "type": "image", "data": STANDARD.encode(&bytes), "mimeType": mimetype }),
            ReturnedAs::Audio => json!({ "type": "audio", "data": STANDARD.encode(&bytes), "mimeType": mimetype }),
            ReturnedAs::Text => json!({ "type": "text", "text": String::from_utf8_lossy(&bytes) }),
            ReturnedAs::Resource => json!({
                "type": "resource",
                "resource": { "uri": uri, "mimeType": mimetype, "blob": STANDARD.encode(&bytes) },
            }),
        };
        Ok(Output { structured: serde_json::to_value(info)?, file: Some(block) })
    }
}

/// `limit`, or `default` when left out.
pub fn limit(limit: Option<u32>, default: u32) -> usize {
    limit.unwrap_or(default) as usize
}

/// Read the arguments as `I`, check them, and run `f`.
async fn run<I, O, Fut>(arguments: &Map<String, Value>, f: impl FnOnce(I) -> Fut) -> Result<Output>
where
    I: DeserializeOwned + Check,
    O: Returned,
    Fut: Future<Output = Result<O>>,
{
    f(parse::<I>(arguments)?).await?.output()
}

fn parse<I: DeserializeOwned + Check>(arguments: &Map<String, Value>) -> Result<I> {
    let input: I = match serde_json::from_value(Value::Object(arguments.clone())) {
        Ok(input) => input,
        Err(error) => bail!("invalid arguments: {error}"),
    };
    input.check()?;
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn tools_are_unique_and_well_formed() {
        let tools = definitions();
        let mut names: Vec<_> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
        assert_eq!(names.len(), 22);
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 22);
        for tool in tools {
            let name = &tool["name"];
            assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
            assert_eq!(tool["outputSchema"]["type"], "object", "{name}");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
            assert!(!tool.to_string().contains("$ref"), "{name}: schemas must be self-contained");
            assert!(tool["description"].as_str().is_some_and(|text| !text.is_empty()));
        }
    }

    #[test]
    fn the_readme_describes_every_tool() {
        let readme = include_str!("../README.md");
        for tool in definitions() {
            let name = tool["name"].as_str().unwrap();
            assert!(readme.contains(&format!("### `{name}`")), "README.md has no section for {name}");
        }
    }

    #[test]
    fn inputs_are_checked() {
        let search = parse::<SearchInput>(&args(json!({ "query": " anna " }))).unwrap();
        assert_eq!((search.query.trim(), limit(search.limit, 10)), ("anna", 10));
        for bad in [
            json!({}),
            json!({ "query": "  " }),
            json!({ "query": 1 }),
            json!({ "query": "a", "limit": 0 }),
            json!({ "query": "a", "limit": 51 }),
            json!({ "query": "a", "limit": 2.5 }),
            json!({ "query": "a", "room": "x" }),
            json!({ "query": "x".repeat(201) }),
        ] {
            assert!(parse::<SearchInput>(&args(bad.clone())).is_err(), "{bad}");
        }
        assert!(parse::<OpenInput>(&args(json!({ "link": "" }))).is_err());
        assert!(parse::<NoInput>(&args(json!({ "x": 1 }))).is_err());
        let both = json!({ "room": "!a:b", "before": "$x", "after": "$y" });
        assert!(parse::<ReadMessagesInput>(&args(both)).is_err());
        let filter = parse::<ListRoomsInput>(&args(json!({ "filter": "unread" }))).unwrap();
        assert_eq!(filter.filter, Some(RoomFilter::Unread));
        assert!(parse::<ListRoomsInput>(&args(json!({ "filter": "everything" }))).is_err());
    }
}
