//! The tools agents can call: everything Work Chat can read, `open`,
//! which shows something in the app, and `send_message`, when the user
//! allows it. Their inputs and results are the
//! types in [`crate::types`], and the schemas agents see are derived from
//! them.

use std::{future::Future, sync::LazyLock};

use anyhow::{Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::{oauth::Agent, types::*};

/// What the tools read and do; the app's is [`crate::SessionBackend`].
/// Each method is the tool of its name: it takes the tool's input, checked
/// ([`Check`]), and returns its result.
pub trait Backend: Send + Sync + 'static {
    fn get_current_user(&self, input: NoInput) -> impl Future<Output = Result<CurrentUserResult>> + Send;
    fn list_rooms(&self, input: ListRoomsInput) -> impl Future<Output = Result<RoomList>> + Send;
    fn search_rooms(&self, input: SearchInput) -> impl Future<Output = Result<RoomsResult>> + Send;
    fn get_room(&self, input: RoomInput) -> impl Future<Output = Result<RoomDetails>> + Send;
    fn get_room_members(&self, input: MembersInput) -> impl Future<Output = Result<MembersResult>> + Send;
    fn search_users(&self, input: SearchInput) -> impl Future<Output = Result<UsersResult>> + Send;
    fn get_user(&self, input: UserInput) -> impl Future<Output = Result<UserDetails>> + Send;
    fn read_messages(&self, input: ReadMessagesInput) -> impl Future<Output = Result<MessagePage>> + Send;
    fn read_thread(&self, input: ReadThreadInput) -> impl Future<Output = Result<MessagePage>> + Send;
    fn list_threads(&self, input: ListThreadsInput) -> impl Future<Output = Result<ThreadList>> + Send;
    fn get_message(&self, input: MessageInput) -> impl Future<Output = Result<MessageDetails>> + Send;
    fn search_messages(&self, input: SearchMessagesInput) -> impl Future<Output = Result<MessageHits>> + Send;
    fn get_pinned_messages(&self, input: RoomInput) -> impl Future<Output = Result<PinnedMessages>> + Send;
    fn list_spaces(&self, input: NoInput) -> impl Future<Output = Result<SpacesResult>> + Send;
    fn get_space(&self, input: RoomInput) -> impl Future<Output = Result<SpaceDetails>> + Send;
    fn preview_room(&self, input: RoomInput) -> impl Future<Output = Result<RoomPreview>> + Send;
    fn search_public_rooms(&self, input: PublicRoomsInput) -> impl Future<Output = Result<PublicRooms>> + Send;
    fn list_devices(&self, input: NoInput) -> impl Future<Output = Result<DevicesResult>> + Send;
    /// The file, with what is said about it; see [`attachment`].
    fn get_attachment(&self, input: AttachmentInput) -> impl Future<Output = Result<Attachment>> + Send;
    /// Show what the link points at in the app, and bring the app forward.
    fn open(&self, input: OpenInput) -> impl Future<Output = Result<Opened>> + Send;
    /// Send a message for `agent`, labelled with the name the user let it
    /// in under, where the user lets agents send ([`crate::Permissions`]).
    fn send_message(&self, agent: &Agent, input: SendMessageInput) -> impl Future<Output = Result<SentMessage>> + Send;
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
settings, to the chats they allow (all, direct chats only or group chats only). Send only what the user asked for. \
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
    /// Posts to a room (`send_message`).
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

/// The tool list, in a fixed order.
pub fn definitions() -> &'static [Value] {
    static DEFINITIONS: LazyLock<Vec<Value>> = LazyLock::new(build_definitions);
    &DEFINITIONS
}

