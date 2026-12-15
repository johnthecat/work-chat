//! Where account data lives, and how it is protected.
//!
//! ```text
//! OS credential store (Keychain / Secret Service / Credential Manager)
//!   work-chat / session     store passphrase + access and refresh tokens
//! <data dir>/work-chat/
//!   session.json            non-secret metadata: homeserver, store folder (0600)
//!   stores/<random>/        SDK state, crypto keys, event and media cache,
//!                           encrypted with the passphrase from the keychain (0700)
//!     search-index/         message search index, encrypted with a key
//!                           derived from the same passphrase
//!   agent-logs/             what each AI agent asked for (0600); wiped at
//!                           sign-out
//! <cache dir>/work-chat/
//!   open/                   decrypted pictures and videos opened in other
//!                           apps, copied as files or played (macOS); wiped
//!                           at start, sign-out and exit
//! ```
//!
//! No secret and no message content is ever written to disk unencrypted,
//! except the pictures and videos in `open/` and what agents asked for in
//! `agent-logs/` (search terms, messages they sent).

use std::{
    path::{Path, PathBuf},
    sync::Once,
};

use anyhow::{Context as _, Result};
use matrix_sdk::{AuthSession, authentication::matrix::MatrixSession, authentication::oauth::OAuthSession};
use rand::{Rng as _, distr::Alphanumeric};
use serde::{Deserialize, Serialize};

/// The data and cache folders' name. A development (debug) build keeps its
/// own, and its own keychain entry, so it runs beside an installed copy
/// without sharing its lock, session or settings; so does the demo.
pub(crate) const APP_DIR: &str = if cfg!(feature = "demo") {
    "work-chat-demo"
} else if cfg!(debug_assertions) {
    "work-chat-dev"
} else {
    "work-chat"
};
const KEYCHAIN_SERVICE: &str = APP_DIR;
const KEYCHAIN_ACCOUNT: &str = "session";

/// The app's own data: the encrypted store, the session, settings. Kept on
/// this computer: on Windows the local AppData, not the roaming one, which
/// a domain copies to its servers at sign-out. (The same folder elsewhere.)
/// There, as under the user's profile generally, only the user can read
/// it; on Unix the folders and files are also made private explicitly.
pub(crate) fn data_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir().context("no data directory on this system")?.join(APP_DIR))
}

/// Folder the call web view keeps its working files in (Windows: WebView2
/// can’t use its default, next to the program). Calls are private
/// browsing, so nothing of a call outlives it.
pub fn webview_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("webview"))
}

/// Where the app keeps a copy of its icon, for Windows to show with its
/// notifications (the app's notify.rs).
pub fn icon_file() -> Result<PathBuf> {
    let dir = data_dir()?;
    create_private_dir(&dir)?;
    Ok(dir.join("icon.ico"))
}

/// Folder of the logs of what AI agents asked (crates/mcp), one per agent;
/// readable only by this user.
pub fn agent_logs_dir() -> Result<PathBuf> {
    let dir = data_dir()?.join("agent-logs");
    create_private_dir(&dir)?;
    Ok(dir)
}

/// Delete the AI agents' logs: they name the account's rooms and messages
/// and hold what agents searched for, so they go with the account.
pub(crate) fn wipe_agent_logs() -> Result<()> {
    match std::fs::remove_dir_all(data_dir()?.join("agent-logs")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Folder of the app’s log (crates/app/src/logs.rs), where each system
/// keeps apps’ logs: outside the account’s data, so a sign-out that
/// wipes it keeps the log of what led there. Readable only by this user.
pub fn logs_dir() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = dirs::home_dir().context("no home folder on this system")?.join("Library/Logs");
    #[cfg(not(target_os = "macos"))]
    let base = dirs::state_dir().or_else(dirs::data_local_dir).context("no data directory on this system")?;
    let dir = if cfg!(target_os = "macos") { base.join(APP_DIR) } else { base.join(APP_DIR).join("logs") };
    create_private_dir(&dir)?;
    Ok(dir)
}

/// Folder for decrypted files opened in external apps.
pub(crate) fn open_dir() -> Result<PathBuf> {
    Ok(dirs::cache_dir().context("no cache directory on this system")?.join(APP_DIR).join("open"))
}

/// What the app was called before: Matrix Chat.
const OLD_APP_DIR: &str = "matrix-chat";
const OLD_KEYCHAIN_SERVICE: &str = "matrix-chat";

/// Whether the app, under its old name, is still running.
#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    Done,
    OldAppRunning,
}

