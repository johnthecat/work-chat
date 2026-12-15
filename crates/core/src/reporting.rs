//! Reporting messages and people to the homeserver's admins.

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::{EventId, RoomId, UserId, api::client::reporting::report_user};

use crate::Session;

impl Session {
    /// Report a message. The admins get its ID and the reason; in an
    /// encrypted chat they can't read the message itself.
    pub async fn report_message(&self, room_id: &RoomId, event_id: &EventId, reason: &str) -> Result<()> {
        let reason = reason.trim();
        crate::activity::act(
            format!("report message {event_id}: room {room_id}, reason given {}", !reason.is_empty()),
            async move {
                let reason = (!reason.is_empty()).then(|| reason.to_owned());
                self.room(room_id)?
                    .report_content(event_id.to_owned(), reason)
                    .await
                    .context("reporting the message")
                    .map(drop)
            },
        )
        .await
    }

    /// Report a person.
    pub async fn report_user(&self, user_id: &UserId, reason: &str) -> Result<()> {
        crate::activity::act(format!("report person: {user_id}"), async move {
            let request = report_user::v3::Request::new(user_id.to_owned(), reason.trim().to_owned());
            self.client().send(request).await.context("reporting the person").map(drop)
        })
        .await
    }
}
