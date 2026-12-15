//! Calls: Element Call (MatrixRTC) in a web view, talking to this client
//! through the widget API.
//!
//! Element Call runs from a pinned release of its embedded package: the
//! tarball is downloaded once, checked against a SHA-512 fixed in this file
//! every time it is used, and served from memory. No call code is loaded
//! from a web server, so a compromised or changed server can't run code next
//! to the user's session.

use std::{collections::HashMap, path::Path, sync::Arc};

use anyhow::{Context as _, Result, bail};
use matrix_sdk::{
    ruma::{RoomId, api::client::rtc::RtcTransport},
    widget::{
        Capabilities, CapabilitiesProvider, ClientProperties, EncryptionSystem, Intent, VirtualElementCallWidgetConfig,
        VirtualElementCallWidgetProperties, WidgetDriver, WidgetDriverHandle, WidgetSettings,
    },
};
use sha2::{Digest as _, Sha512};
use url::Url;

use crate::Session;

/// The Element Call release this app runs.
pub const ELEMENT_CALL_VERSION: &str = "0.30.1";
const BUNDLE_URL: &str =
    "https://registry.npmjs.org/@element-hq/element-call-embedded/-/element-call-embedded-0.30.1.tgz";
/// From the npm registry's `dist.integrity`.
const BUNDLE_SHA512: &str = "CBc8pgiic99csGrjCffIYFGud5wf9bBu8NI70dNJfrvvpH5wYqIhhLuSitGaLpZjvFebUuQIXOBvt0oO6z1RRQ==";
/// Where the files sit inside the tarball.
const BUNDLE_ROOT: &str = "package/dist/";

/// Element Call's files, by path (e.g. `index.html`, `assets/x.js`).
pub struct CallBundle {
    files: HashMap<String, Arc<[u8]>>,
}

impl CallBundle {
    /// Load the bundle from the app's cache folder, downloading it first if
    /// needed.
    pub async fn load_cached() -> Result<Self> {
        let dir =
            dirs::cache_dir().context("no cache directory on this system")?.join(crate::store::APP_DIR).join("call");
        Self::load(&dir).await
    }

    /// Load the bundle from `cache_dir`, downloading it first if needed.
    pub async fn load(cache_dir: &Path) -> Result<Self> {
        let path = cache_dir.join(format!("element-call-{ELEMENT_CALL_VERSION}.tgz"));
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) if verify(&bytes) => bytes,
            _ => {
                let bytes = download().await?;
                tokio::fs::create_dir_all(cache_dir).await.ok();
                // A cache: if it can't be written, it is downloaded next time.
                if let Err(error) = tokio::fs::write(&path, &bytes).await {
                    tracing::warn!(%error, "could not keep the call app");
                }
                bytes
            }
        };
        tokio::task::spawn_blocking(move || Self::unpack(&bytes)).await.context("unpacking")?
    }

    fn unpack(tgz: &[u8]) -> Result<Self> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tgz));
        let mut files = HashMap::new();
        for entry in archive.entries().context("reading the call app")? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.to_string_lossy().into_owned();
            let Some(path) = path.strip_prefix(BUNDLE_ROOT) else { continue };
            let mut data = Vec::with_capacity(entry.size() as usize);
            std::io::Read::read_to_end(&mut entry, &mut data)?;
            files.insert(path.to_owned(), Arc::from(data));
        }
        if !files.contains_key("index.html") {
            bail!("the call app is incomplete");
        }
        Ok(Self { files })
    }

    /// A file, by its path in a URL (leading `/` allowed).
    pub fn file(&self, path: &str) -> Option<Arc<[u8]>> {
        let path = path.trim_start_matches('/');
        let path = if path.is_empty() { "index.html" } else { path };
        self.files.get(path).cloned()
    }
}

fn verify(bytes: &[u8]) -> bool {
    use base64::Engine as _;
    let digest = Sha512::digest(bytes);
    base64::engine::general_purpose::STANDARD.encode(digest) == BUNDLE_SHA512
}

/// The most the call app's download may be: its hash is checked only once
/// it is all here, so a server sending without end must not fill memory.
const BUNDLE_MAX_BYTES: usize = 100 * 1024 * 1024;

