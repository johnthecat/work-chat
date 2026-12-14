//! The user's sessions (devices): seeing where the account is signed in and
//! signing out the ones that shouldn't be.

use anyhow::{Context as _, Result, bail};
use matrix_sdk::{
    AuthApi,
    ruma::{
        DeviceId, OwnedDeviceId,
        api::client::{
            discovery::get_authorization_server_metadata::v1::{AccountManagementActionData, DeviceDeleteData},
            uiaa::{AuthData, AuthType, FallbackAcknowledgement, Password},
        },
    },
};
use url::Url;

use crate::Session;

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub id: OwnedDeviceId,
    pub name: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub last_seen: Option<u64>,
    pub last_seen_ip: Option<String>,
    pub is_current: bool,
    /// Cross-signed by the user; `None` when its keys are unknown.
    pub is_verified: Option<bool>,
}

impl DeviceInfo {
    /// Its name, or its ID when it has none.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(self.id.as_str())
    }
}

/// How the user proved it's them, to sign a session out.
#[derive(Clone, Debug)]
pub enum Confirmation {
    Password {
        password: String,
        session: Option<String>,
    },
    /// The server's confirmation page was completed in the browser.
    Browser {
        session: String,
    },
}

/// What happened when signing a session out.
#[derive(Clone, Debug)]
pub enum SignOut {
    Done,
    /// The server wants the account password.
    NeedsPassword {
        session: Option<String>,
    },
    /// The server wants confirmation on its own page; open it, then call
    /// again with [`Confirmation::Browser`].
    NeedsBrowser {
        url: Url,
        session: String,
    },
    /// The account is managed by its sign-in provider: sessions are signed
    /// out on its page.
    OnAccountPage(Url),
}

impl Session {
    /// The account's sessions, this one first, then most recently used.
    pub async fn devices(&self) -> Result<Vec<DeviceInfo>> {
        let client = self.client();
        let own = client.device_id().map(ToOwned::to_owned);
        let response = client.devices().await.context("loading your sessions")?;
        let known = client.encryption().get_user_devices(&self.user_id()).await.ok();
        let mut devices = Vec::with_capacity(response.devices.len());
        for device in response.devices {
            let is_verified = known
                .as_ref()
                .and_then(|known| known.get(&device.device_id))
                // Signed by our own identity, and that identity trusted by this
                // device: a signature from a reset or stolen identity counts for nothing.
                .map(|d| d.is_verified());
            devices.push(DeviceInfo {
                is_current: own.as_ref() == Some(&device.device_id),
                id: device.device_id,
                name: device.display_name.filter(|name| !name.trim().is_empty()),
                last_seen: device.last_seen_ts.map(|ts| ts.0.into()),
                last_seen_ip: device.last_seen_ip,
                is_verified,
            });
        }
        devices.sort_by_key(|d| (!d.is_current, std::cmp::Reverse(d.last_seen)));
        Ok(devices)
    }

    pub async fn rename_device(&self, id: &DeviceId, name: &str) -> Result<()> {
        crate::activity::act(format!("rename session {id}"), async move {
            self.client().rename_device(id, name.trim()).await.context("renaming the session")?;
            Ok(())
        })
        .await
    }

    /// Sign another session out. The server usually asks to confirm it's the
    /// user first: call again with what [`SignOut`] asked for.
    pub async fn sign_out_device(&self, id: &DeviceId, confirmation: Option<Confirmation>) -> Result<SignOut> {
        crate::activity::act(format!("sign out session {id}"), async move {
            let client = self.client();
            if client.device_id() == Some(id) {
                bail!("use Sign out to end this session");
            }
            if let Some(AuthApi::OAuth(oauth)) = client.auth_api() {
                let metadata = oauth.server_metadata().await.context("loading the account page")?;
                let url = metadata
                    .account_management_url_with_action(AccountManagementActionData::DeviceDelete(
                        DeviceDeleteData::new(id),
                    ))
                    .context("the sign-in provider has no account page")?;
                return Ok(SignOut::OnAccountPage(url));
            }
            let auth = confirmation.map(|confirmation| match confirmation {
                Confirmation::Password { password, session } => {
                    let mut password = Password::new(self.user_id().into(), password);
                    password.session = session;
                    AuthData::Password(password)
                }
                Confirmation::Browser { session } => {
                    AuthData::FallbackAcknowledgement(FallbackAcknowledgement::new(session))
                }
            });
            let Err(error) = client.delete_devices(&[id.to_owned()], auth).await else {
                return Ok(SignOut::Done);
            };
            let Some(info) = error.as_uiaa_response() else {
                return Err(error).context("signing the session out");
            };
            if let Some(problem) = &info.auth_error {
                tracing::debug!(?problem, "confirmation refused");
            }
            let offers = |kind: &AuthType| info.flows.iter().any(|flow| flow.stages.first() == Some(kind));
            if offers(&AuthType::Password) {
                if info.auth_error.is_some() {
                    bail!("wrong password");
                }
                return Ok(SignOut::NeedsPassword { session: info.session.clone() });
            }
            let session = info.session.clone().context("the server did not start a confirmation")?;
            if offers(&AuthType::Sso) {
                let mut url = client.homeserver();
                url.set_path("/_matrix/client/v3/auth/m.login.sso/fallback/web");
                url.query_pairs_mut().append_pair("session", &session);
                return Ok(SignOut::NeedsBrowser { url, session });
            }
            bail!("the server asks for a confirmation this app does not support")
        })
        .await
    }

    /// Where the password is changed: here, or on the sign-in provider's
    /// account page (accounts that sign in through the browser).
    pub async fn password_page(&self) -> Result<Option<Url>> {
        let Some(AuthApi::OAuth(oauth)) = self.client().auth_api() else { return Ok(None) };
        let metadata = oauth.server_metadata().await.context("loading the account page")?;
        Ok(Some(metadata.account_management_uri.context("the sign-in provider has no account page")?))
    }

    /// Change the account password; other sessions stay signed in.
    pub async fn change_password(&self, current: &str, new: &str) -> Result<()> {
        crate::activity::act("change password".to_owned(), async move {
            if new.chars().count() < 8 {
                bail!("the new password must have at least 8 characters");
            }
            let account = self.client().account();
            // The first try only learns the confirmation session.
            let session = match account.change_password(new, None).await {
                Ok(_) => return Ok(()),
                Err(error) => match error.as_uiaa_response() {
                    Some(info) => info.session.clone(),
                    None => return Err(error).context("changing the password"),
                },
            };
            let mut password = Password::new(self.user_id().into(), current.to_owned());
            password.session = session;
            match account.change_password(new, Some(AuthData::Password(password))).await {
                Ok(_) => Ok(()),
                Err(error) if error.as_uiaa_response().is_some() => bail!("wrong current password"),
                Err(error) => Err(error).context("changing the password"),
            }
        })
        .await
    }
}
