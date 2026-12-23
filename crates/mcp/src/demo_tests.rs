//! The tools over a real session, on the demo's fake homeserver: what an
//! agent asked to "call Maya" or "write to Amara" does, step by step. The
//! person using the app is played by [`User`]. Run with
//! `cargo test -p work-chat-mcp --features demo`.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use work_chat_core::{Session, call::CallIntent};

use crate::{
    Authority, CallPlace, CallRequest, Sending, SessionBackend, Vault,
    oauth::Agent,
    tests::{Answer, serve},
    tools,
};

struct NoVault;

impl Vault for NoVault {
    fn load(&self) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn save(&self, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// A question about a call, as the user saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Asked {
    place: CallPlace,
    name: String,
    person: Option<String>,
    intent: CallIntent,
}

/// Answers questions about calls as the app does: refusing, or agreeing,
/// which creates the chat if needed and opens the call in it.
#[derive(Clone, Default)]
struct User {
    asked: Arc<Mutex<Vec<Asked>>>,
    /// The rooms calls opened in.
    opened: Arc<Mutex<Vec<String>>>,
}

impl User {
    fn answer(&self, session: Session, mut calls: mpsc::UnboundedReceiver<CallRequest>, agrees: bool) {
        let user = self.clone();
        tokio::spawn(async move {
            while let Some(request) = calls.recv().await {
                user.asked.lock().unwrap().push(Asked {
                    place: request.place.clone(),
                    name: request.name.clone(),
                    person: request.person.as_ref().map(ToString::to_string),
                    intent: request.intent,
                });
                if !agrees {
                    request.reply.send(Ok(None)).ok();
                    continue;
                }
                let room = match &request.place {
                    CallPlace::Room(room) => room.clone(),
                    CallPlace::NewChat(person) => session.direct_chat_with(person).await.unwrap(),
                };
                user.opened.lock().unwrap().push(room.to_string());
                request.reply.send(Ok(Some(room))).ok();
            }
        });
    }
}

struct Demo {
    session: Session,
    backend: SessionBackend,
    authority: Arc<Authority>,
    user: User,
    _signed_in: watch::Sender<Option<Session>>,
}

/// The demo account with its chats loaded, calls and sending allowed.
async fn demo(agrees: bool) -> Demo {
    let session = work_chat_core::demo::start(false, false).await.unwrap().unwrap();
    let client = session.client();
    until("the chats", || client.joined_rooms().len() >= 14).await;
    // The first sync makes the rooms, and only then fills in what they are:
    // spaces, then whose direct chats, which come last.
    let space: &matrix_sdk::ruma::RoomId = "!acme:acme.example".try_into().unwrap();
    let maya: &matrix_sdk::ruma::UserId = "@maya:acme.example".try_into().unwrap();
    let filled_in = || client.get_room(space).is_some_and(|room| room.is_space()) && client.get_dm_room(maya).is_some();
    until("what the chats are", filled_in).await;
    // The app encrypts only from an account that has it.
    session.client().encryption().bootstrap_cross_signing(None).await.unwrap();
    let authority = Authority::new(Box::new(NoVault), mpsc::unbounded_channel().0);
    authority.set_calls(true);
    authority.set_sending(Sending::DirectChats);
    let (signed_in, watched) = watch::channel(Some(session.clone()));
    let (calls, asked) = mpsc::unbounded_channel();
    let user = User::default();
    user.answer(session.clone(), asked, agrees);
    let backend = SessionBackend::new(watched, mpsc::unbounded_channel().0, calls, authority.clone());
    Demo { session, backend, authority, user, _signed_in: signed_in }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..150 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("waited in vain for {what}");
}

impl Demo {
    async fn call(&self, tool: &str, arguments: Value) -> Result<Value> {
        let agent = Agent { id: "agent".into(), name: "Test Agent".into(), verified_host: None, last_used_at: 0 };
        let output = tools::call(&self.backend, &agent, tool, arguments.as_object().unwrap()).await.unwrap()?;
        Ok(output.structured)
    }