async fn download() -> Result<Vec<u8>> {
    use std::time::Duration;
    // "Join call" waits on this: a stalled registry fails instead of hanging.
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(10 * 60))
        .build()
        .context("downloading the call app")?;
    let mut response = client
        .get(BUNDLE_URL)
        .send()
        .await
        .context("downloading the call app")?
        .error_for_status()
        .context("downloading the call app")?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.context("downloading the call app")? {
        anyhow::ensure!(bytes.len() + chunk.len() <= BUNDLE_MAX_BYTES, "the call app download is too big");
        bytes.extend_from_slice(&chunk);
    }
    if !verify(&bytes) {
        bail!("the downloaded call app doesn\u{2019}t match the expected release; not using it");
    }
    Ok(bytes)
}

/// What the user means to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallIntent {
    Start,
    Join,
}

/// A call widget, connected to this session. Dropping it disconnects.
pub struct CallWidget {
    /// The page to load in the web view.
    pub url: Url,
    pub handle: Arc<WidgetDriverHandle>,
    _driver: crate::session::AbortOnDrop,
}

/// Element Call is our own pinned build, so it gets what it asks for.
struct TrustedCallApp;

impl CapabilitiesProvider for TrustedCallApp {
    async fn acquire_capabilities(&self, capabilities: Capabilities) -> Capabilities {
        capabilities
    }
}

/// Whether Element Call can use `transport`: a LiveKit server, of either
/// type, with somewhere to connect to. It takes nothing else.
#[allow(deprecated)] // `LegacyLiveKit`: older homeservers still send it.
fn is_call_server(transport: &RtcTransport) -> bool {
    match transport {
        RtcTransport::LiveKit(_) => true,
        RtcTransport::LegacyLiveKit(legacy) => legacy.url.is_some() || legacy.service_url.is_some(),
        _ => false,
    }
}

impl Session {
    /// Whether calls can work: Element Call needs a call server, and gets
    /// it only from the homeserver, asked the same way (its `rtc/transports`,
    /// else its well-known). `None` when the homeserver couldn't be asked.
    pub async fn calls_available(&self) -> Option<bool> {
        match self.client().discover_rtc_transports().await {
            Ok(transports) => Some(transports.unwrap_or_default().iter().any(is_call_server)),
            Err(error) => {
                tracing::warn!("couldn\u{2019}t ask the homeserver for a call server: {error}");
                None
            }
        }
    }

    /// Connect Element Call (served at `app_url`) to a room's call.
    pub async fn call_widget(
        &self,
        room_id: &RoomId,
        app_url: &str,
        intent: CallIntent,
        video: bool,
    ) -> Result<CallWidget> {
        crate::activity::act(format!("call ({intent:?}): room {room_id}"), async move {
            let room = self.room(room_id)?;
            let direct = room.is_direct().await.unwrap_or(false);
            let intent = match (intent, direct, video) {
                (CallIntent::Start, false, _) => Intent::StartCall,
                (CallIntent::Join, false, _) => Intent::JoinExisting,
                (CallIntent::Start, true, true) => Intent::StartCallDm,
                (CallIntent::Start, true, false) => Intent::StartCallDmVoice,
                (CallIntent::Join, true, true) => Intent::JoinExistingDm,
                (CallIntent::Join, true, false) => Intent::JoinExistingDmVoice,
            };
            let encryption = if room.latest_encryption_state().await.is_ok_and(|s| s.is_encrypted()) {
                EncryptionSystem::PerParticipantKeys
            } else {
                EncryptionSystem::Unencrypted
            };
            let props = VirtualElementCallWidgetProperties {
                element_call_url: app_url.to_owned(),
                widget_id: format!("work-chat-call-{}", uuid_like()),
                encryption,
                ..Default::default()
            };
            // `header` would replace `hide_header`, but its type isn't exported.
            #[allow(deprecated)]
            let config = VirtualElementCallWidgetConfig {
                intent: Some(intent),
                // The window has its own title bar.
                hide_header: Some(true),
                ..Default::default()
            };
            let settings =
                WidgetSettings::new_virtual_element_call_widget(props, config).context("setting up the call")?;
            let url = settings
                .generate_webview_url(&room, ClientProperties::new("work-chat", None, Some("dark".to_owned())))
                .await
                .context("setting up the call")?;
            let (driver, handle) = WidgetDriver::new(settings);
            let driver = tokio::spawn(async move {
                if driver.run(room, TrustedCallApp).await.is_err() {
                    tracing::warn!("the call widget stopped with an error");
                }
            });
            Ok(CallWidget { url, handle: Arc::new(handle), _driver: crate::session::AbortOnDrop(driver) })
        })
        .await
    }
}

