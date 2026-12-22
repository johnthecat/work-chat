//! Whole exchanges over HTTP: an agent signing in as MCP clients do, then
//! calling tools.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use url::Url;

use crate::{
    audit::AuditLog,
    http,
    oauth::{Agent, Authority, ConsentRequest, Vault, pkce_challenge},
    permissions::Sending,
    protocol::PROTOCOL_VERSION,
    server::Server,
    tools::Backend,
    types::*,
};

/// A backend with one of everything; it sends where `authority` lets
/// agents send (rooms whose ID starts with `!dm` are direct chats).
pub(crate) struct Fake {
    authority: Arc<Authority>,
    opened: Mutex<Vec<String>>,
    /// Each message sent: the agent's name and the text.
    sent: Mutex<Vec<(String, String)>>,
}

const TIME: &str = "2026-12-11T10:00:00+01:00";

fn room() -> Room {
    Room {
        room_id: "!design:example.org".into(),
        name: "Design".into(),
        kind: RoomKind::Group,
        membership: Membership::Joined,
        direct_user: None,
        alias: Some("#design:example.org".into()),
        topic: None,
        members: 12,
        encrypted: true,
        unread: 3,
        mentions: 0,
        marked_unread: false,
        favourite: true,
        low_priority: false,
        last_activity: Some(TIME.into()),
        link: "https://matrix.to/#/%23design:example.org".into(),
    }
}

fn card() -> RoomCard {
    RoomCard {
        room_id: "!design:example.org".into(),
        name: "Design".into(),
        topic: Some("Mockups".into()),
        alias: None,
        members: 12,
        is_space: false,
        access: JoinAccess::Open,
        joined: true,
        parent: Some("!space:example.org".into()),
        depth: 1,
        suggested: false,
        link: "https://matrix.to/#/!design:example.org?via=example.org".into(),
    }
}

fn message(id: &str) -> Message {
    Message {
        event_id: id.into(),
        link: format!("https://matrix.to/#/!design:example.org/{id}?via=example.org"),
        sender: "@anna:example.org".into(),
        sender_name: "Anna".into(),
        own: false,
        time: TIME.into(),
        kind: MessageKind::Image,
        text: Some("the mockup".into()),
        attachment: Some(AttachmentMeta {
            filename: "mockup.png".into(),
            mimetype: Some("image/png".into()),
            size_bytes: Some(4),
            width: Some(800),
            height: None,
            duration_seconds: None,
            has_thumbnail: false,
        }),
        poll: Some(Poll {
            question: "Ship it?".into(),
            answers: vec![PollAnswer { id: "yes".into(), text: "Yes".into(), votes: 2, mine: true }],
            total_votes: 2,
            max_selections: 1,
            ended: false,
            disclosed: true,
        }),
        location: Some(Location { geo_uri: Some("geo:1,2".into()), live: true, until: Some(TIME.into()) }),
        reply_to: Some(ReplyTo { event_id: "$earlier".into(), sender_name: None, text: None, unavailable: true }),
        thread_replies: Some(2),
        reactions: vec![Reaction { key: "👍".into(), count: 1, senders: vec!["@me:example.org".into()] }],
        edited: true,
        seen_by: vec!["@bob:example.org".into()],
        warning: Some(Warning::SenderUnverified),
        agent: Some("Claude Code".into()),
    }
}

fn page() -> MessagePage {
    MessagePage {
        room_id: "!design:example.org".into(),
        thread_root: None,
        messages: vec![message("$one"), message("$two")],
        older: Some("$one".into()),
        newer: None,
        hidden_events: 2,
    }
}

impl Backend for Fake {
    async fn get_current_user(&self, _: &Agent, _: NoInput) -> Result<CurrentUserResult> {
        let user = CurrentUser {
            user_id: "@me:example.org".into(),
            display_name: Some("Me".into()),
            status: Some("OOO".into()),
            homeserver: "https://example.org/".into(),
            device_id: Some("DEVICE".into()),
            link: "https://matrix.to/#/@me:example.org".into(),
        };
        Ok(CurrentUserResult { user })
    }

    async fn list_rooms(&self, _: &Agent, input: ListRoomsInput) -> Result<RoomList> {
        Ok(RoomList { rooms: vec![room(); input.limit.unwrap_or(1) as usize], total: 7, next_offset: Some(1) })
    }

    async fn search_rooms(&self, _: &Agent, input: SearchInput) -> Result<RoomsResult> {
        let limit = input.limit.unwrap_or(10) as usize;
        Ok(RoomsResult { rooms: std::iter::repeat_n(room(), limit).filter(|_| input.query == "design").collect() })
    }

    async fn get_room(&self, _: &Agent, _: RoomInput) -> Result<RoomDetails> {
        Ok(RoomDetails {
            room: room(),
            access: Some(Access::SpaceMembers),
            access_spaces: vec!["!space:example.org".into()],
            history_visibility: None,
            spaces: vec![SpaceRef {
                room_id: "!space:example.org".into(),
                name: "Company".into(),
                link: "https://matrix.to/#/!space:example.org".into(),
            }],
            power_level: Some(50),
            pinned_messages: 1,
            invited_by: None,
            avatar: Some("mxc://example.org/abc".into()),
        })
    }

    async fn get_room_members(&self, _: &Agent, _: MembersInput) -> Result<MembersResult> {
        Ok(MembersResult {
            room_id: "!design:example.org".into(),
            total: 1,
            members: vec![Member {
                user_id: "@anna:example.org".into(),
                display_name: Some("Anna".into()),
                status: None,
                power_level: 100,
                role: Role::Admin,
                link: "https://matrix.to/#/@anna:example.org".into(),
            }],
        })
    }

    async fn search_users(&self, _: &Agent, _: SearchInput) -> Result<UsersResult> {
        let users = vec![User {
            user_id: "@anna:example.org".into(),
            display_name: Some("Anna".into()),
            status: None,
            direct_room_id: None,
            link: "https://matrix.to/#/@anna:example.org".into(),
        }];
        Ok(UsersResult { users })
    }

