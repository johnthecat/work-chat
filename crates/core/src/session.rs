//! A signed-in account: the SDK client plus the services that keep it synced.

use std::{path::Path, sync::Arc};

use anyhow::{Context as _, Result};
use futures_util::StreamExt as _;
use matrix_sdk::event_cache::SearchBackfillStrategy;
use matrix_sdk::{
    Client, ClientBuilder, SessionChange, SqliteStoreConfig,
    encryption::{BackupDownloadStrategy, EncryptionSettings, recovery::RecoveryState},
    ruma::{OwnedUserId, RoomId},
    sliding_sync::VersionBuilder,
};
use matrix_sdk_ui::{spaces::SpaceService, sync_service::SyncService};

use crate::{
    Feed,
    store::{SavedSession, StoreLocation},
};

/// Whether this device can read encrypted history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryStatus {
    /// Still finding out.
    Unknown,
    /// Keys are available: the account's key backup is connected.
    Ready,
    /// The account has key backup set up, but this device needs the
    /// recovery key to use it.
    NeedsRecoveryKey,
    /// The account has no key backup set up.
    NotSetUp,
}

impl From<RecoveryState> for RecoveryStatus {
    fn from(state: RecoveryState) -> Self {
        match state {
            RecoveryState::Enabled => Self::Ready,
            RecoveryState::Incomplete => Self::NeedsRecoveryKey,
            RecoveryState::Disabled => Self::NotSetUp,
            _ => Self::Unknown,
        }
    }
}

/// A signed-in account. Cheap to clone.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

struct Inner {
    client: Client,
    sync: SyncService,
    spaces: SpaceService,
    /// Becomes true once the server has ended this session and local data
    /// has been wiped.
    revoked: tokio::sync::watch::Receiver<bool>,
    alerts: tokio::sync::broadcast::Sender<crate::alerts::Alert>,
    verifications: tokio::sync::broadcast::Sender<crate::verification::Verification>,
    started_chats: crate::people::StartedChats,
    /// Set once the account is signed out or revoked. Held while saving
    /// tokens, writing opened files and wiping, so none of them interleave:
    /// nothing is saved or written after the wipe.
    ended: Ended,
    /// Fills the search index with recent history; stops with the session.
    _search_backfill: AbortOnDrop,
    /// Saves refreshed tokens and handles revocation; stops with the session.
    _watcher: AbortOnDrop,
    /// Logs failed sends and the connection's ups and downs (activity.rs).
    _activity: AbortOnDrop,
}

pub(crate) type Ended = Arc<std::sync::Mutex<bool>>;

pub(crate) fn lock_ended(ended: &Ended) -> std::sync::MutexGuard<'_, bool> {
    ended.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Stops its task when dropped.