fn build_definitions() -> Vec<Value> {
    use Kind::*;
    vec![
        tool::<NoInput, CurrentUserResult>(
            "get_current_user",
            "Current user",
            "The signed-in user: Matrix ID, display name, status, homeserver and a link to them.",
            Read,
        ),
        tool::<ListRoomsInput, RoomList>(
            "list_rooms",
            "List rooms",
            "The rooms the user is in or invited to, most recently active first, a page at a time. Filter for \
             unread rooms, mentions, invitations, direct chats, groups, spaces, favourites or low priority, or \
             for the rooms of one space.",
            Read,
        ),
        tool::<SearchInput, RoomsResult>(
            "search_rooms",
            "Search rooms",
            "Find rooms the user is in or invited to (group chats, direct chats, spaces) by name, address or \
             Matrix ID; for direct chats also by the other person's ID. Best matches first, then the most \
             recently active.",
            Read,
        ),
        tool::<RoomInput, RoomDetails>(
            "get_room",
            "Room details",
            "Everything about a room the user is in or invited to: its summary, who may join, who can read \
             the history, its spaces, the user's power level, pinned messages, and who sent an invitation.",
            Read,
        ),
        tool::<MembersInput, MembersResult>(
            "get_room_members",
            "Room members",
            "The joined members of a room, with their power levels: moderators first, then by name. \
             Optionally only those matching a name or ID.",
            Read,
        ),
        tool::<SearchInput, UsersResult>(
            "search_users",
            "Search people",
            "Find people by name or Matrix ID: the people of the user's direct chats first, then the server's \
             user directory. A full Matrix ID (@name:server) is always returned.",
            ReadOpenWorld,
        ),
        tool::<UserInput, UserDetails>(
            "get_user",
            "Person",
            "A person's profile: name, status, photo, presence, whether the user verified or ignores them, \
             their direct chat, and their power level in a room when one is given. Someone on another server \
             only if they share a room with the user.",
            ReadOpenWorld,
        ),
        tool::<ReadMessagesInput, MessagePage>(
            "read_messages",
            "Read messages",
            "Messages of a room, oldest first: the newest ones, those around a message (given its link), or \
             those before or after a message (paging with `older` and `newer`). Thread replies are not \
             included; a thread's first message says how many replies it has (read them with read_thread). \
             Room events (joins, invites, renames…) are left out unless `include_events` is true; \
             `hidden_events` counts them, so a new room can have no messages and still not be empty.",
            Read,
        ),
        tool::<ReadThreadInput, MessagePage>(
            "read_thread",
            "Read thread",
            "The messages of a thread, oldest first, starting with its first message; page back with `older`.",
            Read,
        ),
        tool::<ListThreadsInput, ThreadList>(
            "list_threads",
            "List threads",
            "A room's threads, most recent activity first, a page at a time.",
            Read,
        ),
        tool::<MessageInput, MessageDetails>(
            "get_message",
            "Get message",
            "One message, given its link: its content, the thread it is in, and every version of it if it \
             was edited.",
            Read,
        ),
        tool::<SearchMessagesInput, MessageHits>(
            "search_messages",
            "Search messages",
            "Find messages containing every word of a query (the last may be the start of a word), in one room \
             or in all of them, newest first. Searches what Work Chat has indexed, encrypted rooms included.",
            Read,
        ),
        tool::<RoomInput, PinnedMessages>(
            "get_pinned_messages",
            "Pinned messages",
            "A room's pinned messages, oldest pin first.",
            Read,
        ),
        tool::<NoInput, SpacesResult>(
            "list_spaces",
            "List spaces",
            "The top-level spaces the user is in, with how many of their rooms the user is in.",
            Read,
        ),
        tool::<RoomInput, SpaceDetails>(
            "get_space",
            "Space",
            "A space and every room and sub-space under it that its server describes, including rooms the user \
             is not in. The space must be one the user is in or one on the user's own server.",
            ReadOpenWorld,
        ),
        tool::<RoomInput, RoomPreview>(
            "preview_room",
            "Preview room",
            "What the user's homeserver tells about a room, including rooms the user is not in (private rooms \
             usually reveal little). Rooms on other servers only if the user is in them, was invited or left.",
            ReadOpenWorld,
        ),
        tool::<PublicRoomsInput, PublicRooms>(
            "search_public_rooms",
            "Search public rooms",
            "Public rooms on the user's homeserver whose name, address or topic matches, most members first.",
            ReadOpenWorld,
        ),
        tool::<NoInput, DevicesResult>(
            "list_devices",
            "List sessions",
            "The user's signed-in sessions (devices): this one first, then by when they were last used.",
            Read,
        ),
        tool::<AttachmentInput, AttachmentInfo>(
            "get_attachment",
            "Get attachment",
            "Download (and decrypt) the file of a message, to look at a screenshot or image or read a document: \
             an image or audio comes back as such, a text file as text, anything else as an embedded resource \
             in base64. Up to 10 MiB; for a larger image or video, ask for the thumbnail. Only while the user \
             allows agents to download files in Work Chat's settings.",
            Read,
        ),
        tool::<OpenInput, Opened>(
            "open",
            "Open in Work Chat",
            "Show a room, a message or a person's profile in Work Chat and bring the app forward. Takes a Matrix \
             link: https://matrix.to/#/!room:server, /#/#alias:server, /#/!room:server/$event (a message) or \
             /#/@user:server, or the same as a matrix: URI. A room the user is not in shows a preview with a way \
             to join; nothing is joined or sent. Rooms and people on other servers are found as get_user and \
             preview_room find them.",
            Show,
        ),
        tool::<SendMessageInput, SentMessage>(
            "send_message",
            "Send message",
            "Post a message (Markdown) to a room the user is in, as the user, labelled as written by you: it \
             starts with your name, and goes out as a notice, which clients show apart and which notifies no \
             one. Optionally a reply to a message, or into its thread. Works only while the user allows agents \
             to send messages in Work Chat's settings, to the chats they allow (all, direct chats only or group \
             chats only), and at most 10 a minute. Send only what the user asked for, to the room they meant.",
            Send,
        ),
    ]
}