    async fn get_user(&self, _: &Agent, _: UserInput) -> Result<UserDetails> {
        Ok(UserDetails {
            user_id: "@anna:example.org".into(),
            display_name: Some("Anna".into()),
            status: None,
            avatar: None,
            presence: Some(Presence { state: PresenceState::Offline, last_active_seconds_ago: Some(60) }),
            verified: Some(true),
            ignored: false,
            direct_room_id: Some("!dm:example.org".into()),
            power_level: None,
            link: "https://matrix.to/#/@anna:example.org".into(),
        })
    }

    async fn read_messages(&self, _: &Agent, _: ReadMessagesInput) -> Result<MessagePage> {
        Ok(page())
    }

    async fn read_thread(&self, _: &Agent, _: ReadThreadInput) -> Result<MessagePage> {
        Ok(MessagePage { thread_root: Some("$one".into()), ..page() })
    }

    async fn list_threads(&self, _: &Agent, _: ListThreadsInput) -> Result<ThreadList> {
        Ok(ThreadList {
            room_id: "!design:example.org".into(),
            threads: vec![Thread {
                event_id: "$one".into(),
                link: "https://matrix.to/#/!design:example.org/$one".into(),
                sender: "@anna:example.org".into(),
                sender_name: "Anna".into(),
                text: "the mockup".into(),
                replies: 2,
                last_activity: TIME.into(),
            }],
            cursor: None,
        })
    }

    async fn get_message(&self, _: &Agent, _: MessageInput) -> Result<MessageDetails> {
        Ok(MessageDetails {
            room_id: "!design:example.org".into(),
            message: message("$one"),
            thread_root: None,
            versions: vec![MessageVersion { text: "the mockup".into(), time: TIME.into() }],
        })
    }

    async fn search_messages(&self, _: &Agent, _: SearchMessagesInput) -> Result<MessageHits> {
        let messages = vec![MessageHit {
            room_id: "!design:example.org".into(),
            room_name: "Design".into(),
            event_id: "$one".into(),
            link: "https://matrix.to/#/!design:example.org/$one".into(),
            thread_root: None,
            sender: "@anna:example.org".into(),
            sender_name: "Anna".into(),
            text: "the mockup".into(),
            time: TIME.into(),
        }];
        Ok(MessageHits { messages })
    }

    async fn get_pinned_messages(&self, _: &Agent, _: RoomInput) -> Result<PinnedMessages> {
        Ok(PinnedMessages {
            room_id: "!design:example.org".into(),
            messages: vec![PinnedMessage {
                event_id: "$one".into(),
                link: "https://matrix.to/#/!design:example.org/$one".into(),
                sender_name: "Anna".into(),
                text: "the mockup".into(),
            }],
        })
    }

    async fn list_spaces(&self, _: &Agent, _: NoInput) -> Result<SpacesResult> {
        let spaces = vec![Space {
            room_id: "!space:example.org".into(),
            name: "Company".into(),
            rooms: 4,
            link: "https://matrix.to/#/!space:example.org".into(),
        }];
        Ok(SpacesResult { spaces })
    }

    async fn get_space(&self, _: &Agent, _: RoomInput) -> Result<SpaceDetails> {
        Ok(SpaceDetails {
            space: RoomCard { is_space: true, depth: 0, parent: None, ..card() },
            children: vec![card()],
        })
    }

    async fn preview_room(&self, _: &Agent, _: RoomInput) -> Result<RoomPreview> {
        Ok(RoomPreview { room: RoomCard { joined: false, ..card() } })
    }

    async fn search_public_rooms(&self, _: &Agent, _: PublicRoomsInput) -> Result<PublicRooms> {
        Ok(PublicRooms { rooms: vec![card()] })
    }

    async fn list_devices(&self, _: &Agent, _: NoInput) -> Result<DevicesResult> {
        let devices = vec![Device {
            device_id: "DEVICE".into(),
            name: Some("Work Chat (desktop)".into()),
            last_seen: Some(TIME.into()),
            last_seen_ip: None,
            current: true,
            verified: Some(true),
        }];
        Ok(DevicesResult { devices })
    }

    async fn get_attachment(&self, _: &Agent, input: AttachmentInput) -> Result<Attachment> {
        self.authority.permissions().may_download().map_err(anyhow::Error::msg)?;
        let png = input.thumbnail != Some(true);
        Ok(Attachment {
            info: AttachmentInfo {
                room_id: "!design:example.org".into(),
                event_id: "$one".into(),
                kind: MessageKind::Image,
                filename: "mockup.png".into(),
                mimetype: if png { "image/png" } else { "text/plain" }.into(),
                size_bytes: 4,
                thumbnail: !png,
                returned_as: if png { ReturnedAs::Image } else { ReturnedAs::Text },
            },
            uri: "mxc://example.org/abc".into(),
            bytes: if png { vec![0x89, b'P', b'N', b'G'] } else { b"text".to_vec() },
        })
    }

    async fn send_message(&self, agent: &Agent, input: SendMessageInput) -> Result<SentMessage> {
        // The room's link is its ID here.
        let person = input.room.starts_with('@');
        let direct = person || input.room.starts_with("!dm");
        self.authority.permissions().may_send(&input.room, direct).map_err(anyhow::Error::msg)?;
        self.sent.lock().unwrap().push((agent.name.clone(), input.text));
        Ok(SentMessage {
            room_id: "!design:example.org".into(),
            event_id: "$sent".into(),
            link: "https://matrix.to/#/!design:example.org/$sent?via=example.org".into(),
            chat_created: person,
        })
    }

    async fn start_call(&self, _: &Agent, input: StartCallInput) -> Result<StartedCall> {
        self.authority.permissions().may_call().map_err(anyhow::Error::msg)?;
        Ok(StartedCall { room_id: Some(input.room), answer: CallAnswer::Started, already_going: false })
    }