/// Move what the app kept under its old name, Matrix Chat: the data folder
/// (and the store path the session records in it) and the keychain entry.
/// The old cache folder (decrypted files, the call app) is deleted, not
/// moved. Call once at start, before anything uses the data folder. A
/// development build leaves them to the installed app.
pub fn migrate_from_old_name() -> Migration {
    if cfg!(debug_assertions) {
        return Migration::Done;
    }
    let (Some(data), Some(cache)) = (dirs::data_local_dir(), dirs::cache_dir()) else { return Migration::Done };
    match migrate_folders(&data, &cache) {
        Ok(Migration::OldAppRunning) => return Migration::OldAppRunning,
        Ok(Migration::Done) => {}
        Err(error) => tracing::warn!("could not move data from the app's old name: {error:#}"),
    }
    if let Err(error) = migrate_keychain() {
        tracing::warn!("could not move the keychain entry from the app's old name: {error:#}");
    }
    Migration::Done
}

fn migrate_folders(data: &Path, cache: &Path) -> Result<Migration> {
    let (old, new) = (data.join(OLD_APP_DIR), data.join(APP_DIR));
    if old.is_dir() && !new.exists() {
        // The old app holds this lock while it runs; moving its files from
        // under it would split one store in two.
        match lock_file(&old.join("instance.lock"))? {
            Some(lock) => drop(lock),
            None => return Ok(Migration::OldAppRunning),
        }
        std::fs::rename(&old, &new).context("moving the data folder")?;
        tracing::info!("moved the data folder to the app's new name");
        let file = new.join("session.json");
        if let Ok(json) = std::fs::read(&file) {
            let mut metadata: Metadata = serde_json::from_slice(&json).context("parsing saved session")?;
            if let Ok(rest) = metadata.store_path.strip_prefix(&old) {
                metadata.store_path = new.join(rest);
                write_private(&file, &serde_json::to_vec_pretty(&metadata)?).context("writing saved session")?;
            }
        }
    }
    match std::fs::remove_dir_all(cache.join(OLD_APP_DIR)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).context("deleting the old cache folder")?;
        }
        _ => {}
    }
    Ok(Migration::Done)
}

/// Copy the session's secrets to the new keychain entry, then delete the old.
fn migrate_keychain() -> Result<()> {
    let new = keychain_entry()?;
    match new.get_secret() {
        Ok(_) => return Ok(()),
        Err(keyring_core::Error::NoEntry) => {}
        Err(error) => return Err(error).context("reading from the OS credential store"),
    }
    let old = keyring_core::Entry::new(OLD_KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)?;
    match old.get_secret() {
        Ok(secret) => {
            new.set_secret(&secret).context("writing to the OS credential store")?;
            old.delete_credential().context("deleting the old entry")?;
            tracing::info!("moved the keychain entry to the app's new name");
        }
        Err(keyring_core::Error::NoEntry) => {}
        Err(error) => return Err(error).context("reading the old entry"),
    }
    Ok(())
}

/// Hold the app's lock for as long as the returned file is open; `None` if
/// another copy of the app holds it. Two copies would share one store and
/// one session, and each would wipe the files the other opened. (macOS
/// keeps a second copy of the bundled app from starting; Linux and Windows
/// don't.) The OS releases the lock when the process ends, crash or not.
pub fn lock_single_instance() -> Result<Option<std::fs::File>> {
    let dir = data_dir()?;
    create_private_dir(&dir)?;
    let lock = lock_file(&dir.join("instance.lock"))?;
    INSTANCE_LOCKED.store(lock.is_some(), std::sync::atomic::Ordering::SeqCst);
    Ok(lock)
}

/// Whether this process holds the instance lock. Only then may the SDK skip
/// its own cross-process store locks (`session::client_builder`); where the
/// lock can't be taken (some network home folders), a second copy may be
/// running, and the stores need them.
static INSTANCE_LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn instance_locked() -> bool {
    INSTANCE_LOCKED.load(std::sync::atomic::Ordering::SeqCst)
}

fn lock_file(path: &Path) -> Result<Option<std::fs::File>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Delete every decrypted file handed to external apps.
pub fn wipe_opened_files() {
    if let Ok(dir) = open_dir() {
        match std::fs::remove_dir_all(&dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "could not wipe opened files");
            }
            _ => {}
        }
    }
}

fn session_file() -> Result<PathBuf> {
    Ok(data_dir()?.join("session.json"))
}

/// Create `path` (and parents) readable only by the current user.
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Where a new account's SDK store lives, and the key that encrypts it.
pub(crate) struct StoreLocation {
    pub path: PathBuf,
    pub passphrase: String,
}

