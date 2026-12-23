//! A signed-in account: the SDK client plus the services that keep it synced.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result};
use futures_util::{Stream, StreamExt as _};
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

/// Whether the app can reach the homeserver, as the UI shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    /// Syncing, or starting to.
    Online,
    /// The server can't be reached. Sync keeps trying on its own.
    Offline,
}

impl From<&matrix_sdk_ui::sync_service::State> for Connection {
    fn from(state: &matrix_sdk_ui::sync_service::State) -> Self {
        use matrix_sdk_ui::sync_service::State;
        match state {
            State::Idle | State::Running => Self::Online,
            // Error and Terminated stop sync; `supervise_sync` starts it
            // again after a pause.
            State::Offline | State::Error(_) | State::Terminated => Self::Offline,
        }
    }
}

/// How long to wait before starting sync again after its `attempt`-th
/// failure in a row (counted from 0): 5 s, doubling, at most 5 minutes.
fn restart_delay(attempt: u32) -> std::time::Duration {
    const FIRST: u64 = 5;
    const MOST: u64 = 300;
    std::time::Duration::from_secs(FIRST.saturating_mul(1u64 << attempt.min(16)).min(MOST))
}

/// The saved sliding sync API spares asking the server at start, so the
/// app opens offline. Ask it now, in the background: a server that changed
/// the API it offers gets it from the next start (a client can't change
/// API while it runs). Retries for a while if the server can't be reached;
/// holds the client only while asking, so it never outlives a sign-out.
async fn recheck_sliding_sync(client: matrix_sdk::WeakClient, mut saved: SavedSession, ended: Ended) {
    use crate::store::SlidingSync;
    for attempt in 0..10 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        let Some(client) = client.get() else { return };
        let Ok(response) = client.fetch_server_versions(None).await else { continue };
        let offered = VersionBuilder::Discover.build(Some(&response.as_supported_versions())).ok();
        let offered = match offered {
            Some(matrix_sdk::sliding_sync::Version::Stable) => SlidingSync::Stable,
            Some(matrix_sdk::sliding_sync::Version::Unstable) => SlidingSync::Unstable,
            _ => return,
        };
        if saved.sliding_sync == Some(offered) {
            return;
        }
        let ended = lock_ended(&ended);
        if *ended {
            return;
        }
        tracing::warn!(was = ?saved.sliding_sync, now = ?offered, "the server changed its sliding sync API; using it from the next start");
        saved.sliding_sync = Some(offered);
        if let Err(error) = saved.save_metadata() {
            tracing::warn!("could not save the sliding sync version: {error:#}");
        }
        return;
    }
}

/// When to start sync again. Failures count as in a row until sync has
/// run for a while: `SyncService::start` reports Running at once, before
/// its first request, so Running alone proves nothing.
#[derive(Default)]
struct Restarts {
    failures: u32,
    running_since: Option<std::time::Instant>,
}

impl Restarts {
    /// Running this long ends a run of failures.
    const STEADY: std::time::Duration = std::time::Duration::from_secs(60);

    fn running(&mut self, now: std::time::Instant) {
        self.running_since = Some(now);
    }

    /// Sync stopped: how long to wait before starting it again.
    fn stopped(&mut self, now: std::time::Instant) -> std::time::Duration {
        if self.running_since.take().is_some_and(|since| now.duration_since(since) >= Self::STEADY) {
            self.failures = 0;
        }
        let delay = restart_delay(self.failures);
        self.failures = self.failures.saturating_add(1);
        delay
    }
}