    async fn open(&self, _: &Agent, input: OpenInput) -> Result<Opened> {
        self.opened.lock().unwrap().push(input.link);
        Ok(Opened {
            opened: OpenedKind::Profile,
            room_id: None,
            event_id: None,
            user_id: Some("@anna:example.org".into()),
        })
    }
}

/// The agents' list, kept in memory.
#[derive(Clone, Default)]
struct MemoryVault(Arc<Mutex<Option<Vec<u8>>>>);

impl Vault for MemoryVault {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, bytes: &[u8]) -> Result<()> {
        *self.0.lock().unwrap() = Some(bytes.to_vec());
        Ok(())
    }
}

/// How the user answers approval dialogs.
#[derive(Clone, Copy)]
pub(crate) enum Answer {
    Allow,
    Deny,
}

pub(crate) struct Harness<B: Backend = Fake> {
    pub base: String,
    authority: Arc<Authority>,
    server: Arc<Server<B>>,
    log: Arc<AuditLog>,
    log_dir: std::path::PathBuf,
    http: reqwest::Client,
    /// Names of the agents the user was asked about.
    asked: Arc<Mutex<Vec<String>>>,
}

async fn start(answer: Answer, vault: impl Vault) -> Harness {
    let authority = Authority::new(Box::new(vault), mpsc::unbounded_channel().0);
    authority.set_account(Some(ME.into()));
    let fake = Fake { authority: authority.clone(), opened: Mutex::default(), sent: Mutex::default() };
    serve(answer, fake, authority).await
}

/// Serve `backend` over HTTP, answering approvals with `answer`.
pub(crate) async fn serve<B: Backend>(answer: Answer, backend: B, authority: Arc<Authority>) -> Harness<B> {
    let (consent, mut requests) = mpsc::unbounded_channel::<ConsentRequest>();
    authority.set_consent(consent);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asked_now = asked.clone();
    tokio::spawn(async move {
        while let Some(request) = requests.recv().await {
            asked_now.lock().unwrap().push(request.name.clone());
            request.reply.send(matches!(answer, Answer::Allow)).ok();
        }
    });
    let server = Arc::new(Server::new(backend));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let dir = std::env::temp_dir().join(format!("work-chat-mcp-test-{}-{port}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Arc::new(AuditLog::new(dir.clone()));
    tokio::spawn(http::serve(listener, server.clone(), authority.clone(), Some(log.clone())));
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    Harness { base, authority, server, log, log_dir: dir, http, asked }
}

impl<B: Backend> Drop for Harness<B> {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.log_dir).ok();
    }
}

const REDIRECT: &str = "http://localhost:4567/callback";
/// The Matrix account signed in.
const ME: &str = "@me:example.org";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

fn query(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}

pub(crate) struct Tokens {
    pub access: String,
    refresh: String,
    client_id: String,
}

async fn json_of(response: reqwest::Response) -> Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap_or(Value::Null)
}

impl<B: Backend> Harness<B> {
    async fn get(&self, url: &str) -> reqwest::Response {
        self.http.get(url).send().await.unwrap()
    }

    async fn post_json(&self, path: &str, body: &Value) -> reqwest::Response {
        let url = format!("{}{path}", self.base);
        let request = self.http.post(url).header(header::CONTENT_TYPE, "application/json").body(body.to_string());
        request.send().await.unwrap()
    }

    async fn post_form(&self, path: &str, pairs: &[(&str, &str)]) -> reqwest::Response {
        let url = format!("{}{path}", self.base);
        let request = self.http.post(url).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        request.body(form(pairs)).send().await.unwrap()
    }

    async fn register(&self) -> String {
        let body = json!({ "client_name": "Test Agent", "redirect_uris": [REDIRECT] });
        let reply = self.post_json("/register", &body).await;
        assert_eq!(reply.status(), StatusCode::CREATED);
        let client = json_of(reply).await;
        assert_eq!(client["token_endpoint_auth_method"], "none");
        client["client_id"].as_str().unwrap().to_owned()
    }

    /// The authorization request, followed to where the browser lands
    /// outside this server; the status of the last page if it stays.
    async fn authorize(&self, client_id: &str, redirect: &str) -> (StatusCode, Option<Url>) {
        let mut url = Url::parse(&format!("{}/authorize", self.base)).unwrap();
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("state", "xyz"),
            ("scope", "chats"),
            ("code_challenge", &pkce_challenge(VERIFIER)),
            ("code_challenge_method", "S256"),
            ("resource", &format!("{}/mcp", self.base)),
        ]);
        let mut at = url;
        for _ in 0..200 {
            let reply = self.get(at.as_str()).await;
            if reply.status() == StatusCode::OK {
                // The waiting page: look again, as its refresh does.
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            if !reply.status().is_redirection() {
                return (reply.status(), None);
            }
            let location = reply.headers()[header::LOCATION].to_str().unwrap().to_owned();
            let next = at.join(&location).unwrap();
            if !next.as_str().starts_with(&self.base) {
                return (reply.status(), Some(next));
            }
            at = next;
        }
        panic!("the authorization never ended");
    }

    pub(crate) async fn sign_in(&self) -> Tokens {
        let client_id = self.register().await;
        let (_, landed) = self.authorize(&client_id, REDIRECT).await;
        let back = query(&landed.expect("sent back to the agent"));
        assert_eq!(back["state"], "xyz");
        assert_eq!(back["iss"], self.base);
        let resource = format!("{}/mcp", self.base);
        let more = [("redirect_uri", REDIRECT), ("resource", &resource)];
        let reply = self.exchange(&back["code"], &client_id, VERIFIER, &more).await;
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
        let tokens = json_of(reply).await;
        assert_eq!(tokens["token_type"], "Bearer");
        Tokens {
            access: tokens["access_token"].as_str().unwrap().to_owned(),
            refresh: tokens["refresh_token"].as_str().unwrap().to_owned(),
            client_id,
        }
    }

    /// The code of a new authorization of `client_id`, once the user answered.
    async fn code(&self, client_id: &str) -> String {
        let (_, landed) = self.authorize(client_id, REDIRECT).await;
        query(&landed.unwrap())["code"].clone()
    }

    /// Swap `code` for tokens with `verifier`, sending `more` fields too.
    async fn exchange(&self, code: &str, client_id: &str, verifier: &str, more: &[(&str, &str)]) -> reqwest::Response {
        let pairs = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ];
        self.post_form("/token", &[&pairs[..], more].concat()).await
    }

    /// A request to the MCP endpoint, with the headers clients send.
    async fn rpc(&self, token: &str, id: i64, method: &str, mut params: Value) -> (StatusCode, Value) {
        params["_meta"] = meta();
        let mut request = self
            .http
            .post(format!("{}/mcp", self.base))
            .bearer_auth(token)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .header("Mcp-Method", method);
        if let Some(name) = params.get("name").and_then(Value::as_str) {
            request = request.header("Mcp-Name", name);
        }
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let reply = request.body(body.to_string()).send().await.unwrap();
        (reply.status(), json_of(reply).await)
    }

    async fn call(&self, token: &str, id: i64, tool: &str, arguments: Value) -> Value {
        let (status, reply) = self.rpc(token, id, "tools/call", json!({ "name": tool, "arguments": arguments })).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply["result"].clone()
    }

    async fn refresh(&self, token: &str, client_id: &str) -> (StatusCode, Value) {
        let pairs = [("grant_type", "refresh_token"), ("refresh_token", token), ("client_id", client_id)];
        let reply = self.post_form("/token", &pairs).await;
        (reply.status(), json_of(reply).await)
    }
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": PROTOCOL_VERSION,
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