impl StoreLocation {
    pub fn new_random() -> Result<Self> {
        let path = data_dir()?.join("stores").join(random_string(16));
        create_private_dir(&path).context("creating the local store")?;
        Ok(Self { path, passphrase: random_string(48) })
    }

    /// Remove the store, e.g. after a failed login or on sign-out.
    pub fn delete(path: &Path) {
        if let Err(error) = std::fs::remove_dir_all(path) {
            tracing::warn!(%error, "could not delete the local store");
        }
    }

    /// Delete every store but `keep`: leftovers of sessions that could not
    /// be restored, whose keys nothing can unlock any more.
    pub fn delete_others(keep: &Path) {
        let _ = Self::delete_all_but(Some(keep));
    }

    /// Delete every store but `keep`; fails if any is left behind.
    pub fn delete_all_but(keep: Option<&Path>) -> Result<()> {
        let stores = data_dir()?.join("stores");
        let entries = match std::fs::read_dir(&stores) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).context("reading the local stores"),
        };
        let mut left = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if Some(path.as_path()) != keep && path.is_dir() {
                Self::delete(&path);
                left += usize::from(path.exists());
            }
        }
        anyhow::ensure!(left == 0, "{left} local store(s) could not be deleted");
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "api", rename_all = "snake_case")]
enum SavedAuth {
    Matrix(MatrixSession),
    OAuth(OAuthSession),
}

impl From<AuthSession> for SavedAuth {
    fn from(auth: AuthSession) -> Self {
        match auth {
            AuthSession::Matrix(session) => Self::Matrix(session),
            AuthSession::OAuth(session) => Self::OAuth(*session),
            // AuthSession is non-exhaustive; new APIs need explicit support here.
            other => panic!("unsupported authentication API: {other:?}"),
        }
    }
}

/// The part kept in the OS credential store.
#[derive(Serialize, Deserialize)]
struct Secrets {
    store_passphrase: String,
    auth: SavedAuth,
}

/// The part kept on disk.
#[derive(Serialize, Deserialize)]
struct Metadata {
    homeserver: String,
    store_path: PathBuf,
    /// Saved so that restoring needs no network (absent in sessions saved
    /// before it was; those find it out once more).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sliding_sync: Option<SlidingSync>,
}

/// The sliding sync API the homeserver offered at sign-in.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SlidingSync {
    Stable,
    Unstable,
}

impl SlidingSync {
    /// The one `client` uses, if any.
    pub(crate) fn of(client: &matrix_sdk::Client) -> Option<Self> {
        use matrix_sdk::sliding_sync::Version;
        match client.sliding_sync_version() {
            Version::Stable => Some(Self::Stable),
            Version::Unstable => Some(Self::Unstable),
            Version::None => None,
        }
    }

    /// Builds a client for this API without asking the server first.
    pub(crate) fn builder(self) -> matrix_sdk::sliding_sync::VersionBuilder {
        use matrix_sdk::sliding_sync::VersionBuilder;
        match self {
            Self::Stable => VersionBuilder::Stable,
            Self::Unstable => VersionBuilder::Unstable,
        }
    }
}

/// Everything needed to restore a signed-in client at startup.
pub(crate) struct SavedSession {
    pub homeserver: String,
    pub store_path: PathBuf,
    pub store_passphrase: String,
    pub sliding_sync: Option<SlidingSync>,
    auth: SavedAuth,
}

impl SavedSession {
    pub fn new(homeserver: String, store: &StoreLocation, auth: AuthSession) -> Self {
        Self {
            homeserver,
            store_path: store.path.clone(),
            store_passphrase: store.passphrase.clone(),
            sliding_sync: None,
            auth: auth.into(),
        }
    }

    pub fn auth(&self) -> AuthSession {
        match &self.auth {
            SavedAuth::Matrix(session) => session.clone().into(),
            SavedAuth::OAuth(session) => session.clone().into(),
        }
    }

