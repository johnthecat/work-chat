# work-chat-mcp

The MCP server of Work Chat. It lets AI agents, any that support MCP, read
everything the user can read in Work Chat: rooms, messages, threads, files,
people, spaces and sessions. They can also open a room, message or person
in the app, send messages as the user, labelled as written by the
agent, where the user allows it (all chats, personal or group chats only,
or nowhere), and start calls, when the user allows it and agrees to each
one. Rooms the user hides from agents are out of reach entirely.
Nothing joins a room or marks anything as read, and lookups go to the
user's homeserver only.

- Protocol: [MCP](https://modelcontextprotocol.io) revision **2026-07-28**
  only. That revision is stateless: there's no `initialize` handshake and
  no session, and every request carries its protocol version.
- Transport: Streamable HTTP on `127.0.0.1`, as one JSON request and one
  JSON response per HTTP POST.
- Authorization: OAuth 2.1, following the MCP authorization spec. The app
  is its own authorization server, and the user approves each agent in the
  app.
- Identifiers: rooms, people and messages are named by Matrix links
  (`https://matrix.to/#/…` or `matrix:` URIs), the same links people share.
- Off by default: the app runs it only while the user has turned it on.

Contents:

- [Connecting an agent](#connecting-an-agent)
- [Transport](#transport)
- [Requests and results](#requests-and-results)
- [Methods](#methods): [`server/discover`](#serverdiscover),
  [`tools/list`](#toolslist), [`tools/call`](#toolscall)
- [Tools](#tools): 22 tools, listed in a table there
- [Types](#types): [`CurrentUser`](#currentuser), [`Room`](#room),
  [`User`](#user), [`Message`](#message), [`RoomCard`](#roomcard)
- [Errors](#errors)
- [Authorization](#authorization)
- [Request log](#request-log)
- [Using the crate](#using-the-crate)

## Connecting an agent

The app shows the server's address. The port is picked the first time the
server starts and kept in the settings (`ai_agents_port`), so agents keep
working across restarts.

Any MCP client that supports remote servers with OAuth connects the same
way, with no API key. For example, with Claude Code:

```sh
claude mcp add --transport http --scope user work-chat http://127.0.0.1:PORT/mcp
```

Then run `/mcp`, pick **work-chat** and choose **Authenticate**. A browser
page opens and waits while Work Chat asks you whether to let the agent in.

## Transport

The endpoint is `POST http://127.0.0.1:PORT/mcp` (or `localhost:PORT`).

Request headers:

| Header | Value |
| --- | --- |
| `Authorization` | `Bearer <access token>`, required on every request (see [Authorization](#authorization)) |
| `Content-Type` | `application/json` |
| `MCP-Protocol-Version` | `2026-07-28`, the same as `_meta` in the body |
| `Mcp-Method` | The body's `method`, such as `tools/call` |
| `Mcp-Name` | For `tools/call`, the tool's name. It may be sent as `=?base64?<base64>?=` |

A request that leaves out `MCP-Protocol-Version`, `Mcp-Method` or (for
`tools/call`) `Mcp-Name`, or whose header disagrees with the body, fails
with error `-32020` and status 400.

The server:

- Answers every request with `Content-Type: application/json`. It doesn't
  stream (SSE).
- Answers a notification with `202 Accepted` and no body.
- Answers `GET /mcp` and `DELETE /mcp` with `405` (`Allow: POST`), because
  there's no stream to open and no session to end.
- Ignores `Mcp-Session-Id` and `Last-Event-ID`.
- Answers a request whose `Host` isn't `127.0.0.1:PORT` or `localhost:PORT`
  with `403`. This is what stops DNS rebinding.
- Answers a request whose `Origin` is another website with `403`.
- Takes bodies of up to 1 MiB.
- Takes one JSON-RPC message per request. Batches (arrays) are refused.
- Keeps at most 32 connections open, closing more as they come. A client
  has 10 seconds to send a request's headers, and a request (body and
  answer) has 60 seconds. A connection stays open at most 10 minutes.

Cancellation follows the spec: closing the connection cancels the request.
A tool call that runs over 30 seconds fails with an `isError` result.

## Requests and results

Every request carries in `params._meta`:

| Key | Required | Value |
| --- | --- | --- |
| `io.modelcontextprotocol/protocolVersion` | yes | `"2026-07-28"` |
| `io.modelcontextprotocol/clientCapabilities` | yes | an object (`{}` is fine; the server asks nothing of the client) |
| `io.modelcontextprotocol/clientInfo` | no | `{ "name": …, "version": … }`, written to the [request log](#request-log) |

Every result carries `resultType: "complete"` and names the server:

```json
"_meta": {
  "io.modelcontextprotocol/serverInfo": { "name": "work-chat", "title": "Work Chat", "version": "0.4.1" }
}
```

The examples below leave out `_meta` from requests and both `_meta` and
`resultType` from results.

## Methods

| Method | What it does |
| --- | --- |
| [`server/discover`](#serverdiscover) | The versions, capabilities and instructions of the server |
| [`tools/list`](#toolslist) | The 22 tools, with input and output schemas |
| [`tools/call`](#toolscall) | Call a tool |

Any other method gets `-32601` (status 404). `initialize`, from a client of
an earlier revision, gets `-32022` naming the version this server speaks.

### `server/discover`

```json
{ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {} }
```

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "supportedVersions": ["2026-07-28"],
    "capabilities": { "tools": {} },
    "instructions": "Work Chat is the user's Matrix messenger. These tools look up …",
    "ttlMs": 3600000,
    "cacheScope": "public"
  }
}
```

The result can be cached for an hour (`ttlMs`), by anyone (`cacheScope`).
It changes only when the app is updated.

### `tools/list`

```json
{ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }
```

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "tools": [
      { "name": "get_current_user", "title": "Current user", "description": "…",
        "inputSchema": { … }, "outputSchema": { … }, "annotations": { … } },
      { "name": "list_rooms", … },
      …
      { "name": "start_call", … }
    ],
    "ttlMs": 3600000,
    "cacheScope": "public"
  }
}
```

All the tools come in one page, always in the order of the table under
[Tools](#tools). A `cursor` gets `-32602`. Every tool has an
`outputSchema`, and its `structuredContent` always matches it. The
schemas are generated from the Rust types in `src/types.rs`, and their
descriptions come from its doc comments.

### `tools/call`

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "method": "tools/call",
  "params": { "name": "search_rooms", "arguments": { "query": "design", "limit": 5 } }
}
```

On success, `structuredContent` holds the result described under
[Tools](#tools). `content` holds the same JSON as text, for clients that
read only text.

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "result": {
    "content": [{ "type": "text", "text": "{\"rooms\":[…]}" }],
    "structuredContent": { "rooms": [ … ] },
    "isError": false
  }
}
```

When a tool fails, the failure is a result, so the model can read it and
try again. There's no `structuredContent`, and the text says what went
wrong:

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "result": {
    "content": [{ "type": "text", "text": "`limit` must be from 1 to 50" }],
    "isError": true
  }
}
```

`arguments` may be left out or `null` for no arguments. Wrong arguments are a
failure that names the problem, such as ``invalid arguments: unknown field
`x` `` or ``invalid arguments: missing field `query` ``. An unknown tool is
error `-32602`, not a result.

## Tools

Every tool fails with `Work Chat is not signed in` while no account is
signed in. Tools that take a room fail with a message saying so when the
user isn't in it. Tools that take a message need a message link
(`https://matrix.to/#/!room:server/$event`).

| Tool | What it returns |
| --- | --- |
| [`get_current_user`](#get_current_user) | The signed-in user |
| [`list_rooms`](#list_rooms) | The user's rooms, filtered, a page at a time |
| [`search_rooms`](#search_rooms) | The user's rooms matching a query |
| [`get_room`](#get_room) | Everything about one room |
| [`get_room_members`](#get_room_members) | A room's members and their roles |
| [`search_users`](#search_users) | People matching a query |
| [`get_user`](#get_user) | A person's profile and presence |
| [`read_messages`](#read_messages) | A page of a room's messages |
| [`read_thread`](#read_thread) | A page of a thread's messages |
| [`list_threads`](#list_threads) | A room's threads |
| [`get_message`](#get_message) | One message, its thread and its edits |
| [`search_messages`](#search_messages) | Messages containing some words |
| [`get_pinned_messages`](#get_pinned_messages) | A room's pinned messages |
| [`list_spaces`](#list_spaces) | The user's top-level spaces |
| [`get_space`](#get_space) | A space and everything under it |
| [`preview_room`](#preview_room) | What a room's server tells about it |
| [`search_public_rooms`](#search_public_rooms) | Public rooms on the homeserver |
| [`list_devices`](#list_devices) | The user's sessions |
| [`get_attachment`](#get_attachment) | A message's file, downloaded and decrypted, while the user allows it |
| [`open`](#open) | Shows something in the app |
| [`send_message`](#send_message) | Posts a message as the user, labelled as the agent's, while the user allows it |
| [`start_call`](#start_call) | Calls a person or a room, once the user agrees, while the user allows it |

Annotations: every tool but `open`, `send_message` and `start_call` has
`readOnlyHint: true`.
`search_users`, `get_user`, `get_space`, `preview_room` and
`search_public_rooms` have `openWorldHint: true`, because they reach beyond
the user's own rooms. `open` has `readOnlyHint: false`, `destructiveHint:
false` and `idempotentHint: true`. `send_message` and `start_call` have
`readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: false` and
`openWorldHint: true`.

Only `send_message` posts to a room, and only it and `start_call` create
one: the direct chat with a person who has none. No tool joins a room or marks
anything as read. Reading messages loads history from the homeserver as needed, at most
10 pages of 50 events per call.

Rooms the user hid from agents are left out of every tool, as if
the user weren't in them: lists, searches and spaces skip them, and a
tool given one fails with `the user has hidden this room from AI agents`.

Lookups go to the user's homeserver and no further. A room is found when
the app knows it (the user is in it, was invited, or left it) or it is on
the user's own server; a room address, when a room the app knows has it
or it is on the user's own server; a person, when they are on the user's
own server or share a room with the user. Anything else fails, saying
so, and servers a link names to reach a room through (`via`) are
ignored. Otherwise the homeserver would ask whatever server an agent
named, and the address or user ID it asked about could carry what the
agent had read, even with sending off.

### `get_current_user`

The signed-in user.

Arguments: none.

Result: `{ "user": CurrentUser }`.

```json
{
  "user": {
    "user_id": "@anna:example.org",
    "display_name": "Anna Smith",
    "status": "OOO till Monday",
    "homeserver": "https://matrix.example.org/",
    "device_id": "ABCDEFGHIJ",
    "link": "https://matrix.to/#/@anna:example.org"
  }
}
```

### `list_rooms`

The rooms the user is in or is invited to, most recently active first.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `filter` | string | `all` | `all`, `unread` (unread messages, or marked unread), `mentions`, `invites`, `direct`, `groups`, `spaces`, `favourites`, `low_priority` |
| `space` | string | | Only rooms in this space and its sub-spaces (link or ID) |
| `limit` | integer | 50 | 1 to 200 |
| `offset` | integer | 0 | Rooms to skip: the previous page's `next_offset` |

Result: `RoomList`.

| Field | Type | Meaning |
| --- | --- | --- |
| `rooms` | [`Room`](#room)[] | This page |
| `total` | integer | Rooms matching, on all pages |
| `next_offset` | integer \| null | The next page's `offset`; null on the last |

### `search_rooms`

Finds rooms the user is in or invited to by name, address (alias) or ID, and
direct chats also by the other person's ID. Case doesn't matter. Whole
matches come first, then matches at the start of a word, then anywhere;
ties go to the most recently active.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `query` | string | required | 1 to 200 characters |
| `limit` | integer | 10 | 1 to 50 |

Result: `{ "rooms": [Room] }`.

### `get_room`

Everything about a room the user is in or invited to.

| Argument | Type | Meaning |
| --- | --- | --- |
| `room` | string | Link, ID (`!id:server`) or address (`#name:server`) |

Result: `RoomDetails`.

| Field | Type | Meaning |
| --- | --- | --- |
| `room` | [`Room`](#room) | Its summary |
| `access` | string \| null | Who may join: `invite`, `knock`, `space_members`, `public`, `other`. Null for an invitation |
| `access_spaces` | string[] | For `space_members`, the spaces' IDs |
| `history_visibility` | string \| null | Who can read the history: `since_invited`, `since_joined`, `members`, `anyone`. Null for an invitation |
| `spaces` | `{ room_id, name, link }[]` | The spaces the room is in |
| `power_level` | integer \| null | The user's power level (100 admin, 50 moderator, 0 member) |
| `pinned_messages` | integer | How many messages are pinned |
| `invited_by` | string \| null | For an invitation, who sent it |
| `avatar` | string \| null | The room's photo, `mxc://…` |

### `get_room_members`

The joined members of a room: moderators first, then by name.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `room` | string | required | Link, ID or address |
| `query` | string | | Only members whose name or ID contains this |
| `limit` | integer | 200 | 1 to 1000 |

Result: `{ room_id, total, members: [Member] }`. `total` counts every
matching member, and `members` holds the first `limit` of them.

| `Member` field | Type | Meaning |
| --- | --- | --- |
| `user_id` | string | Matrix ID |
| `display_name` | string \| null | Name, without the status |
| `status` | string \| null | Status kept in the name |
| `power_level` | integer | Power level in the room |
| `role` | string | `admin` (100+), `moderator` (50 to 99), `member` |
| `link` | string | Link to the person |

### `search_users`

Finds people by name or Matrix ID. The people of the user's direct chats
come first, then the homeserver's user directory (people who share a room
with the user, or who are public). A full Matrix ID is always returned.

Arguments: as for [`search_rooms`](#search_rooms).

Result: `{ "users": [User] }`.

### `get_user`

A person's profile. Someone on another server only if they share a room
with the user (see [lookups](#tools)).

| Argument | Type | Meaning |
| --- | --- | --- |
| `user` | string | Link or Matrix ID |
| `room` | string | Optional. A room, for their name and power level there |

Result: `UserDetails`.

| Field | Type | Meaning |
| --- | --- | --- |
| `user_id` | string | Matrix ID |
| `display_name` | string \| null | Name (in the room, when given), without the status |
| `status` | string \| null | Status kept in the name, else the one set with their presence |
| `avatar` | string \| null | Photo, `mxc://…` |
| `presence` | `{ state, last_active_seconds_ago }` \| null | `state` is `online`, `away` or `offline`. Null when the server doesn't share presence |
| `verified` | boolean \| null | The user verified them; null when their keys are unknown |
| `ignored` | boolean | The user ignores them |
| `direct_room_id` | string \| null | The direct chat with them |
| `power_level` | integer \| null | Their power level in the room given |
| `link` | string | Link to them |

### `read_messages`

A page of a room's messages, oldest first. Thread replies are left out: a
thread's first message has `thread_replies`, and
[`read_thread`](#read_thread) reads them. Room events are left out too,
unless `include_events` is true, and `hidden_events` counts them: a room
created a moment ago has no `messages` but a few `hidden_events`.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `room` | string | required | A room's link, ID or address for its newest messages. A message link for the messages around it |
| `before` | string | | Messages older than this event (`$id`, or a message link) |
| `after` | string | | Messages newer than this event. Not with `before` |
| `limit` | integer | 30 | 1 to 100 |
| `include_events` | boolean | false | Also return room events (joins, leaves, renames…) as `kind: "event"` |

Around a message, the page holds half the limit before it, then the message
and what follows. When that message is in a thread, the page is that
thread's, and `thread_root` says so.

Result: `MessagePage`.

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id` | string | |
| `thread_root` | string \| null | For a thread, its first message |
| `messages` | [`Message`](#message)[] | Oldest first |
| `older` | string \| null | Pass as `before` for the page before; null at the start of the room |
| `newer` | string \| null | Pass as `after` for the page after; null when known to be the newest, and in a thread |
| `hidden_events` | integer | Room events (joins, invites, renames…) left out of this stretch of the room, because `include_events` is off |

To read back through a room, call with the room, then again with
`before: older` until `older` is null. `older` and `newer` may be room
events rather than messages, so that no stretch is skipped or counted
twice. A page reached from a reply in a thread is of that thread, with
`thread_root` set.

### `read_thread`

A page of a thread, oldest first, starting with its first message.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `message` | string | required | The link of the thread's first message, or of any reply in it |
| `before` | string | | Replies older than this event, a reply in this thread |
| `limit` | integer | 30 | 1 to 100 |

Result: `MessagePage`, with `thread_root` set. A thread is read back from
its newest reply, so `newer` is always null.

### `list_threads`

A room's threads, most recent activity first, 30 a page.

| Argument | Type | Meaning |
| --- | --- | --- |
| `room` | string | Link, ID or address |
| `cursor` | string | Optional. The previous page's `cursor` |

Result: `{ room_id, threads: [Thread], cursor }`. `cursor` is null on the
last page.

| `Thread` field | Type | Meaning |
| --- | --- | --- |
| `event_id` | string | The thread's first message |
| `link` | string | Its link |
| `sender`, `sender_name` | string | Who started it |
| `text` | string | The first message's text |
| `replies` | integer | How many replies |
| `last_activity` | string | When it last moved |

### `get_message`

One message.

| Argument | Type | Meaning |
| --- | --- | --- |
| `message` | string | Its link |

Result: `MessageDetails`.

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id` | string | |
| `message` | [`Message`](#message) | The message |
| `thread_root` | string \| null | For a reply in a thread, the thread's first message |
| `versions` | `{ text, time }[]` | For an edited message, every version by its sender, oldest first |

### `search_messages`

Finds messages containing every word of a query; the last word may be the
start of a word. It searches the app's own index, which covers encrypted
rooms too, so it finds what the app has seen. Newest first.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `query` | string | required | 1 to 200 characters |
| `room` | string | | Only this room; every joined room when left out |
| `limit` | integer | 20 | 1 to 50 |

Result: `{ "messages": [MessageHit] }`.

| `MessageHit` field | Type | Meaning |
| --- | --- | --- |
| `room_id`, `room_name` | string | Where it is |
| `event_id`, `link` | string | The message |
| `thread_root` | string \| null | For a reply in a thread, the thread's first message |
| `sender`, `sender_name` | string | Who sent it |
| `text` | string | Its text |
| `time` | string | When |

### `get_pinned_messages`

| Argument | Type | Meaning |
| --- | --- | --- |
| `room` | string | Link, ID or address |

Result: `{ room_id, messages: [{ event_id, link, sender_name, text }] }`,
oldest pin first. `text` is one line of the message.

### `list_spaces`

The top-level spaces the user is in.

Arguments: none.

Result: `{ "spaces": [{ room_id, name, rooms, link }] }`. `rooms` counts
the rooms in the space and its sub-spaces.

### `get_space`

A space and every room and sub-space under it that its server describes,
depth first, including rooms the user isn't in. The space must be one the
app knows or one on the user's own server (see [lookups](#tools)).

| Argument | Type | Meaning |
| --- | --- | --- |
| `room` | string | The space's link, ID or address |

Result: `{ space: RoomCard, children: [RoomCard] }`.

### `preview_room`

What the user's homeserver tells about a room, including rooms the user
isn't in: one the app knows or one on the user's own server (see
[lookups](#tools)). Private rooms usually reveal little.

| Argument | Type | Meaning |
| --- | --- | --- |
| `room` | string | Link, ID or address |

Result: `{ "room": RoomCard }`.

### `search_public_rooms`

Public rooms on the user's homeserver whose name, address or topic
matches, most members first.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `query` | string | | Up to 200 characters; every public room when left out or empty |
| `limit` | integer | 20 | 1 to 50 |

Result: `{ "rooms": [RoomCard] }`.

### `list_devices`

The user's signed-in sessions: this one first, then by last use.

Arguments: none.

Result: `{ "devices": [Device] }`.

| `Device` field | Type | Meaning |
| --- | --- | --- |
| `device_id` | string | |
| `name` | string \| null | |
| `last_seen` | string \| null | When it was last used |
| `last_seen_ip` | string \| null | From where |
| `current` | boolean | This session (Work Chat) |
| `verified` | boolean \| null | Verified by the user; null when its keys are unknown |

### `get_attachment`

Downloads and decrypts the file of a message: an image, video, audio,
voice message, file or sticker. Messages from the other tools describe
their file (`attachment`: name, type, size) but never include it, so this
is how an agent looks at a screenshot or reads a document.

Only while the user lets agents download files. That is off by default; while it is off, the tool fails with `the user hasn't
let agents download files, images or other media; they can in Work Chat:
Settings > AI agents`. The switch is kept in the OS keychain with the
list of agents, like the sending choice.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `message` | string | required | The message's link |
| `thumbnail` | boolean | false | The thumbnail instead of the file (images and videos) |

At most 10 MiB is returned. A file whose message says it is larger fails
before it is downloaded, and asking for the thumbnail is the way to see a
large image. That size is the sender's word, so the download also stops
once it passes 10 MiB.

The result's `content` has two blocks: the JSON of `AttachmentInfo`, then
the file:

| File | Block |
| --- | --- |
| `image/*` | `{ "type": "image", "data": "<base64>", "mimeType": "…" }` |
| `audio/*` | `{ "type": "audio", "data": "<base64>", "mimeType": "…" }` |
| Text (`text/*`, JSON, XML, YAML, CSV) in UTF-8 | `{ "type": "text", "text": "…" }` |
| Anything else | `{ "type": "resource", "resource": { "uri": "mxc://…", "mimeType": "…", "blob": "<base64>" } }` |

`structuredContent` is the `AttachmentInfo`:

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id`, `event_id` | string | The message |
| `kind` | string | `image`, `video`, `audio`, `voice`, `file` or `sticker` |
| `filename` | string | |
| `mimetype` | string | As the sender gave it, else guessed from the first bytes |
| `size_bytes` | integer | Bytes returned |
| `thumbnail` | boolean | The thumbnail was returned |
| `returned_as` | string | `image`, `audio`, `text` or `resource` |

### `open`

Shows a room, a message or a person's profile in Work Chat and brings the
app forward. On macOS the Dock icon bounces if the app can't come forward
by itself.

- A room the user is in opens.
- A message opens its room, scrolled to it.
- A room the user isn't in shows a preview with a way to join. Nothing is
  joined or sent. Rooms and people are found as the other tools find them
  (see [lookups](#tools)), and the app is asked to reach the room through
  the user's homeserver only.

Opening a room is like the user opening it, so read receipts may follow as
usual.

| Argument | Type | Meaning |
| --- | --- | --- |
| `link` | string | A Matrix link, a `matrix:` URI, or a bare ID |

Accepted links (every tool takes the same forms):

| Points at | Forms |
| --- | --- |
| A room by ID | `https://matrix.to/#/!room:server?via=server`, `matrix:roomid/room:server`, `!room:server` |
| A room by address | `https://matrix.to/#/#alias:server`, `matrix:r/alias:server`, `#alias:server` |
| A message | `https://matrix.to/#/!room:server/$event?via=server`, `matrix:roomid/room:server/e/event` |
| A person | `https://matrix.to/#/@user:server`, `matrix:u/user:server`, `@user:server` |

Result: `{ opened, room_id, event_id, user_id }`. `opened` is `room`,
`message`, `profile` or `room_preview`.

### `send_message`

Posts a message to a room the user is in, or to a person, as the user,
where the user's choice allows:

| Choice | Agents may send to |
| --- | --- |
| All chats | Any room |
| Personal chats only | Direct chats |
| Group chats only | Rooms that aren't direct chats |
| Nowhere (the default) | Nothing |

Elsewhere, and in a room hidden from agents, it fails and says why and
where to change it. Agents together may send 10 messages a minute, the
calls they ask for included.

Given a person, the message goes to the user's direct chat with them. If
there is none, the chat is created first, end-to-end encrypted, with an
invitation for them, and `chat_created` is true. This counts as sending to
a direct chat, so it needs **All chats** or **Personal chats only**. A chat
is created only with someone the homeserver knows and may be asked about
(see [lookups](#tools)), and nothing is created when the message would be
refused anyway. If their direct chat is hidden from agents, or the user has
yet to accept their invitation to one, it fails.

The choice and the hidden rooms are kept in the OS keychain with the list
of agents, not in the settings file, which an agent with a shell could
change. The switch of earlier versions reads as **All chats** when it was
on.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `room` | string | required | The room's link, ID or address (not a message link), or a person's link or ID |
| `text` | string | required | Markdown, up to 10,000 characters |
| `reply_to` | string | | A message of the room to answer: its link or event ID (a link to another room's message fails). A reply to a message in a thread stays in that thread |
| `in_thread` | boolean | false | Post into `reply_to`'s thread (starting one if it has none) as a plain message of it, not a reply |

Result: `{ room_id, event_id, link, chat_created }`.

Every message is labelled with the name the agent was approved under, so
people see who wrote it in any Matrix client:

- `msgtype` is `m.notice`, the type for automated senders. Clients show
  notices apart (Element greys them), bots don't answer them, and the
  spec's default push rule `.m.rule.suppress_notices` means they notify
  no one, mentions included. `m.mentions` is empty too, for users who
  turned that rule off.
- `body` starts with `[<agent>] `.
- `formatted_body` starts with a coloured label: `<span
  data-mx-bg-color="#6d4fe0" data-mx-color="#ffffff"><b> <agent> </b></span>`.
- `io.github.johnthecat.work_chat.agent` is `{ "name": "<agent>" }`. Work
  Chat reads it, draws the name as a chip, and leaves the two labels above
  out of the text. [`read_messages`](#read_messages) returns it as
  `agent`. It counts only on a notice whose `body` starts with the same
  name's label, and only a label holding that name is left out, so Work
  Chat shows what other clients show.

```json
{
  "msgtype": "m.notice",
  "body": "[Claude Code] Build is green.",
  "format": "org.matrix.custom.html",
  "formatted_body": "<span data-mx-bg-color=\"#6d4fe0\" data-mx-color=\"#ffffff\"><b> Claude Code </b></span> Build is green.",
  "io.github.johnthecat.work_chat.agent": { "name": "Claude Code" },
  "m.mentions": {}
}
```

The label is the sender's own claim, like anything in a message: it tells
that an agent wrote the message, and proves nothing about which.

### `start_call`

Calls a person, or starts a call in a room the user is in. When a call is
already going there, it joins that one.

Only while the user lets agents start calls. That is off by default, and
kept in the OS keychain with the list of agents. Even then a call never
starts by itself, because it turns on the user's microphone and notifies
people: Work Chat asks the user each time, naming the agent and the room, or
the person with their Matrix ID. Like the approval of an agent, no key
answers the question, and agreeing works only after 1.5 seconds. If they
agree, the call opens in its own window.

| Argument | Type | Default | Meaning |
| --- | --- | --- | --- |
| `room` | string | required | A person's link or ID, or a room's link, ID or address |

A person is called in the user's direct chat with them. If there is none,
it is created once the user agrees, under the same rules as for
[`send_message`](#send_message). To call someone by name, find them with
[`search_users`](#search_users) and pass their `link`.

Result: `{ room_id, answer, already_going }`.

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id` | string \| null | The call's room; null when the person has no chat with the user (yet) |
| `answer` | string | `started`: the user agreed and the call opens. `declined`. `waiting`: no answer within 20 seconds, and the question stays on screen |
| `already_going` | boolean | There was a call in the room, so the user was asked to join it |

Agents ask about one call at a time: while a question is on screen, the
tool fails. It also fails for a space, a room hidden from agents, and when
the homeserver has no server for calls.

## Types

Optional fields are always present, as `null` when they have no value.
Times are RFC 3339 in the computer's time zone
(`2026-12-11T23:09:41+01:00`). Every `link` is a `https://matrix.to/#/…`
link that the tools take back.

### `CurrentUser`

| Field | Type | Meaning |
| --- | --- | --- |
| `user_id` | string | Matrix ID, `@name:server` |
| `display_name` | string \| null | Display name, without the status |
| `status` | string \| null | Status kept in the display name: `Anna \| OOO` gives `OOO` |
| `homeserver` | string | Homeserver URL |
| `device_id` | string \| null | This session's device ID |
| `link` | string | Link to the user |

### `Room`

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id` | string | `!id:server` |
| `name` | string | Display name; the room ID if it has none |
| `kind` | string | `direct`, `group` or `space` |
| `membership` | string | `joined` or `invited` |
| `direct_user` | string \| null | For a direct chat, the other person |
| `alias` | string \| null | Main address, `#name:server` |
| `topic` | string \| null | Cut at 500 characters |
| `members` | integer | Joined members |
| `encrypted` | boolean | End-to-end encrypted |
| `unread` | integer | Unread messages |
| `mentions` | integer | Unread mentions of the user |
| `marked_unread` | boolean | The user marked it unread |
| `favourite` | boolean | Marked as a favourite |
| `low_priority` | boolean | Marked low priority |
| `last_activity` | string \| null | When something last happened in it, as far as the app knows |
| `link` | string | By address when it has one, else by ID with `via` servers |

### `User`

| Field | Type | Meaning |
| --- | --- | --- |
| `user_id` | string | Matrix ID |
| `display_name` | string \| null | Display name, without the status |
| `status` | string \| null | Status kept in the display name |
| `direct_room_id` | string \| null | The direct chat with them |
| `link` | string | Link to the person |

### `Message`

| Field | Type | Meaning |
| --- | --- | --- |
| `event_id` | string | `$id` |
| `link` | string | Link to the message |
| `sender` | string | Who sent it |
| `sender_name` | string | Their display name now, which may differ from the one they had when they sent it |
| `own` | boolean | Sent by the user |
| `time` | string | When it was sent |
| `kind` | string | See below |
| `text` | string \| null | The text, a file's caption, a poll's question, a location's description, or what an event or undecryptable message is |
| `attachment` | object \| null | For files: `{ filename, mimetype, size_bytes, width, height, duration_seconds, has_thumbnail }` |
| `poll` | object \| null | `{ question, answers: [{ id, text, votes, mine }], total_votes, max_selections, ended, disclosed }` |
| `location` | object \| null | `{ geo_uri, live, until }` |
| `reply_to` | object \| null | `{ event_id, sender_name, text, unavailable }`. `text` is one line of it. When the message replied to can't be loaded (deleted, or out of the user's reach), `unavailable` is true and the other two are null |
| `thread_replies` | integer \| null | For a thread's first message, how many replies |
| `reactions` | `{ key, count, senders }[]` | Each emoji, and who reacted with it |
| `edited` | boolean | `get_message` has the versions |
| `seen_by` | string[] | Others whose latest read receipt is on this message |
| `warning` | string \| null | In an encrypted room, why it can't be fully trusted; see below. Null for room events and deleted messages |
| `agent` | string \| null | The AI agent that wrote it for its sender, by the message's own label ([`send_message`](#send_message)); the label is left out of `text` |

`kind` is one of:

- `text`, `notice` (from a bot), `emote` (`/me`);
- `image`, `video`, `audio`, `voice`, `file`, `sticker`;
- `poll`, `location`, `live_location`, `call`;
- `redacted` (deleted), `undecryptable` (`text` says why);
- `event`: joins, renames and other room changes, only with
  `include_events`;
- `unsupported`: `text` names it.

`warning` is one of:

| Value | Meaning |
| --- | --- |
| `not_encrypted` | Sent unencrypted in an encrypted room |
| `sender_mismatch` | The session that sent it doesn't belong to the person shown as its sender |
| `identity_changed` | The sender was verified before, but their identity has changed since |
| `sender_unverified` | The user hasn't verified the sender. Common; weak on its own |
| `session_unverified` | The sender hasn't verified the session they sent it from |
| `unknown_session` | Sent from a session that is unknown or deleted |
| `from_key_backup` | Its key came from the key backup, which can't confirm who sent it. Usual for messages from before this session signed in, the user's own included; not a sign of a problem by itself |

### `RoomCard`

A room as its server describes it, whether or not the user is in it.

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id` | string | |
| `name` | string | |
| `topic` | string \| null | |
| `alias` | string \| null | |
| `members` | integer | Joined members |
| `is_space` | boolean | |
| `access` | string | `open` (anyone, or members of a space it is in), `knock` or `invite_only` |
| `joined` | boolean | The user is in it |
| `parent` | string \| null | In a space listing, the space it was found in |
| `depth` | integer | In a space listing, how deep below the space; its own rooms are at 1 |
| `suggested` | boolean | In a space listing, the space suggests it |
| `link` | string | By address, else by ID with `via` servers |

## Errors

JSON-RPC errors, with the HTTP status they come with:

| Code | Status | When |
| --- | --- | --- |
| `-32700` | 400 | The body isn't JSON (or isn't UTF-8) |
| `-32600` | 400 | Not one JSON-RPC 2.0 message, a bad `id`, `params` not an object, a response sent by the client. Also sent with a 403 for a foreign `Origin` |
| `-32601` | 404 | Unknown method |
| `-32602` | 400 | `_meta` is missing the protocol version or the client capabilities, an unknown tool, no tool name, `arguments` not an object, a `tools/list` cursor |
| `-32020` | 400 | A required header is missing or doesn't match the body |
| `-32022` | 400 | Another protocol version, or `initialize`. `data` is `{ "supported": ["2026-07-28"], "requested": "…" }` |

HTTP statuses without a JSON-RPC body:

| Status | When |
| --- | --- |
| 202 | A notification was accepted |
| 401 | No valid access token (see below) |
| 403 | Unknown `Host` |
| 405 | `GET` or `DELETE` on `/mcp` |
| 413 | Body over 1 MiB |

## Authorization

Without a valid token, `/mcp` answers `401` with a challenge that says where
to sign in:

```
WWW-Authenticate: Bearer resource_metadata="http://127.0.0.1:PORT/.well-known/oauth-protected-resource/mcp", scope="chats"
```

A token that is wrong, expired or forgotten also gets
`error="invalid_token"` in the challenge.

### Endpoints

| Path | Method | What |
| --- | --- | --- |
| `/.well-known/oauth-protected-resource/mcp` (or without `/mcp`) | GET | Protected resource metadata (RFC 9728) |
| `/.well-known/oauth-authorization-server` | GET | Authorization server metadata (RFC 8414) |
| `/register` | POST (JSON) | Dynamic client registration (RFC 7591) |
| `/authorize` | GET | Authorization request; leads to the user's approval |
| `/authorize/wait?request=…` | GET | The page the browser waits on during the approval |
| `/token` | POST (form) | Access and refresh tokens |
| `/revoke` | POST (form) | Token revocation (RFC 7009) |

The issuer is the server's address as the client reached it:
`http://127.0.0.1:PORT` or `http://localhost:PORT`. Tokens work for both.
Metadata and token responses are sent with `Cache-Control: no-store`.

Protected resource metadata:

```json
{
  "resource": "http://127.0.0.1:PORT/mcp",
  "authorization_servers": ["http://127.0.0.1:PORT"],
  "scopes_supported": ["chats"],
  "bearer_methods_supported": ["header"],
  "resource_name": "Work Chat"
}
```

Authorization server metadata:

```json
{
  "issuer": "http://127.0.0.1:PORT",
  "authorization_endpoint": "http://127.0.0.1:PORT/authorize",
  "token_endpoint": "http://127.0.0.1:PORT/token",
  "registration_endpoint": "http://127.0.0.1:PORT/register",
  "revocation_endpoint": "http://127.0.0.1:PORT/revoke",
  "scopes_supported": ["chats"],
  "response_types_supported": ["code"],
  "grant_types_supported": ["authorization_code", "refresh_token"],
  "code_challenge_methods_supported": ["S256"],
  "token_endpoint_auth_methods_supported": ["none"],
  "revocation_endpoint_auth_methods_supported": ["none"],
  "authorization_response_iss_parameter_supported": true,
  "client_id_metadata_document_supported": true
}
```

### Client registration

All clients are public: none has a secret.

**Client ID Metadata Document** (preferred by the spec): the `client_id` is
an HTTPS URL, and the JSON document at that URL must contain:

- `client_id`, equal to the URL;
- `client_name`;
- `redirect_uris`.

The approval dialog shows the URL's host as vouching for the name. Because
the client chooses the URL, the server fetches it only if:

- it is `https` and has a path, and no user name, password or fragment;
- the host resolves to public addresses only, and the address checked is
  the one connected to;
- the answer is a `200` without redirects or a proxy, within 5 seconds
  and 16 KiB;
- fewer than two approvals are waiting.

A fetched document is reused for 10 minutes; at most 20 are kept.

**Dynamic registration**, `POST /register`:

```json
{ "client_name": "My Agent", "redirect_uris": ["http://localhost:33418/callback"] }
```

```json
{
  "client_id": "wc-…",
  "client_id_issued_at": 1765480000,
  "client_name": "My Agent",
  "redirect_uris": ["http://localhost:33418/callback"],
  "grant_types": ["authorization_code", "refresh_token"],
  "response_types": ["code"],
  "token_endpoint_auth_method": "none"
}
```

The answer is `201`. The approval dialog warns that the name isn't verified.

Redirect URIs must be `http://localhost`, `http://127.0.0.1` or
`http://[::1]` (any port), or `https`, and can't have a fragment. A
client may register up to 5, of up to 512 characters each. A client is
saved in the keychain only once an agent of it is let in. A
redirect URI back to this computer matches the registered one on any port
(RFC 8252). Any other redirect URI must match exactly.

Registration errors: `invalid_redirect_uri`, `invalid_client_metadata`
(status 400), and `temporarily_unavailable` (503) when 100 clients are
registered and all are in use.

### Approval

`GET /authorize` takes these parameters:

- `response_type=code`
- `client_id`
- `redirect_uri`
- `state`
- `code_challenge`, with `code_challenge_method=S256`; PKCE is required
- `scope`, optional: `chats`, and `offline_access` is accepted
- `resource`, optional (RFC 8707): `http://127.0.0.1:PORT/mcp` or the
  `localhost` form

A request a website sent the browser with (`Sec-Fetch-Site: cross-site`)
gets an error page with status 403: agents open this URL themselves.

When the request is valid, the browser goes to `/authorize/wait`. That page
reloads every second while Work Chat asks the user. The dialog shows:

- the agent's name;
- who vouches for it, or a warning that nobody does;
- a warning when its access comes back to this computer, where any program
  could use a vouched-for name;
- the host its access goes to.

The dialog comes forward by itself, so no key answers it, and **Allow**
works only after it has been on screen for 1.5 seconds: a keypress or
click meant for another window can't let an agent in.

When the user answers, the browser goes back to the `redirect_uri` with
`code`, `state` and `iss` (RFC 9207), or with `error=access_denied`. An
unanswered request is denied after 5 minutes.

Some requests are never sent back to the client. If the client is unknown,
its metadata can't be used, or the `redirect_uri` isn't one it registered,
the browser shows an error page with status 400 instead.

These errors are sent back to the `redirect_uri`:

- `unsupported_response_type`
- `invalid_request`: PKCE is missing or isn't `S256`
- `invalid_target`: another `resource`
- `invalid_scope`
- `temporarily_unavailable`: two approvals are already waiting

### Tokens

`POST /token`, form-encoded:

| `grant_type` | Fields |
| --- | --- |
| `authorization_code` | `code`, `code_verifier`, `client_id`; optional `redirect_uri` and `resource`, which must match the authorization request |
| `refresh_token` | `refresh_token`, `client_id`; optional `resource` |

```json
{
  "access_token": "wca_…",
  "token_type": "Bearer",
  "expires_in": 3600,
  "refresh_token": "wcr_…",
  "scope": "chats"
}
```

- A code lasts 60 seconds and works once. A failed exchange also uses it up.
- Access tokens last an hour.
- An agent's "last used" time is saved when it is 10 minutes newer than
  the saved one.
- Every refresh returns a new refresh token, and the old one stops
  working. If an old one is used again, someone copied it, so the agent
  loses all access and has to be approved again.
- An agent unused for 90 days can't refresh and has to be approved again.
- At most 50 agents are kept. Approving another forgets the one used
  longest ago.
- An approval is for the Matrix account signed in when it was given. While
  another account is signed in, or none, its tokens don't work and it
  can't refresh; nobody can be approved while signed out (503).
- If the keychain can't save the new agent, the exchange fails with
  `temporarily_unavailable` (503): an agent is let in only if it can be
  let go again after a restart. `Authority::save_error` reports why.

Errors (status 400): `invalid_request`, `invalid_grant`, `invalid_target`,
`unsupported_grant_type`.

`POST /revoke` with `token=` (either token) ends the agent's access. It
always answers `200`.

### Storage

- The list of agents, the clients they registered, whether agents may
  download files or start calls, where they may send and the rooms hidden from them are
  kept in the OS keychain
  (account `ai-agents`), through the [`Vault`] trait. Windows keeps at
  most 2560 bytes in a credential, so there a longer list is split across
  `ai-agents-1`, `ai-agents-2`….
- Only on macOS is that item the app's own. On Windows and Linux any
  program running as the user can read and change it, as it can the
  Matrix session the app keeps in the same store. Nothing in the app can
  stop that; a program that can do it can already read the user's chats.
- Only SHA-256 hashes of tokens are stored.
- Access tokens and codes are kept only in memory, so they don't survive a
  restart. Agents refresh.
- Forgetting an agent ([`Authority::forget`]) ends its access at once.

## Request log

Every request from an agent with a valid token is written to that agent's
own log: `agent-logs/<agent-id>.log` in the app's data folder, readable only
by the user. One JSON object per line:

```json
{"time":"2026-12-11T23:09:41.120+01:00","agent":"Claude Code","verified_host":null,"agent_id":"…"}
{"time":"2026-12-11T23:09:42.007+01:00","id":1,"method":"tools/call","params":{"name":"search_rooms","arguments":{"query":"design"}},"client":{"name":"claude-code","version":"2.1.345"}}
{"time":"2026-12-11T23:09:43.512+01:00","notification":"notifications/cancelled","params":{"requestId":1}}
{"time":"2026-12-11T23:09:44.300+01:00","invalid":true,"bytes":8}
```

- The first line names the agent.
- Each request line has the time, `id`, `method` and `params`. `_meta` is
  left out, except for the client's name and version.
- The `text` of a `send_message` call is message content: it is logged
  as its length only (`"[12 characters, not logged]"`).
- A message that can't be read is logged with its size only: it may hold
  a message the agent meant to send.
- Nothing the server answered is logged, and neither are tokens.
- Each line is written before the request runs.
- At 10 MiB a log moves to `<agent-id>.1.log` and a new one begins.
- Logs are kept after the agent is forgotten.

## Using the crate

The app wires it up in `crates/app/src/mcp.rs`. In short:

```rust
use std::sync::Arc;
use work_chat_mcp::{AuditLog, Authority, Server, SessionBackend, http};

// Agents, kept in a `Vault`, with what they may do; approvals arrive on
// `consent_rx` as `ConsentRequest`s, answered on their `reply` channel.
let (consent_tx, consent_rx) = tokio::sync::mpsc::unbounded_channel();
let authority = Authority::new(Box::new(my_vault), consent_tx);
// The Matrix account approvals are for; `None` while signed out.
authority.set_account(Some(user_id.to_string()));

// The tools, over the signed-in session; `open` sends links to the UI, and
// `start_call` a `CallRequest` for it to ask the user about.
let backend = SessionBackend::new(session_rx, open_tx, calls_tx, authority.clone());
let server = Arc::new(Server::new(backend));

let log = Some(Arc::new(AuditLog::new(logs_dir)));
let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
http::serve(listener, server, authority.clone(), log).await?;
```

| Item | Role |
| --- | --- |
| [`Backend`] | What the tools read and do: a method per tool, taking its input and returning its result. [`SessionBackend`] is the app's; tests use a fake |
| [`Server`] | Answers one JSON-RPC request (`Server::request`) |
| [`http::serve`] | The axum server: `/mcp` and the OAuth endpoints |
| [`Authority`] | The authorization server: clients, approvals, tokens, and what agents may do. `agents()`, `forget()`, `permissions()`, `set_files()`, `set_calls()`, `set_sending()`, `hidden_rooms()`, `hide_rooms()`, `show_room()`, `save_error()` and `changes()` back the app's controls |
| [`Permissions`] | Where agents may send ([`Sending`]) and the rooms hidden from them |
| [`Vault`] | Where the list of agents is kept (the app uses the keychain) |
| [`ConsentRequest`] | One approval to ask the user about. Dropping its `reply` means no |
| [`AuditLog`] | The per-agent request logs |

Modules:

| File | Contents |
| --- | --- |
| `protocol.rs` | JSON-RPC messages, `_meta` checks, results and error codes |
| `server.rs` | `server/discover`, `tools/list`, `tools/call` |
| `tools.rs` | Tool definitions and schemas, argument checks |
| `types.rs` | The tools' inputs and results, which the schemas come from |
| `session.rs` | The tools over a Work Chat session: what they may look up, hidden rooms left out |
| `http.rs` | Streamable HTTP, connection limits, header checks, Host and Origin checks, OAuth routes |
| `oauth.rs` | The authorization server |
| `cimd.rs` | Fetching Client ID Metadata Documents safely |
| `audit.rs` | Request logs |
| `permissions.rs` | Whether agents may download files or start calls, where they may send, and the rooms hidden from them |
| `tests.rs` | Whole exchanges over HTTP: sign-in, tools, errors, tokens, sending, connections, logs |
| `demo_tests.rs` | The tools over a real session, on the demo's fake homeserver (feature `demo`) |

Run the tests with `cargo test -p work-chat-mcp --features demo`. To see
what a real agent makes of the tools, with no real account involved, run
`cargo test -p work-chat-mcp --features demo serve_the_demo -- --ignored --nocapture`
and connect it to the address printed, with the token as a bearer token.

[`Backend`]: src/tools.rs
[`SessionBackend`]: src/session.rs
[`Server`]: src/server.rs
[`http::serve`]: src/http.rs
[`Authority`]: src/oauth.rs
[`Authority::forget`]: src/oauth.rs
[`Vault`]: src/oauth.rs
[`ConsentRequest`]: src/oauth.rs
[`Permissions`]: src/permissions.rs
[`Sending`]: src/permissions.rs
[`AuditLog`]: src/audit.rs