/// Whether `value` fits `schema`, for the parts of JSON Schema the tools
/// use.
fn fits(value: &Value, schema: &Value) -> bool {
    let type_fits = |kind: &str| match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        other => panic!("schema type {other}"),
    };
    let typed = match &schema["type"] {
        Value::String(kind) => type_fits(kind),
        Value::Array(kinds) => kinds.iter().any(|kind| type_fits(kind.as_str().unwrap())),
        Value::Null => true,
        other => panic!("schema type {other}"),
    };
    let listed = schema["enum"].as_array().is_none_or(|values| values.contains(value))
        && schema.get("const").is_none_or(|constant| constant == value);
    let any_of = ["anyOf", "oneOf"]
        .iter()
        .all(|key| schema[*key].as_array().is_none_or(|options| options.iter().any(|option| fits(value, option))));
    let additional = schema["additionalProperties"] != false
        || value.as_object().is_none_or(|object| object.keys().all(|key| schema["properties"].get(key).is_some()));
    let required = schema["required"]
        .as_array()
        .is_none_or(|keys| keys.iter().all(|key| value.get(key.as_str().unwrap()).is_some()));
    let properties = schema["properties"].as_object().is_none_or(|properties| {
        value.as_object().is_some_and(|object| {
            object.iter().all(|(key, field)| properties.get(key).is_some_and(|schema| fits(field, schema)))
        })
    });
    let items =
        schema.get("items").is_none_or(|items| value.as_array().is_some_and(|all| all.iter().all(|v| fits(v, items))));
    typed && listed && any_of && additional && required && properties && items
}

#[tokio::test]
async fn an_agent_finds_how_to_sign_in_and_does() {
    let h = start(Answer::Allow, MemoryVault::default()).await;

    // Without a token: where to get one.
    let reply = h.post_json("/mcp", &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await;
    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
    let challenge = reply.headers()[header::WWW_AUTHENTICATE].to_str().unwrap().to_owned();
    let metadata_url = format!("{}/.well-known/oauth-protected-resource/mcp", h.base);
    assert!(challenge.starts_with("Bearer "), "{challenge}");
    assert!(challenge.contains(&format!("resource_metadata=\"{metadata_url}\"")), "{challenge}");
    assert!(challenge.contains("scope=\"chats\""), "{challenge}");

    let resource = json_of(h.get(&metadata_url).await).await;
    assert_eq!(resource["resource"], format!("{}/mcp", h.base));
    let issuer = resource["authorization_servers"][0].as_str().unwrap().to_owned();
    assert_eq!(issuer, h.base);
    let server = json_of(h.get(&format!("{issuer}/.well-known/oauth-authorization-server")).await).await;
    assert_eq!(server["issuer"], issuer);
    assert_eq!(server["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(server["authorization_response_iss_parameter_supported"], true);
    assert_eq!(server["client_id_metadata_document_supported"], true);
    assert_eq!(server["token_endpoint"], format!("{issuer}/token"));

    let tokens = h.sign_in().await;
    assert_eq!(*h.asked.lock().unwrap(), ["Test Agent"]);
    let agents = h.authority.agents();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].name, "Test Agent");
    assert_eq!(agents[0].verified_host, None);

    let (status, reply) = h.rpc(&tokens.access, 2, "server/discover", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["result"]["supportedVersions"], json!([PROTOCOL_VERSION]));
    let user = h.call(&tokens.access, 3, "get_current_user", json!({})).await;
    assert_eq!(user["structuredContent"]["user"]["user_id"], "@me:example.org");
}

#[tokio::test]
async fn every_tool_returns_what_its_schema_says() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    h.authority.set_files(true);
    h.authority.set_calls(true);
    h.authority.set_sending(Sending::Everywhere);
    let token = h.sign_in().await.access;
    let (_, list) = h.rpc(&token, 1, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap().clone();
    let schema = |name: &str, which: &str| tools.iter().find(|tool| tool["name"] == name).unwrap()[which].clone();

    let room = "https://matrix.to/#/%23design:example.org";
    let message = "https://matrix.to/#/!design:example.org/$one";
    let calls = [
        ("get_current_user", json!({})),
        ("list_rooms", json!({ "filter": "unread", "limit": 2, "offset": 0 })),
        ("search_rooms", json!({ "query": "design", "limit": 2 })),
        ("get_room", json!({ "room": room })),
        ("get_room_members", json!({ "room": room, "query": "an", "limit": 5 })),
        ("search_users", json!({ "query": "anna" })),
        ("get_user", json!({ "user": "@anna:example.org", "room": room })),
        ("read_messages", json!({ "room": room, "before": "$two", "limit": 2, "include_events": true })),
        ("read_thread", json!({ "message": message })),
        ("list_threads", json!({ "room": room })),
        ("get_message", json!({ "message": message })),
        ("search_messages", json!({ "query": "mockup", "room": room })),
        ("get_pinned_messages", json!({ "room": room })),
        ("list_spaces", json!({})),
        ("get_space", json!({ "room": "!space:example.org" })),
        ("preview_room", json!({ "room": "#elsewhere:example.com" })),
        ("search_public_rooms", json!({ "query": "design" })),
        ("list_devices", json!({})),
        ("get_attachment", json!({ "message": message })),
        ("open", json!({ "link": "https://matrix.to/#/@anna:example.org" })),
        ("send_message", json!({ "room": room, "text": "Hello **team**", "reply_to": message, "in_thread": true })),
        ("start_call", json!({ "room": room })),
    ];
    let mut listed: Vec<_> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    let mut called: Vec<_> = calls.iter().map(|(tool, _)| *tool).collect();
    listed.sort();
    called.sort();
    assert_eq!(listed, called, "every tool is tried");

    for (id, (tool, arguments)) in calls.into_iter().enumerate() {
        assert!(fits(&arguments, &schema(tool, "inputSchema")), "{tool}: {arguments} does not fit its input schema");
        let result = h.call(&token, id as i64 + 2, tool, arguments).await;
        assert_eq!(result["isError"], false, "{tool}: {result}");
        let structured = &result["structuredContent"];
        assert!(fits(structured, &schema(tool, "outputSchema")), "{tool}: {structured} does not fit its schema");
        let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&text, structured, "{tool}");
    }
    assert_eq!(*h.server.backend().opened.lock().unwrap(), ["https://matrix.to/#/@anna:example.org"]);
}

