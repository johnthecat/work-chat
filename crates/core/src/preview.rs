//! Rooms the user is not in: what they are about, and how to get in.
//! Covers the server's public room directory, room links, invitations,
//! and requests to join ("knocking").

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::{
    OwnedRoomOrAliasId, OwnedServerName, OwnedUserId, RoomId, UInt,
    api::client::directory::get_public_rooms_filtered,
    directory::Filter,
    room::{JoinRuleKind, RoomType},
};

use crate::{
    Session,
    media::Media,
    spaces::{Access, SpaceChild},
};

/// An invitation: the room, and who sent it.
#[derive(Clone, Debug)]
pub struct Invitation {
    pub room: SpaceChild,
    pub inviter_id: Option<OwnedUserId>,
    pub inviter_name: Option<String>,
}

impl Session {
    /// Public rooms on the user's server whose name, alias or topic matches
    /// `query` (all of them when it is empty), most members first.
    pub async fn public_rooms(&self, query: &str, limit: u32) -> Result<Vec<SpaceChild>> {
        let mut request = get_public_rooms_filtered::v3::Request::new();
        request.limit = Some(UInt::from(limit));
        let mut filter = Filter::new();
        let query = query.trim();
        if !query.is_empty() {
            filter.generic_search_term = Some(query.to_owned());
        }
        request.filter = filter;
        let response = self.client().public_rooms_filtered(request).await.context("searching public rooms")?;
        let server = self.client().user_id().map(|user| user.server_name().to_owned());
        Ok(response
            .chunk
            .into_iter()
            .map(|room| {
                let alias = room.canonical_alias.as_ref().map(ToString::to_string);
                SpaceChild {
                    name: room
                        .name
                        .filter(|name| !name.trim().is_empty())
                        .or_else(|| alias.clone())
                        .unwrap_or_else(|| "Unnamed room".to_owned()),
                    id: room.room_id,
                    avatar: room.avatar_url.map(Media::from_mxc),
                    topic: room.topic.filter(|topic| !topic.trim().is_empty()),
                    alias,
                    members: room.num_joined_members.into(),
                    is_space: room.room_type == Some(RoomType::Space),
                    access: match room.join_rule {
                        JoinRuleKind::Knock | JoinRuleKind::KnockRestricted => Access::Knock,
                        JoinRuleKind::Invite | JoinRuleKind::Private => Access::InviteOnly,
                        _ => Access::Open,
                    },
                    parent: None,
                    depth: 0,
                    via: server.clone().into_iter().collect(),
                    suggested: false,
                }
            })
            .collect())
    }

    /// What the server tells about a room the user may not be in. Private
    /// rooms usually reveal nothing but their id.
    pub async fn room_card(&self, room: &OwnedRoomOrAliasId, via: Vec<OwnedServerName>) -> Result<SpaceChild> {
        let preview =
            self.client().get_room_preview(room, via.clone()).await.context("this room could not be found")?;
        let alias = preview.canonical_alias.as_ref().map(ToString::to_string);
        Ok(SpaceChild {
            name: preview
                .name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| alias.clone())
                .unwrap_or_else(|| "Unnamed room".to_owned()),
            id: preview.room_id.clone(),
            avatar: preview.avatar_url.clone().map(Media::from_mxc),
            topic: preview.topic.clone().filter(|topic| !topic.trim().is_empty()),
            alias,
            members: preview.num_joined_members,
            is_space: preview.room_type == Some(RoomType::Space),
            access: Access::from_summary(preview.join_rule.as_ref()),
            parent: None,
            depth: 0,
            via,
            suggested: false,
        })
    }

    /// The invitation to a room, from what the invite carried.
    pub async fn invitation(&self, room_id: &RoomId) -> Result<Invitation> {
        let room = self.room(room_id)?;
        let details = room.invite_details().await.ok();
        let inviter_id = details.as_ref().map(|invite| invite.inviter_id.clone());
        let inviter_name = details
            .as_ref()
            .and_then(|invite| invite.inviter.as_ref())
            .and_then(|member| member.display_name().map(str::to_owned));
        let name = room.cached_display_name().map(|name| name.to_string()).unwrap_or_else(|| room_id.to_string());
        Ok(Invitation {
            room: SpaceChild {
                id: room_id.to_owned(),
                name,
                avatar: room.avatar_url().map(Media::from_mxc),
                topic: room.topic().filter(|topic| !topic.trim().is_empty()),
                alias: room.canonical_alias().map(|alias| alias.to_string()),
                members: room.joined_members_count(),
                is_space: room.is_space(),
                access: Access::InviteOnly,
                parent: None,
                depth: 0,
                via: Vec::new(),
                suggested: false,
            },
            inviter_id,
            inviter_name,
        })
    }

    /// Ask to be let into a room. Members who may invite see the request.
    pub async fn knock(&self, room_id: &RoomId, via: Vec<OwnedServerName>) -> Result<()> {
        self.client().knock(OwnedRoomOrAliasId::from(room_id.to_owned()), None, via).await.context("asking to join")?;
        Ok(())
    }
}

/// Someone asking to be let into a room.
#[derive(Clone, Debug)]
pub struct JoinRequest {
    pub user_id: OwnedUserId,
    pub name: String,
    pub avatar: Option<Media>,
    /// What they wrote with the request.
    pub reason: Option<String>,
}

impl Session {
    /// Pending requests to join a room, for members who may let people in.
    /// Others get nothing.
    pub fn join_requests(&self, room_id: &RoomId) -> crate::Feed<Vec<JoinRequest>> {
        use futures_util::StreamExt as _;
        let room = self.client().get_room(room_id);
        let own = self.client().user_id().map(ToOwned::to_owned);
        crate::Feed::spawn(move |sender| async move {
            let (Some(room), Some(own)) = (room, own) else { return };
            let may_admit = match room.get_member_no_sync(&own).await {
                Ok(Some(member)) => member.can_invite() && member.can_kick(),
                _ => false,
            };
            if !may_admit {
                return;
            }
            let (stream, handle) = match room.subscribe_to_knock_requests().await {
                Ok(subscribed) => subscribed,
                Err(error) => {
                    tracing::debug!("no join requests for this room: {error:#}");
                    return;
                }
            };
            // The SDK's helper task stops with the feed.
            struct Abort(tokio::task::JoinHandle<()>);
            impl Drop for Abort {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _helper = Abort(handle);
            let mut stream = std::pin::pin!(stream);
            while let Some(requests) = stream.next().await {
                let requests = requests
                    .into_iter()
                    .map(|request| {
                        let info = request.member_info;
                        JoinRequest {
                            name: info.display_name.unwrap_or_else(|| info.user_id.to_string()),
                            user_id: info.user_id,
                            avatar: info.avatar_url.map(Media::from_mxc),
                            reason: info.reason.filter(|reason| !reason.trim().is_empty()),
                        }
                    })
                    .collect();
                if sender.send(requests).is_err() {
                    break;
                }
            }
        })
    }

    /// Let someone in who asked to join (an invitation they accept by
    /// themselves), or turn them away.
    pub async fn answer_join_request(
        &self,
        room_id: &RoomId,
        user_id: &matrix_sdk::ruma::UserId,
        admit: bool,
    ) -> Result<()> {
        let room = self.room(room_id)?;
        if admit {
            room.invite_user_by_id(user_id).await.context("letting them in")?;
        } else {
            room.kick_user(user_id, None).await.context("turning the request down")?;
        }
        Ok(())
    }
}
