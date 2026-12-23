//! A demo account for screenshots: invented people and chats (chats.rs)
//! served by a fake homeserver on 127.0.0.1, the wiremock server the tests
//! use. Only in builds with the `demo` feature, which also gives the app a
//! data folder and keychain entry of its own (store::APP_DIR): a real
//! account is never touched, and every run starts from the same state.

mod chats;
mod pictures;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use anyhow::{Context as _, Result};
use matrix_sdk::{
    SessionMeta, SessionTokens,
    authentication::matrix::MatrixSession,
    encryption::EncryptionSettings,
    ruma::{OwnedUserId, push::Ruleset},
};
use serde_json::{Map, Value, json};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};

use self::chats::{Chat, Happening, ME, PEOPLE, SERVER, mxc, user_id};
use crate::Session;

/// Clear everything a previous demo run left (store, settings, window
/// place), so each run looks the same. Call before anything reads them.
pub fn reset() {
    const { assert!(matches!(crate::store::APP_DIR.as_bytes(), b"work-chat-demo")) };
    let Ok(dir) = crate::store::data_dir() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        // The single-instance lock is held by this very process.
        if path.file_name().is_some_and(|name| name == "instance.lock") {
            continue;
        }
        let _ = crate::store::remove_path(&path);
    }
}

/// The time the demo's history leads up to: now, to the minute. (A fixed
/// time of day would put messages in the future earlier in the day, and
/// the chat list shows those as sent now.)
fn now() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    now.as_secs() / 60 * 60_000
}

/// Start the fake server and sign in to it. With `live`, people keep
/// typing and writing for a couple of minutes (chats::SCRIPT). With
/// `long`, there is also a chat with hundreds of messages, `!long`, for
/// the frame benchmark.
pub async fn start(live: bool, long: bool) -> Result<Option<Session>> {
    let now = now();
    let mut pictures = pictures::all();
    let faces = pictures::faces().await;
    let _ = FACES.set(faces.iter().map(|face| face.name.to_owned()).collect());
    pictures.extend(faces);
    let mut chats = chats::all(now, &pictures);
    if long {
        chats.push(chats::long(now, &pictures));
    }
    let account_data = global_account_data(&chats);
    let media = pictures.into_iter().map(|picture| (picture.name.to_owned(), picture.png)).collect();
    let state = Arc::new(Mutex::new(State { chats, media, account_data, live, ..State::default() }));
    // Never recorded: the sync polls would pile up for as long as it runs.
    let server = MockServer::builder().disable_request_recording().start().await;
    Mock::given(any()).respond_with(Homeserver(state.clone())).mount(&server).await;
    let uri = server.uri();
    // Up for as long as the process; tests start several.
    static SERVERS: Mutex<Vec<MockServer>> = Mutex::new(Vec::new());
    SERVERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(server);

    let store = crate::store::StoreLocation::new_random()?;
    let client = crate::session::client_builder(&store.path, &store.passphrase)
        .homeserver_url(&uri)
        // No key backup or cross-signing to set up on a fake server.
        .with_encryption_settings(EncryptionSettings::default())
        .build()
        .await
        .context("opening the demo store")?;
    let me: OwnedUserId = user_id(ME).try_into()?;
    let session = MatrixSession {
        meta: SessionMeta { user_id: me, device_id: "DEMODEVICE".into() },
        tokens: SessionTokens { access_token: "demo-token".to_owned(), refresh_token: None },
    };
    client.restore_session(session).await.context("signing in to the demo server")?;
    let session = Session::start(client, &store.path).await?;
    if live {
        tokio::spawn(play(state));
    }
    Ok(Some(session))
}

