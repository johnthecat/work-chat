//! People: direct chats, room members, the user directory, typing.

use std::collections::{HashMap, HashSet};

use anyhow::{Context as _, Result};
use matrix_sdk::{
    Client, RoomMemberships, RoomState,
    room::RoomMember,
    ruma::{
        OwnedRoomId, OwnedUserId, RoomId, UserId,
        events::room::{member::MembershipState, power_levels::UserPowerLevel},
    },
};

use crate::{Feed, Session, media::Media};

/// A person, as shown in lists and search results.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub user_id: OwnedUserId,
    pub name: Option<String>,
    pub avatar: Option<Media>,
    /// Power level in the room the list belongs to.
    pub power_level: Option<i64>,
}

impl Person {
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or_else(|| self.user_id.localpart())
    }

    /// Someone known only by their ID.
    fn bare(user_id: OwnedUserId) -> Self {
        Self { user_id, name: None, avatar: None, power_level: None }
    }

    /// A member as their room knows them, without their power level.
    fn from_member(member: &RoomMember) -> Self {
        Self {
            user_id: member.user_id().to_owned(),
            name: member.display_name().map(ToOwned::to_owned),
            avatar: member.avatar_url().map(|uri| Media::from_mxc(uri.to_owned())),
            power_level: None,
        }
    }
}

/// A power level as a number; `None` for a room's creator, who is above
/// any number.
pub(crate) fn power_level(level: UserPowerLevel) -> Option<i64> {
    match level {
        UserPowerLevel::Int(level) => Some(level.into()),
        _ => None,
    }
}

impl Session {
    /// The direct chat with `user_id`, creating it (end-to-end encrypted,
    /// with an invitation for them) when there is none.
    pub async fn direct_chat_with(&self, user_id: &UserId) -> Result<OwnedRoomId> {
        crate::activity::act(format!("start direct chat: {user_id}"), async move {
            anyhow::ensure!(user_id != self.user_id(), "that is you");
            direct_chat(self.client(), self.started_chats(), user_id).await
        })
        .await
    }

    /// Create a private, end-to-end encrypted group and invite people.
    pub async fn create_group(&self, name: &str, invite: Vec<OwnedUserId>) -> Result<OwnedRoomId> {
        crate::activity::act(format!("create group: {} invited", invite.len()), async move {
            use matrix_sdk::ruma::{
                api::client::room::create_room::v3::{Request, RoomPreset},
                events::{InitialStateEvent, room::encryption::RoomEncryptionEventContent},
            };
            let name = name.trim();
            anyhow::ensure!(!name.is_empty(), "the group needs a name");
            let mut request = Request::new();
            request.name = Some(name.to_owned());
            request.invite = invite;
            request.preset = Some(RoomPreset::PrivateChat);
            request.initial_state = vec![
                InitialStateEvent::with_empty_state_key(RoomEncryptionEventContent::with_recommended_defaults())
                    .to_raw_any(),
            ];
            let room = self.client().create_room(request).await.context("creating the group")?;
            Ok(room.room_id().to_owned())
        })
        .await
    }

    /// Invite people to a room; returns who could not be invited.
    pub async fn invite(&self, room_id: &RoomId, people: Vec<OwnedUserId>) -> Result<Vec<OwnedUserId>> {
        crate::activity::act(format!("invite {} people: room {room_id}", people.len()), async move {
            let room = self.joined_room(room_id)?;
            let mut failed = Vec::new();
            for user_id in people {
                if let Err(error) = room.invite_user_by_id(&user_id).await {
                    tracing::warn!(%user_id, "could not invite: {error}");
                    failed.push(user_id);
                }
            }
            Ok(failed)
        })
        .await
    }

    /// A room we are in, for sending to it.
    pub fn joined_room(&self, room_id: &RoomId) -> Result<matrix_sdk::Room> {
        self.client()
            .get_room(room_id)
            .filter(|room| room.state() == matrix_sdk::RoomState::Joined)
            .context("you are not in this chat")
    }

