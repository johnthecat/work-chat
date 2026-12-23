//! Key backup and the recovery key: setting them up for an account that has
//! none, and starting over when the recovery key is lost.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context as _, Result};
use matrix_sdk::{
    Client,
    encryption::{CrossSigningResetAuthType, recovery::IdentityResetHandle},
};
use url::Url;

use crate::Session;

impl Session {
    /// Turn on key backup protected by a new recovery key, and return the
    /// key. It is shown once; the server only keeps what it protects.
    pub async fn enable_recovery(&self) -> Result<String> {
        crate::activity::act("set up recovery".to_owned(), async move {
            self.client()
                .encryption()
                .recovery()
                .enable()
                .wait_for_backups_to_upload()
                .await
                .context("setting up key backup")
        })
        .await
    }

    /// Start over without the recovery key: make new cross-signing keys and
    /// delete the key backup. Messages only the old backup could unlock stay
    /// unreadable, and other people see that this account's identity changed.
    ///
    /// When the server wants the user to confirm, nothing has changed yet:
    /// [`IdentityReset::finish`] does it all, the backup last.
    pub async fn reset_identity(&self) -> Result<IdentityReset> {
        crate::activity::act("reset identity".to_owned(), async move {
            let handle =
                self.client().encryption().recovery().reset_identity().await.context("resetting the identity")?;
            Ok(IdentityReset { handle: handle.map(Arc::new), cancelled: Arc::default(), client: self.client().clone() })
        })
        .await
    }
}

/// An identity reset waiting for the user to confirm it's them.
#[derive(Clone)]
pub struct IdentityReset {
    handle: Option<Arc<IdentityResetHandle>>,
    cancelled: Arc<AtomicBool>,
    client: Client,
}

/// How the server wants the reset confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResetApproval {
    /// No confirmation needed.
    None,
    /// The account password.
    Password,
    /// Approve on this page of the account provider, in the browser.
    Browser(Url),
}

impl IdentityReset {
    pub fn approval(&self) -> ResetApproval {
        match self.handle.as_deref().map(IdentityResetHandle::auth_type) {
            None => ResetApproval::None,
            Some(CrossSigningResetAuthType::Uiaa(_)) => ResetApproval::Password,
            Some(CrossSigningResetAuthType::OAuth(info)) => ResetApproval::Browser(info.approval_url.clone()),
        }
    }

    /// Finish the reset, with the password if the server asked for one (for
    /// browser approval this waits, up to two minutes, for it), then set up a
    /// new recovery key and return it.
    pub async fn finish(&self, password: Option<String>) -> Result<String> {
        crate::activity::act(format!("finish identity reset: password given {}", password.is_some()), async move {
            if let Some(handle) = &self.handle {
                let auth = match handle.auth_type() {
                    CrossSigningResetAuthType::Uiaa(info) => {
                        let user_id = self.client.user_id().context("not signed in")?.to_owned();
                        let password = password.context("enter your password")?;
                        info.as_password_auth_data(user_id.into(), password)
                    }
                    CrossSigningResetAuthType::OAuth(info) => info.as_auth_data(),
                };
                handle.reset(auth).await.map_err(|error| match &error {
                    matrix_sdk::encryption::recovery::RecoveryError::Sdk(sdk) if sdk.as_uiaa_response().is_some() => {
                        anyhow::anyhow!("The password was not accepted.")
                    }
                    _ => anyhow::Error::from(error).context("confirming the reset"),
                })?;
                // A cancelled reset ends without an error, having changed
                // nothing. Setting up recovery now would replace a recovery
                // key that still works with one nobody gets to see.
                anyhow::ensure!(!self.cancelled.load(Ordering::SeqCst), "the reset was cancelled");
            }
            self.client.encryption().recovery().enable().await.context("setting up the new recovery key")
        })
        .await
    }

    /// Stop waiting for approval. The identity, the backup and the recovery
    /// key stay as they were.
    pub async fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(handle) = &self.handle {
            handle.cancel().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use wiremock::{Mock, ResponseTemplate, matchers::path_regex};

    use super::*;

    /// A cancelled reset leaves the old recovery key working, so nothing may
    /// be set up in its place.
    #[tokio::test]
    async fn a_cancelled_reset_changes_nothing() {
        let server = MatrixMockServer::new().await;
        server.mock_upload_keys().ok().mount().await;
        server.mock_query_keys().ok().mount().await;
        let client = server.client_builder().build().await;
        Mock::given(path_regex("/keys/device_signing/upload$"))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "flows": [{ "stages": ["m.login.password"] }], "params": {}, "session": "reset",
            })))
            .mount(server.server())
            .await;
        let handle = client.encryption().recovery().reset_identity().await.unwrap().expect("no confirmation asked");
        let reset = IdentityReset { handle: Some(Arc::new(handle)), cancelled: Arc::default(), client: client.clone() };
        assert_eq!(reset.approval(), ResetApproval::Password);
        let before = server.server().received_requests().await.unwrap().len();

        reset.cancel().await;
        let error = reset.finish(Some("password".to_owned())).await.unwrap_err();

        assert_eq!(error.to_string(), "the reset was cancelled");
        let after = server.server().received_requests().await.unwrap();
        let writes: Vec<_> = after[before..].iter().filter(|r| r.method.as_str() != "GET").map(|r| &r.url).collect();
        assert!(writes.is_empty(), "{writes:?}");
    }
}