    pub fn load() -> Result<Option<Self>> {
        let json = match std::fs::read(session_file()?) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("reading saved session"),
        };
        let metadata: Metadata = serde_json::from_slice(&json).context("parsing saved session")?;
        let Some(secrets) = keychain_read()? else {
            // Metadata without secrets cannot be used: the store is unreadable.
            tracing::warn!("saved session has no keychain entry; discarding it");
            StoreLocation::delete(&metadata.store_path);
            Self::delete()?;
            return Ok(None);
        };
        Ok(Some(Self {
            homeserver: metadata.homeserver,
            store_path: metadata.store_path,
            store_passphrase: secrets.store_passphrase,
            sliding_sync: metadata.sliding_sync,
            auth: secrets.auth,
        }))
    }

    pub fn save(&self) -> Result<()> {
        let secrets = Secrets {
            store_passphrase: self.store_passphrase.clone(),
            auth: match &self.auth {
                SavedAuth::Matrix(session) => SavedAuth::Matrix(session.clone()),
                SavedAuth::OAuth(session) => SavedAuth::OAuth(session.clone()),
            },
        };
        // The two halves change together or not at all: the file is
        // written aside first, so a full disk fails before the keychain
        // changes, and a keychain that refuses leaves the old file.
        let path = session_file()?;
        create_private_dir(path.parent().expect("session file has a parent"))?;
        let (tmp, mut file) = create_private_temp(&path).context("writing saved session")?;
        let placed = (|| {
            use std::io::Write as _;
            file.write_all(&self.metadata_json()?)?;
            file.sync_all()?;
            drop(file);
            keychain_write(&secrets)?;
            std::fs::rename(&tmp, &path).context("writing saved session")
        })();
        if placed.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        placed
    }

    fn metadata_json(&self) -> Result<Vec<u8>> {
        let metadata = Metadata {
            homeserver: self.homeserver.clone(),
            store_path: self.store_path.clone(),
            sliding_sync: self.sliding_sync,
        };
        Ok(serde_json::to_vec_pretty(&metadata)?)
    }

    /// Write the part on disk only; the keychain entry stays as it is.
    pub fn save_metadata(&self) -> Result<()> {
        let path = session_file()?;
        create_private_dir(path.parent().expect("session file has a parent"))?;
        write_private(&path, &self.metadata_json()?).context("writing saved session")
    }

    /// Replace the saved tokens, as after a refresh: only the keychain
    /// entry changes, never the metadata file or the store, and a missing
    /// entry fails rather than discarding anything.
    pub fn update_auth(auth: AuthSession) -> Result<()> {
        let mut secrets = keychain_read()?.context("the saved session has no keychain entry")?;
        secrets.auth = auth.into();
        keychain_write(&secrets)
    }

    /// Forget the saved session: keychain entry and metadata file.
    pub fn delete() -> Result<()> {
        // Both parts, even if one fails.
        let keychain = keychain_delete();
        let file = match std::fs::remove_file(session_file()?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
        keychain.and(file)
    }
}

fn keychain_entry() -> Result<keyring_core::Entry> {
    keychain_entry_for(KEYCHAIN_ACCOUNT)
}

fn keychain_entry_for(account: &str) -> Result<keyring_core::Entry> {
    static INIT: Once = Once::new();
    INIT.call_once(|| match platform_store() {
        Ok(store) => keyring_core::set_default_store(store),
        Err(error) => tracing::error!(%error, "no OS credential store available"),
    });
    keyring_core::Entry::new(KEYCHAIN_SERVICE, account).context("the OS credential store is unavailable")
}

/// The keychain entry for the AI agents the user let in (crates/mcp): in
/// the OS credential store rather than a file, so no other program can add
/// itself to the list.
const AGENTS_ACCOUNT: &str = "ai-agents";

/// Windows keeps at most 2560 bytes in a credential: a longer list of
/// agents goes in parts, `ai-agents-1` and on, and `ai-agents` says how
/// many.
const AGENTS_PART: usize = if cfg!(windows) { 2048 } else { usize::MAX };

/// What `ai-agents` holds when the list is in parts.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Parts {
    parts: usize,
}

fn agents_entry(part: usize) -> Result<keyring_core::Entry> {
    match part {
        0 => keychain_entry_for(AGENTS_ACCOUNT),
        part => keychain_entry_for(&format!("{AGENTS_ACCOUNT}-{part}")),
    }
}

fn read_agents(part: usize) -> Result<Option<Vec<u8>>> {
    match agents_entry(part)?.get_secret() {
        Ok(bytes) => Ok(Some(bytes)),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("reading the AI agents from the OS credential store"),
    }
}

fn write_agents(part: usize, bytes: &[u8]) -> Result<()> {
    agents_entry(part)?.set_secret(bytes).context("saving the AI agents in the OS credential store")
}

/// The saved list of AI agents the user let in; `None` before the first.
pub fn load_agents() -> Result<Option<Vec<u8>>> {
    let Some(first) = read_agents(0)? else { return Ok(None) };
    let Ok(Parts { parts }) = serde_json::from_slice(&first) else { return Ok(Some(first)) };
    let mut bytes = Vec::new();
    for part in 1..=parts {
        bytes.extend(read_agents(part)?.context("a part of the saved AI agents is missing")?);
    }
    Ok(Some(bytes))
}