    /// The existing direct chat with `user_id`, if any.
    pub fn existing_direct_chat(&self, user_id: &UserId) -> Option<OwnedRoomId> {
        known_direct_chat(self.client(), self.started_chats(), user_id)
    }

    /// The chat [`Self::direct_chat_with`] would use, without creating one:
    /// also a room of just the two that isn't marked direct, or their
    /// invitation to one.
    pub async fn find_direct_chat(&self, user_id: &UserId) -> Option<OwnedRoomId> {
        find_direct_chat(self.client(), self.started_chats(), user_id).await
    }

    /// Whether `room` is a direct chat, one just started included (the SDK
    /// knows those only after the next sync).
    pub async fn is_direct_chat(&self, room: &matrix_sdk::Room) -> bool {
        self.started_chats().has(room.room_id()) || room.is_direct().await.unwrap_or(false)
    }

    /// The joined members of a room: moderators first, then by name.
    pub async fn room_members(&self, room_id: &RoomId) -> Result<Vec<Person>> {
        members(&self.room(room_id)?).await
    }

    /// [`Self::room_members`], again each time they change: someone joins,
    /// leaves, or gets another name, photo or role.
    pub fn watch_members(&self, room_id: &RoomId) -> Feed<Result<Vec<Person>>> {
        let room = self.room(room_id);
        Feed::spawn(move |sender| async move {
            match room {
                Ok(room) => watch_members(&room, sender).await,
                Err(error) => drop(sender.send(Err(error))),
            }
        })
    }

    /// The group chats this user and `user_id` are both in, by name; spaces
    /// and direct chats left out.
    pub async fn chats_in_common(&self, user_id: &UserId) -> Result<Vec<ChatInCommon>> {
        chats_in_common(self.client(), user_id).await
    }

    /// Some people of a room, as the room knows them (from the local store,
    /// no request), in the order given; someone it doesn't know has only an
    /// id.
    pub async fn room_people(&self, room_id: &RoomId, user_ids: &[OwnedUserId]) -> Result<Vec<Person>> {
        let room = self.room(room_id)?;
        let mut people = Vec::with_capacity(user_ids.len());
        for user_id in user_ids {
            let member = room.get_member_no_sync(user_id).await.ok().flatten();
            people.push(member.as_ref().map_or_else(|| Person::bare(user_id.clone()), Person::from_member));
        }
        Ok(people)
    }

    /// People matching `query`: the people of direct chats first, then the
    /// server's user directory (people sharing a room, or public).
    pub async fn search_people(&self, query: &str, limit: usize) -> Result<Vec<Person>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let needle = query.to_lowercase();
        let own = self.user_id();
        let mut seen = HashSet::new();
        let mut people = Vec::new();

        for room in self.client().joined_rooms() {
            if !room.is_direct().await.unwrap_or(false) {
                continue;
            }
            for target in room.direct_targets() {
                let Ok(user_id) = OwnedUserId::try_from(target.as_str()) else { continue };
                if user_id == own || seen.contains(&user_id) {
                    continue;
                }
                let member = room.get_member_no_sync(&user_id).await.ok().flatten();
                let person = member.as_ref().map_or_else(|| Person::bare(user_id.clone()), Person::from_member);
                let matches = user_id.as_str().to_lowercase().contains(&needle)
                    || person.name.as_ref().is_some_and(|n| n.to_lowercase().contains(&needle));
                if matches {
                    seen.insert(user_id);
                    people.push(person);
                }
            }
        }

        match self.client().search_users(query, limit as u64).await {
            Ok(response) => {
                for user in response.results {
                    if user.user_id == own || !seen.insert(user.user_id.clone()) {
                        continue;
                    }
                    people.push(Person {
                        user_id: user.user_id,
                        name: user.display_name,
                        avatar: user.avatar_url.map(Media::from_mxc),
                        power_level: None,
                    });
                }
            }
            Err(error) => tracing::debug!(%error, "user directory search failed"),
        }