fn uuid_like() -> String {
    use rand::Rng as _;
    let value: u128 = rand::rng().random();
    format!("{value:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_pinned_hash() {
        assert!(!verify(b"not the call app"));
    }

    #[test]
    fn only_a_livekit_server_makes_calls_work() {
        let parse = |json: serde_json::Value| serde_json::from_value::<RtcTransport>(json).unwrap();
        assert!(is_call_server(&parse(serde_json::json!({
            "type": "m.livekit",
            "url": "wss://calls.example.org",
        }))));
        assert!(is_call_server(&parse(serde_json::json!({
            "type": "livekit",
            "livekit_service_url": "https://calls.example.org",
        }))));
        assert!(!is_call_server(&parse(serde_json::json!({ "type": "livekit" }))));
        assert!(!is_call_server(&parse(serde_json::json!({ "type": "some.other.sfu", "url": "wss://x" }))));
    }
}

/// Someone rings this user.
#[derive(Clone, Debug)]
pub struct IncomingCall {
    pub room_id: matrix_sdk::ruma::OwnedRoomId,
    /// The ringing notification, which a decline refers to.
    pub event_id: matrix_sdk::ruma::OwnedEventId,
    pub room_name: String,
    pub caller_name: String,
    pub video: bool,
    /// When to stop ringing (ms since the epoch).
    pub until: u64,
}

/// Ring for at most this long, whatever the caller asks.
const MAX_RING_MS: u64 = 90_000;

impl Session {
    /// Calls that ring this user, as they arrive. Ignores old ones seen
    /// when catching up after being offline.
    pub fn incoming_calls(&self) -> crate::Feed<IncomingCall> {
        use matrix_sdk::{
            Room,
            ruma::events::rtc::notification::{
                CallIntent as RtcIntent, NotificationType, OriginalSyncRtcNotificationEvent,
            },
        };
        let client = self.client().clone();
        crate::Feed::spawn(move |sender| async move {
            let own = client.user_id().map(ToOwned::to_owned);
            let handle = client.add_event_handler(move |event: OriginalSyncRtcNotificationEvent, room: Room| {
                let sender = sender.clone();
                let own = own.clone();
                async move {
                    if Some(&event.sender) == own.as_ref() || event.content.notification_type != NotificationType::Ring
                    {
                        return;
                    }
                    let now = now_ms();
                    let sent: u64 = event.origin_server_ts.get().into();
                    let lifetime = u64::try_from(event.content.lifetime.as_millis()).unwrap_or(MAX_RING_MS);
                    let until = sent.saturating_add(lifetime.min(MAX_RING_MS));
                    if until <= now {
                        return;
                    }
                    let caller_name = crate::rooms::name_in(&room, &event.sender).await;
                    let room_name =
                        room.cached_display_name().map(|name| name.to_string()).unwrap_or_else(|| caller_name.clone());
                    let _ = sender.send(IncomingCall {
                        room_id: room.room_id().to_owned(),
                        event_id: event.event_id,
                        room_name,
                        caller_name,
                        video: matches!(event.content.call_intent, Some(RtcIntent::Video)),
                        until,
                    });
                }
            });
            // Keep the handler for as long as the feed lives.
            let _remove = client.event_handler_drop_guard(handle);
            std::future::pending::<()>().await;
        })
    }

    /// Tell the caller this user won't join.
    pub async fn decline_call(&self, room_id: &RoomId, event_id: matrix_sdk::ruma::OwnedEventId) -> Result<()> {
        crate::activity::act(format!("decline call {event_id}: room {room_id}"), async move {
            use matrix_sdk::ruma::events::rtc::decline::RtcDeclineEventContent;
            self.room(room_id)?.send(RtcDeclineEventContent::new(event_id)).await.context("declining the call")?;
            Ok(())
        })
        .await
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
