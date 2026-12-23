//! Signing in with the help of another device.
//!
//! With a QR code (MSC4108, or MSC4388 where the homeserver has it), both
//! ways round:
//!
//! - [`login`]: this app is the new device. It shows a code, the user scans
//!   it with an app that is already signed in (Element X), types the two-digit
//!   check code that app shows, and approves there. The new session arrives
//!   verified, with the cross-signing keys and the key backup.
//! - [`Session::link_device`]: this app is signed in and shows a code for a
//!   new device to scan; the user approves in the browser.
//!
//! The two devices talk over an end-to-end encrypted channel relayed by the
//! homeserver, so the server only ever sees ciphertext.
//!
//! Or in any other device's browser ([`login_elsewhere`], the OAuth 2.0 device
//! authorization grant): this app shows a link and a code, the user opens
//! the one and confirms the other there. For when the account can only be
//! signed in to on that device (a passkey, a work phone). It hands over no
//! keys, so the new session is verified afterwards, as after any other
//! sign-in.

use std::{future::IntoFuture as _, path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result, anyhow, ensure};
use futures_util::{Stream, StreamExt as _};
use matrix_sdk::{
    Client,
    authentication::oauth::{
        DeviceCodeLoginError,
        qrcode::{
            CheckCodeSender, GeneratedQrProgress, GrantLoginProgress, LoginProgress, QRCodeLoginError,
            QrCodeLoginSupport,
        },
        registration::OAuthGrantType,
    },
};
use url::Url;

use crate::{Feed, Session, store::StoreLocation};

/// Where a QR sign-in has got to, for the screen to show.
#[derive(Clone)]
pub enum QrStep {
    /// Talking to the server.
    Preparing,
    /// Show this code (an SVG document) for the other device to scan.
    ShowCode(Arc<[u8]>),
    /// The other device scanned the code: ask for the two-digit code it shows.
    EnterCheckCode(CheckCode),
    /// The check code matched; the user approves on the other device.
    ApproveOnOtherDevice,
    /// The check code matched; the user approves on this page in the browser,
    /// which the app should open.
    ApproveInBrowser(Url),
    /// Approved: encryption keys are being handed over.
    SyncingSecrets,
    /// The user opens this link on another device and approves there.
    OpenLink(SignInLink),
}

/// A page for approving the sign-in on another device.
#[derive(Clone)]
pub struct SignInLink {
    /// Where to go, for typing in.
    pub url: Url,
    /// The code to type on that page, or to compare with the one it shows.
    pub code: String,
    /// The page's address as a QR code (an SVG document), with the code
    /// already in it if the server offers that.
    pub qr: Arc<[u8]>,
}

/// An update from a QR sign-in: a new step, or the outcome.
pub enum QrEvent<T> {
    Step(QrStep),
    Done(Result<T>),
}

/// Sends the two-digit code shown on the other device. Cheap to clone.
#[derive(Clone)]
pub struct CheckCode(CheckCodeSender);

impl CheckCode {
    pub async fn send(&self, code: u8) -> Result<()> {
        self.0.send(code).await.map_err(|error| anyhow!("{error}")).context("sending the check code")
    }
}

/// Sign in on `homeserver` with a QR code shown here. Dropping the feed
/// cancels the sign-in and deletes the half-made local store.
pub fn login(homeserver: String) -> Feed<QrEvent<Session>> {
    Feed::spawn(|updates| async move {
        let result = login_inner(&homeserver, &updates).await;
        let _ = updates.send(QrEvent::Done(result));
    })
}

async fn login_inner(
    homeserver: &str,
    updates: &tokio::sync::mpsc::UnboundedSender<QrEvent<Session>>,
) -> Result<Session> {
    let _ = updates.send(QrEvent::Step(QrStep::Preparing));
    let (client, store) = crate::login::new_client(homeserver).await?;
    let mut unused_store = DeleteOnDrop(Some(store.path.clone()));
    let support = client.oauth().check_qr_login_support().await.context("could not reach the homeserver")?;
    ensure_can_show_code(support)?;
    ensure!(
        client.oauth().server_metadata().await.is_ok(),
        "Your homeserver doesn\u{2019}t sign in through an OAuth 2.0 provider, which QR sign-in needs. Use your \
         password or the browser."
    );
    let registration = crate::login::registration(vec![OAuthGrantType::DeviceCode])?;
    let oauth = client.oauth();
    let login = oauth.login_with_qr_code(Some(&registration)).generate();
    let progress = forward(login.subscribe_to_progress(), updates.clone(), |progress| match progress {
        LoginProgress::Starting => Some(QrStep::Preparing),
        LoginProgress::EstablishingSecureChannel(step) => Some(generated(step)),
        LoginProgress::WaitingForToken { .. } => Some(QrStep::ApproveOnOtherDevice),
        LoginProgress::SyncingSecrets => Some(QrStep::SyncingSecrets),
        LoginProgress::Done => None,
    });
    let result = login.into_future().await;
    progress.abort();
    result.map_err(login_error)?;

    unused_store.0 = None;
    crate::login::finish(client, store, Ok(())).await
}