        // A full Matrix ID can always be messaged, even if the directory
        // does not know them.
        if let Ok(user_id) = OwnedUserId::try_from(query)
            && user_id != own
            && !seen.contains(&user_id)
        {
            people.push(Person::bare(user_id));
        }
        people.truncate(limit);
        Ok(people)
    }

    /// Who is typing in the room, as it changes ([`typing_names`]).
    pub fn typing(&self, room_id: &RoomId) -> Feed<Vec<String>> {
        let room = self.client().get_room(room_id);
        let own = self.user_id();
        Feed::spawn(move |sender| async move {
            let Some(room) = room else { return };
            let (_guard, mut receiver) = room.subscribe_to_typing_notifications();
            while let Ok(user_ids) = receiver.recv().await {
                if sender.send(typing_names(&room, user_ids, &own).await).is_err() {
                    break;
                }
            }
        })
    }

    /// Tell the room whether we are typing. The SDK throttles repeats.
    pub async fn set_typing(&self, room_id: &RoomId, typing: bool) {
        if let Ok(room) = self.room(room_id)
            && let Err(error) = room.typing_notice(typing).await
        {
            tracing::debug!(%error, "could not send typing notice");
        }
    }
}

/// A chat shared with someone.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatInCommon {
    pub id: OwnedRoomId,
    pub name: String,
    pub avatar: Option<Media>,
}

/// The most answers read of a server that gives the shared rooms in parts:
/// one that never says it is done must not be asked forever.
const MAX_BATCHES: usize = 20;

/// How many rooms are asked about at once.
const ROOMS_AT_ONCE: usize = 8;

async fn chats_in_common(client: &Client, user_id: &UserId) -> Result<Vec<ChatInCommon>> {
    use futures_util::StreamExt as _;
    use matrix_sdk::ruma::api::{Metadata as _, client::membership::get_mutual_rooms::v1::Request};
    // Only rooms known here: there is a name to show, and a chat to open.
    let mut groups = Vec::new();
    for room in client.joined_rooms() {
        if !room.is_space() && !room.is_direct().await.unwrap_or(false) {
            groups.push(room);
        }
    }
    // Matrix 1.19. Other homeservers can't tell: then each room is looked at.
    let server_tells =
        client.supported_versions().await.is_ok_and(|versions| Request::PATH_BUILDER.is_supported(&versions));
    if server_tells {
        let shared = mutual_rooms(client, user_id).await?;
        groups.retain(|room| shared.contains(room.room_id()));
    } else {
        groups = futures_util::stream::iter(groups)
            .map(|room| async move { has_joined(&room, user_id).await.then_some(room) })
            .buffer_unordered(ROOMS_AT_ONCE)
            .filter_map(std::future::ready)
            .collect()
            .await;
    }
    let mut chats: Vec<ChatInCommon> = groups
        .into_iter()
        .map(|room| ChatInCommon {
            id: room.room_id().to_owned(),
            name: crate::rooms::display_name(&room),
            avatar: room.avatar_url().map(Media::from_mxc),
        })
        .collect();
    chats.sort_by_cached_key(|chat| (chat.name.to_lowercase(), chat.id.clone()));
    Ok(chats)
}

/// Whether `user_id` is in the room: from the local store when it knows,
/// else by asking the homeserver about this one person. Loading the whole
/// member list instead would take long in big rooms.
async fn has_joined(room: &matrix_sdk::Room, user_id: &UserId) -> bool {
    use matrix_sdk::ruma::{api::client::state::get_state_event_for_key::v3::Request, events::StateEventType};
    #[derive(serde::Deserialize)]
    struct Member {
        membership: MembershipState,
    }
    let known = room.get_member_no_sync(user_id).await.ok().flatten();
    if known.is_some_and(|member| *member.membership() == MembershipState::Join) {
        return true;
    }
    if room.are_members_synced() {
        return false;
    }
    let request = Request::new(room.room_id().to_owned(), StateEventType::RoomMember, user_id.to_string());
    let config = matrix_sdk::config::RequestConfig::short_retry();
    match room.client().send(request).with_request_config(config).await {
        Ok(response) => serde_json::from_str::<Member>(response.event_or_content.get())
            .is_ok_and(|member| member.membership == MembershipState::Join),
        // Not found is the usual answer: they never were in the room.
        Err(error) => {
            tracing::debug!(%error, "no membership in one room");
            false
        }
    }
}

