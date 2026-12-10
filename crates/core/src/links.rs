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
        let room_id = match OwnedRoomId::try_from(room.as_str()) {
            Ok(id) => id,
            Err(_) => {
                let alias =
                    matrix_sdk::ruma::OwnedRoomAliasId::try_from(room.as_str()).context("not a room address")?;
                self.client().resolve_room_alias(&alias).await.context("this room address does not exist")?.room_id
            }
        };
        let joined = self.client().get_room(&room_id).is_some_and(|room| room.state() == matrix_sdk::RoomState::Joined);
        if joined {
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

    /// Join a room by ID or alias (a link someone shared).
    pub async fn join_by_link(&self, room: &OwnedRoomOrAliasId, via: Vec<OwnedServerName>) -> Result<OwnedRoomId> {
        let joined = self.client().join_room_by_id_or_alias(room, &via).await.context("joining the room")?;
        Ok(joined.room_id().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