pub(crate) struct AbortOnDrop(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The SQLite connections each store may keep open. The SDK's default is four
/// per physical core, so 60 on a 15-core Mac, and the pool never closes one
/// once opened: busy startup syncs filled the crypto store's pool, and each
/// connection holds a page cache of its own. One writer and three readers is
/// plenty for one account.
const STORE_CONNECTIONS: usize = 4;

/// The page cache of each of those connections, in bytes (the SDK's default
/// is 2 MB). Four stores of [`STORE_CONNECTIONS`] connections cap all page
/// caches at 16 MB, where the defaults allowed close to 500 MB.
const STORE_PAGE_CACHE: u32 = 1_000_000;

fn store_config(store_path: &Path, passphrase: &str) -> SqliteStoreConfig {
    SqliteStoreConfig::new(store_path)
        .passphrase(Some(passphrase))
        .pool_max_size(STORE_CONNECTIONS)
        .cache_size(STORE_PAGE_CACHE)
}

pub(crate) fn client_builder(store_path: &Path, passphrase: &str) -> ClientBuilder {
    use matrix_sdk::search_index::SearchIndexStoreKind;
    use matrix_sdk_base::crypto::{CollectStrategy, DecryptionSettings, TrustRequirement};
    let (recipients, sender_trust) = if crate::settings::Settings::load().verified_sessions_only {
        (CollectStrategy::IdentityBasedStrategy, TrustRequirement::CrossSignedOrLegacy)
    } else {
        (CollectStrategy::AllDevices, TrustRequirement::Untrusted)
    };
    Client::builder()
        .with_room_key_recipient_strategy(recipients)
        .with_decryption_settings(DecryptionSettings { sender_device_trust_requirement: sender_trust })
        .sqlite_store_with_config_and_cache_path(store_config(store_path, passphrase), None::<&Path>)
        // Only this process opens the store (see `lock_single_instance`), so
        // skip the SDK's cross-process locks: held, they rewrite a lease row
        // in SQLite every 50 ms, keeping an idle app busy with disk writes.
        .cross_process_store_config(matrix_sdk::cross_process_lock::CrossProcessLockConfig::SingleProcess)
        // Message search: the index is encrypted with a key derived from the
        // store passphrase, and lives in the store folder so sign-out wipes it.
        .search_index_store(SearchIndexStoreKind::EncryptedDirectory(
            store_path.join("search-index"),
            passphrase.to_owned(),
        ))
        // Lets the SDK page back through history in the background, which the
        // search sweep and unread counts rely on.
        .with_enable_automatic_back_pagination(true)
        .sliding_sync_version_builder(VersionBuilder::Discover)
        .handle_refresh_tokens()
        .with_encryption_settings(EncryptionSettings {
            auto_enable_cross_signing: true,
            backup_download_strategy: BackupDownloadStrategy::AfterDecryptionFailure,
            auto_enable_backups: true,
        })
}

impl Session {
    /// Restore the saved session, if there is one.
    pub async fn restore() -> Result<Option<Self>> {
        let started = std::time::Instant::now();
        let Some(saved) = SavedSession::load()? else { return Ok(None) };
        tracing::info!(elapsed = ?started.elapsed(), "restore: read keychain");
        let client = client_builder(&saved.store_path, &saved.store_passphrase)
            .homeserver_url(&saved.homeserver)
            .build()
            .await
            .context("opening the local store")?;
        tracing::info!(elapsed = ?started.elapsed(), "restore: opened store");
        client.restore_session(saved.auth()).await.context("restoring the session")?;
        tracing::info!(elapsed = ?started.elapsed(), "restore: restored session");
        let session = Self::start(client).await?;
        tracing::info!(elapsed = ?started.elapsed(), "restore: started sync");
        Ok(Some(session))
    }

    pub(crate) async fn start(client: Client) -> Result<Self> {
        let ended = Ended::default();
        let media_cache_limit = crate::settings::Settings::load().media_cache_limit;
        if let Err(error) = crate::media::set_media_cache_limit(&client, media_cache_limit).await {
            tracing::warn!("could not limit the media cache: {error:#}");
        }
        let (revoked, watcher) = spawn_session_watcher(&client, ended.clone());
        // Handlers go in before sync starts, so nothing is missed.
        let alerts = crate::alerts::channel();
        crate::alerts::register(&client, alerts.clone()).await;
        let verifications = crate::verification::channel();
        crate::verification::register(&client, verifications.clone());

        let sync = SyncService::builder(client.clone())
            .with_offline_mode()
            .build()
            .await
            .context("this homeserver does not support sliding sync")?;
        tracing::debug!("sync service built");
        sync.start().await;
        tracing::debug!("sync service started");
        let activity = AbortOnDrop(tokio::spawn(crate::activity::watch(client.clone(), sync.state())));
        let spaces = SpaceService::new(client.clone()).await;
        tracing::debug!("space service ready");
        let search_backfill = AbortOnDrop(tokio::spawn({
            let client = client.clone();
            async move {
                if let Some(cache) = client.event_cache() {
                    cache.run_search_backfill(SearchBackfillStrategy::Foreground).await;
                }
            }
        }));

        Ok(Self {
            inner: Arc::new(Inner {
                client,
                sync,
                spaces,
                revoked,
                alerts,
                verifications,
                started_chats: Default::default(),
                ended,
                _search_backfill: search_backfill,
                _watcher: AbortOnDrop(watcher),
                _activity: activity,
            }),
        })
    }

    pub fn client(&self) -> &Client {
        &self.inner.client
    }

    pub(crate) fn ended(&self) -> &Ended {
        &self.inner.ended
    }

    pub(crate) fn started_chats(&self) -> &crate::people::StartedChats {
        &self.inner.started_chats
    }

    pub(crate) fn sync_service(&self) -> &SyncService {
        &self.inner.sync
    }

    pub(crate) fn space_service(&self) -> &SpaceService {
        &self.inner.spaces
    }

    pub(crate) fn alert_sender(&self) -> &tokio::sync::broadcast::Sender<crate::alerts::Alert> {
        &self.inner.alerts
    }

    pub(crate) fn verification_sender(&self) -> &tokio::sync::broadcast::Sender<crate::verification::Verification> {
        &self.inner.verifications
    }

    pub fn user_id(&self) -> OwnedUserId {
        self.client().user_id().expect("session is signed in").to_owned()
    }

    /// Sign out on the server and delete all local data for this account.
    pub async fn logout(self) -> Result<()> {
        crate::activity::act("sign out".to_owned(), async move {
            // From here on nothing is saved: a token refresh the logout request
            // itself triggers must not bring the session back.
            *lock_ended(&self.inner.ended) = true;
            self.inner.sync.stop().await;
            if let Err(error) = self.inner.client.logout().await {
                tracing::warn!(%error, "server-side logout failed; removing local data anyway");
            }
            end_session(&self.inner.ended)
        })
        .await
    }

    /// Resolves when the server ends this session (an administrator signed
    /// the device out or deactivated the account). By then all local data
    /// for the account has been deleted.
    pub fn revoked(&self) -> Feed<()> {
        let mut revoked = self.inner.revoked.clone();
        Feed::spawn(move |sender| async move {
            if revoked.wait_for(|revoked| *revoked).await.is_ok() {
                let _ = sender.send(());
            }
        })
    }

    /// Current state of encrypted-history access, then every change.
    pub fn recovery_status(&self) -> Feed<RecoveryStatus> {
        // The demo account has no key backup; it shows as one that has.
        if cfg!(feature = "demo") {
            return Feed::spawn(|sender| async move {
                let _ = sender.send(RecoveryStatus::Ready);
            });
        }
        let recovery = self.client().encryption().recovery();
        Feed::spawn(move |sender| async move {
            let _ = sender.send(recovery.state().into());
            let mut states = recovery.state_stream();
            while let Some(state) = states.next().await {
                if sender.send(state.into()).is_err() {
                    break;
                }
            }
        })
    }

    /// Unlock key backup and cross-signing with the account's recovery key
    /// (or passphrase).
    pub async fn recover(&self, recovery_key: &str) -> Result<()> {
        crate::activity::act("unlock with recovery key".to_owned(), async move {
            self.client()
                .encryption()
                .recovery()
                .recover(recovery_key.trim())
                .await
                .context("the recovery key was not accepted")
        })
        .await
    }

    /// Keep the room's timeline fully up to date while it is open.
    pub(crate) async fn subscribe_to_room(&self, room_id: &RoomId) {
        self.sync_service().room_list_service().set_room_subscriptions(&[room_id]).await;
    }
}

/// Delete everything this app stored for the account: keychain entry,
/// encrypted store, and decrypted files opened in other apps.
fn wipe_local_data() -> Result<()> {
    // Files first, without needing the keychain: a keychain that refuses
    // or prompts can't leave the encrypted store behind. One account at a
    // time, so every store goes.
    let stores = StoreLocation::delete_all_but(None);
    crate::store::wipe_opened_files();
    let saved = SavedSession::delete();
    stores.and(saved)
}

/// Mark the session ended and wipe its local data, as one step against
/// token saves and file writes.
fn end_session(ended: &Ended) -> Result<()> {
    let mut ended = lock_ended(ended);
    *ended = true;
    wipe_local_data()
}

/// Save refreshed tokens, and wipe local data if the server revokes the
/// session. Returns a flag that flips once a revocation wiped the data,
/// and the task (abort it to stop watching).
fn spawn_session_watcher(
    client: &Client,
    ended: Ended,
) -> (tokio::sync::watch::Receiver<bool>, tokio::task::JoinHandle<()>) {
    let (revoked_tx, revoked_rx) = tokio::sync::watch::channel(false);
    let mut changes = client.subscribe_to_session_changes();
    let client = client.clone();
    let task = tokio::spawn(async move {
        while let Ok(change) = changes.recv().await {
            match change {
                SessionChange::TokensRefreshed => {
                    let ended = lock_ended(&ended);
                    if *ended {
                        continue;
                    }
                    let result = client.session().context("no session").and_then(SavedSession::update_auth);
                    if let Err(error) = result {
                        tracing::error!(%error, "could not save refreshed tokens");
                    }
                }
                SessionChange::UnknownToken(data) if !data.soft_logout => {
                    tracing::warn!("the server ended this session; wiping local data");
                    if let Err(error) = end_session(&ended) {
                        tracing::error!(%error, "could not wipe local data");
                    }
                    let _ = revoked_tx.send(true);
                    break;
                }
                SessionChange::UnknownToken(_) => {
                    tracing::warn!("the server soft-logged-out this session");
                }
            }
        }
    });
    (revoked_rx, task)
}