/// The ids of the rooms shared with `user_id`, as the homeserver tells.
async fn mutual_rooms(client: &Client, user_id: &UserId) -> Result<HashSet<OwnedRoomId>> {
    let mut ids = HashSet::new();
    let mut from: Option<String> = None;
    for _ in 0..MAX_BATCHES {
        let batch = client
            .get_mutual_rooms(user_id, from.as_deref())
            .await
            .context("asking the homeserver for the chats in common")?;
        ids.extend(batch.joined);
        // A token that stays the same would ask for the same part again.
        if batch.next_batch.is_none() || batch.next_batch == from {
            break;
        }
        from = batch.next_batch;
    }
    Ok(ids)
}

async fn members(room: &matrix_sdk::Room) -> Result<Vec<Person>> {
    let members = room.members(RoomMemberships::JOIN).await.context("loading members")?;
    let mut people: Vec<Person> = members
        .iter()
        .map(|member| Person {
            power_level: power_level(member.normalized_power_level()),
            ..Person::from_member(member)
        })
        .collect();
    people.sort_by_cached_key(|person| (-person.power_level.unwrap_or(0), person.display_name().to_lowercase()));
    Ok(people)
}

/// How long changes to a room's members are gathered before its list is
/// read again: many can come at once, and a big room's list takes a while.
const MEMBERS_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// Send a room's members, then again whenever they differ.
async fn watch_members(room: &matrix_sdk::Room, sender: tokio::sync::mpsc::UnboundedSender<Result<Vec<Person>>>) {
    use tokio::sync::broadcast::error::RecvError;
    // From before the first read, so no change falls between the two.
    let mut changes = room.room_member_updates_sender.subscribe();
    let mut shown = None;
    loop {
        match members(room).await {
            Ok(people) if shown.as_ref() == Some(&people) => {}
            Ok(people) => {
                shown = Some(people.clone());
                if sender.send(Ok(people)).is_err() {
                    return;
                }
            }
            Err(error) => {
                if sender.send(Err(error)).is_err() {
                    return;
                }
            }
        }
        // One that was missed (too many at once) is a change too.
        if matches!(changes.recv().await, Err(RecvError::Closed)) {
            return;
        }
        tokio::time::sleep(MEMBERS_SETTLE).await;
        changes = changes.resubscribe();
    }
}

/// Direct chats this session created.
///
/// A new chat only counts as direct for the SDK once the next sync brings
/// back the `m.direct` list, so until then we remember it ourselves. Starting
/// chats one at a time keeps two quick requests from both creating one.
#[derive(Default)]
pub(crate) struct StartedChats {
    rooms: std::sync::Mutex<HashMap<OwnedUserId, OwnedRoomId>>,
    starting: tokio::sync::Mutex<()>,
}

impl StartedChats {
    fn rooms(&self) -> std::sync::MutexGuard<'_, HashMap<OwnedUserId, OwnedRoomId>> {
        self.rooms.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn has(&self, room_id: &RoomId) -> bool {
        self.rooms().values().any(|started| started == room_id)
    }
}

/// The direct chat with `user_id`, created only when there is none.
pub(crate) async fn direct_chat(client: &Client, started: &StartedChats, user_id: &UserId) -> Result<OwnedRoomId> {
    let _one_at_a_time = started.starting.lock().await;
    if let Some(room_id) = find_direct_chat(client, started, user_id).await {
        return Ok(room_id);
    }
    let room = client.create_dm(user_id).await.context("creating the chat")?;
    let room_id = room.room_id().to_owned();
    tracing::info!(room = %room_id, "started a direct chat");
    started.rooms().insert(user_id.to_owned(), room_id.clone());
    Ok(room_id)
}

