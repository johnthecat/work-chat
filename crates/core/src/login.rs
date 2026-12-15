//! Signing in to a homeserver: password, OAuth 2.0 (Matrix Authentication
//! Service, e.g. matrix.org), or legacy SSO.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use matrix_sdk::{
    Client,
    authentication::oauth::{
        ClientRegistrationData,
        registration::{ApplicationType, ClientMetadata, Localized, OAuthGrantType},
    },
    ruma::serde::Raw,
    utils::{UrlOrQuery, local_server::LocalServerBuilder},
};
use url::Url;

use crate::{
    DEVICE_DISPLAY_NAME, Session,
    store::{SavedSession, StoreLocation},
};

/// How long to wait for the user to finish signing in in the browser.
const BROWSER_LOGIN_TIMEOUT: Duration = Duration::from_mins(5);

/// Shown on the homeserver's consent screen as this client's home page.
const CLIENT_URI: &str = env!("CARGO_PKG_REPOSITORY");
const CLIENT_NAME: &str = "Work Chat";

/// Sign in with a username (or full `@user:server` ID) and password.
pub async fn login_password(homeserver: &str, username: &str, password: &str) -> Result<Session> {
    crate::activity::act("sign in with a password".to_owned(), async move {
        let (client, store) = new_client(homeserver).await?;
        let result = client
            .matrix_auth()
            .login_username(username, password)
            .initial_device_display_name(DEVICE_DISPLAY_NAME)
            .request_refresh_token()
            .send()
            .await
            .context("sign-in failed");
        finish(client, store, result.map(drop)).await
    })
    .await
}

/// Sign in through the homeserver's web page: OAuth 2.0 when the server
/// offers it, otherwise legacy SSO. `open_url` must show the URL to the user,
/// normally by opening their browser.
///
/// The app cannot tell when the user closes the browser, so the caller
/// provides `cancelled`: when it resolves, sign-in fails at once and the
/// unused local store is deleted. Sign-in also fails after a timeout.
pub async fn login_browser(
    homeserver: &str,
    open_url: impl Fn(Url) + Send + Sync + 'static,
    cancelled: impl Future<Output = ()> + Send,
) -> Result<Session> {
    crate::activity::act("sign in through the browser".to_owned(), async move {
        let (client, store) = new_client(homeserver).await?;
        let attempt = async {
            if client.oauth().server_metadata().await.is_ok() {
                login_oauth(&client, open_url).await
            } else {
                login_sso(&client, open_url).await
            }
        };
        let result = tokio::select! {
            result = attempt => result,
            () = cancelled => Err(anyhow::anyhow!("sign-in was cancelled")),
        };
        finish(client, store, result).await
    })
    .await
}

async fn login_oauth(client: &Client, open_url: impl Fn(Url)) -> Result<()> {
    let (redirect_uri, redirect) = LocalServerBuilder::new().spawn().await.context("starting local redirect server")?;

    let registration =
        registration(vec![OAuthGrantType::AuthorizationCode { redirect_uris: vec![redirect_uri.clone()] }])?;

    let oauth = client.oauth();
    let auth =
        oauth.login(redirect_uri, None, Some(registration), None).build().await.context("starting browser sign-in")?;
    open_url(auth.url.clone());

    let query = match tokio::time::timeout(BROWSER_LOGIN_TIMEOUT, redirect).await {
        Ok(Some(query)) => query,
        Ok(None) | Err(_) => {
            oauth.abort_login(&auth.state).await;
            bail!("browser sign-in was not completed");
        }
    };
    oauth.finish_login(UrlOrQuery::Query(query.0)).await.context("completing browser sign-in")?;
    Ok(())
}

