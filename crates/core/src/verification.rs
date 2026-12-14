//! Interactive verification: confirming that this device, another of the
//! user's devices, or another person is who they claim to be.
//!
//! A [`Verification`] wraps one request and drives it: [`Verification::steps`]
//! reports what to show, and the methods answer for the user. When the other
//! side can scan, this device shows a QR code (a desktop has no camera to
//! scan one); emoji comparison is always available as well.

use std::{sync::Arc, time::Duration};

use anyhow::{Context as _, Result, bail};
use futures_util::{Stream, StreamExt as _};
use matrix_sdk::{
    Client,
    encryption::{
        VerificationState,
        verification::{
            QrVerification, QrVerificationState, SasState, SasVerification, VerificationRequest,
            VerificationRequestState,
        },
    },
    ruma::{
        OwnedUserId, UserId,
        events::{
            key::verification::{VerificationMethod, request::ToDeviceKeyVerificationRequestEvent},
            room::message::{MessageType, OriginalSyncRoomMessageEvent},
        },
    },
};

use crate::{Feed, Session};

/// One verification flow. Cheap to clone.
#[derive(Clone)]
pub struct Verification {
    request: VerificationRequest,
    client: Client,
}

/// What the verification needs from the user right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerificationStep {
    /// We asked; waiting for the other side to accept.
    Waiting,
    /// The other side asks us; accept or decline.
    Incoming {
        device: Option<DeviceLabel>,
    },
    /// Both sides agreed; setting up the comparison.
    Starting,
    /// Let the other device scan this code (an SVG document), or switch to
    /// emoji.
    ShowQr(Arc<[u8]>),
    /// The other device scanned the code: ask whether it shows that it did.
    QrScanned,
    /// Compare these with the other side.
    Compare(Vec<SasEmoji>),
    /// We confirmed a match; waiting for the other side to confirm too.
    Confirmed,
    Done,
    Cancelled {
        reason: CancelReason,
        by_us: bool,
    },
}

/// Why a verification stopped; the app words it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    /// Someone pressed Cancel or declined.
    User,
    TimedOut,
    /// The emoji, keys or person didn't match: someone may be in between.
    Mismatch,
    /// Another of the user's sessions took the request.
    AcceptedElsewhere,
    /// The other app sent something this one didn't expect.
    Failed,
}

impl VerificationStep {
    fn cancelled(info: &matrix_sdk::encryption::verification::CancelInfo) -> Self {
        use matrix_sdk::ruma::events::key::verification::cancel::CancelCode;
        let reason = match info.cancel_code() {
            CancelCode::User => CancelReason::User,
            CancelCode::Timeout => CancelReason::TimedOut,
            CancelCode::KeyMismatch
            | CancelCode::UserMismatch
            | CancelCode::MismatchedCommitment
            | CancelCode::MismatchedSas => CancelReason::Mismatch,
            CancelCode::Accepted => CancelReason::AcceptedElsewhere,
            _ => CancelReason::Failed,
        };
        Self::Cancelled { reason, by_us: info.cancelled_by_us() }
    }