pub fn save_agents(bytes: &[u8]) -> Result<()> {
    let parts: Vec<&[u8]> = bytes.chunks(AGENTS_PART).collect();
    let may_have_parts = AGENTS_PART != usize::MAX;
    if parts.len() <= 1 {
        write_agents(0, bytes)?;
    } else {
        for (index, part) in parts.iter().enumerate() {
            write_agents(index + 1, part)?;
        }
        write_agents(0, &serde_json::to_vec(&Parts { parts: parts.len() })?)?;
    }
    // Parts a longer list left.
    if may_have_parts {
        let first_unused = if parts.len() <= 1 { 1 } else { parts.len() + 1 };
        for part in first_unused.. {
            match agents_entry(part)?.delete_credential() {
                Ok(()) => {}
                Err(keyring_core::Error::NoEntry) => break,
                Err(error) => return Err(error).context("removing the AI agents from the OS credential store"),
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform_store() -> keyring_core::Result<std::sync::Arc<keyring_core::CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(target_os = "linux")]
fn platform_store() -> keyring_core::Result<std::sync::Arc<keyring_core::CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::store::Store::new()?)
}

#[cfg(target_os = "windows")]
fn platform_store() -> keyring_core::Result<std::sync::Arc<keyring_core::CredentialStore>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

fn keychain_read() -> Result<Option<Secrets>> {
    match keychain_entry()?.get_secret() {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).context("parsing keychain entry")?)),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("reading from the OS credential store"),
    }
}

fn keychain_write(secrets: &Secrets) -> Result<()> {
    keychain_entry()?.set_secret(&serde_json::to_vec(secrets)?).context("writing to the OS credential store")
}

fn keychain_delete() -> Result<()> {
    match keychain_entry()?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("deleting from the OS credential store"),
    }
}

/// Write a file readable only by the current user.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let (tmp, mut file) = create_private_temp(path)?;
    let written = (|| {
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// A new file beside `path`, readable only by the current user, to be
/// renamed over `path` once complete. A fresh name each time, so two
/// writes of the same file at once can't interleave in one file.
pub(crate) fn create_private_temp(path: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", random_string(8)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&tmp)?;
    Ok((tmp, file))
}

fn random_string(len: usize) -> String {
    rand::rng().sample_iter(&Alphanumeric).take(len).map(char::from).collect()
}

#[cfg(test)]
mod tests {
    use super::{Metadata, Migration, lock_file, migrate_folders};

    #[test]
    fn data_under_the_old_name_moves_and_the_old_cache_goes() {
        let root = std::env::temp_dir().join(format!("work-chat-migrate-test-{}", std::process::id()));
        let (data, cache) = (root.join("data"), root.join("cache"));
        let old = data.join("matrix-chat");
        std::fs::create_dir_all(old.join("stores/abc")).unwrap();
        let metadata = Metadata {
            homeserver: "https://example.org".into(),
            store_path: old.join("stores/abc"),
            sliding_sync: None,
        };
        std::fs::write(old.join("session.json"), serde_json::to_vec(&metadata).unwrap()).unwrap();
        std::fs::create_dir_all(cache.join("matrix-chat/open")).unwrap();
        std::fs::write(cache.join("matrix-chat/open/secret.pdf"), b"plain").unwrap();

        // While the old app runs, nothing moves.
        let held = lock_file(&old.join("instance.lock")).unwrap();
        assert_eq!(migrate_folders(&data, &cache).unwrap(), Migration::OldAppRunning);
        assert!(old.exists());
        drop(held);

        assert_eq!(migrate_folders(&data, &cache).unwrap(), Migration::Done);
        let new = data.join(super::APP_DIR);
        assert!(!old.exists() && new.join("stores/abc").is_dir());
        let moved: Metadata = serde_json::from_slice(&std::fs::read(new.join("session.json")).unwrap()).unwrap();
        assert_eq!(moved.store_path, new.join("stores/abc"));
        assert!(!cache.join("matrix-chat").exists(), "decrypted files are deleted, not moved");
        // Done once: a second run changes nothing.
        assert_eq!(migrate_folders(&data, &cache).unwrap(), Migration::Done);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_second_copy_finds_the_lock_taken() {
        let path = std::env::temp_dir().join(format!("work-chat-lock-test-{}", std::process::id()));
        let first = lock_file(&path).unwrap();
        assert!(first.is_some());
        assert!(lock_file(&path).unwrap().is_none(), "held by the first");
        drop(first);
        assert!(lock_file(&path).unwrap().is_some(), "free again");
        let _ = std::fs::remove_file(&path);
    }
}