/// A direct chat with `user_id` we already know of, without asking the store.
pub(crate) fn known_direct_chat(client: &Client, started: &StartedChats, user_id: &UserId) -> Option<OwnedRoomId> {
    let joined = |room_id: &RoomId| client.get_room(room_id).is_some_and(|room| room.state() == RoomState::Joined);
    let started = started.rooms().get(user_id).filter(|room_id| joined(room_id)).cloned();
    started.or_else(|| client.get_dm_room(user_id).map(|room| room.room_id().to_owned()))
}

/// Any chat that is in effect a direct chat with `user_id`: one marked as
/// such, an unnamed room with just the two of you (made by an app that did
/// not mark it), or their invitation to a direct chat.
async fn find_direct_chat(client: &Client, started: &StartedChats, user_id: &UserId) -> Option<OwnedRoomId> {
    if let Some(room_id) = known_direct_chat(client, started, user_id) {
        return Some(room_id);
    }
    for room in client.joined_rooms() {
        if room.is_space() || room.name().is_some() || room.active_members_count() != 2 {
            continue;
        }
        let member = room.get_member_no_sync(user_id).await.ok().flatten();
        if member.is_some_and(|member| matches!(member.membership(), MembershipState::Join | MembershipState::Invite)) {
            return Some(room.room_id().to_owned());
        }
    }
    for room in client.invited_rooms() {
        let from_them = room
            .invite_details()
            .await
            .ok()
            .and_then(|invite| invite.inviter)
            .is_some_and(|inviter| inviter.user_id() == user_id);
        if from_them && room.is_direct().await.unwrap_or(false) {
            return Some(room.room_id().to_owned());
        }
    }
    None
}

/// The names of the people typing, `own` left out. Each is named so
/// nobody can pass as someone else: with their user ID when another member
/// shares the name, and by user ID alone when they have no name.
async fn typing_names(room: &matrix_sdk::Room, user_ids: Vec<OwnedUserId>, own: &UserId) -> Vec<String> {
    let mut names = Vec::new();
    for user_id in user_ids.into_iter().filter(|id| id != own) {
        names.push(crate::rooms::name_in(room, &user_id).await);
    }
    names
}

