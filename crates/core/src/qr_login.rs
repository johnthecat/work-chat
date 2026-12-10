//! Signing in with a QR code (MSC4108), both ways round:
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

use std::{future::IntoFuture as _, path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result, anyhow, bail};
use futures_util::{Stream, StreamExt as _};
use matrix_sdk::{
    Client,
    authentication::oauth::{
        qrcode::{
            CheckCodeSender, GeneratedQrProgress, GrantLoginProgress, LoginProgress, QRCodeGrantLoginError,
            QRCodeLoginError,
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
    ensure_supported(&client).await?;
    if client.oauth().server_metadata().await.is_err() {
        bail!(
            "Your homeserver doesn\u{2019}t sign in through an OAuth 2.0 provider, which QR \
             sign-in needs. Use your password or the browser."
        );
    }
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
    ensure_supported(client).await?;
    if client.oauth().user_session().is_none() {
        bail!(
            "This account signed in with a password, so it can\u{2019}t approve QR sign-ins. \
             Sign in on the new device with your password or the browser."
        );
    }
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
    result.map_err(grant_error)
}

/// The homeserver must relay the two devices' messages (MSC4108).
async fn ensure_supported(client: &Client) -> Result<()> {
    let features = client.unstable_features().await.context("could not reach the homeserver")?;
    if !features.iter().any(|feature| feature.as_str() == "org.matrix.msc4108") {
        bail!(
            "Your homeserver doesn\u{2019}t support signing in with a QR code. Its admins can \
             turn it on (MSC4108); until then, use your password or the browser."
        );
    }
    Ok(())
}

fn generated(step: GeneratedQrProgress) -> QrStep {
    match step {
        GeneratedQrProgress::QrReady(data) => match qr_svg(data.to_bytes()) {
            Ok(svg) => QrStep::ShowCode(svg),
            Err(error) => {
                tracing::error!("could not draw the QR code: {error:#}");
                QrStep::Preparing
            }
        },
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

fn grant_error(error: QRCodeGrantLoginError) -> anyhow::Error {
    anyhow!(error).context("linking the device failed")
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
    #[test]
    fn draws_a_scannable_svg() {
        let code = qrcode::QrCode::new(b"MATRIX\x02\x03example").unwrap();
        let svg = code.render::<qrcode::render::svg::Color<'_>>().build();
        assert!(svg.starts_with("<?xml") && svg.contains("<svg"));
    }
}
