//! Matrix links (`https://matrix.to/#/…` and `matrix:` URIs), opened inside
//! the app instead of a browser.

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::{
    MatrixToUri, MatrixUri, OwnedEventId, OwnedRoomId, OwnedRoomOrAliasId, OwnedServerName, OwnedUserId,
    matrix_uri::MatrixId,
};

use crate::Session;

/// What a Matrix link points at.
#[derive(Clone, Debug)]
pub enum Permalink {
    User(OwnedUserId),
    Room { room: OwnedRoomOrAliasId, event: Option<OwnedEventId>, via: Vec<OwnedServerName> },
}

impl Permalink {
    /// `None` for links that are not Matrix links.
    pub fn parse(url: &str) -> Option<Self> {
        let (id, via) = if let Ok(uri) = MatrixToUri::parse(url) {
            (uri.id().clone(), uri.via().to_vec())
        } else if let Ok(uri) = MatrixUri::parse(url) {
            (uri.id().clone(), uri.via().to_vec())
        } else {
            return None;
        };
        Some(match id {
            MatrixId::User(user) => Self::User(user),
            MatrixId::Room(room) => Self::Room { room: room.into(), event: None, via },
            MatrixId::RoomAlias(alias) => Self::Room { room: alias.into(), event: None, via },
            MatrixId::Event(room, event) => Self::Room { room, event: Some(event), via },
            _ => return None,
        })
    }
}

/// Where a room link leads.
#[derive(Clone, Debug)]
pub enum RoomTarget {
    /// A room we are in.
    Joined(OwnedRoomId),
    /// A room we could join, with what the server tells about it (nothing
    /// for most private rooms).
    Other { room_id: OwnedRoomId, name: Option<String>, members: Option<u64> },
}

impl Session {
    /// Resolve an alias, and tell whether we are in the room.
    pub async fn resolve_room(&self, room: &OwnedRoomOrAliasId, via: Vec<OwnedServerName>) -> Result<RoomTarget> {
        let room_id = match OwnedRoomId::try_from(room.clone()) {
            Ok(id) => id,
            Err(alias) => {
                self.client().resolve_room_alias(&alias).await.context("this room address does not exist")?.room_id
            }
        };
        if self.joined_room(&room_id).is_ok() {
            return Ok(RoomTarget::Joined(room_id));
        }
        let preview = self.client().get_room_preview(room, via).await.ok();
        Ok(RoomTarget::Other {
            room_id,
            name: preview.as_ref().and_then(|p| p.name.clone()),
            members: preview.map(|p| p.num_joined_members),
        })
    }

    /// The room that replaced this one (it was upgraded), as a link to open:
    /// with servers to join it through, and the reason given.
    pub fn successor(&self, room_id: &matrix_sdk::ruma::RoomId) -> Option<(Permalink, Option<String>)> {
        let room = self.client().get_room(room_id)?;
        let successor = room.successor_room()?;
        let mut via: Vec<OwnedServerName> = Vec::new();
        via.extend(room_id.server_name().map(ToOwned::to_owned));
        via.push(self.user_id().server_name().to_owned());
        via.dedup();
        let link = Permalink::Room { room: successor.room_id.into(), event: None, via };
        Some((link, successor.reason))
    }

    /// The other rooms of this one's conversation: those it replaced and
    /// those that replaced it (an upgraded room is the same conversation
    /// under a new ID). As far as this device knows them, and at most a
    /// few each way, so a loop of rooms naming each other ends.
    pub fn upgrade_chain(&self, room_id: &matrix_sdk::ruma::RoomId) -> Vec<matrix_sdk::ruma::OwnedRoomId> {
        upgrade_chain(self.client(), room_id)
    }

    /// Join a room by ID or alias (a link someone shared).
    pub async fn join_by_link(&self, room: &OwnedRoomOrAliasId, via: Vec<OwnedServerName>) -> Result<OwnedRoomId> {
        crate::activity::act(format!("join by link: {room}"), async move {
            let joined = self.client().join_room_by_id_or_alias(room, &via).await.context("joining the room")?;
            Ok(joined.room_id().to_owned())
        })
        .await
    }
}