    /// The link of the one person `search_users` finds by `name`.
    async fn find(&self, name: &str) -> Value {
        let found = self.call("search_users", json!({ "query": name })).await.unwrap();
        let users = found["users"].as_array().unwrap();
        assert_eq!(users.len(), 1, "{found}");
        users[0].clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn calling_someone_calls_in_their_direct_chat() {
    let demo = demo(true).await;
    let maya = demo.find("Maya Chen").await;
    assert_eq!(maya["direct_room_id"], "!dm-maya:acme.example");
    // By her link, or by the room search gave: the same call.
    for room in [&maya["link"], &maya["direct_room_id"]] {
        let call = demo.call("start_call", json!({ "room": room })).await.unwrap();
        assert_eq!(call, json!({ "room_id": "!dm-maya:acme.example", "answer": "started", "already_going": false }));
    }
    let asked = Asked {
        place: CallPlace::Room("!dm-maya:acme.example".try_into().unwrap()),
        name: "Maya Chen".into(),
        person: Some("@maya:acme.example".into()),
        intent: CallIntent::Start,
    };
    assert_eq!(*demo.user.asked.lock().unwrap(), [asked.clone(), asked]);
    assert_eq!(*demo.user.opened.lock().unwrap(), ["!dm-maya:acme.example"; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn calling_someone_new_creates_the_chat_once_the_user_agrees() {
    let demo = demo(true).await;
    let amara = demo.find("Amara Okafor").await;
    assert_eq!(amara["direct_room_id"], Value::Null);
    let call = demo.call("start_call", json!({ "room": amara["link"] })).await.unwrap();
    assert_eq!((call["room_id"].as_str(), call["answer"].as_str()), (Some("!dm-amara:acme.example"), Some("started")));
    let asked = demo.user.asked.lock().unwrap().clone();
    assert_eq!(asked[0].place, CallPlace::NewChat("@amara:acme.example".try_into().unwrap()));
    assert_eq!(asked[0].name, "Amara Okafor");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_call_changes_nothing() {
    let demo = demo(false).await;
    let call = demo.call("start_call", json!({ "room": "@amara:acme.example" })).await.unwrap();
    assert_eq!(call, json!({ "room_id": null, "answer": "declined", "already_going": false }));
    assert!(demo.session.find_direct_chat("@amara:acme.example".try_into().unwrap()).await.is_none());
    assert!(demo.user.opened.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_that_cant_be_are_never_asked_about() {
    let demo = demo(true).await;
    let refused = async |room: &str| demo.call("start_call", json!({ "room": room })).await.unwrap_err().to_string();
    assert!(refused("@alex:acme.example").await.contains("the user's own link"));
    assert!(refused("@nobody:acme.example").await.contains("there is no @nobody:acme.example"));
    assert!(refused("@john:elsewhere.example").await.contains("another server"));
    assert!(refused("!acme:acme.example").await.contains("this is a space"));
    // Hidden from agents: not by room, nor by person.
    demo.authority.hide_rooms(["!dm-maya:acme.example"]);
    assert!(refused("!dm-maya:acme.example").await.contains("hidden this room"));
    assert!(refused("@maya:acme.example").await.contains("hidden this room"));
    demo.authority.set_calls(false);
    assert!(refused("!design:acme.example").await.contains("hasn't let agents start calls"));
    assert!(demo.user.asked.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_someone_new_creates_one_chat() {
    let demo = demo(true).await;
    let send = async |arguments: Value| demo.call("send_message", arguments).await;
    let amara = || demo.session.find_direct_chat("@amara:acme.example".try_into().unwrap());

    // Refused before anything is created.
    demo.authority.set_sending(Sending::GroupChats);
    let error = send(json!({ "room": "@amara:acme.example", "text": "Hi" })).await.unwrap_err();
    assert!(error.to_string().contains("group chats only"), "{error}");
    demo.authority.set_sending(Sending::DirectChats);
    let error = send(json!({ "room": "@amara:acme.example", "text": "Hi", "reply_to": "$x" })).await.unwrap_err();
    assert!(error.to_string().contains("nothing to reply to"), "{error}");
    assert!(send(json!({ "room": "@nobody:acme.example", "text": "Hi" })).await.is_err());
    assert_eq!(amara().await, None);

    let first = send(json!({ "room": "@amara:acme.example", "text": "Hi" })).await.unwrap();
    assert_eq!(
        (first["room_id"].as_str(), first["chat_created"].as_bool()),
        (Some("!dm-amara:acme.example"), Some(true))
    );
    // At once, by person and by the new room: the same chat, still direct.
    for room in ["@amara:acme.example", "!dm-amara:acme.example"] {
        let next = send(json!({ "room": room, "text": "And" })).await.unwrap();
        assert_eq!((&next["room_id"], next["chat_created"].as_bool()), (&first["room_id"], Some(false)));
    }
    // Encrypted from the first message.
    let room = demo.session.joined_room(&amara().await.unwrap()).unwrap();
    assert!(room.encryption_state().is_encrypted());

    // Someone with a chat: no new one.
    let maya = send(json!({ "room": "@maya:acme.example", "text": "Hi" })).await.unwrap();
    assert_eq!(
        (maya["room_id"].as_str(), maya["chat_created"].as_bool()),
        (Some("!dm-maya:acme.example"), Some(false))
    );
}

/// Serves the demo account to a real agent, to see what it makes of a
/// request like "Call Maya Chen": prints the address and an access token,
/// then every question about a call and where it opened, for ten minutes.
/// Each agent is let in and each call agreed to.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "for trying a real agent by hand"]
async fn serve_the_demo_to_an_agent() {
    let demo = demo(true).await;
    demo.authority.set_account(Some(demo.session.user_id().to_string()));
    let served = serve(Answer::Allow, demo.backend, demo.authority.clone()).await;
    let token = served.sign_in().await.access;
    println!("url {}/mcp\ntoken {token}", served.base);
    let mut seen = 0;
    for _ in 0..600 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let asked = demo.user.asked.lock().unwrap().clone();
        let opened = demo.user.opened.lock().unwrap().clone();
        for (asked, opened) in asked.iter().zip(&opened).skip(seen) {
            println!("asked {asked:?}\nopened {opened}");
        }
        seen = opened.len();
    }
}