async fn login_sso(client: &Client, open_url: impl Fn(Url) + Send + Sync + 'static) -> Result<()> {
    let login_types = client.matrix_auth().get_login_types().await?;
    let has_sso = login_types
        .flows
        .iter()
        .any(|flow| matches!(flow, matrix_sdk::ruma::api::client::session::get_login_types::v3::LoginType::Sso(_)));
    if !has_sso {
        bail!("this homeserver does not offer browser sign-in; use a password");
    }
    tokio::time::timeout(
        BROWSER_LOGIN_TIMEOUT,
        client
            .matrix_auth()
            .login_sso(move |url| async move {
                open_url(Url::parse(&url)?);
                Ok(())
            })
            .initial_device_display_name(DEVICE_DISPLAY_NAME)
            .request_refresh_token()
            .into_future(),
    )
    .await
    .context("browser sign-in was not completed")?
    .context("browser sign-in failed")?;
    Ok(())
}

/// How this app introduces itself to an OAuth 2.0 server, for the given ways
/// of signing in.
pub(crate) fn registration(grant_types: Vec<OAuthGrantType>) -> Result<ClientRegistrationData> {
    let mut metadata =
        ClientMetadata::new(ApplicationType::Native, grant_types, Localized::new(Url::parse(CLIENT_URI)?, []));
    metadata.client_name = Some(Localized::new(CLIENT_NAME.to_owned(), []));
    Ok(Raw::new(&metadata)?.into())
}

pub(crate) async fn new_client(homeserver: &str) -> Result<(Client, StoreLocation)> {
    let homeserver = homeserver.trim();
    if homeserver.is_empty() {
        bail!("enter a homeserver, for example matrix.org");
    }
    let store = StoreLocation::new_random()?;
    let client = crate::session::client_builder(&store.path, &store.passphrase)
        .server_name_or_homeserver_url(homeserver)
        .build()
        .await;
    let client = client.context("could not reach the homeserver").and_then(|client| {
        // Typed in or found through discovery: either way, a password or
        // token must never travel unencrypted.
        anyhow::ensure!(
            is_secure(&client.homeserver()),
            "this server doesn\u{2019}t use a secure (https) connection, so signing in would expose your password"
        );
        Ok(client)
    });
    match client {
        Ok(client) => Ok((client, store)),
        Err(error) => {
            StoreLocation::delete(&store.path);
            Err(error)
        }
    }
}

/// https, or plain http only to this computer (a local test server).
pub(crate) fn is_secure(url: &Url) -> bool {
    url.scheme() == "https"
        || (url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

/// Persist and start the session, or clean up the unused store on failure.
pub(crate) async fn finish(client: Client, store: StoreLocation, result: Result<()>) -> Result<Session> {
    if let Err(error) = result {
        drop(client);
        StoreLocation::delete(&store.path);
        return Err(error);
    }
    let auth = client.session().context("signed in without a session")?;
    let mut saved = SavedSession::new(client.homeserver().to_string(), &store, auth);
    saved.sliding_sync = crate::store::SlidingSync::of(&client);
    if let Err(error) = saved.save() {
        // Not kept, the session couldn't be opened again: end it on the
        // server too, or each attempt (say, with no keychain to save to)
        // leaves a device on the account and a store on disk.
        if let Err(logout) = client.logout().await {
            tracing::warn!("could not sign the unsaved session out: {logout:#}");
        }
        drop(client);
        StoreLocation::delete(&store.path);
        return Err(error).context("the sign-in could not be saved (in the system keychain and the data folder)");
    }
    // A session that failed to restore left its store behind; this one
    // replaces it in the keychain, so the old store is unreachable now.
    StoreLocation::delete_others(&store.path);
    Session::start(client).await
}

#[cfg(test)]
mod tests {
    use super::{Url, is_secure};

    #[test]
    fn only_https_or_loopback_servers() {
        for (url, ok) in [
            ("https://matrix.example", true),
            ("http://localhost:8008", true),
            ("http://127.0.0.1:8008", true),
            ("http://[::1]:8008", true),
            ("http://matrix.example", false),
            ("http://localhost.evil.example", false),
        ] {
            assert_eq!(is_secure(&Url::parse(url).unwrap()), ok, "{url}");
        }
    }
}
