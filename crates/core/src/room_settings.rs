//! A room's access settings: who can join, who can read the history,
//! encryption, and its address.

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::{
    room::ParentSpace,
    ruma::{
        OwnedRoomAliasId, OwnedRoomId, RoomAliasId, RoomId,
        events::{
            StateEventType,
            room::{
                history_visibility::HistoryVisibility,
                join_rules::{AllowRule, JoinRule, Restricted},
            },
        },
    },
};

use crate::Session;

/// Who may join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Only people who are invited.
    Invite,
    /// Anyone may ask; members let them in.
    Knock,
    /// Members of these spaces may join without an invitation.
    SpaceMembers(Vec<OwnedRoomId>),
    /// Anyone who finds the room may join.
    Public,
    /// A rule this app doesn't offer (e.g. knocking for space members).
    Other(String),
}

/// Who may read the messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    /// Members, from when they were invited.
    SinceInvited,
    /// Members, from when they joined.
    SinceJoined,
    /// Members, all of it.
    AllForMembers,
    /// Anyone, without joining.
    Anyone,
}

#[derive(Clone, Debug)]
pub struct RoomSettings {
    pub access: Access,
    pub history: History,
    pub encrypted: bool,
    /// The room's main address, e.g. `#team:example.org`.
    pub alias: Option<String>,
    /// The spaces the room is in, with their names, for "space members".
    pub spaces: Vec<(OwnedRoomId, String)>,
    /// Addresses made here end in `:server`.
    pub server_name: String,
    pub can_change_access: bool,
    pub can_change_history: bool,
    pub can_encrypt: bool,
    pub can_change_alias: bool,
}

impl Session {
    pub async fn room_settings(&self, room_id: &RoomId) -> Result<RoomSettings> {
        let room = self.room(room_id)?;
        let access = match room.join_rule() {
            Some(JoinRule::Invite | JoinRule::Private) | None => Access::Invite,
            Some(JoinRule::Knock) => Access::Knock,
            Some(JoinRule::Public) => Access::Public,
            Some(JoinRule::Restricted(restricted)) => Access::SpaceMembers(
                restricted
                    .allow
                    .iter()
                    .filter_map(|rule| match rule {
                        AllowRule::RoomMembership(membership) => Some(membership.room_id.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            Some(other) => Access::Other(other.as_str().to_owned()),
        };
        let history = match room.history_visibility_or_default() {
            HistoryVisibility::Invited => History::SinceInvited,
            HistoryVisibility::Joined => History::SinceJoined,
            HistoryVisibility::WorldReadable => History::Anyone,
            _ => History::AllForMembers,
        };
        let mut spaces = Vec::new();
        if let Ok(parents) = room.parent_spaces().await {
            let parents: Vec<_> = parents.collect().await;
            for parent in parents.into_iter().flatten() {
                let (ParentSpace::Reciprocal(space) | ParentSpace::WithPowerlevel(space)) = parent else {
                    continue;
                };
                let name = space
                    .cached_display_name()
                    .map(|name| name.to_string())
                    .unwrap_or_else(|| space.room_id().to_string());
                spaces.push((space.room_id().to_owned(), name));
            }
        }
        let own = room.get_member_no_sync(&self.user_id()).await.ok().flatten();
        let can = |kind: StateEventType| own.as_ref().is_some_and(|own| own.can_send_state(kind));
        let encrypted = room.latest_encryption_state().await.is_ok_and(|s| s.is_encrypted());
        Ok(RoomSettings {
            access,
            history,
            encrypted,
            alias: room.canonical_alias().map(|alias| alias.to_string()),
            spaces,
            server_name: self.user_id().server_name().to_string(),
            can_change_access: can(StateEventType::RoomJoinRules),
            can_change_history: can(StateEventType::RoomHistoryVisibility),
            can_encrypt: !encrypted && can(StateEventType::RoomEncryption),
            can_change_alias: can(StateEventType::RoomCanonicalAlias),
        })
    }

    pub async fn set_room_access(&self, room_id: &RoomId, access: Access) -> Result<()> {
        crate::activity::act(format!("set who may join ({access:?}): room {room_id}"), async move {
            let rule = match access {
                Access::Invite => JoinRule::Invite,
                Access::Knock => JoinRule::Knock,
                Access::Public => JoinRule::Public,
                Access::SpaceMembers(spaces) => {
                    anyhow::ensure!(!spaces.is_empty(), "the room isn\u{2019}t in a space");
                    JoinRule::Restricted(Restricted::new(spaces.into_iter().map(AllowRule::room_membership).collect()))
                }
                Access::Other(_) => anyhow::bail!("that rule can\u{2019}t be set here"),
            };
            self.room(room_id)?.privacy_settings().update_join_rule(rule).await.context("changing who can join")
        })
        .await
    }

    pub async fn set_room_history(&self, room_id: &RoomId, history: History) -> Result<()> {
        crate::activity::act(format!("set who may read history ({history:?}): room {room_id}"), async move {
            let visibility = match history {
                History::SinceInvited => HistoryVisibility::Invited,
                History::SinceJoined => HistoryVisibility::Joined,
                History::AllForMembers => HistoryVisibility::Shared,
                History::Anyone => HistoryVisibility::WorldReadable,
            };
            self.room(room_id)?
                .privacy_settings()
                .update_room_history_visibility(visibility)
                .await
                .context("changing who can read the history")
        })
        .await
    }

    /// Turn on encryption. It can't be turned off again.
    pub async fn enable_room_encryption(&self, room_id: &RoomId) -> Result<()> {
        crate::activity::act(format!("turn on encryption: room {room_id}"), async move {
            self.room(room_id)?.enable_encryption().await.context("turning on encryption")
        })
        .await
    }

    /// Give the room the address `#localpart:server`, or take its address
    /// away with an empty `localpart`.
    pub async fn set_room_alias(&self, room_id: &RoomId, localpart: &str) -> Result<()> {
        crate::activity::act(
            format!("set address (remove: {}): room {room_id}", localpart.trim().trim_start_matches('#').is_empty()),
            async move {
                let room = self.room(room_id)?;
                let settings = room.privacy_settings();
                let localpart = localpart.trim().trim_start_matches('#');
                let old = room.canonical_alias();
                if localpart.is_empty() {
                    settings.update_canonical_alias(None, Vec::new()).await.context("removing the address")?;
                    if let Some(old) = old {
                        settings.remove_room_alias_from_room_directory(&old).await.context("removing the address")?;
                    }
                    return Ok(());
                }
                let alias: OwnedRoomAliasId =
                    RoomAliasId::parse(format!("#{localpart}:{}", self.user_id().server_name()))
                        .context("that address isn\u{2019}t valid")?;
                if old.as_ref() == Some(&alias) {
                    return Ok(());
                }
                let published =
                    settings.publish_room_alias_in_room_directory(&alias).await.context("reserving the address")?;
                anyhow::ensure!(published, "that address is taken");
                settings.update_canonical_alias(Some(alias), Vec::new()).await.context("setting the address")?;
                if let Some(old) = old {
                    // The old address would still lead here; free it.
                    if let Err(error) = settings.remove_room_alias_from_room_directory(&old).await {
                        tracing::warn!("could not free the old address: {error:#}");
                    }
                }
                Ok(())
            },
        )
        .await
    }
}