/// Sign in on `homeserver` by approving it in another device's browser.
/// Dropping the feed cancels the sign-in and deletes the half-made local
/// store.
pub fn login_elsewhere(homeserver: String) -> Feed<QrEvent<Session>> {
    Feed::spawn(|updates| async move {
        let result = crate::activity::act("sign in on another device".to_owned(), async {
            login_elsewhere_inner(&homeserver, &updates).await
        })
        .await;
        let _ = updates.send(QrEvent::Done(result));
    })
}

async fn login_elsewhere_inner(
    homeserver: &str,
    updates: &tokio::sync::mpsc::UnboundedSender<QrEvent<Session>>,
) -> Result<Session> {
    let _ = updates.send(QrEvent::Step(QrStep::Preparing));
    let (client, store) = crate::login::new_client(homeserver).await?;
    let mut unused_store = DeleteOnDrop(Some(store.path.clone()));
    wait_for_approval(&client, |link| {
        let _ = updates.send(QrEvent::Step(QrStep::OpenLink(link)));
    })
    .await?;
    unused_store.0 = None;
    crate::login::finish(client, store, Ok(())).await
}

/// Ask for a link and a code, hand them to `show`, and wait until the user
/// approved there: then `client` is signed in.
async fn wait_for_approval(client: &Client, show: impl FnOnce(SignInLink)) -> Result<()> {
    ensure!(
        client.oauth().server_metadata().await.is_ok(),
        "Your homeserver doesn\u{2019}t sign in through an OAuth 2.0 provider, which this needs. Use your password \
         or the browser."
    );
    let registration = crate::login::registration(vec![OAuthGrantType::DeviceCode])?;
    let login =
        client.oauth().login_with_device_code(None, Some(registration), None).await.map_err(device_code_error)?;
    let url = login.verification_uri().clone();
    let with_code = login.verification_uri_complete().unwrap_or(&url);
    // The user signs in to their account on that page.
    ensure!(
        crate::login::is_secure(&url) && crate::login::is_secure(with_code),
        "The page to approve the sign-in on isn\u{2019}t secure (https)."
    );
    let qr = qr_svg(with_code.as_str().into())?;
    show(SignInLink { code: login.user_code().to_owned(), qr, url });
    login.finish().await.map_err(device_code_error)
}

fn device_code_error(error: DeviceCodeLoginError) -> anyhow::Error {
    match error {
        DeviceCodeLoginError::ExpiredToken => anyhow!("The code expired. Start again for a new one."),
        DeviceCodeLoginError::AccessDenied => anyhow!("The sign-in was declined on the other device."),
        DeviceCodeLoginError::NoDeviceAuthorizationEndpoint => anyhow!(
            "Your homeserver doesn\u{2019}t support signing in on another device. Use your password or the browser."
        ),
        other => anyhow!(other).context("sign-in on another device failed"),
    }
}

impl Session {
    /// Let a new device sign in to this account by scanning a code shown
    /// here. On success the new device is verified and has the keys.
    /// Dropping the feed cancels it.
    pub fn link_device(&self) -> Feed<QrEvent<()>> {
        let client = self.client().clone();
        Feed::spawn(|updates| async move {
            let result = link_inner(&client, &updates).await;
            let _ = updates.send(QrEvent::Done(result));
        })
    }
}

async fn link_inner(client: &Client, updates: &tokio::sync::mpsc::UnboundedSender<QrEvent<()>>) -> Result<()> {
    let _ = updates.send(QrEvent::Step(QrStep::Preparing));
    ensure!(
        client.oauth().user_session().is_some(),
        "This account signed in with a password, so it can\u{2019}t approve QR sign-ins. Sign in on the new \
         device with your password or the browser."
    );
    let support = client.oauth().check_qr_grant_login_support().await.context("could not reach the homeserver")?;
    ensure_can_show_code(support)?;
    let grant = client.oauth().grant_login_with_qr_code().generate();
    let progress = forward(grant.subscribe_to_progress(), updates.clone(), |progress| match progress {
        GrantLoginProgress::Starting => Some(QrStep::Preparing),
        GrantLoginProgress::EstablishingSecureChannel(step) => Some(generated(step)),
        GrantLoginProgress::WaitingForAuth { verification_uri, continuation_sender } => {
            // Desktop apps don't get suspended while the browser is open, so
            // there is nothing to wait for before carrying on.
            tokio::spawn(async move {
                if let Err(error) = continuation_sender.confirm().await {
                    tracing::warn!("could not continue the device link: {error}");
                }
            });
            Some(QrStep::ApproveInBrowser(verification_uri))
        }
        GrantLoginProgress::SyncingSecrets => Some(QrStep::SyncingSecrets),
        GrantLoginProgress::Done => None,
    });
    let result = grant.into_future().await;
    progress.abort();
    result.map_err(|error| anyhow!(error).context("linking the device failed"))
}