    /// Nothing comes after it.
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLabel {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SasEmoji {
    pub symbol: &'static str,
    pub description: &'static str,
}

/// What this app can do: compare emoji, and show a QR code for the other side
/// to scan (and take part in the scan that follows).
fn methods() -> Vec<VerificationMethod> {
    vec![VerificationMethod::SasV1, VerificationMethod::QrCodeShowV1, VerificationMethod::ReciprocateV1]
}

/// If we accepted someone else's request and they have not started the
/// emoji comparison after this long, we start it ourselves.
const START_GRACE: Duration = Duration::from_secs(2);

pub(crate) fn channel() -> tokio::sync::broadcast::Sender<Verification> {
    tokio::sync::broadcast::channel(8).0
}

/// Forward verification requests from other devices and people.
pub(crate) fn register(client: &Client, incoming: tokio::sync::broadcast::Sender<Verification>) {
    let to_device = incoming.clone();
    client.add_event_handler(move |event: ToDeviceKeyVerificationRequestEvent, client: Client| {
        let incoming = to_device.clone();
        async move {
            let request =
                client.encryption().get_verification_request(&event.sender, &event.content.transaction_id).await;
            forward(request, client, &incoming);
        }
    });
    client.add_event_handler(move |event: OriginalSyncRoomMessageEvent, client: Client| {
        let incoming = incoming.clone();
        async move {
            if !matches!(event.content.msgtype, MessageType::VerificationRequest(_)) {
                return;
            }
            let request = client.encryption().get_verification_request(&event.sender, &event.event_id).await;
            forward(request, client, &incoming);
        }
    });
}

fn forward(
    request: Option<VerificationRequest>,
    client: Client,
    incoming: &tokio::sync::broadcast::Sender<Verification>,
) {
    let Some(request) = request else { return };
    // In-room requests replay when a room's history loads; only live,
    // unanswered requests from others matter.
    if request.we_started() || !matches!(request.state(), VerificationRequestState::Requested { .. }) {
        return;
    }
    let _ = incoming.send(Verification { request, client });
}

impl Session {
    /// Verification requests from other devices and people, as they arrive.
    pub fn verification_requests(&self) -> Feed<Verification> {
        Feed::from_broadcast(self.verification_sender().subscribe())
    }

    /// Whether this device is verified (signed by the account's identity),
    /// then every change. `None` while still unknown.
    pub fn device_verified(&self) -> Feed<Option<bool>> {
        // The demo account has no keys to verify; it shows as a verified one.
        if cfg!(feature = "demo") {
            return Feed::spawn(|sender| async move {
                let _ = sender.send(Some(true));
            });
        }
        let mut state = self.client().encryption().verification_state();
        Feed::spawn(move |sender| async move {
            let convert = |state: VerificationState| match state {
                VerificationState::Unknown => None,
                VerificationState::Verified => Some(true),
                VerificationState::Unverified => Some(false),
            };
            let _ = sender.send(convert(state.get()));
            while let Some(next) = state.next().await {
                if sender.send(convert(next)).is_err() {
                    break;
                }
            }
        })
    }

    /// Ask the user's other devices to verify this one.
    pub async fn verify_this_device(&self) -> Result<Verification> {
        crate::activity::act("verify this session".to_owned(), async move {
            let encryption = self.client().encryption();
            let identity = encryption
                .get_user_identity(&self.user_id())
                .await
                .context("reading the account's identity")?
                .context("this account has no cross-signing identity yet; set it up on another device first")?;
            let request = identity
                .request_verification_with_methods(methods())
                .await
                .context("sending the verification request")?;
            Ok(Verification { request, client: self.client().clone() })
        })
        .await
    }

    /// Ask another person to verify each other. Uses the direct chat with
    /// them, creating one if there is none.
    pub async fn verify_user(&self, user_id: &UserId) -> Result<Verification> {
        crate::activity::act(format!("verify person: {user_id}"), async move {
            if user_id == self.user_id() {
                return self.verify_this_device().await;
            }
            let identity = self
                .client()
                .encryption()
                .request_user_identity(user_id)
                .await
                .context("fetching their identity")?
                .context("this person has not set up secure messaging yet")?;
            let request = identity
                .request_verification_with_methods(methods())
                .await
                .context("sending the verification request")?;
            Ok(Verification { request, client: self.client().clone() })
        })
        .await
    }
}

impl Verification {
    /// Between two devices of the same account.
    pub fn is_self_verification(&self) -> bool {
        self.request.is_self_verification()
    }

    pub fn other_user_id(&self) -> OwnedUserId {
        self.request.other_user_id().to_owned()
    }

    /// What to show, starting with the current step. Drives the protocol on
    /// our side: starts or accepts the emoji comparison when it is our turn.
    pub fn steps(&self) -> Feed<VerificationStep> {
        let request = self.request.clone();
        Feed::spawn(move |sender| async move {
            let mut changes = request.changes();
            let mut state = Some(request.state());
            let mut offered_qr = false;
            while let Some(current) = state.take() {
                let step = match current {
                    VerificationRequestState::Created { .. } => VerificationStep::Waiting,
                    VerificationRequestState::Requested { other_device_data, .. } => VerificationStep::Incoming {
                        device: Some(DeviceLabel {
                            id: other_device_data.device_id().to_string(),
                            name: other_device_data.display_name().map(ToOwned::to_owned),
                        }),
                    },
                    VerificationRequestState::Ready { their_methods, our_methods, .. } => {
                        let _ = sender.send(VerificationStep::Starting);
                        // Show a code when the other side can scan it; they
                        // can still pick emoji, and so can the user here.
                        if !offered_qr
                            && their_methods.contains(&VerificationMethod::QrCodeScanV1)
                            && our_methods.contains(&VerificationMethod::QrCodeShowV1)
                        {
                            offered_qr = true;
                            match request.generate_qr_code().await {
                                Ok(Some(_)) => {
                                    state = changes.next().await;
                                    continue;
                                }
                                Ok(None) => {}
                                Err(error) => tracing::warn!(%error, "could not make the QR code"),
                            }
                        }
                        if !request.we_started() {
                            // Give the requester the first chance to start.
                            tokio::select! {
                                next = changes.next() => {
                                    state = next;
                                    continue;
                                }
                                _ = tokio::time::sleep(START_GRACE) => {}
                            }
                        }
                        if let Err(error) = request.start_sas().await {
                            tracing::warn!(%error, "could not start the emoji comparison");
                        }
                        state = changes.next().await;
                        continue;
                    }
                    VerificationRequestState::Transitioned { verification } => {
                        if let Some(sas) = verification.clone().sas() {
                            follow_sas(sas, &sender).await;
                            return;
                        }
                        if let Some(qr) = verification.qr() {
                            // Ends here, or carries on with what the request
                            // became (emoji, or cancelled).
                            state = follow_qr(qr, &mut changes, &sender).await;
                            continue;
                        }
                        let _ = request.cancel().await;
                        return;
                    }
                    VerificationRequestState::Done => VerificationStep::Done,
                    VerificationRequestState::Cancelled(info) => VerificationStep::cancelled(&info),
                };
                let finished = step.is_final();
                if sender.send(step).is_err() || finished {
                    return;
                }
                state = changes.next().await;
            }
        })
    }

    /// Accept someone else's request.
    pub async fn accept(&self) -> Result<()> {
        crate::activity::act("verification: accept".to_owned(), async move {
            self.request.accept_with_methods(methods()).await.context("accepting the request")
        })
        .await
    }

    /// The emoji match on both sides, or the other device confirmed it
    /// scanned our code.
    pub async fn confirm(&self) -> Result<()> {
        crate::activity::act("verification: they match".to_owned(), async move {
            if let Some(qr) = self.qr().await.filter(QrVerification::has_been_scanned) {
                return qr.confirm().await.context("confirming");
            }
            self.sas().await?.confirm().await.context("confirming")
        })
        .await
    }

    /// The emoji differ, or the other device did not confirm the scan:
    /// someone may be intercepting. Ends the verification.
    pub async fn mismatch(&self) -> Result<()> {
        crate::activity::act("verification: they don't match".to_owned(), async move {
            if let Some(qr) = self.qr().await {
                return qr.cancel().await.context("reporting the mismatch");
            }
            self.sas().await?.mismatch().await.context("reporting the mismatch")
        })
        .await
    }

    /// Compare emoji instead of scanning the QR code.
    pub async fn use_emoji(&self) -> Result<()> {
        crate::activity::act("verification: compare emoji".to_owned(), async move {
            self.request.start_sas().await.context("starting the emoji comparison")?;
            Ok(())
        })
        .await
    }

    /// Decline or stop the verification.
    pub async fn cancel(&self) -> Result<()> {
        crate::activity::act("verification: cancel".to_owned(), async move {
            if let Ok(sas) = self.sas().await {
                return sas.cancel().await.context("cancelling");
            }
            if let Some(qr) = self.qr().await {
                return qr.cancel().await.context("cancelling");
            }
            self.request.cancel().await.context("cancelling")
        })
        .await
    }

    async fn sas(&self) -> Result<SasVerification> {
        match self.current().await.and_then(|v| v.sas()) {
            Some(sas) => Ok(sas),
            None => bail!("the emoji comparison has not started"),
        }
    }

    async fn qr(&self) -> Option<QrVerification> {
        self.current().await.and_then(|v| v.qr())
    }

    async fn current(&self) -> Option<matrix_sdk::encryption::verification::Verification> {
        self.client.encryption().get_verification(self.request.other_user_id(), self.request.flow_id()).await
    }
}

/// Report the QR code flow until it ends (`None`), or until the request moves
/// on without it, e.g. to emoji (the request's new state).
async fn follow_qr(
    qr: QrVerification,
    request_changes: &mut (impl Stream<Item = VerificationRequestState> + Unpin),
    sender: &tokio::sync::mpsc::UnboundedSender<VerificationStep>,
) -> Option<VerificationRequestState> {
    let mut qr_changes = qr.changes();
    let mut current = Some(qr.state());
    loop {
        if let Some(state) = current.take() {
            let step = match state {
                QrVerificationState::Started => match qr.to_bytes() {
                    Ok(bytes) => match crate::qr_login::qr_svg(bytes) {
                        Ok(svg) => Some(VerificationStep::ShowQr(svg)),
                        Err(error) => {
                            tracing::warn!("could not draw the QR code: {error:#}");
                            None
                        }
                    },
                    Err(error) => {
                        tracing::warn!(%error, "could not encode the QR code");
                        None
                    }
                },
                QrVerificationState::Scanned => Some(VerificationStep::QrScanned),
                QrVerificationState::Confirmed => Some(VerificationStep::Confirmed),
                QrVerificationState::Reciprocated => Some(VerificationStep::Starting),
                QrVerificationState::Done { .. } => Some(VerificationStep::Done),
                QrVerificationState::Cancelled(info) => Some(VerificationStep::cancelled(&info)),
            };
            if let Some(step) = step {
                let finished = step.is_final();
                if sender.send(step).is_err() || finished {
                    return None;
                }
            }
        }
        tokio::select! {
            next = qr_changes.next() => current = Some(next?),
            next = request_changes.next() => match next? {
                // Someone switched to emoji.
                state @ VerificationRequestState::Transitioned { .. } => {
                    let is_sas = matches!(&state, VerificationRequestState::Transitioned { verification } if verification.clone().sas().is_some());
                    if is_sas {
                        return Some(state);
                    }
                }
                state @ (VerificationRequestState::Cancelled(_) | VerificationRequestState::Done) => {
                    return Some(state);
                }
                _ => {}
            },
        }
    }
}

async fn follow_sas(sas: SasVerification, sender: &tokio::sync::mpsc::UnboundedSender<VerificationStep>) {
    let mut changes = sas.changes();
    let mut state = Some(sas.state());
    while let Some(current) = state.take() {
        let step = match current {
            SasState::Created { .. } | SasState::Accepted { .. } => Some(VerificationStep::Starting),
            SasState::Started { .. } => {
                if !sas.we_started()
                    && let Err(error) = sas.accept().await
                {
                    tracing::warn!(%error, "could not accept the emoji comparison");
                }
                Some(VerificationStep::Starting)
            }
            SasState::KeysExchanged { .. } => match sas.emoji() {
                Some(emoji) => Some(VerificationStep::Compare(
                    emoji.iter().map(|e| SasEmoji { symbol: e.symbol, description: e.description }).collect(),
                )),
                None => {
                    // The other side cannot show emoji; we offer nothing else.
                    let _ = sas.cancel().await;
                    None
                }
            },
            SasState::Confirmed => Some(VerificationStep::Confirmed),
            SasState::Done { .. } => Some(VerificationStep::Done),
            SasState::Cancelled(info) => Some(VerificationStep::cancelled(&info)),
        };
        if let Some(step) = step {
            let finished = step.is_final();
            if sender.send(step).is_err() || finished {
                return;
            }
        }
        state = changes.next().await;
    }
}

/// A person in a room whose cryptographic identity changed since this device
/// first saw it: their messages may come from someone else now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityWarning {
    pub user_id: OwnedUserId,
    pub name: String,
    /// They were verified before; the change breaks that verification.
    pub was_verified: bool,
}

impl Session {
    /// People in the room whose identity changed and who haven't been
    /// accepted again, as it changes.
    pub fn identity_warnings(&self, room_id: &matrix_sdk::ruma::RoomId) -> Feed<Vec<IdentityWarning>> {
        use matrix_sdk_base::crypto::IdentityState;
        let room = self.client().get_room(room_id);
        Feed::spawn(move |sender| async move {
            let Some(room) = room else { return };
            let stream = match room.subscribe_to_identity_status_changes().await {
                Ok(stream) => stream,
                Err(error) => {
                    tracing::debug!("no identity changes for this room: {error:#}");
                    return;
                }
            };
            let mut stream = std::pin::pin!(stream);
            let mut warnings: Vec<IdentityWarning> = Vec::new();
            while let Some(changes) = stream.next().await {
                for change in changes {
                    warnings.retain(|w| w.user_id != change.user_id);
                    let was_verified = match change.changed_to {
                        IdentityState::PinViolation => false,
                        IdentityState::VerificationViolation => true,
                        _ => continue,
                    };
                    warnings.push(IdentityWarning {
                        name: crate::rooms::name_in(&room, &change.user_id).await,
                        user_id: change.user_id,
                        was_verified,
                    });
                }
                if sender.send(warnings.clone()).is_err() {
                    break;
                }
            }
        })
    }

    /// Accept someone's new identity: trust it from now on, dropping an old
    /// verification it broke. Verifying them again is the safer choice.
    pub async fn accept_identity(&self, user_id: &UserId) -> Result<()> {
        crate::activity::act(format!("accept new identity: {user_id}"), async move {
            let identity = self
                .client()
                .encryption()
                .get_user_identity(user_id)
                .await
                .context("loading their identity")?
                .context("they have no identity to accept")?;
            if identity.has_verification_violation() {
                identity.withdraw_verification().await.context("dropping the old verification")?;
            } else {
                identity.pin().await.context("accepting the new identity")?;
            }
            Ok(())
        })
        .await
    }
}