/// Start sync again whenever it stops by itself: with an error, or ended
/// without one (Terminated; a stop the app asks for ends in Idle). The
/// SDK's offline mode covers a lost network (it polls the server and
/// resumes), but anything else ends sync for good, and the app would sit
/// there stale. Ends when the session does.
async fn supervise_sync(sync: Arc<SyncService>, ended: Ended) {
    use matrix_sdk_ui::sync_service::State;
    let mut states = sync.state();
    let mut restarts = Restarts::default();
    while let Some(state) = states.next().await {
        match state {
            State::Running => restarts.running(std::time::Instant::now()),
            State::Error(_) | State::Terminated => {
                let delay = restarts.stopped(std::time::Instant::now());
                tracing::info!(?delay, "sync stopped; starting it again after a pause");
                tokio::time::sleep(delay).await;
                // Signed out or revoked meanwhile: the store is gone.
                if *lock_ended(&ended) {
                    return;
                }
                sync.start().await;
            }
            _ => {}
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
    sync: Arc<SyncService>,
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
    /// The search index's folder, in the store folder.
    search_index: PathBuf,
    /// Fills the search index with recent history; stops with the session.
    _search_backfill: AbortOnDrop,
    /// Saves refreshed tokens and handles revocation; stops with the session.
    _watcher: AbortOnDrop,
    /// Logs failed sends and the connection's ups and downs (activity.rs).
    _activity: AbortOnDrop,
    /// Starts sync again after it stops with an error.
    _supervisor: AbortOnDrop,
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

/// `alone`: no other process has the store open ([`crate::store::instance_locked`]).
fn store_config(store_path: &Path, passphrase: &str, alone: bool) -> SqliteStoreConfig {
    SqliteStoreConfig::new(store_path)
        .passphrase(Some(passphrase))
        .pool_max_size(STORE_CONNECTIONS)
        .cache_size(STORE_PAGE_CACHE)
        // Gives the room of deleted messages and media back to the disk.
        // Stores made before the SDK did this are rewritten once, as they
        // open. That puts a new file in the old one's place, which must not
        // happen under another process using it.
        .convert_to_incremental_auto_vacuum(alone)
}

/// The SDK's locks between processes sharing a store. With the instance lock
/// held, only this process opens the store, so they're skipped: held, they
/// rewrite a lease row in SQLite every 50 ms, keeping an idle app busy with
/// disk writes. Without it, another copy may be running, and two writers to
/// the crypto store would corrupt its keys.
fn cross_process_config(instance_locked: bool) -> matrix_sdk::cross_process_lock::CrossProcessLockConfig {
    use matrix_sdk::cross_process_lock::CrossProcessLockConfig;
    if instance_locked {
        CrossProcessLockConfig::SingleProcess
    } else {
        tracing::warn!("no instance lock: the stores use the SDK's cross-process locks");
        CrossProcessLockConfig::multi_process(format!("work-chat-{}", std::process::id()))
    }
}

/// Where the search index of the store at `store_path` lives.
fn search_index_dir(store_path: &Path) -> PathBuf {
    store_path.join("search-index")
}

pub(crate) fn client_builder(store_path: &Path, passphrase: &str) -> ClientBuilder {
    use matrix_sdk::search_index::SearchIndexStoreKind;
    use matrix_sdk_base::crypto::{CollectStrategy, DecryptionSettings, TrustRequirement};
    let (recipients, sender_trust) = if crate::settings::Settings::load().verified_sessions_only {
        (CollectStrategy::IdentityBasedStrategy, TrustRequirement::CrossSignedOrLegacy)
    } else {
        (CollectStrategy::AllDevices, TrustRequirement::Untrusted)
    };
    let alone = crate::store::instance_locked();
    Client::builder()
        .with_room_key_recipient_strategy(recipients)
        .with_decryption_settings(DecryptionSettings { sender_device_trust_requirement: sender_trust })
        .sqlite_store_with_config_and_cache_path(store_config(store_path, passphrase, alone), None::<&Path>)
        .cross_process_store_config(cross_process_config(alone))
        // Message search: the index is encrypted with a key derived from the
        // store passphrase, and lives in the store folder so sign-out wipes it.
        .search_index_store(SearchIndexStoreKind::EncryptedDirectory(
            search_index_dir(store_path),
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
        let Some(mut saved) = SavedSession::load()? else { return Ok(None) };
        tracing::info!(elapsed = ?started.elapsed(), "restore: read keychain");
        let mut builder = client_builder(&saved.store_path, &saved.store_passphrase).homeserver_url(&saved.homeserver);
        // Known from sign-in, the server needn't be asked: the app opens
        // offline and shows what it has.
        if let Some(sliding_sync) = saved.sliding_sync {
            builder = builder.sliding_sync_version_builder(sliding_sync.builder());
        }
        let client = builder.build().await.context("opening the local store")?;
        tracing::info!(elapsed = ?started.elapsed(), "restore: opened store");
        client.restore_session(saved.auth()).await.context("restoring the session")?;
        tracing::info!(elapsed = ?started.elapsed(), "restore: restored session");
        if saved.sliding_sync.is_none() {
            saved.sliding_sync = crate::store::SlidingSync::of(&client);
            if let Err(error) = saved.save_metadata() {
                tracing::warn!("could not save the sliding sync version: {error:#}");
            }
        }
        let session = Self::start(client, &saved.store_path).await?;
        tracing::info!(elapsed = ?started.elapsed(), "restore: started sync");
        tokio::spawn(recheck_sliding_sync(session.client().downgrade(), saved, session.inner.ended.clone()));
        Ok(Some(session))
    }

    /// Start the session of `client`, whose store is at `store_path`.
    pub(crate) async fn start(client: Client, store_path: &Path) -> Result<Self> {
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

        let sync = Arc::new(
            SyncService::builder(client.clone())
                .with_offline_mode()
                .build()
                .await
                .context("this homeserver does not support sliding sync")?,
        );
        tracing::debug!("sync service built");
        sync.start().await;
        tracing::debug!("sync service started");
        let activity = AbortOnDrop(tokio::spawn(crate::activity::watch(client.clone(), sync.state())));
        let supervisor = AbortOnDrop(tokio::spawn(supervise_sync(sync.clone(), ended.clone())));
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
                search_index: search_index_dir(store_path),
                _search_backfill: search_backfill,
                _watcher: AbortOnDrop(watcher),
                _activity: activity,
                _supervisor: supervisor,
            }),
        })
    }

    pub fn client(&self) -> &Client {
        &self.inner.client
    }

    pub(crate) fn search_index_dir(&self) -> &Path {
        &self.inner.search_index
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

    /// Whether the server can be reached now, then every change.
    pub fn connection(&self) -> Feed<Connection> {
        let mut states = self.inner.sync.state();
        Feed::spawn(move |sender| async move {
            let mut last = Connection::from(&states.get());
            if sender.send(last).is_err() {
                return;
            }
            while let Some(state) = states.next().await {
                let now = Connection::from(&state);
                if now != last {
                    last = now;
                    if sender.send(now).is_err() {
                        break;
                    }
                }
            }
        })
    }

    /// Current state of encrypted-history access, then every change.
    pub fn recovery_status(&self) -> Feed<RecoveryStatus> {
        // The demo account has no key backup; it shows as one that has.
        if cfg!(feature = "demo") {
            return watch(RecoveryStatus::Ready, futures_util::stream::empty());
        }
        let recovery = self.client().encryption().recovery();
        watch(recovery.state().into(), recovery.state_stream().map(Into::into))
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

/// A feed of `first`, then each of `changes`.
pub(crate) fn watch<T: Send + 'static>(first: T, changes: impl Stream<Item = T> + Send + 'static) -> Feed<T> {
    Feed::spawn(move |sender| async move {
        let mut changes = std::pin::pin!(changes);
        let mut next = Some(first);
        while let Some(item) = next
            && sender.send(item).is_ok()
        {
            next = changes.next().await;
        }
    })
}

/// Delete everything this app stored for the account: keychain entry,
/// encrypted store, decrypted files opened in other apps, and the AI
/// agents' logs.
fn wipe_local_data() -> Result<()> {
    // Files first, without needing the keychain: a keychain that refuses
    // or prompts can't leave the encrypted store behind. One account at a
    // time, so every store goes.
    let stores = StoreLocation::delete_all_but(None);
    crate::store::wipe_opened_files();
    let agent_logs = crate::store::wipe_agent_logs();
    let saved = SavedSession::delete();
    stores.and(agent_logs).and(saved)
}

/// Mark the session ended and wipe its local data, as one step against
/// token saves and file writes.
fn end_session(ended: &Ended) -> Result<()> {
    let mut ended = lock_ended(ended);
    *ended = true;
    wipe_local_data()
}

/// Save the client's tokens as they are now, unless the session ended.
/// Under the end lock, so a sign-out can't come between and leave them.
fn save_tokens(client: &Client, ended: &Ended) -> Result<()> {
    let ended = lock_ended(ended);
    if *ended {
        return Ok(());
    }
    client.session().context("no session").and_then(SavedSession::update_auth)
}

/// Saving refreshed tokens failed (a keychain that was locked or busy).
/// The old refresh token no longer works, so the next start would be
/// signed out: try again for about a minute. Each try saves the newest
/// tokens, so a later refresh saved meanwhile is never undone.
async fn retry_saving_tokens(client: Client, ended: Ended) {
    for attempt in 1..=5 {
        tokio::time::sleep(std::time::Duration::from_secs(2u64.pow(attempt))).await;
        match save_tokens(&client, &ended) {
            Ok(()) => {
                tracing::info!(attempt, "saved refreshed tokens");
                return;
            }
            Err(error) => tracing::warn!(%error, attempt, "could not save refreshed tokens"),
        }
    }
    tracing::error!("gave up saving refreshed tokens: the next start will need signing in again");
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
                    if let Err(error) = save_tokens(&client, &ended) {
                        tracing::error!(%error, "could not save refreshed tokens; trying again");
                        tokio::spawn(retry_saving_tokens(client.clone(), ended.clone()));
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Restarts, restart_delay};

    /// Sync that fails right after each start backs off; sync that ran a
    /// while before failing starts over from the shortest pause.
    #[test]
    fn only_steady_sync_resets_the_backoff() {
        let start = std::time::Instant::now();
        let mut restarts = Restarts::default();
        let mut now = start;
        let mut delays = Vec::new();
        for _ in 0..4 {
            restarts.running(now);
            now += Duration::from_secs(1);
            delays.push(restarts.stopped(now).as_secs());
        }
        assert_eq!(delays, [5, 10, 20, 40]);
        restarts.running(now);
        now += Restarts::STEADY;
        assert_eq!(restarts.stopped(now).as_secs(), 5);
        // Stopped twice without running between: still counted.
        assert_eq!(restarts.stopped(now).as_secs(), 10);
    }

    #[test]
    fn sync_restarts_back_off_to_five_minutes() {
        assert_eq!(restart_delay(0), Duration::from_secs(5));
        assert_eq!(restart_delay(1), Duration::from_secs(10));
        assert_eq!(restart_delay(5), Duration::from_secs(160));
        assert_eq!(restart_delay(6), Duration::from_secs(300));
        assert_eq!(restart_delay(u32::MAX), Duration::from_secs(300));
    }
}