/// This app shows the code for the other device to scan (it can't scan one
/// itself), so the homeserver must relay the two devices' messages.
fn ensure_can_show_code(support: QrCodeLoginSupport) -> Result<()> {
    ensure!(
        support.can_generate(),
        "Your homeserver doesn\u{2019}t support signing in with a QR code. Its admins can turn it on (MSC4108 or \
         MSC4388); until then, use your password or the browser."
    );
    Ok(())
}

fn generated(step: GeneratedQrProgress) -> QrStep {
    match step {
        GeneratedQrProgress::QrReady(data) => qr_svg(data.to_bytes())
            .inspect_err(|error| tracing::error!("could not draw the QR code: {error:#}"))
            .map_or(QrStep::Preparing, QrStep::ShowCode),
        GeneratedQrProgress::QrScanned(sender) => QrStep::EnterCheckCode(CheckCode(sender)),
    }
}

/// Pass progress on to the screen until aborted.
fn forward<P, T>(
    progress: impl Stream<Item = P> + Send + 'static,
    updates: tokio::sync::mpsc::UnboundedSender<QrEvent<T>>,
    step: impl Fn(P) -> Option<QrStep> + Send + 'static,
) -> tokio::task::JoinHandle<()>
where
    P: Send + 'static,
    T: Send + 'static,
{
    tokio::spawn(async move {
        let mut progress = std::pin::pin!(progress);
        while let Some(progress) = progress.next().await {
            if let Some(step) = step(progress)
                && updates.send(QrEvent::Step(step)).is_err()
            {
                break;
            }
        }
    })
}

/// Draw a QR code as an SVG document: black on white with a quiet zone, as
/// scanners expect.
pub(crate) fn qr_svg(data: Vec<u8>) -> Result<Arc<[u8]>> {
    use qrcode::{EcLevel, QrCode, render::svg};
    let code = QrCode::with_error_correction_level(data, EcLevel::M).map_err(|error| anyhow!("{error}"))?;
    let svg = code
        .render::<svg::Color<'_>>()
        .min_dimensions(256, 256)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(svg.into_bytes().into())
}

fn login_error(error: QRCodeLoginError) -> anyhow::Error {
    match error {
        QRCodeLoginError::NotFound => anyhow!("The code expired. Start again for a new one."),
        QRCodeLoginError::LoginFailure { reason, .. } => {
            anyhow!("The other device stopped the sign-in ({reason:?}).")
        }
        QRCodeLoginError::SecureChannel(error) => {
            anyhow!("Couldn\u{2019}t connect securely to the other device: {error}. Check the code and start again.")
        }
        other => anyhow!(other).context("QR sign-in failed"),
    }
}

/// Deletes a store folder unless disarmed (set to `None`).
struct DeleteOnDrop(Option<PathBuf>);

impl Drop for DeleteOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            StoreLocation::delete(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use serde_json::json;
    use wiremock::{Mock, ResponseTemplate, matchers::path};

    use super::*;

    #[tokio::test]
    async fn approving_on_another_device_signs_in() {
        let server = MatrixMockServer::new().await;
        let oauth = server.oauth();
        oauth.mock_server_metadata().ok().mount().await;
        oauth.mock_registration().ok().mount().await;
        oauth.mock_device_authorization().ok_with_interval(0).mount().await;
        server.mock_who_am_i().ok().mount().await;
        // Not approved yet, then approved.
        oauth.mock_token().authorization_pending().mock_once().mount().await;
        oauth.mock_token().ok().expect(1).mount().await;
        let client = server.client_builder().unlogged().build().await;

        let mut shown = None;
        wait_for_approval(&client, |link| shown = Some(link)).await.unwrap();

        let link = shown.expect("no link shown");
        assert_eq!((link.url.path(), link.code.as_str()), ("/link", "N32YVC"));
        assert!(link.qr.starts_with(b"<?xml"));
        assert!(client.session_meta().is_some());
    }

    #[tokio::test]
    async fn a_page_that_is_not_secure_is_never_shown() {
        let server = MatrixMockServer::new().await;
        let oauth = server.oauth();
        oauth.mock_server_metadata().ok().mount().await;
        oauth.mock_registration().ok().mount().await;
        Mock::given(path("/oauth2/device"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "device_code": "device", "user_code": "CODE", "expires_in": 60, "interval": 0,
                "verification_uri": "https://id.example/link",
                "verification_uri_complete": "http://id.example/link?code=CODE",
            })))
            .mount(server.server())
            .await;
        let client = server.client_builder().unlogged().build().await;

        let error = wait_for_approval(&client, |_| panic!("shown")).await.unwrap_err();
        assert!(error.to_string().contains("secure"), "{error:#}");
    }

    #[test]
    fn draws_a_scannable_svg() {
        let code = qrcode::QrCode::new(b"MATRIX\x02\x03example").unwrap();
        let svg = code.render::<qrcode::render::svg::Color<'_>>().build();
        assert!(svg.starts_with("<?xml") && svg.contains("<svg"));
    }
}