/// Run chats::SCRIPT: each happening reaches the client with the next sync.
async fn play(state: Arc<Mutex<State>>) {
    let started = tokio::time::Instant::now();
    for (seconds, happening) in chats::SCRIPT {
        tokio::time::sleep_until(started + Duration::from_secs(*seconds)).await;
        let mut state = lock(&state);
        match happening {
            Happening::Typing { room, who } => {
                let room = format!("!{room}:{SERVER}");
                state.typing.insert(room, who.iter().map(|who| user_id(who)).collect());
            }
            Happening::Says { room, from, body } => {
                let room = format!("!{room}:{SERVER}");
                if let Some(chat) = state.chat_mut(&room) {
                    chat.now = now();
                    chat.text(from, 0., body);
                    let event = chat.events.last().cloned().expect("just posted");
                    state.pending.entry(room).or_default().push(event);
                }
            }
        }
    }
}

/// The people whose photo was found (pictures::faces); the others show
/// their initials.
static FACES: OnceLock<std::collections::HashSet<String>> = OnceLock::new();

/// Someone's photo, if there is one.
fn face(local: &str) -> Option<String> {
    let name = chats::face_of(local);
    FACES.get()?.contains(&name).then(|| mxc(&name))
}

#[derive(Default)]
struct State {
    chats: Vec<Chat>,
    media: HashMap<String, Vec<u8>>,
    /// New timeline events per room, for the next sync.
    pending: HashMap<String, Vec<Value>>,
    /// Receipt events per room, for the next sync.
    receipts: HashMap<String, Value>,
    /// Who is typing per room, for the next sync.
    typing: HashMap<String, Vec<String>>,
    account_data: Vec<Value>,
    /// Rooms created since the last sync, which brings them with the list
    /// of direct chats.
    created: Vec<String>,
    pos: u64,
    sent: u64,
    live: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl State {
    fn chat(&self, room: &str) -> Option<&Chat> {
        self.chats.iter().find(|chat| chat.id == room)
    }

    fn chat_mut(&mut self, room: &str) -> Option<&mut Chat> {
        self.chats.iter_mut().find(|chat| chat.id == room)
    }
}

/// Direct chats and push rules: muted rooms get a rule that never notifies.
fn global_account_data(chats: &[Chat]) -> Vec<Value> {
    let direct: Map<String, Value> =
        chats.iter().filter_map(|chat| Some((user_id(chat.dm?), json!([chat.id])))).collect();
    let me: OwnedUserId = user_id(ME).try_into().expect("a valid user ID");
    let mut rules = serde_json::to_value(Ruleset::server_default(&me)).expect("push rules serialize");
    if let Some(overrides) = rules["override"].as_array_mut() {
        for chat in chats.iter().filter(|chat| chat.muted) {
            overrides.insert(
                0,
                json!({
                    "rule_id": chat.id,
                    "default": false,
                    "enabled": true,
                    "conditions": [{ "kind": "event_match", "key": "room_id", "pattern": chat.id }],
                    "actions": [],
                }),
            );
        }
    }
    vec![
        json!({ "type": "m.direct", "content": direct }),
        json!({ "type": "m.push_rules", "content": { "global": rules } }),
    ]
}

fn state_event(kind: &str, key: &str, sender: &str, content: Value) -> Value {
    json!({
        "type": kind,
        "state_key": key,
        "event_id": format!("$state-{}-{key}", kind.replace('.', "-")),
        "sender": user_id(sender),
        "origin_server_ts": 1_700_000_000_000u64,
        "content": content,
    })
}

/// A room's state: creation, members, name, encryption, space links, pins.
fn room_state(chat: &Chat) -> Vec<Value> {
    let creator = chat.members.get(1).copied().unwrap_or(ME);
    let mut create = json!({ "room_version": "11" });
    if chat.is_space {
        create["type"] = json!("m.space");
    }
    let mut users = Map::new();
    users.insert(user_id(creator), json!(100));
    users.insert(user_id(ME), json!(if chat.dm.is_some() { 100 } else { 50 }));
    let mut state = vec![
        state_event("m.room.create", "", creator, create),
        state_event(
            "m.room.power_levels",
            "",
            creator,
            json!({
                "users": users,
                "users_default": 0,
                "events_default": if chat.admins_only { 100 } else { 0 },
                "state_default": 50,
                "invite": 0, "kick": 50, "ban": 50, "redact": 50,
            }),
        ),
        state_event("m.room.join_rules", "", creator, json!({ "join_rule": "invite" })),
        state_event("m.room.history_visibility", "", creator, json!({ "history_visibility": "shared" })),
    ];
    if !chat.is_space {
        state.push(state_event("m.room.encryption", "", creator, json!({ "algorithm": "m.megolm.v1.aes-sha2" })));
    }
    if let Some(name) = chat.name {
        state.push(state_event("m.room.name", "", creator, json!({ "name": name })));
    }
    if let Some(topic) = chat.topic {
        state.push(state_event("m.room.topic", "", creator, json!({ "topic": topic })));
    }
    if let Some(avatar) = chat.avatar {
        state.push(state_event("m.room.avatar", "", creator, json!({ "url": mxc(avatar) })));
    }
    for member in &chat.members {
        let mut content = json!({ "membership": "join", "displayname": chats::name_of(member) });
        if let Some(face) = face(member) {
            content["avatar_url"] = json!(face);
        }
        state.push(state_event("m.room.member", &user_id(member), member, content));
    }
    for child in &chat.children {
        state.push(state_event("m.space.child", child, creator, json!({ "via": [SERVER] })));
    }
    if let Some(parent) = &chat.parent {
        state.push(state_event("m.space.parent", parent, creator, json!({ "via": [SERVER], "canonical": true })));
    }
    if !chat.pinned.is_empty() {
        state.push(state_event("m.room.pinned_events", "", creator, json!({ "pinned": chat.pinned })));
    }
    // Event IDs must differ between rooms.
    let slug = chat.id.trim_start_matches('!').split(':').next().unwrap_or_default().to_owned();
    for event in &mut state {
        let id = event["event_id"].as_str().unwrap_or_default().replacen("$state", &format!("$state-{slug}"), 1);
        event["event_id"] = json!(id);
    }
    state
}

/// A read receipt event: each `(event, user)` pair read up to that event.
fn receipt(reads: &[(&str, String)], timestamp: u64) -> Value {
    let mut content = Map::new();
    for (event, user) in reads {
        let entry = content.entry(event.to_string()).or_insert_with(|| json!({ "m.read": {} }));
        entry["m.read"][user] = json!({ "ts": timestamp });
    }
    json!({ "type": "m.receipt", "content": content })
}

/// Where the user and others have read up to in a room.
fn initial_receipts(chat: &Chat) -> Value {
    let ids: Vec<&str> = chat
        .events
        .iter()
        .filter(|event| event["type"] != "m.reaction")
        .filter_map(|event| event["event_id"].as_str())
        .collect();
    let mut reads = Vec::new();
    if let Some(own) = ids.len().checked_sub(chat.unread + 1).and_then(|i| ids.get(i)) {
        reads.push((*own, user_id(ME)));
    }
    if let Some(last) = ids.last() {
        reads.extend(chat.seen_by.iter().map(|who| (*last, user_id(who))));
    }
    receipt(&reads, chat.last_timestamp())
}

fn room_json(chat: &Chat, bump: usize) -> Value {
    let others: Vec<&str> = chat.members.iter().copied().filter(|member| *member != ME).collect();
    let heroes: Vec<Value> = others
        .iter()
        .take(5)
        .map(|who| {
            let mut hero = json!({ "user_id": user_id(who), "displayname": chats::name_of(who) });
            if let Some(face) = face(who) {
                hero["avatar_url"] = json!(face);
            }
            hero
        })
        .collect();
    let mut room = json!({
        "initial": true,
        "timeline": chat.events,
        "required_state": room_state(chat),
        "joined_count": chat.members.len() as u64 + chat.more_members,
        "invited_count": 0,
        "heroes": heroes,
        "bump_stamp": bump,
        "limited": false,
        "num_live": 0,
    });
    if let Some(name) = chat.name {
        room["name"] = json!(name);
    }
    if chat.dm.is_some() {
        room["is_dm"] = json!(true);
    }
    room
}

struct Homeserver(Arc<Mutex<State>>);

impl Respond for Homeserver {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let segments: Vec<String> = request.url.path_segments().into_iter().flatten().map(decode).collect();
        let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
        // The path after /_matrix/client/<version> (or /_matrix/media/<version>,
        // given as media/…).
        let api: Vec<&str> = match segments.as_slice() {
            ["_matrix", "client", "versions"] => vec!["versions"],
            ["_matrix", "client", _, rest @ ..] => rest.to_vec(),
            ["_matrix", "media", _, rest @ ..] => [&["media"][..], rest].concat(),
            _ => Vec::new(),
        };
        let response = self.route(request.method.as_str(), &api, request);
        response.unwrap_or_else(|| {
            tracing::info!(method = %request.method, path = request.url.path(), "demo server: not handled");
            not_found()
        })
    }
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn not_found() -> ResponseTemplate {
    ResponseTemplate::new(404).set_body_json(json!({ "errcode": "M_NOT_FOUND", "error": "Not in the demo" }))
}

fn decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(str::from_utf8(h).ok()?, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy_owned(out)
}

impl Homeserver {
    fn route(&self, method: &str, api: &[&str], request: &Request) -> Option<ResponseTemplate> {
        let body: Value = request.body_json().unwrap_or(Value::Null);
        let mut state = lock(&self.0);
        let response = match (method, api) {
            ("GET", ["versions"]) => ok(json!({
                "versions": ["v1.1", "v1.2", "v1.3", "v1.4", "v1.5", "v1.6", "v1.7", "v1.8", "v1.9", "v1.10", "v1.11", "v1.12"],
                "unstable_features": {
                    "org.matrix.simplified_msc3575": true,
                    "org.matrix.msc4143.stable": true,
                    "uk.half-shot.msc2666.query_mutual_rooms.stable": true,
                },
            })),
            ("POST", ["org.matrix.simplified_msc3575", "sync"]) => sync(&mut state, request, &body),
            ("GET", ["account", "whoami"]) => ok(json!({ "user_id": user_id(ME), "device_id": "DEMODEVICE" })),
            ("GET", ["capabilities"]) => ok(json!({ "capabilities": {} })),
            ("GET", ["pushrules", ..]) => ok(state.account_data[1]["content"].clone()),
            ("POST", ["keys", "upload"]) => ok(json!({ "one_time_key_counts": { "signed_curve25519": 50 } })),
            ("POST", ["keys", "query"]) => ok(json!({ "device_keys": {}, "failures": {} })),
            ("POST", ["keys", "device_signing", "upload"]) => ok(json!({})),
            ("POST", ["keys", "signatures", "upload"]) => ok(json!({ "failures": {} })),
            ("POST", ["keys", "claim"]) => ok(json!({ "one_time_keys": {}, "failures": {} })),
            ("GET", ["devices"]) => ok(json!({ "devices": [{
                "device_id": "DEMODEVICE",
                "display_name": crate::DEVICE_DISPLAY_NAME,
                "last_seen_ts": now(),
            }] })),
            ("GET", ["profile", user]) => ok(Value::Object(person(user)?)),
            ("GET", ["profile", user, field]) => {
                // Nobody has a photo: an empty answer, as for a field not set.
                let profile = person(user)?;
                let value: Map<String, Value> = profile.into_iter().filter(|(key, _)| key == field).collect();
                ok(Value::Object(value))
            }
            ("GET", ["presence", user, "status"]) => {
                let local = user.trim_start_matches('@').split(':').next()?;
                person(user)?;
                let mut presence = match chats::last_active(local) {
                    None => json!({ "presence": "online", "currently_active": true }),
                    Some(minutes) if minutes < 15 => {
                        json!({ "presence": "unavailable", "last_active_ago": minutes * 60_000 })
                    }
                    Some(minutes) => json!({ "presence": "offline", "last_active_ago": minutes * 60_000 }),
                };
                if local == "maya" {
                    presence["status_msg"] = json!("User interviews all week");
                }
                ok(presence)
            }
            ("GET", ["mutual_rooms"]) => {
                let (_, user) = request.url.query_pairs().find(|(key, _)| key == "user_id")?;
                let shared = |chat: &&Chat| chat.members.iter().any(|member| user_id(member) == user);
                let rooms: Vec<&str> = state.chats.iter().filter(shared).map(|chat| chat.id.as_str()).collect();
                ok(json!({ "count": rooms.len(), "joined": rooms }))
            }
            ("POST", ["user_directory", "search"]) => {
                let term = body["search_term"].as_str().unwrap_or_default().to_lowercase();
                let results: Vec<Value> = PEOPLE
                    .iter()
                    .filter(|(id, name, _)| *id != ME && (name.to_lowercase().contains(&term) || id.contains(&term)))
                    .map(|(id, name, _)| {
                        let mut result = json!({ "user_id": user_id(id), "display_name": name });
                        if let Some(face) = face(id) {
                            result["avatar_url"] = json!(face);
                        }
                        result
                    })
                    .collect();
                ok(json!({ "results": results, "limited": false }))
            }
            ("GET", ["user", _, "account_data", kind]) => {
                ok(state.account_data.iter().find(|data| data["type"] == *kind)?["content"].clone())
            }
            ("PUT", ["user", _, "account_data", "m.direct"]) => {
                state.account_data[0]["content"] = body.clone();
                ok(json!({}))
            }
            ("PUT", ["user", ..] | ["pushrules", ..]) => ok(json!({})),
            ("POST", ["createRoom"]) => {
                let local = body["invite"][0].as_str()?.trim_start_matches('@').split(':').next()?.to_owned();
                let (with, ..) = PEOPLE.iter().find(|(id, ..)| *id == local)?;
                // Only direct chats; the person is in at once.
                body["is_direct"].as_bool().filter(|direct| *direct)?;
                let chat = Chat::direct(with, now());
                let id = chat.id.clone();
                state.chats.push(chat);
                state.created.push(id.clone());
                ok(json!({ "room_id": id }))
            }
            // Calls can be asked for; there is no such server to join them on.
            ("GET", [.., "rtc", "transports"]) => ok(json!({
                "transports": [{ "type": "livekit", "livekit_service_url": "https://calls.acme.example" }],
            })),
            ("GET", ["media", "config"]) => ok(json!({ "m.upload.size": 100_000_000 })),
            ("GET", ["media", "download" | "thumbnail", _, media, ..]) => {
                let bytes = state.media.get(*media)?;
                ResponseTemplate::new(200).set_body_raw(bytes.clone(), "image/png")
            }
            ("POST", ["media", "upload"]) => {
                state.sent += 1;
                let name = format!("upload-{}", state.sent);
                state.media.insert(name.clone(), request.body.clone());
                ok(json!({ "content_uri": mxc(&name) }))
            }
            ("GET", ["rooms", room, "hierarchy"]) => hierarchy(&state, room)?,
            ("GET", ["rooms", room, "members" | "joined_members"]) => {
                let chat = state.chat(room)?;
                let chunk: Vec<Value> = room_state(chat)
                    .into_iter()
                    .filter(|event| event["type"] == "m.room.member")
                    .map(|mut event| {
                        event["room_id"] = json!(chat.id);
                        event
                    })
                    .collect();
                ok(json!({ "chunk": chunk }))
            }
            ("GET", ["rooms", room, "state"]) => ok(json!(room_state(state.chat(room)?))),
            ("GET", ["rooms", room, "state", kind, key @ ..]) => {
                let key = key.first().copied().unwrap_or_default();
                let chat = state.chat(room)?;
                let event =
                    room_state(chat).into_iter().find(|event| event["type"] == *kind && event["state_key"] == key)?;
                ok(event["content"].clone())
            }
            // The whole history came with the first sync: nothing earlier.
            ("GET", ["rooms", _, "messages"]) => ok(json!({ "chunk": [], "start": "start" })),
            ("GET", ["rooms", room, "event", event]) => ok(find_event(&state, room, event)?),
            ("GET", ["rooms", room, "context", event]) => ok(json!({
                "event": find_event(&state, room, event)?,
                "events_before": [], "events_after": [], "state": [],
            })),
            ("GET", ["rooms", room, "relations", root, ..]) => {
                let chat = state.chat(room)?;
                let chunk: Vec<Value> = chat
                    .events
                    .iter()
                    .rev()
                    .filter(|event| event["content"]["m.relates_to"]["event_id"] == *root)
                    .map(|event| with_room(event, room))
                    .collect();
                ok(json!({ "chunk": chunk }))
            }
            ("GET", ["rooms", room, "threads"]) => {
                let chat = state.chat(room)?;
                let roots: Vec<Value> = chat
                    .events
                    .iter()
                    .filter(|event| {
                        let id = &event["event_id"];
                        chat.events.iter().any(|reply| {
                            reply["content"]["m.relates_to"]["rel_type"] == "m.thread"
                                && reply["content"]["m.relates_to"]["event_id"] == *id
                        })
                    })
                    .map(|event| with_room(event, room))
                    .collect();
                ok(json!({ "chunk": roots }))
            }
            ("PUT", ["rooms", room, "send", kind, txn]) => {
                let content = body.clone();
                echo(&mut state, room, kind, None, content, Some(txn))?
            }
            ("PUT", ["rooms", room, "redact", event, txn]) => {
                let content = json!({ "redacts": event, "reason": body["reason"] });
                echo(&mut state, room, "m.room.redaction", None, content, Some(txn))?
            }
            ("PUT", ["rooms", room, "state", kind, key @ ..]) => {
                let key = key.first().copied().unwrap_or_default();
                echo(&mut state, room, kind, Some(key), body.clone(), None)?
            }
            ("POST", ["rooms", room, "receipt", _, event]) => {
                read(&mut state, room, event);
                ok(json!({}))
            }
            ("POST", ["rooms", room, "read_markers"]) => {
                if let Some(event) = body["m.read"].as_str().or(body["m.read.private"].as_str()) {
                    read(&mut state, room, event);
                }
                ok(json!({}))
            }
            ("PUT", ["rooms", _, "typing", ..]) | ("PUT", ["sendToDevice", ..]) => ok(json!({})),
            ("GET", ["room_keys", ..]) => not_found(),
            _ => return None,
        };
        Some(response)
    }
}

fn person(user: &str) -> Option<Map<String, Value>> {
    let local = user.trim_start_matches('@').split(':').next()?;
    let (_, name, _) = PEOPLE.iter().find(|(id, ..)| *id == local)?;
    let mut profile = Map::new();
    profile.insert("displayname".to_owned(), json!(name));
    if let Some(face) = face(local) {
        profile.insert("avatar_url".to_owned(), json!(face));
    }
    Some(profile)
}

fn with_room(event: &Value, room: &str) -> Value {
    let mut event = event.clone();
    event["room_id"] = json!(room);
    event
}

fn find_event(state: &State, room: &str, event: &str) -> Option<Value> {
    let chat = state.chat(room)?;
    chat.events.iter().find(|e| e["event_id"] == event).map(|e| with_room(e, room))
}

/// The user read a room up to `event`; the next sync says so.
fn read(state: &mut State, room: &str, event: &str) {
    // A screenshot run keeps its unread badges: every shot shows the same list.
    if !state.live {
        return;
    }
    let reads = [(event, user_id(ME))];
    state.receipts.insert(room.to_owned(), receipt(&reads, now()));
}

/// Something the user sent: it comes back with the next sync, as a server
/// echoes it.
fn echo(
    state: &mut State,
    room: &str,
    kind: &str,
    state_key: Option<&str>,
    content: Value,
    txn: Option<&str>,
) -> Option<ResponseTemplate> {
    state.sent += 1;
    let id = format!("$sent-{}", state.sent);
    let mut event = json!({
        "type": kind,
        "event_id": id,
        "sender": user_id(ME),
        "origin_server_ts": now(),
        "content": content,
    });
    if let Some(key) = state_key {
        event["state_key"] = json!(key);
    }
    if let Some(txn) = txn {
        event["unsigned"] = json!({ "transaction_id": txn });
    }
    if kind == "m.room.redaction" {
        event["redacts"] = event["content"]["redacts"].clone();
    }
    state.chat_mut(room)?.events.push(event.clone());
    state.pending.entry(room.to_owned()).or_default().push(event);
    Some(ok(json!({ "event_id": id })))
}

/// A space's rooms, the joined ones and the others.
fn hierarchy(state: &State, space: &str) -> Option<ResponseTemplate> {
    let chat = state.chat(space)?;
    let entry = |id: &str, name: &str, topic: Option<&str>, members: u64, avatar: Option<&str>, space: bool| {
        let mut room = json!({
            "room_id": id,
            "name": name,
            "num_joined_members": members,
            "world_readable": false,
            "guest_can_join": false,
            "join_rule": "public",
            "children_state": [],
        });
        if let Some(topic) = topic {
            room["topic"] = json!(topic);
        }
        if let Some(avatar) = avatar {
            room["avatar_url"] = json!(mxc(avatar));
        }
        if space {
            room["room_type"] = json!("m.space");
        }
        room
    };
    let members = |chat: &Chat| chat.members.len() as u64 + chat.more_members;
    let mut space_entry = entry(&chat.id, chat.name.unwrap_or_default(), chat.topic, members(chat), chat.avatar, true);
    let child_ids = chat.children.iter().cloned().chain(chat.unjoined.iter().map(|(id, ..)| id.clone()));
    space_entry["children_state"] = json!(
        child_ids
            .map(|id| json!({
                "type": "m.space.child",
                "state_key": id,
                "sender": user_id(ME),
                "origin_server_ts": 1_700_000_000_000u64,
                "content": { "via": [SERVER] },
            }))
            .collect::<Vec<_>>()
    );
    let mut rooms = vec![space_entry];
    for id in &chat.children {
        let child = state.chat(id)?;
        rooms.push(entry(id, child.name.unwrap_or_default(), child.topic, members(child), child.avatar, false));
    }
    for (id, name, topic, members) in &chat.unjoined {
        rooms.push(entry(id, name, Some(topic), *members, None, false));
    }
    Some(ok(json!({ "rooms": rooms })))
}

fn typing(who: Vec<String>) -> Value {
    json!({ "type": "m.typing", "content": { "user_ids": who } })
}

/// One sliding sync round. The room list's connection gets every room on
/// its first request, then only what changed; when nothing did, the answer
/// waits a moment, as a long poll would.
fn sync(state: &mut State, request: &Request, body: &Value) -> ResponseTemplate {
    let query: HashMap<String, String> = request.url.query_pairs().into_owned().collect();
    let fresh = !query.contains_key("pos");
    let timeout = query.get("timeout").and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
    let wait = ResponseTemplate::new(200).set_delay(Duration::from_millis(timeout.min(1000)));
    let count = state.chats.len();
    let lists: Map<String, Value> = body["lists"]
        .as_object()
        .map_or_default(|lists| lists.keys().map(|name| (name.clone(), json!({ "count": count }))).collect());
    state.pos += 1;
    let mut response = json!({ "pos": state.pos.to_string(), "lists": lists, "rooms": {}, "extensions": {} });

    if body["conn_id"] != "room-list" {
        return if fresh { ok(response) } else { wait.set_body_json(response) };
    }
    if fresh {
        let mut order: Vec<&Chat> = state.chats.iter().collect();
        order.sort_by_key(|chat| chat.last_timestamp());
        let rooms: Map<String, Value> =
            order.iter().enumerate().map(|(bump, chat)| (chat.id.clone(), room_json(chat, bump + 1))).collect();
        let receipts: Map<String, Value> =
            state.chats.iter().map(|chat| (chat.id.clone(), initial_receipts(chat))).collect();
        let typing: Map<String, Value> = state
            .chats
            .iter()
            .filter(|chat| !chat.typing.is_empty())
            .map(|chat| (chat.id.clone(), typing(chat.typing.iter().map(|who| user_id(who)).collect())))
            .collect();
        let tags: Map<String, Value> = state
            .chats
            .iter()
            .filter(|chat| chat.favourite)
            .map(|chat| (chat.id.clone(), json!([{ "type": "m.tag", "content": { "tags": { "m.favourite": {} } } }])))
            .collect();
        response["rooms"] = Value::Object(rooms);
        response["extensions"] = json!({
            "account_data": { "global": state.account_data, "rooms": tags },
            "receipts": { "rooms": receipts },
            "typing": { "rooms": typing },
        });
        // Everything so far went out with the rooms.
        state.pending.clear();
        state.created.clear();
        state.receipts.clear();
        state.typing.clear();
        return ok(response);
    }
    if state.pending.is_empty() && state.created.is_empty() && state.receipts.is_empty() && state.typing.is_empty() {
        return wait.set_body_json(response);
    }
    let bump = state.pos as usize + count;
    let created = std::mem::take(&mut state.created);
    // They come whole, with what was sent to them.
    state.pending.retain(|room, _| !created.contains(room));
    let new: Vec<_> =
        created.iter().filter_map(|id| state.chat(id)).map(|chat| (chat.id.clone(), room_json(chat, bump))).collect();
    let mut rooms: Map<String, Value> = state
        .pending
        .drain()
        .map(|(room, events)| {
            let live = events.len();
            (room, json!({ "timeline": events, "num_live": live, "bump_stamp": bump, "limited": false }))
        })
        .collect();
    rooms.extend(new);
    let receipts: Map<String, Value> = state.receipts.drain().collect();
    let typing: Map<String, Value> = state.typing.drain().map(|(room, who)| (room, typing(who))).collect();
    response["rooms"] = Value::Object(rooms);
    response["extensions"] = json!({ "receipts": { "rooms": receipts }, "typing": { "rooms": typing } });
    if !created.is_empty() {
        response["extensions"]["account_data"] = json!({ "global": [state.account_data[0]] });
    }
    ok(response)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use matrix_sdk::ruma::RoomId;

    #[tokio::test(flavor = "multi_thread")]
    async fn the_demo_account_sees_every_chat_as_written() {
        let session = super::start(false, false).await.unwrap().unwrap();
        let client = session.client();
        for _ in 0..100 {
            if client.joined_rooms().len() >= 14 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(client.joined_rooms().len(), 14);
        let room = |id: &str| client.get_room(<&RoomId>::try_from(id).unwrap()).unwrap();

        let space = room("!acme:acme.example");
        assert!(space.is_space());
        let maya = room("!dm-maya:acme.example");
        assert!(maya.is_direct().await.unwrap());
        assert_eq!(super::super::rooms::display_name(&maya), "Maya Chen");
        assert!(maya.is_favourite());
        assert!(room("!engineering:acme.example").encryption_state().is_encrypted());

        let expected = [("design", 0), ("engineering", 2), ("random", 4), ("dm-jonas", 1)];
        let counts = || expected.map(|(slug, _)| (slug, room(&format!("!{slug}:acme.example")).num_unread_messages()));
        // Each room is counted once the event cache has its events.
        for _ in 0..100 {
            if counts() == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(counts(), expected);
        assert_eq!(room("!engineering:acme.example").joined_members_count(), 13);
    }
}
