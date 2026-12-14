//! Key backup and the recovery key: setting them up for an account that has
//! none, and starting over when the recovery key is lost.

use std::sync::Arc;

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

    /// Start over without the recovery key: delete the key backup and make
    /// new cross-signing keys. Messages only the old backup could unlock stay
    /// unreadable, and other people see that this account's identity changed.
    ///
    /// This already deletes the backup; [`IdentityReset::finish`] completes it.
    pub async fn reset_identity(&self) -> Result<IdentityReset> {
        crate::activity::act("reset identity".to_owned(), async move {
            let handle =
                self.client().encryption().recovery().reset_identity().await.context("resetting the identity")?;
            Ok(IdentityReset { handle: handle.map(Arc::new), client: self.client().clone() })
        })
        .await
    }
}

/// An identity reset waiting for the user to confirm it's them.
#[derive(Clone)]
pub struct IdentityReset {
    handle: Option<Arc<IdentityResetHandle>>,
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
            }
            self.client.encryption().recovery().enable().await.context("setting up the new recovery key")
        })
        .await
    }

    /// Stop waiting for approval. The old backup is already gone.
    pub async fn cancel(&self) {
        if let Some(handle) = &self.handle {
            handle.cancel().await;
        }
    }
}