/// [`Session::upgrade_chain`]: back through the rooms it replaced, then
/// on through those that replaced it.
fn upgrade_chain(
    client: &matrix_sdk::Client,
    room_id: &matrix_sdk::ruma::RoomId,
) -> Vec<matrix_sdk::ruma::OwnedRoomId> {
    use matrix_sdk::ruma::OwnedRoomId;
    const MOST: usize = 16;
    let mut chain: Vec<OwnedRoomId> = Vec::new();
    let steps: [fn(&matrix_sdk::Room) -> Option<OwnedRoomId>; 2] = [
        |room| room.predecessor_room().map(|room| room.room_id),
        |room| room.successor_room().map(|room| room.room_id),
    ];
    for step in steps {
        let mut room = client.get_room(room_id);
        for _ in 0..MOST {
            let Some(next) = room.as_ref().and_then(step) else { break };
            if next == room_id || chain.contains(&next) {
                break;
            }
            room = client.get_room(&next);
            chain.push(next);
        }
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An upgraded room leads back through every room it replaced and on
    /// through those that replaced it, and a loop of rooms naming each
    /// other ends.
    #[tokio::test]
    async fn upgraded_rooms_lead_through_the_whole_conversation() {
        use matrix_sdk::{
            ruma::{RoomVersionId, room_id, user_id},
            test_utils::mocks::MatrixMockServer,
        };
        use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};

        let server = MatrixMockServer::new().await;
        let client = server.client_builder().build().await;
        let creator = user_id!("@ann:localhost");
        let room = |id: &matrix_sdk::ruma::RoomId,
                    before: Option<&matrix_sdk::ruma::RoomId>,
                    after: Option<&matrix_sdk::ruma::RoomId>| {
            let f = EventFactory::new().room(id).sender(creator);
            let create = f.create(creator, RoomVersionId::V11);
            let create = match before {
                Some(before) => create.predecessor(before),
                None => create.no_predecessor(),
            };
            let room = JoinedRoomBuilder::new(id).add_state_event(create);
            match after {
                Some(after) => room.add_state_event(f.room_tombstone("upgraded", after)),
                None => room,
            }
        };
        let (first, second, third) =
            (room_id!("!first:localhost"), room_id!("!second:localhost"), room_id!("!third:localhost"));
        server.sync_room(&client, room(first, None, Some(second))).await;
        server.sync_room(&client, room(second, Some(first), Some(third))).await;
        server.sync_room(&client, room(third, Some(second), None)).await;
        assert_eq!(upgrade_chain(&client, third), [second.to_owned(), first.to_owned()]);
        assert_eq!(upgrade_chain(&client, first), [second.to_owned(), third.to_owned()]);
        assert_eq!(upgrade_chain(&client, second), [first.to_owned(), third.to_owned()]);

        let (a, b) = (room_id!("!a:localhost"), room_id!("!b:localhost"));
        server.sync_room(&client, room(a, Some(b), Some(b))).await;
        server.sync_room(&client, room(b, Some(a), Some(a))).await;
        assert_eq!(upgrade_chain(&client, a), [b.to_owned()]);
    }

    #[test]
    fn person_links() {
        for url in [
            "https://matrix.to/#/@alice:example.org",
            "https://matrix.to/#/%40alice%3Aexample.org",
            "matrix:u/alice:example.org",
        ] {
            match Permalink::parse(url) {
                Some(Permalink::User(user)) => assert_eq!(user, "@alice:example.org", "{url}"),
                other => panic!("{url}: {other:?}"),
            }
        }
    }

    #[test]
    fn room_and_message_links() {
        match Permalink::parse("https://matrix.to/#/#general:example.org") {
            Some(Permalink::Room { room, event: None, .. }) => {
                assert_eq!(room, "#general:example.org")
            }
            other => panic!("{other:?}"),
        }
        match Permalink::parse("https://matrix.to/#/!abc:example.org/$ev1?via=example.org") {
            Some(Permalink::Room { room, event: Some(event), via }) => {
                assert_eq!(room, "!abc:example.org");
                assert_eq!(event, "$ev1");
                assert_eq!(via.len(), 1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn other_links_stay_web_links() {
        assert!(Permalink::parse("https://example.org/@alice:example.org").is_none());
        assert!(Permalink::parse("mailto:alice@example.org").is_none());
    }
}
