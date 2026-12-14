//! A space's directory: every room in its tree, joined or not, as the server
//! sees it. The joined-room list only knows rooms the user is in; a space
//! the user just joined usually has none of those yet.

use std::collections::{HashMap, HashSet};

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::{
    OwnedRoomId, OwnedServerName, RoomId,
    api::client::space::{SpaceHierarchyRoomsChunk, get_hierarchy},
    room::{JoinRuleSummary, RoomType},
};

use crate::{Session, media::Media};

/// One room (or sub-space) in a space's tree.
#[derive(Clone, Debug)]
pub struct SpaceChild {
    pub id: OwnedRoomId,
    /// Its name, else its address; `None` for a room with neither.
    pub name: Option<String>,
    pub avatar: Option<Media>,
    pub topic: Option<String>,
    pub alias: Option<String>,
    pub members: u64,
    pub is_space: bool,
    pub access: Access,
    /// The space this room was found in; `None` outside a space.
    pub parent: Option<OwnedRoomId>,
    /// How deep below the top space: its direct children are at 1.
    pub depth: usize,
    /// Servers to join through, from the space's `m.space.child` event.
    pub via: Vec<OwnedServerName>,
    pub suggested: bool,
}

/// Who may join a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Anyone, or members of a space the user is in: the server decides.
    Open,
    /// Anyone may ask to join; a member lets them in.
    Knock,
    /// Only with an invitation.
    InviteOnly,
}

impl Access {
    pub(crate) fn from_summary(rule: Option<&JoinRuleSummary>) -> Self {
        match rule {
            Some(JoinRuleSummary::Public | JoinRuleSummary::Restricted(_)) => Self::Open,
            Some(JoinRuleSummary::Knock | JoinRuleSummary::KnockRestricted(_)) => Self::Knock,
            _ => Self::InviteOnly,
        }
    }
}

/// A space and the rooms below it, in the order the space gives them.
#[derive(Clone, Debug)]
pub struct SpaceDirectory {
    pub space: SpaceChild,
    /// Depth-first: each sub-space is followed by its own rooms.
    pub children: Vec<SpaceChild>,
    /// The user may add rooms to the space and take them out.
    pub can_manage: bool,
}

/// Pages fetched at most; a page holds tens of rooms.
const MAX_PAGES: usize = 50;

impl Session {
    /// Create a space, private (invite only) to start with.
    pub async fn create_space(&self, name: &str) -> Result<OwnedRoomId> {
        crate::activity::act("create space".to_owned(), async move {
            use matrix_sdk::ruma::{
                api::client::room::create_room::v3::{CreationContent, Request, RoomPreset},
                serde::Raw,
            };
            let name = name.trim();
            anyhow::ensure!(!name.is_empty(), "the space needs a name");
            let mut creation = CreationContent::new();
            creation.room_type = Some(RoomType::Space);
            let mut request = Request::new();
            request.name = Some(name.to_owned());
            request.preset = Some(RoomPreset::PrivateChat);
            request.creation_content = Some(Raw::new(&creation).context("describing the space")?);
            let room = self.client().create_room(request).await.context("creating the space")?;
            Ok(room.room_id().to_owned())
        })
        .await
    }

    /// Whether the user may add and remove the space's rooms.
    pub async fn can_manage_space(&self, space_id: &RoomId) -> bool {
        use matrix_sdk::ruma::events::StateEventType;
        let Some(space) = self.client().get_room(space_id) else { return false };
        matches!(
            space.get_member_no_sync(&self.user_id()).await,
            Ok(Some(own)) if own.can_send_state(StateEventType::SpaceChild)
        )
    }

    /// Put a room the user is in into a space.
    pub async fn add_to_space(&self, space_id: &RoomId, room_id: &RoomId) -> Result<()> {
        crate::activity::act(format!("add to space {space_id}: room {room_id}"), async move {
            self.space_service()
                .add_child_to_space(room_id.to_owned(), space_id.to_owned())
                .await
                .context("adding the room to the space")
        })
        .await
    }