#[tokio::test]
async fn mistakes_in_arguments_are_results_the_model_can_read() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let token = h.sign_in().await.access;
    for (id, tool, arguments, says) in [
        (1, "search_rooms", json!({}), "missing field `query`"),
        (2, "search_rooms", json!({ "query": "a", "limit": 500 }), "`limit` must be from 1 to 50"),
        (3, "open", json!({ "url": "x" }), "unknown field `url`"),
        (4, "list_rooms", json!({ "filter": "everything" }), "unknown variant `everything`"),
        (5, "read_messages", json!({ "room": "!a:b", "before": "$x", "after": "$y" }), "not both"),
    ] {
        let result = h.call(&token, id, tool, arguments).await;
        assert_eq!(result["isError"], true, "{tool}");
        assert!(result["content"][0]["text"].as_str().unwrap().contains(says), "{result}");
    }
}

#[tokio::test]
async fn protocol_errors_have_their_http_status() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let token = h.sign_in().await.access;

    let (status, reply) = h.rpc(&token, 1, "resources/list", json!({})).await;
    assert_eq!((status, reply["error"]["code"].as_i64()), (StatusCode::NOT_FOUND, Some(-32601)));
    let (status, reply) = h.rpc(&token, 2, "tools/call", json!({ "name": "delete_everything" })).await;
    assert_eq!((status, reply["error"]["code"].as_i64()), (StatusCode::BAD_REQUEST, Some(-32602)));

    let send = async |body: &Value, headers: &[(&str, &str)]| {
        let mut request = h.http.post(format!("{}/mcp", h.base)).bearer_auth(&token).body(body.to_string());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let reply = request.send().await.unwrap();
        (reply.status(), json_of(reply).await)
    };
    let version = ("MCP-Protocol-Version", PROTOCOL_VERSION);
    let list = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": { "_meta": meta() } });

    // Headers that mirror the body must be there and agree with it.
    let (status, reply) = send(&list, &[("Mcp-Method", "tools/list")]).await;
    assert_eq!((status, reply["error"]["code"].as_i64()), (StatusCode::BAD_REQUEST, Some(-32020)));
    let (_, reply) = send(&list, &[version, ("Mcp-Method", "tools/call")]).await;
    assert_eq!(reply["error"]["code"], -32020);
    let call = json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": { "name": "get_current_user", "arguments": {}, "_meta": meta() } });
    let (_, reply) = send(&call, &[version, ("Mcp-Method", "tools/call"), ("Mcp-Name", "open")]).await;
    assert_eq!(reply["error"]["code"], -32020);
    // A name may come base64-encoded.
    let encoded = ("Mcp-Name", "=?base64?Z2V0X2N1cnJlbnRfdXNlcg==?=");
    let (status, _) = send(&call, &[version, ("Mcp-Method", "tools/call"), encoded]).await;
    assert_eq!(status, StatusCode::OK);

    // Another revision, or a client of an earlier one.
    let old: Value = serde_json::from_str(&list.to_string().replace(PROTOCOL_VERSION, "2025-11-25")).unwrap();
    let (status, reply) = send(&old, &[("MCP-Protocol-Version", "2025-11-25"), ("Mcp-Method", "tools/list")]).await;
    assert_eq!((status, reply["error"]["code"].as_i64()), (StatusCode::BAD_REQUEST, Some(-32022)));
    let initialize = json!({ "jsonrpc": "2.0", "id": 5, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "old", "version": "1" } } });
    let (status, reply) = send(&initialize, &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(reply["error"]["data"]["supported"], json!([PROTOCOL_VERSION]));

    // Notifications are taken; the stream of earlier revisions is gone.
    let (status, _) = send(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled" }), &[]).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let reply = h.http.get(format!("{}/mcp", h.base)).bearer_auth(&token).send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn tokens_must_be_real_and_current() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let (status, _) = h.rpc("wca_made-up", 1, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let tokens = h.sign_in().await;
    // A refresh token is not an access token.
    let (status, _) = h.rpc(&tokens.refresh, 2, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Forgotten in Settings: the token stops working at once.
    let agent = h.authority.agents()[0].id.clone();
    h.authority.forget(&agent);
    let reply = h.http.post(format!("{}/mcp", h.base)).bearer_auth(&tokens.access).body("{}").send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
    assert!(reply.headers()[header::WWW_AUTHENTICATE].to_str().unwrap().contains("error=\"invalid_token\""));
    assert!(h.authority.agents().is_empty());
    assert_eq!(h.refresh(&tokens.refresh, &tokens.client_id).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_user_can_say_no() {
    let h = start(Answer::Deny, MemoryVault::default()).await;
    let client_id = h.register().await;
    let (_, landed) = h.authorize(&client_id, REDIRECT).await;
    let back = query(&landed.unwrap());
    assert_eq!(back["error"], "access_denied");
    assert_eq!(back["state"], "xyz");
    assert!(!back.contains_key("code"));
    assert!(h.authority.agents().is_empty());
}

#[tokio::test]
async fn untrusted_clients_and_redirects_get_a_page_not_a_redirect() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let (status, landed) = h.authorize("wc-unknown", REDIRECT).await;
    assert_eq!((status, landed), (StatusCode::BAD_REQUEST, None));
    let client_id = h.register().await;
    let (status, landed) = h.authorize(&client_id, "https://evil.example/steal").await;
    assert_eq!((status, landed), (StatusCode::BAD_REQUEST, None));
    assert!(h.asked.lock().unwrap().is_empty(), "the user is not bothered with them");
    // Another port on this computer is the same redirect (RFC 8252).
    let (_, landed) = h.authorize(&client_id, "http://localhost:9999/callback").await;
    assert!(landed.unwrap().as_str().starts_with("http://localhost:9999/callback?code="));

    let reply = h.post_json("/register", &json!({ "redirect_uris": ["http://evil.example/cb"] })).await;
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_of(reply).await["error"], "invalid_redirect_uri");
    // Registrations are small.
    let reply = h.post_json("/register", &json!({ "redirect_uris": vec![REDIRECT; 6] })).await;
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
    let long = format!("{REDIRECT}?{}", "x".repeat(600));
    let reply = h.post_json("/register", &json!({ "redirect_uris": [long] })).await;
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn approvals_are_for_one_account() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let tokens = h.sign_in().await;
    // Another account signed in: the agent gets nothing.
    h.authority.set_account(Some("@other:example.org".into()));
    assert_eq!(h.rpc(&tokens.access, 1, "tools/list", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(h.refresh(&tokens.refresh, &tokens.client_id).await.0, StatusCode::BAD_REQUEST);
    assert!(h.authority.agents().is_empty());
    // Nor while signed out, and nobody can be let in then.
    h.authority.set_account(None);
    assert_eq!(h.rpc(&tokens.access, 2, "tools/list", json!({})).await.0, StatusCode::UNAUTHORIZED);
    let client_id = h.register().await;
    let code = h.code(&client_id).await;
    assert_eq!(h.exchange(&code, &client_id, VERIFIER, &[]).await.status(), StatusCode::SERVICE_UNAVAILABLE);
    // The account back: so is the agent.
    h.authority.set_account(Some(ME.into()));
    assert_eq!(h.rpc(&tokens.access, 3, "tools/list", json!({})).await.0, StatusCode::OK);
    assert_eq!(h.authority.agents().len(), 1);
}

/// A credential store that can't save.
struct BrokenVault;

impl Vault for BrokenVault {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn save(&self, _: &[u8]) -> Result<()> {
        anyhow::bail!("the store is locked")
    }
}

#[tokio::test]
async fn nobody_is_let_in_who_couldnt_be_let_go() {
    let h = start(Answer::Allow, BrokenVault).await;
    let client_id = h.register().await;
    let reply = h.exchange(&h.code(&client_id).await, &client_id, VERIFIER, &[]).await;
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(json_of(reply).await["error_description"].as_str().unwrap().contains("the store is locked"));
    assert!(h.authority.agents().is_empty());
    // Settings say so.
    assert!(h.authority.save_error().is_some());
}

#[tokio::test]
async fn codes_work_once_and_only_with_their_verifier() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let client_id = h.register().await;
    let code = h.code(&client_id).await;
    let exchange = async |verifier: &str| {
        let reply = h.exchange(&code, &client_id, verifier, &[("redirect_uri", REDIRECT)]).await;
        (reply.status(), json_of(reply).await)
    };
    let (status, reply) = exchange("wrong-verifier-wrong-verifier-wrong-verifier-0").await;
    assert_eq!((status, reply["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_grant")));
    // The failed try used the code up.
    let (status, _) = exchange(VERIFIER).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn refresh_tokens_rotate_and_a_copied_one_ends_access() {
    let vault = MemoryVault::default();
    let h = start(Answer::Allow, vault.clone()).await;
    let first = h.sign_in().await;
    let (status, second) = h.refresh(&first.refresh, &first.client_id).await;
    assert_eq!(status, StatusCode::OK);
    let second_refresh = second["refresh_token"].as_str().unwrap().to_owned();
    assert_ne!(second_refresh, first.refresh);
    let second_access = second["access_token"].as_str().unwrap().to_owned();
    assert_eq!(h.rpc(&second_access, 1, "tools/list", json!({})).await.0, StatusCode::OK);

    // The list outlives the app: another instance with the same vault has it.
    h.authority.set_sending(Sending::Everywhere);
    let restarted = Authority::new(Box::new(vault.clone()), mpsc::unbounded_channel().0);
    restarted.set_account(Some(ME.into()));
    assert_eq!(restarted.agents().len(), 1);
    // So does whether agents may send.
    assert_eq!(restarted.permissions().sending, Sending::Everywhere);

    // The first refresh token, used again: it was copied. Access ends.
    let (status, reply) = h.refresh(&first.refresh, &first.client_id).await;
    assert_eq!((status, reply["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_grant")));
    assert!(h.authority.agents().is_empty());
    assert_eq!(h.rpc(&second_access, 2, "tools/list", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(h.refresh(&second_refresh, &first.client_id).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn revoking_either_token_ends_access() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let tokens = h.sign_in().await;
    let reply = h.post_form("/revoke", &[("token", &tokens.refresh)]).await;
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(h.rpc(&tokens.access, 1, "tools/list", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert!(h.authority.agents().is_empty());
}

#[tokio::test]
async fn websites_cant_reach_it() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let port = Url::parse(&h.base).unwrap().port().unwrap();
    let metadata = format!("{}/.well-known/oauth-authorization-server", h.base);

    // DNS rebinding: the browser sends the attacker's host name.
    let reply = h.http.get(&metadata).header(header::HOST, format!("evil.example:{port}")).send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    // A page elsewhere posting here.
    let request = h.http.post(format!("{}/register", h.base)).header(header::ORIGIN, "https://evil.example");
    assert_eq!(request.body("{}").send().await.unwrap().status(), StatusCode::FORBIDDEN);
    // A page elsewhere sending the browser to ask for approval.
    let authorize = format!("{}/authorize?client_id=x", h.base);
    let reply = h.http.get(&authorize).header("sec-fetch-site", "cross-site").send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    // This server's own pages, and `localhost`, are fine.
    let reply = h.http.get(&metadata).header(header::ORIGIN, h.base.as_str()).send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let reply = h.http.get(&metadata).header(header::HOST, format!("localhost:{port}")).send().await.unwrap();
    assert_eq!(json_of(reply).await["issuer"], format!("http://localhost:{port}"));
}

#[tokio::test]
async fn messages_go_out_under_the_name_the_user_approved() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    h.authority.set_sending(Sending::Everywhere);
    let token = h.sign_in().await.access;
    let result = h.call(&token, 1, "send_message", json!({ "room": "!a:b", "text": "Status: done" })).await;
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(*h.server.backend().sent.lock().unwrap(), [("Test Agent".to_owned(), "Status: done".to_owned())]);

    // What is sent is message content: the log keeps only its length.
    let text = std::fs::read_to_string(h.log.path(&h.authority.agents()[0].id)).unwrap();
    assert!(!text.contains("Status: done"), "{text}");
    assert!(text.contains("[12 characters, not logged]"), "{text}");

    for (id, arguments, says) in [
        (2, json!({ "room": "!a:b", "text": "  " }), "`text` is empty"),
        (3, json!({ "room": "!a:b", "text": "x".repeat(10_001) }), "longer than 10000"),
        (4, json!({ "room": "!a:b", "text": "x", "in_thread": true }), "`in_thread` needs `reply_to`"),
    ] {
        let result = h.call(&token, id, "send_message", arguments).await;
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"].as_str().unwrap().contains(says), "{result}");
    }
}

#[tokio::test]
async fn what_agents_ask_is_logged_but_not_the_answers() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let tokens = h.sign_in().await;
    h.call(&tokens.access, 1, "search_rooms", json!({ "query": "design" })).await;
    h.call(&tokens.access, 2, "get_current_user", json!({})).await;
    let reply = h.http.post(format!("{}/mcp", h.base)).bearer_auth(&tokens.access).body("not json").send().await;
    assert_eq!(reply.unwrap().status(), StatusCode::BAD_REQUEST);
    // Without a valid token: nobody's log.
    h.rpc("wca_made-up", 3, "tools/list", json!({})).await;

    let agent = &h.authority.agents()[0];
    let path = h.log.path(&agent.id);
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(lines[0]["agent"], "Test Agent");
    assert_eq!(lines[0]["agent_id"], agent.id.as_str());
    assert_eq!(lines[1]["id"], 1);
    assert_eq!(lines[1]["method"], "tools/call");
    assert_eq!(lines[1]["params"], json!({ "name": "search_rooms", "arguments": { "query": "design" } }));
    assert_eq!(lines[1]["client"], json!({ "name": "test", "version": "1" }));
    assert!(lines[1].get("_meta").is_none() && lines[1]["params"].get("_meta").is_none());
    assert_eq!(lines[2]["params"]["name"], "get_current_user");
    assert_eq!((lines[3]["invalid"].as_bool(), lines[3]["bytes"].as_u64()), (Some(true), Some(8)));
    // Not its body: it may be a message the agent meant to send.
    assert!(lines[3].get("body").is_none());
    // What the app answered, and the tokens, are nowhere in it.
    for secret in ["Design", "@me:example.org", "!design", &tokens.access, &tokens.refresh] {
        assert!(!text.contains(secret), "the log holds {secret}");
    }
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777,
        0o600
    );
}

#[tokio::test]
async fn files_come_as_content_blocks_once_the_user_allows() {
    let vault = MemoryVault::default();
    let h = start(Answer::Allow, vault.clone()).await;
    let token = h.sign_in().await.access;
    let message = "https://matrix.to/#/!design:example.org/$one";
    // Not at first.
    let refused = h.call(&token, 1, "get_attachment", json!({ "message": message })).await;
    assert_eq!(refused["isError"], true);
    assert!(refused["content"][0]["text"].as_str().unwrap().contains("Settings > AI agents"), "{refused}");
    h.authority.set_files(true);
    let image = h.call(&token, 1, "get_attachment", json!({ "message": message })).await;
    assert_eq!(image["structuredContent"]["returned_as"], "image");
    assert_eq!(image["content"][1], json!({ "type": "image", "data": "iVBORw==", "mimeType": "image/png" }));
    let text = h.call(&token, 2, "get_attachment", json!({ "message": message, "thumbnail": true })).await;
    assert_eq!(text["content"][1], json!({ "type": "text", "text": "text" }));
    // Kept with the list, and taken back as easily.
    let restarted = Authority::new(Box::new(vault), mpsc::unbounded_channel().0);
    assert!(restarted.permissions().files);
    h.authority.set_files(false);
    assert_eq!(h.call(&token, 3, "get_attachment", json!({ "message": message })).await["isError"], true);
}

#[tokio::test]
async fn agents_send_only_where_the_user_lets_them() {
    let vault = MemoryVault::default();
    let h = start(Answer::Allow, vault.clone()).await;
    let token = h.sign_in().await.access;
    let send = async |id: i64, room: &str| {
        let result = h.call(&token, id, "send_message", json!({ "room": room, "text": "hi" })).await;
        result["content"][0]["text"].as_str().filter(|_| result["isError"] == true).map(ToOwned::to_owned)
    };
    // Nowhere, at first.
    assert!(send(1, "!team:b").await.unwrap().contains("Settings > AI agents"));
    h.authority.set_sending(Sending::DirectChats);
    assert!(send(2, "!team:b").await.unwrap().contains("direct chats only"));
    assert_eq!(send(3, "!dm:b").await, None);
    h.authority.set_sending(Sending::GroupChats);
    assert!(send(4, "!dm:b").await.unwrap().contains("group chats only"));
    assert_eq!(send(5, "!team:b").await, None);
    h.authority.set_sending(Sending::Everywhere);
    assert_eq!(send(6, "!dm:b").await, None);
    // A hidden room: never.
    h.authority.hide_rooms(["!team:b", "!dm:b", "!team:b"]);
    assert!(send(7, "!team:b").await.unwrap().contains("hidden this room"));
    assert!(send(8, "!dm:b").await.unwrap().contains("hidden this room"));
    assert_eq!(h.server.backend().sent.lock().unwrap().len(), 3);
    // Nobody was asked anything past the sign-in.
    assert_eq!(h.asked.lock().unwrap().len(), 1);

    // Both are kept with the list.
    let restarted = Authority::new(Box::new(vault.clone()), mpsc::unbounded_channel().0);
    assert_eq!(restarted.permissions().sending, Sending::Everywhere);
    assert_eq!(restarted.hidden_rooms(), ["!team:b", "!dm:b"]);
    restarted.show_room("!team:b");
    assert_eq!(restarted.hidden_rooms(), ["!dm:b"]);
}

#[tokio::test]
async fn agents_ask_for_calls_only_while_the_user_lets_them() {
    let vault = MemoryVault::default();
    let h = start(Answer::Allow, vault.clone()).await;
    let token = h.sign_in().await.access;
    let call = async |id: i64| h.call(&token, id, "start_call", json!({ "room": "!team:b" })).await;
    // Not at first, wherever they may send.
    h.authority.set_sending(Sending::Everywhere);
    let refused = call(1).await;
    assert_eq!(refused["isError"], true);
    assert!(refused["content"][0]["text"].as_str().unwrap().contains("Settings > AI agents"), "{refused}");
    h.authority.set_calls(true);
    assert_eq!(call(2).await["structuredContent"]["answer"], "started");
    // Kept with the list.
    assert!(Authority::new(Box::new(vault), mpsc::unbounded_channel().0).permissions().calls);
}

#[tokio::test]
async fn no_program_can_hold_every_connection() {
    let h = start(Answer::Allow, MemoryVault::default()).await;
    let address = h.base.trim_start_matches("http://").to_owned();
    // Whether the server closes `stream` within 20 seconds.
    let closed = async |stream: &tokio::net::TcpStream| {
        let read = async {
            loop {
                stream.readable().await.unwrap();
                match stream.try_read(&mut [0u8; 1]) {
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Ok(0) | Err(_) => return,
                    Ok(_) => continue,
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), read).await.is_ok()
    };
    // Connections that send nothing take every slot; the next is closed.
    let mut idle = Vec::new();
    for _ in 0..32 {
        idle.push(tokio::net::TcpStream::connect(&address).await.unwrap());
    }
    let extra = tokio::net::TcpStream::connect(&address).await.unwrap();
    assert!(closed(&extra).await);
    // Gone, they free their slots.
    drop(idle);
    let metadata = format!("{}/.well-known/oauth-authorization-server", h.base);
    let mut answered = false;
    for _ in 0..100 {
        if h.http.get(&metadata).send().await.is_ok_and(|reply| reply.status() == StatusCode::OK) {
            answered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(answered);

    // Headers sent a little at a time: the connection ends after a while.
    let slow = tokio::net::TcpStream::connect(&address).await.unwrap();
    slow.writable().await.unwrap();
    slow.try_write(b"GET /.well-known/oauth-authorization-server HTTP/1.1\r\n").unwrap();
    tokio::time::pause();
    assert!(closed(&slow).await);
}

/// A keychain write that waits until the test lets it go, as one waiting on
/// the user to answer a prompt does.
struct StuckVault {
    entered: std::sync::mpsc::Sender<()>,
    release: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl Vault for StuckVault {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn save(&self, _: &[u8]) -> Result<()> {
        self.entered.send(()).ok();
        self.release.lock().unwrap().recv().ok();
        Ok(())
    }
}

#[test]
fn a_slow_keychain_never_blocks_readers() {
    let (entered, saving) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let vault = StuckVault { entered, release: Arc::new(Mutex::new(released)) };
    let authority = Authority::new(Box::new(vault), mpsc::unbounded_channel().0);
    let writer = std::thread::spawn({
        let authority = authority.clone();
        move || authority.set_files(true)
    });
    saving.recv().unwrap();
    // The settings page reads these on the UI thread while the write waits.
    let started = std::time::Instant::now();
    assert!(authority.agents().is_empty());
    assert!(authority.permissions().files);
    assert_eq!(authority.save_error(), None);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    release.send(()).unwrap();
    writer.join().unwrap();
}