#[cfg(test)]
mod tests {
    use matrix_sdk::{ruma::user_id, test_utils::logged_in_client_with_server};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path_regex},
    };

    use super::*;

    /// A homeserver that creates `!dm:x.io` and expects to be asked once.
    async fn server_creating_one_chat(server: &MockServer) {
        Mock::given(method("POST"))
            .and(path_regex("/createRoom$"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "room_id": "!dm:x.io" }))
                    .set_delay(std::time::Duration::from_millis(50)),
            )
            .expect(1)
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex("/account_data/m.direct$"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_json(serde_json::json!({ "errcode": "M_NOT_FOUND", "error": "none" })),
            )
            .mount(server)
            .await;
        Mock::given(method("PUT"))
            .and(path_regex("/account_data/m.direct$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn asking_twice_at_once_or_again_before_sync_creates_one_chat() {
        let (client, server) = logged_in_client_with_server().await;
        server_creating_one_chat(&server).await;
        let them = user_id!("@them:x.io");
        let started = StartedChats::default();

        assert_eq!(find_direct_chat(&client, &started, them).await, None);
        let (first, second) = tokio::join!(direct_chat(&client, &started, them), direct_chat(&client, &started, them));
        let again = direct_chat(&client, &started, them).await.unwrap();

        assert_eq!(first.unwrap(), again);
        assert_eq!(second.unwrap(), again);
        // Known as a direct chat with them before any sync says so.
        assert_eq!(find_direct_chat(&client, &started, them).await.as_ref(), Some(&again));
        assert!(started.has(&again));
        server.verify().await;
    }

    #[tokio::test]
    async fn chats_in_common_are_the_known_chats_from_every_batch() {
        use matrix_sdk::{
            ruma::{owned_room_id, room_id},
            test_utils::mocks::MatrixMockServer,
        };
        use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};

        let them = user_id!("@them:localhost");
        let server = MatrixMockServer::new().await;
        server.mock_versions().with_feature("uk.half-shot.msc2666.query_mutual_rooms.stable", true).ok().mount().await;
        let client = server.client_builder().no_server_versions().build().await;
        let own = client.user_id().unwrap().to_owned();
        for (room_id, name) in [(room_id!("!b:localhost"), "beta"), (room_id!("!a:localhost"), "Alpha")] {
            let f = EventFactory::new().room(room_id).sender(&own);
            let room = JoinedRoomBuilder::new(room_id).add_state_event(f.room_name(name));
            server.sync_room(&client, room).await;
        }
        let endpoint = || server.mock_get_mutual_rooms().match_user_id(them);
        endpoint().match_from("more").ok(3, vec![owned_room_id!("!a:localhost")], None).expect(1).mount().await;
        let first = vec![owned_room_id!("!b:localhost"), owned_room_id!("!unknown:localhost")];
        endpoint().ok(3, first, Some("more")).up_to_n_times(1).expect(1).mount().await;

        let chats = chats_in_common(&client, them).await.unwrap();
        assert_eq!(chats.iter().map(|chat| chat.name.as_str()).collect::<Vec<_>>(), ["Alpha", "beta"]);
    }

    #[tokio::test]
    async fn chats_in_common_are_worked_out_when_the_server_cant_tell() {
        use matrix_sdk::{ruma::RoomId, test_utils::mocks::MatrixMockServer};
        use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};
        use serde_json::json;
        use wiremock::{Mock, ResponseTemplate, matchers::path_regex};

        let them = user_id!("@them:localhost");
        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let own = client.user_id().unwrap().to_owned();
        for name in ["known", "asked", "left", "stranger", "loaded"] {
            let room_id = RoomId::parse(format!("!{name}:localhost")).unwrap();
            let f = EventFactory::new().room(&room_id).sender(&own);
            let mut room = JoinedRoomBuilder::new(&room_id).add_state_event(f.room_name(name));
            if name == "known" {
                room = room.add_state_event(f.member(them));
            }
            server.sync_room(&client, room).await;
        }
        // Its whole member list is here, without them: nothing to ask.
        client.get_room(<&RoomId>::try_from("!loaded:localhost").unwrap()).unwrap().mark_members_synced();
        let answer = async |room: &str, status: u16, body: serde_json::Value, times: u64| {
            Mock::given(path_regex(format!("/rooms/!{room}:localhost/state/m.room.member/@them:localhost$")))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(times)
                .mount(server.server())
                .await;
        };
        answer("asked", 200, json!({ "membership": "join" }), 1).await;
        answer("left", 200, json!({ "membership": "leave" }), 1).await;
        answer("stranger", 404, json!({ "errcode": "M_NOT_FOUND", "error": "no such event" }), 1).await;
        answer("known", 500, json!({}), 0).await;
        answer("loaded", 500, json!({}), 0).await;

        let chats = chats_in_common(&client, them).await.unwrap();
        assert_eq!(chats.iter().map(|chat| chat.name.as_str()).collect::<Vec<_>>(), ["asked", "known"]);
    }

    #[tokio::test]
    async fn the_member_list_follows_who_joins_and_leaves() {
        use matrix_sdk::{ruma::room_id, test_utils::mocks::MatrixMockServer};
        use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!room:localhost");
        let f = EventFactory::new().room(room_id);
        let (ann, bob) = (user_id!("@ann:localhost"), user_id!("@bob:localhost"));
        let ann_is_in = f.member(ann).display_name("Ann");
        server.mock_get_members().ok(vec![ann_is_in.into_raw()]).mount().await;
        let room = server.sync_joined_room(&client, room_id).await;

        let (sender, mut lists) = tokio::sync::mpsc::unbounded_channel();
        let watching = tokio::spawn(async move { watch_members(&room, sender).await });
        let mut names = async || {
            let list = tokio::time::timeout(std::time::Duration::from_secs(10), lists.recv()).await;
            let people = list.expect("no list in time").unwrap().unwrap();
            people.iter().map(|person| person.display_name().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(names().await, ["Ann"]);

        let joined = f.member(bob).display_name("Bob");
        server.sync_room(&client, JoinedRoomBuilder::new(room_id).add_timeline_event(joined)).await;
        assert_eq!(names().await, ["Ann", "Bob"]);

        let left = f.member(ann).membership(MembershipState::Leave);
        server.sync_room(&client, JoinedRoomBuilder::new(room_id).add_timeline_event(left)).await;
        assert_eq!(names().await, ["Bob"]);
        watching.abort();
    }

    #[test]
    fn a_status_message_is_one_short_line() {
        assert_eq!(status_message("  On\n\nleave\t today "), Some("On leave today".to_owned()));
        assert_eq!(status_message(" \n "), None);
        assert_eq!(status_message(&"é".repeat(1000)).unwrap().chars().count(), MAX_STATUS);
    }

    #[tokio::test]
    async fn people_typing_cannot_pass_as_each_other() {
        use matrix_sdk::{ruma::room_id, test_utils::mocks::MatrixMockServer};
        use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let room_id = room_id!("!room:localhost");
        let f = EventFactory::new().room(room_id);
        let (ann, other_ann, nameless, bob) = (
            user_id!("@ann:localhost"),
            user_id!("@ann:evil.example"),
            user_id!("@carl:evil.example"),
            user_id!("@b:localhost"),
        );
        server
            .sync_room(
                &client,
                JoinedRoomBuilder::new(room_id)
                    .add_state_event(f.member(ann).display_name("Ann"))
                    .add_state_event(f.member(other_ann).display_name("Ann"))
                    .add_state_event(f.member(nameless))
                    .add_state_event(f.member(bob).display_name("Bob")),
            )
            .await;
        let room = client.get_room(room_id).unwrap();
        let own = client.user_id().unwrap();

        let typing = vec![ann.to_owned(), other_ann.to_owned(), nameless.to_owned(), bob.to_owned(), own.to_owned()];
        assert_eq!(
            typing_names(&room, typing, own).await,
            ["Ann (@ann:localhost)", "Ann (@ann:evil.example)", "@carl:evil.example", "Bob"]
        );
    }
}

/// What the server shares of someone's presence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    /// `None` when the server doesn't share it (many turn it off, and then
    /// report everyone as plainly offline).
    pub seen: Option<Seen>,
    /// What they wrote about themselves, on one line, if anything.
    pub message: Option<String>,
}

/// Whether someone is around.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Online,
    Away,
    /// Last active this many seconds ago.
    LastSeen(u64),
}

/// The longest status message shown, in characters: its writer sets it.
const MAX_STATUS: usize = 200;

/// A status message on one line, cut to [`MAX_STATUS`]; none if blank.
fn status_message(message: &str) -> Option<String> {
    let line = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = line.chars().take(MAX_STATUS).collect::<String>();
    (!short.is_empty()).then_some(short)
}

impl Session {
    /// Someone's presence; empty when the server doesn't share it.
    pub async fn presence(&self, user_id: &UserId) -> Presence {
        use matrix_sdk::ruma::presence::PresenceState;
        let Ok(response) = self.client().fetch_presence(user_id).await else { return Presence::default() };
        let seen = match response.presence {
            PresenceState::Online => Some(Seen::Online),
            _ if response.currently_active == Some(true) => Some(Seen::Online),
            PresenceState::Unavailable => Some(Seen::Away),
            _ => response.last_active_ago.map(|ago| Seen::LastSeen(ago.as_secs())),
        };
        Presence { seen, message: response.status_msg.as_deref().and_then(status_message) }
    }
}