    /// Take a room out of a space. The room itself stays as it is.
    pub async fn remove_from_space(&self, space_id: &RoomId, room_id: &RoomId) -> Result<()> {
        crate::activity::act(format!("take out of space {space_id}: room {room_id}"), async move {
            self.space_service()
                .remove_child_from_space(room_id.to_owned(), space_id.to_owned())
                .await
                .context("taking the room out of the space")
        })
        .await
    }

    /// Every room in a space's tree, from the server (`/hierarchy`). Rooms
    /// the server won't describe to this user are left out.
    pub async fn space_directory(&self, space_id: &RoomId) -> Result<SpaceDirectory> {
        let mut chunks = Vec::new();
        let mut from = None;
        for _ in 0..MAX_PAGES {
            let mut request = get_hierarchy::v1::Request::new(space_id.to_owned());
            request.from = from.take();
            let response = self.client().send(request).await.context("loading the space's rooms")?;
            chunks.extend(response.rooms);
            match response.next_batch {
                Some(next) => from = Some(next),
                None => break,
            }
        }
        let mut directory = build_directory(space_id, chunks).context("the server did not describe this space")?;
        directory.can_manage = self.can_manage_space(space_id).await;
        Ok(directory)
    }
}

/// Lays the hierarchy out as a tree walk from `root`, ordering each space's
/// children as the spec says: by `order`, then by when they were added.
fn build_directory(root: &RoomId, chunks: Vec<SpaceHierarchyRoomsChunk>) -> Option<SpaceDirectory> {
    let by_id: HashMap<OwnedRoomId, SpaceHierarchyRoomsChunk> =
        chunks.into_iter().map(|chunk| (chunk.summary.room_id.clone(), chunk)).collect();
    let top = by_id.get(root)?;
    let mut space = child_from(top, root.to_owned(), 0, Vec::new(), false);
    space.parent = None;

    let mut children = Vec::new();
    let mut seen: HashSet<OwnedRoomId> = HashSet::from([root.to_owned()]);
    // (space, depth of its children), walked depth-first.
    let mut stack = vec![(root.to_owned(), 1usize)];
    while let Some((parent, depth)) = stack.pop() {
        let Some(chunk) = by_id.get(&parent) else { continue };
        let mut links: Vec<_> = chunk
            .children_state
            .iter()
            .filter_map(|raw| raw.deserialize().ok())
            // An empty `via` means the link was removed.
            .filter(|link| !link.content.via.is_empty())
            .collect();
        links.sort_by(|a, b| {
            match (&a.content.order, &b.content.order) {
                (Some(a), Some(b)) => a.cmp(b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then(a.origin_server_ts.cmp(&b.origin_server_ts))
            .then(a.state_key.cmp(&b.state_key))
        });
        // Rooms of this space come out in order; sub-spaces are expanded
        // right after their own row.
        let mut rows = Vec::new();
        for link in links {
            let Some(chunk) = by_id.get(&link.state_key) else { continue };
            if !seen.insert(link.state_key.clone()) {
                continue;
            }
            rows.push(child_from(chunk, parent.clone(), depth, link.content.via, link.content.suggested));
        }
        // Insert this space's rows right after the space itself.
        let at = children.iter().position(|c: &SpaceChild| c.id == parent).map_or(children.len(), |ix| ix + 1);
        let subspaces: Vec<OwnedRoomId> = rows.iter().filter(|row| row.is_space).map(|row| row.id.clone()).collect();
        children.splice(at..at, rows);
        for id in subspaces.into_iter().rev() {
            stack.push((id, depth + 1));
        }
    }
    Some(SpaceDirectory { space, children, can_manage: false })
}

fn child_from(
    chunk: &SpaceHierarchyRoomsChunk,
    parent: OwnedRoomId,
    depth: usize,
    via: Vec<OwnedServerName>,
    suggested: bool,
) -> SpaceChild {
    let summary = &chunk.summary;
    let alias = summary.canonical_alias.as_ref().map(ToString::to_string);
    let name = child_name(summary.name.clone(), alias.clone());
    let access = Access::from_summary(Some(&summary.join_rule));
    SpaceChild {
        id: summary.room_id.clone(),
        name,
        avatar: summary.avatar_url.clone().map(Media::from_mxc),
        topic: summary.topic.clone().filter(|topic| !topic.trim().is_empty()),
        alias,
        members: summary.num_joined_members.into(),
        is_space: summary.room_type == Some(RoomType::Space),
        access,
        parent: Some(parent),
        depth,
        via,
        suggested,
    }
}

/// A room's name for a list: its name, else its address.
pub(crate) fn child_name(name: Option<String>, alias: Option<String>) -> Option<String> {
    name.filter(|name| !name.trim().is_empty()).or(alias)
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{owned_room_id, room_id};
    use serde_json::json;

    use super::*;

    fn chunk(id: &str, name: &str, space: bool, children: &[(&str, Option<&str>, u64)]) -> SpaceHierarchyRoomsChunk {
        let children_state: Vec<_> = children
            .iter()
            .map(|(child, order, ts)| {
                let mut content = json!({ "via": ["example.org"] });
                if let Some(order) = order {
                    content["order"] = json!(order);
                }
                json!({
                    "type": "m.space.child",
                    "state_key": child,
                    "sender": "@admin:example.org",
                    "origin_server_ts": ts,
                    "content": content,
                })
            })
            .collect();
        let mut value = json!({
            "room_id": id,
            "name": name,
            "num_joined_members": 3,
            "join_rule": "public",
            "world_readable": false,
            "guest_can_join": false,
            "children_state": children_state,
        });
        if space {
            value["room_type"] = json!("m.space");
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn sub_spaces_are_followed_by_their_rooms() {
        let chunks = vec![
            chunk("!top:x", "Top", true, &[("!sub:x", None, 2), ("!general:x", Some("a"), 5), ("!missing:x", None, 1)]),
            chunk("!general:x", "General", false, &[]),
            chunk("!sub:x", "Sub", true, &[("!b:x", None, 2), ("!a:x", None, 1), ("!top:x", None, 3)]),
            chunk("!a:x", "A", false, &[]),
            chunk("!b:x", "B", false, &[]),
        ];
        let directory = build_directory(room_id!("!top:x"), chunks).unwrap();
        assert_eq!(directory.space.name.as_deref(), Some("Top"));
        let order: Vec<_> =
            directory.children.iter().map(|c| (c.name.as_deref().unwrap_or_default(), c.depth)).collect();
        // `order` wins over age; the sub-space's rooms follow it; the loop
        // back to the top and the room the server didn't describe are left out.
        assert_eq!(order, [("General", 1), ("Sub", 1), ("A", 2), ("B", 2)]);
        assert_eq!(directory.children[2].parent, Some(owned_room_id!("!sub:x")));
        assert!(directory.children[1].is_space);
        assert_eq!(directory.children[0].access, Access::Open);
    }
}

/// A room that leaving a space can take along.
#[derive(Clone, Debug)]
pub struct LeaveChoice {
    pub id: OwnedRoomId,
    pub name: String,
    pub is_space: bool,
    /// Nobody else can run the room once the user leaves.
    pub is_last_admin: bool,
}

impl Session {
    /// The space and every room under it the user is in, sub-spaces' rooms
    /// first, the space itself last.
    pub async fn rooms_to_leave(&self, space_id: &RoomId) -> Result<Vec<LeaveChoice>> {
        let handle = self.space_service().leave_space(space_id).await.context("finding the space's rooms")?;
        Ok(handle
            .rooms()
            .iter()
            .map(|room| LeaveChoice {
                id: room.space_room.room_id.clone(),
                name: room.space_room.display_name.clone(),
                is_space: room.space_room.room_type == Some(RoomType::Space),
                is_last_admin: room.is_last_owner,
            })
            .collect())
    }

    /// Leave these rooms, in order; stops at the first that fails.
    pub async fn leave_rooms(&self, rooms: &[OwnedRoomId]) -> Result<()> {
        crate::activity::act(format!("leave {} rooms", rooms.len()), async move {
            for room_id in rooms {
                self.leave_room(room_id).await?;
            }
            Ok(())
        })
        .await
    }
}