/// What a tool returned: the structured result, also sent as its JSON
/// text, and for a file, a content block with it.
pub struct Output {
    pub structured: Value,
    pub file: Option<Value>,
}

/// Run tool `name` for `agent`: `None` when there is no such tool, else
/// its result, or why it failed (for the model to read and correct).
pub async fn call<B: Backend>(
    backend: &B,
    agent: &Agent,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Output>> {
    let b = backend;
    let a = arguments;
    let result = match name {
        "get_current_user" => run(a, |input| b.get_current_user(input)).await,
        "list_rooms" => run(a, |input| b.list_rooms(input)).await,
        "search_rooms" => run(a, |input| b.search_rooms(input)).await,
        "get_room" => run(a, |input| b.get_room(input)).await,
        "get_room_members" => run(a, |input| b.get_room_members(input)).await,
        "search_users" => run(a, |input| b.search_users(input)).await,
        "get_user" => run(a, |input| b.get_user(input)).await,
        "read_messages" => run(a, |input| b.read_messages(input)).await,
        "read_thread" => run(a, |input| b.read_thread(input)).await,
        "list_threads" => run(a, |input| b.list_threads(input)).await,
        "get_message" => run(a, |input| b.get_message(input)).await,
        "search_messages" => run(a, |input| b.search_messages(input)).await,
        "get_pinned_messages" => run(a, |input| b.get_pinned_messages(input)).await,
        "list_spaces" => run(a, |input| b.list_spaces(input)).await,
        "get_space" => run(a, |input| b.get_space(input)).await,
        "preview_room" => run(a, |input| b.preview_room(input)).await,
        "search_public_rooms" => run(a, |input| b.search_public_rooms(input)).await,
        "list_devices" => run(a, |input| b.list_devices(input)).await,
        "get_attachment" => return Some(attachment(b, a).await),
        "open" => run(a, |input| b.open(input)).await,
        "send_message" => run(a, |input| b.send_message(agent, input)).await,
        _ => return None,
    };
    Some(result.map(|structured| Output { structured, file: None }))
}

/// `limit`, or `default` when left out.
pub fn limit(limit: Option<u32>, default: u32) -> usize {
    limit.unwrap_or(default) as usize
}

/// Read the arguments as `I`, check them, and run `f`.
async fn run<I, O, F, Fut>(arguments: &Map<String, Value>, f: F) -> Result<Value>
where
    I: DeserializeOwned + Check,
    O: Serialize,
    F: FnOnce(I) -> Fut,
    Fut: Future<Output = Result<O>>,
{
    let input = parse::<I>(arguments)?;
    Ok(serde_json::to_value(f(input).await?)?)
}

fn parse<I: DeserializeOwned + Check>(arguments: &Map<String, Value>) -> Result<I> {
    let input: I = match serde_json::from_value(Value::Object(arguments.clone())) {
        Ok(input) => input,
        Err(error) => bail!("invalid arguments: {error}"),
    };
    input.check()?;
    Ok(input)
}

async fn attachment<B: Backend>(backend: &B, arguments: &Map<String, Value>) -> Result<Output> {
    let input = parse::<AttachmentInput>(arguments)?;
    let file = backend.get_attachment(input).await?;
    ensure!(
        file.bytes.len() <= MAX_ATTACHMENT,
        "the file is {} bytes, over the {MAX_ATTACHMENT} this returns; ask for the thumbnail",
        file.bytes.len()
    );
    let mimetype = file.info.mimetype.clone();
    let block = match file.info.returned_as {
        ReturnedAs::Image => json!({ "type": "image", "data": STANDARD.encode(&file.bytes), "mimeType": mimetype }),
        ReturnedAs::Audio => json!({ "type": "audio", "data": STANDARD.encode(&file.bytes), "mimeType": mimetype }),
        ReturnedAs::Text => json!({ "type": "text", "text": String::from_utf8_lossy(&file.bytes) }),
        ReturnedAs::Resource => json!({
            "type": "resource",
            "resource": { "uri": file.uri, "mimeType": mimetype, "blob": STANDARD.encode(&file.bytes) },
        }),
    };
    Ok(Output { structured: serde_json::to_value(file.info)?, file: Some(block) })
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
        assert_eq!(names.len(), 21);
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 21);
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
