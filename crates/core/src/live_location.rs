//! Sharing this user's live location in a room (MSC3489): start a share for a
//! while, send positions while it lasts, stop it. Where the position comes
//! from is the app's business.

use std::time::Duration;

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::RoomId;

use crate::Session;

impl Session {
    /// Tell the room that this user shares their location for `duration`.
    pub async fn start_live_location(&self, room_id: &RoomId, duration: Duration) -> Result<()> {
        crate::activity::act(
            format!("share live location for {} minutes: room {room_id}", duration.as_secs() / 60),
            async move {
                let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
                self.room(room_id)?.start_live_location_share(millis, None).await.map_err(|error| {
                    match error.as_client_api_error() {
                        Some(api) if api.status_code.as_u16() == 403 => {
                            anyhow::anyhow!("You aren\u{2019}t allowed to share a live location in this chat.")
                        }
                        _ => anyhow::Error::from(error).context("starting to share the location"),
                    }
                })?;
                Ok(())
            },
        )
        .await
    }

    /// Send the current position (a `geo:` URI) to a running share.
    pub async fn send_live_location(&self, room_id: &RoomId, geo_uri: String) -> Result<()> {
        self.room(room_id)?.send_location_beacon(geo_uri).await.context("sending the location")?;
        Ok(())
    }

    /// End the share now.
    pub async fn stop_live_location(&self, room_id: &RoomId) -> Result<()> {
        crate::activity::act(format!("stop sharing live location: room {room_id}"), async move {
            self.room(room_id)?.stop_live_location_share().await.context("stopping the location share")?;
            Ok(())
        })
        .await
    }
}
