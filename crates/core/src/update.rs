//! Updates from the project's GitHub releases, in the steps electron-updater
//! takes: check, download, verify, stage, then swap the new app in when this
//! one restarts or quits.
//!
//! - **Check.** Each release carries `latest.json`: its version and, for each
//!   platform, the file to download, its size and its signature. GitHub serves
//!   the newest published release's copy at
//!   `releases/latest/download/latest.json` (never a draft or a pre-release),
//!   without the REST API's per-address rate limit, which a whole office
//!   behind one address would soon reach.
//! - **Verify.** Every file is signed with the project's update key
//!   (minisign, Ed25519), whose public half is built into the app. The
//!   signature's trusted comment names the version and the file, so a validly
//!   signed older file can't be passed off as a newer release. The download is
//!   checked as it arrives, and nothing is unpacked before the check passes. On
//!   macOS the unpacked app must also pass `codesign --verify`, signed by the
//!   same team as the running app.
//! - **Stage.** The new app is unpacked next to the installed one, on the same
//!   volume, so installing it is a rename: `.Work Chat.app.update` on macOS,
//!   `work-chat.exe.new` elsewhere.
//! - **Apply.** On restart or quit. macOS swaps the two bundles in one atomic
//!   rename (`renamex_np` with `RENAME_SWAP`); Windows moves the running exe
//!   aside (which it allows) and the new one in; Linux renames over it.
//!
//! Where the app can't replace itself (a folder the user can't write, such as
//! one a package manager owns, or a copy run from the disk image), the update
//! is offered as a download page instead.

use std::{
    collections::HashMap,
    ffi::OsString,
    io::Write as _,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use semver::Version;
use serde::Deserialize;
use url::Url;

use crate::store::{create_private_dir, data_dir};

/// Passed to the new copy when the app restarts itself, to finish an update
/// or to show another language: it waits for this one to let go of the
/// single-instance lock.
pub const RELAUNCH_ARG: &str = "--relaunched-after-update";

/// The largest file an update may be. Far above the app's size; a bound on
/// what a broken or hostile server can make us write.
const MAX_SIZE: u64 = 1 << 30;

/// Where updates come from and the key they must be signed with.
#[derive(Clone)]
pub struct UpdateConfig {
    feed: Url,
    key: minisign_verify::PublicKey,
    current: Version,
    /// Where people can download a release by hand.
    releases_page: Option<Url>,
}

impl std::fmt::Debug for UpdateConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateConfig").field("feed", &self.feed.as_str()).field("current", &self.current).finish()
    }
}

impl UpdateConfig {
    /// What this copy was built with: the public key
    /// (`packaging/update/minisign.pub`, or `WORK_CHAT_UPDATE_KEY`) and the
    /// GitHub repository in Cargo.toml. `WORK_CHAT_UPDATE_FEED` set for the
    /// build points it at another feed (a test server). None without a key,
    /// and for development builds, which would otherwise replace themselves
    /// with a release.
    pub fn built_in(current_version: &str) -> Option<Self> {
        let key = option_env!("WORK_CHAT_UPDATE_KEY")?;
        let (feed, page) = if let Some(feed) = option_env!("WORK_CHAT_UPDATE_FEED") {
            (feed.to_owned(), None)
        } else if cfg!(debug_assertions) {
            return None;
        } else {
            let Some(urls) = github_urls(env!("CARGO_PKG_REPOSITORY")) else {
                tracing::warn!("the repository in Cargo.toml is not on GitHub: updates are off");
                return None;
            };
            (urls.0, Some(urls.1))
        };
        let result = feed
            .parse()
            .context("the update feed")
            .and_then(|feed| Self::new(feed, key, current_version, page.and_then(|page| page.parse().ok())));
        match result {
            Ok(config) => Some(config),
            Err(error) => {
                tracing::warn!("updates are off: {error:#}");
                None
            }
        }
    }

    /// `key` is the public key in base64: the last line of a minisign `.pub`.
    pub fn new(feed: Url, key: &str, current_version: &str, releases_page: Option<Url>) -> Result<Self> {
        ensure_safe_url(&feed).context("the update feed")?;
        let key = minisign_verify::PublicKey::from_base64(key.trim())
            .map_err(|error| anyhow::anyhow!("the update key: {error}"))?;
        let current = Version::parse(current_version).context("the app's version")?;
        Ok(Self { feed, key, current, releases_page })
    }

    pub fn current_version(&self) -> &Version {
        &self.current
    }

    pub fn releases_page(&self) -> Option<&Url> {
        self.releases_page.as_ref()
    }

    fn client(&self) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .user_agent(format!("work-chat/{}", self.current))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_mins(1))
            .https_only(self.feed.scheme() == "https")
            .build()
            .context("starting the update client")
    }

    /// The newest release, if it is newer than this copy.
    pub async fn check(&self) -> Result<Option<Release>> {
        let response = self.client()?.get(self.feed.clone()).send().await.context("reaching the update server")?;
        // No published release (or none with a manifest) yet.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            tracing::info!("no published release to update to");
            return Ok(None);
        }
        let response = response.error_for_status().context("asking for the latest release")?;
        let bytes = response.bytes().await.context("reading the latest release")?;
        ensure!(bytes.len() <= 1 << 20, "the release description is too large");
        let manifest: Manifest = serde_json::from_slice(&bytes).context("reading the latest release")?;
        let version = Version::parse(manifest.version.trim_start_matches('v')).context("the release's version")?;
        if version <= self.current {
            return Ok(None);
        }
        let asset = match manifest.platforms.get(platform()) {
            Some(asset) => {
                ensure_safe_url(&asset.url).context("the update's address")?;
                ensure!(asset.size > 0 && asset.size <= MAX_SIZE, "the update's size is implausible");
                Some(asset.clone())
            }
            None => None,
        };
        let page = manifest.page.filter(|page| page.scheme() == "https").or_else(|| self.releases_page.clone());
        Ok(Some(Release { version, page, asset }))
    }

    /// Download `release`'s file for this platform into the app's private
    /// folder, checking its signature as it arrives. `progress` gets the
    /// bytes received so far and the total.
    pub async fn download(&self, release: &Release, progress: impl Fn(u64, u64) + Send) -> Result<Downloaded> {
        self.download_to(&data_dir()?.join("updates"), release, progress).await
    }

    async fn download_to(
        &self,
        dir: &Path,
        release: &Release,
        progress: impl Fn(u64, u64) + Send,
    ) -> Result<Downloaded> {
        let asset = release.asset.as_ref().context("this release has no file for this computer")?;
        let file_name = file_name(&asset.url)?;
        let signature = minisign_verify::Signature::decode(&asset.signature)
            .map_err(|error| anyhow::anyhow!("reading the update's signature: {error}"))?;
        let expected = trusted_comment(&release.version, &file_name);
        ensure!(
            signature.trusted_comment() == expected,
            "the update's signature is for \u{201c}{}\u{201d}, not \u{201c}{expected}\u{201d}",
            signature.trusted_comment()
        );
        let mut verifier = self
            .key
            .verify_stream(&signature)
            .map_err(|error| anyhow::anyhow!("the update is not signed with the update key: {error}"))?;

        create_private_dir(dir).context("creating the updates folder")?;
        let path = dir.join(&file_name);
        let _ = std::fs::remove_file(&path);

        let result = async {
            let mut response = self
                .client()?
                .get(asset.url.clone())
                .send()
                .await
                .context("downloading the update")?
                .error_for_status()
                .context("downloading the update")?;
            if let Some(length) = response.content_length() {
                ensure!(length == asset.size, "the update's size is not what the release says");
            }
            let mut file = std::fs::File::create_new(&path).context("saving the update")?;
            let mut received = 0u64;
            progress(0, asset.size);
            while let Some(chunk) = response.chunk().await.context("downloading the update")? {
                received += chunk.len() as u64;
                ensure!(received <= asset.size, "the update is larger than the release says");
                verifier.update(&chunk);
                file.write_all(&chunk).context("saving the update")?;
                progress(received, asset.size);
            }
            ensure!(received == asset.size, "the download ended early");
            verifier.finalize().map_err(|_| anyhow::anyhow!("the update's signature does not match: not installed"))?;
            file.sync_all().context("saving the update")?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        tracing::info!("downloaded and verified update {}", release.version);
        Ok(Downloaded { path, version: release.version.clone() })
    }
}

/// The feed and the latest release's page for a GitHub repository's
/// address.
fn github_urls(repository: &str) -> Option<(String, String)> {
    let repo = repository.strip_prefix("https://github.com/")?.trim_end_matches('/');
    let repo = repo.trim_suffix(".git");
    let (owner, name) = repo.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (valid(owner) && valid(name)).then(|| {
        (
            format!("https://github.com/{owner}/{name}/releases/latest/download/latest.json"),
            format!("https://github.com/{owner}/{name}/releases/latest"),
        )
    })
}

/// HTTPS, or plain HTTP to this computer (tests).
fn ensure_safe_url(url: &Url) -> Result<()> {
    ensure!(crate::login::is_secure(url), "{url} is not an HTTPS address");
    Ok(())
}

/// What the signature of `file` in `version` must say.
pub fn trusted_comment(version: &Version, file: &str) -> String {
    format!("work-chat {version} {file}")
}

/// The file name an update is saved under: the last part of its address,
/// which its signature names too.
fn file_name(url: &Url) -> Result<String> {
    // Still percent-encoded: a plain name has nothing to encode.
    let name = url.path_segments().and_then(|mut segments| segments.next_back()).unwrap_or_default().to_owned();
    ensure!(
        !name.is_empty()
            && !name.starts_with('.')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+')),
        "the update's file name is not plain: {name:?}"
    );
    Ok(name)
}

/// This computer's entry in `latest.json`, named as the release files are
/// (scripts/release-*). macOS builds are universal.
pub fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        "windows-arm64"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-aarch64"
    } else {
        "unknown"
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    /// The release's page, for its notes.
    #[serde(default)]
    page: Option<Url>,
    #[serde(default)]
    platforms: HashMap<String, Asset>,
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    url: Url,
    size: u64,
    /// The whole minisign signature file.
    signature: String,
}

/// A release newer than this copy.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    /// Its page on GitHub: the notes, and every file to download by hand.
    pub page: Option<Url>,
    asset: Option<Asset>,
}

impl Release {
    /// Whether it has a file for this computer to update to.
    pub fn has_download(&self) -> bool {
        self.asset.is_some()
    }

    /// The download's size in bytes.
    pub fn size(&self) -> Option<u64> {
        self.asset.as_ref().map(|asset| asset.size)
    }
}

/// A downloaded update whose signature checked out.
#[derive(Debug)]
pub struct Downloaded {
    path: PathBuf,
    version: Version,
}

/// Where this copy of the app is installed, when it can replace itself
/// there: the `.app` bundle on macOS, the executable elsewhere.
#[derive(Clone, Debug)]
pub struct Installed {
    path: PathBuf,
}

/// Why this copy can't update itself; the app words it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CannotUpdate {
    /// Where the app runs from is unknown, for this reason.
    Unknown(String),
    /// It runs from outside an app bundle, such as a build folder.
    NotInstalled,
    /// It runs from a disk image or a quarantined copy, on macOS.
    NotMoved,
    /// It may not write to the folder it is installed in.
    ReadOnly(PathBuf),
}

impl Installed {
    /// This copy's installation, or why it can't update itself.
    pub fn locate() -> std::result::Result<Self, CannotUpdate> {
        let exe = std::env::current_exe()
            .and_then(|exe| exe.canonicalize())
            .map_err(|error| CannotUpdate::Unknown(error.to_string()))?;
        Self::at(&exe)
    }

    fn at(exe: &Path) -> std::result::Result<Self, CannotUpdate> {
        let path = if cfg!(target_os = "macos") {
            let Some(bundle) = bundle_of(exe) else {
                return Err(CannotUpdate::NotInstalled);
            };
            let text = bundle.to_string_lossy();
            if text.starts_with("/Volumes/") || text.contains("/AppTranslocation/") {
                return Err(CannotUpdate::NotMoved);
            }
            bundle.to_owned()
        } else {
            exe.to_owned()
        };
        let folder = path.parent().ok_or(CannotUpdate::NotInstalled)?;
        if !writable(folder) {
            return Err(CannotUpdate::ReadOnly(folder.to_owned()));
        }
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where the new version is unpacked before it goes in.
    fn staging(&self) -> PathBuf {
        sibling(
            &self.path,
            |name| if cfg!(target_os = "macos") { format!(".{name}.update") } else { format!("{name}.new") },
        )
    }

    /// Windows: where the replaced executable waits to be deleted.
    fn retired(&self) -> PathBuf {
        sibling(&self.path, |name| format!("{name}.old"))
    }

    /// Remove what an earlier update left: a staged copy never installed,
    /// the replaced executable, downloads. Call at start.
    pub fn clean_up(&self) {
        let staging = self.staging();
        if staging.is_dir() {
            let _ = std::fs::remove_dir_all(&staging);
        } else {
            let _ = std::fs::remove_file(&staging);
        }
        let _ = std::fs::remove_file(self.retired());
        if let Ok(dir) = data_dir() {
            let _ = std::fs::remove_dir_all(dir.join("updates"));
        }
    }

    /// Unpack `downloaded` next to the installed app, ready to swap in. On
    /// macOS the new app's code signature is checked here too. Blocking.
    pub fn stage(&self, downloaded: Downloaded) -> Result<Staged> {
        let staging = self.staging();
        let result = self.stage_into(&downloaded.path, &staging);
        let _ = std::fs::remove_file(&downloaded.path);
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(&staging);
            let _ = std::fs::remove_file(&staging);
            return Err(error);
        }
        Ok(Staged { new: staging, installed: self.clone(), version: downloaded.version })
    }

    fn stage_into(&self, download: &Path, staging: &Path) -> Result<()> {
        let name = download.file_name().unwrap_or_default().to_string_lossy();
        if staging.is_dir() {
            std::fs::remove_dir_all(staging)?;
        } else if staging.exists() {
            std::fs::remove_file(staging)?;
        }
        if name.ends_with(".app.tar.gz") {
            ensure!(cfg!(target_os = "macos"), "a macOS update on another system");
            unpack_bundle(download, staging)?;
            #[cfg(target_os = "macos")]
            check_code_signature(staging, &self.path)?;
        } else if name.ends_with(".tar.gz") {
            unpack_executable(download, staging)?;
        } else if name.ends_with(".exe") {
            std::fs::copy(download, staging).context("copying the update")?;
        } else {
            bail!("an update of an unknown kind: {name}");
        }
        Ok(())
    }

    /// Start the installed app (after an update) once this copy has quit.
    pub fn relaunch(&self) -> Result<()> {
        launch(&self.path).context("starting the new version")
    }
}

/// Start this copy of the app again, from wherever it runs, once this one
/// has quit: its `.app` bundle on macOS when it is in one, else its
/// executable.
pub fn relaunch_this() -> Result<()> {
    let exe = std::env::current_exe().and_then(|exe| exe.canonicalize()).context("finding the app")?;
    let path = if cfg!(target_os = "macos") { bundle_of(&exe).unwrap_or(&exe) } else { &exe };
    launch(path).context("starting the app again")
}

/// The `.app` bundle an executable is in, on macOS.
fn bundle_of(exe: &Path) -> Option<&Path> {
    let bundle = exe.parent().and_then(Path::parent).and_then(Path::parent)?;
    let in_bundle = bundle.extension().is_some_and(|ext| ext == "app")
        && exe.parent().is_some_and(|dir| dir.ends_with("Contents/MacOS"));
    in_bundle.then_some(bundle)
}

/// Start the app at `path` (a bundle on macOS), telling it to wait for
/// this copy to quit.
fn launch(path: &Path) -> Result<()> {
    let mut command = if path.extension().is_some_and(|ext| ext == "app") {
        let mut open = std::process::Command::new("/usr/bin/open");
        // A new instance, even while this one is still quitting.
        open.arg("-n").arg(path).arg("--args");
        open
    } else {
        std::process::Command::new(path)
    };
    command.arg(RELAUNCH_ARG).spawn()?;
    Ok(())
}

/// `path` with its file name changed by `name`.
fn sibling(path: &Path, name: impl FnOnce(&str) -> String) -> PathBuf {
    let current = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(name(&current))
}

fn writable(folder: &Path) -> bool {
    let probe = folder.join(format!(".work-chat-write-test-{}", std::process::id()));
    let created = std::fs::File::create_new(&probe).is_ok();
    if created {
        let _ = std::fs::remove_file(&probe);
    }
    created
}

/// An update unpacked next to the installed app.
#[derive(Debug)]
pub struct Staged {
    new: PathBuf,
    installed: Installed,
    version: Version,
}

impl Staged {
    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn installed(&self) -> &Installed {
        &self.installed
    }

    /// Put the new version in place of the installed one. Safe while the app
    /// runs: it keeps running the old files until it quits.
    pub fn apply(&self) -> Result<()> {
        // Checked when staged too, but it has waited since, maybe for hours,
        // where other programs of this user can change it; macOS shields
        // only the installed app from them.
        #[cfg(target_os = "macos")]
        check_code_signature(&self.new, &self.installed.path)?;
        self.swap_in()
    }

    /// [`Self::apply`], once the new version is checked.
    fn swap_in(&self) -> Result<()> {
        let installed = &self.installed.path;
        #[cfg(target_os = "macos")]
        {
            swap(&self.new, installed).context("installing the update")?;
            // `new` now holds the old app.
            if let Err(error) = std::fs::remove_dir_all(&self.new) {
                tracing::warn!("could not delete the old version: {error}");
            }
        }
        #[cfg(not(target_os = "macos"))]
        replace_file(&self.new, installed, &self.installed.retired(), cfg!(windows))?;
        tracing::info!("installed update {}", self.version);
        Ok(())
    }
}

/// Put `new` at `installed`. `aside` first moves the installed file to
/// `retired`: Windows can rename a running executable but not replace it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn replace_file(new: &Path, installed: &Path, retired: &Path, aside: bool) -> Result<()> {
    if aside {
        let _ = std::fs::remove_file(retired);
        std::fs::rename(installed, retired).context("moving the old version aside")?;
        if let Err(error) = std::fs::rename(new, installed) {
            let _ = std::fs::rename(retired, installed);
            return Err(error).context("installing the update");
        }
    } else {
        std::fs::rename(new, installed).context("installing the update")?;
    }
    Ok(())
}

/// Exchange two paths in one step: either both moved or neither.
#[cfg(target_os = "macos")]
fn swap(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: two valid NUL-terminated paths.
    (unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0)
        .ok_or_else(std::io::Error::last_os_error)
}

/// The `.app` in a signed archive, unpacked as `into`. Only folders and
/// plain files, each inside the one app: no links, nothing above it.
fn unpack_bundle(archive: &Path, into: &Path) -> Result<()> {
    let file = std::fs::File::open(archive).context("opening the update")?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut root: Option<OsString> = None;
    std::fs::create_dir(into).context("unpacking the update")?;
    for entry in tar.entries().context("reading the update")? {
        let mut entry = entry.context("reading the update")?;
        let kind = entry.header().entry_type();
        if matches!(kind, tar::EntryType::XGlobalHeader | tar::EntryType::XHeader) {
            continue;
        }
        let path = entry.path().context("reading the update")?.into_owned();
        let mut parts = path.components().filter(|part| !matches!(part, Component::CurDir));
        let Some(Component::Normal(top)) = parts.next() else {
            bail!("unexpected path in the update: {}", path.display())
        };
        ensure!(Path::new(top).extension().is_some_and(|ext| ext == "app"), "the update is not an app");
        match &root {
            None => root = Some(top.to_owned()),
            Some(root) => ensure!(root == top, "the update holds more than one app"),
        }
        let mut target = into.to_owned();
        for part in parts {
            let Component::Normal(part) = part else { bail!("unexpected path in the update: {}", path.display()) };
            target.push(part);
        }
        if kind.is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if kind.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            entry.unpack(&target).with_context(|| format!("unpacking {}", path.display()))?;
        } else {
            bail!("the update holds a link or a device: {}", path.display());
        }
    }
    ensure!(root.is_some(), "the update is empty");
    Ok(())
}

/// The `work-chat` executable from a signed archive, saved as `into`: the
/// release tarball's `<folder>/bin/work-chat` (a /usr layout), or a
/// `work-chat` at the top.
fn unpack_executable(archive: &Path, into: &Path) -> Result<()> {
    let file = std::fs::File::open(archive).context("opening the update")?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in tar.entries().context("reading the update")? {
        let mut entry = entry.context("reading the update")?;
        let path = entry.path()?.into_owned();
        let parts: Vec<_> = path.components().filter(|part| !matches!(part, Component::CurDir)).collect();
        let program = Component::Normal("work-chat".as_ref());
        let named = match parts.as_slice() {
            [name] => *name == program,
            [Component::Normal(_), bin, name] => *bin == Component::Normal("bin".as_ref()) && *name == program,
            _ => false,
        };
        if named && entry.header().entry_type().is_file() {
            let mut out = std::fs::File::create_new(into)?;
            std::io::copy(&mut entry, &mut out).context("unpacking the update")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                out.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            }
            out.sync_all()?;
            return Ok(());
        }
    }
    bail!("the update has no work-chat program")
}

/// The new app must have a valid signature, by the same team as this one
/// when this one has a team (a Developer ID release).
#[cfg(target_os = "macos")]
fn check_code_signature(new: &Path, installed: &Path) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(new)
        .stderr(std::process::Stdio::null())
        .status()
        .context("checking the new app's code signature")?;
    ensure!(status.success(), "the new app's code signature is not valid: not installed");
    if let Some(team) = team_id(installed) {
        ensure!(team_id(new).as_deref() == Some(&team), "the new app is signed by another developer: not installed");
    }
    Ok(())
}

/// The Team ID an app is signed with, if any.
#[cfg(target_os = "macos")]
fn team_id(app: &Path) -> Option<String> {
    let output = std::process::Command::new("/usr/bin/codesign").args(["-d", "--verbose=2"]).arg(app).output().ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    let team = text.lines().find_map(|line| line.strip_prefix("TeamIdentifier="))?.trim();
    (team != "not set" && !team.is_empty()).then(|| team.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("work-chat-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct Keys {
        public: String,
        secret: minisign::SecretKey,
    }

    fn keys() -> Keys {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
        Keys { public: pair.pk.to_base64(), secret: pair.sk }
    }

    fn sign(keys: &Keys, data: &[u8], comment: &str) -> String {
        minisign::sign(None, &keys.secret, data, Some(comment), None).unwrap().into_string()
    }

    #[test]
    fn the_release_tool_signs_what_the_app_checks() {
        let version = Version::parse("1.2.3-rc.1").unwrap();
        let file = "WorkChat-1.2.3-rc.1-macos.app.tar.gz";
        assert_eq!(work_chat_update_tools::trusted_comment(&version, file), trusted_comment(&version, file));
    }

    async fn serve(server: &MockServer, version: &str, file: &str, data: &[u8], signature: &str) {
        let manifest = serde_json::json!({
            "version": version,
            "page": "https://example.org/releases/tag/v1",
            "platforms": { platform(): {
                "url": format!("{}/download/{file}", server.uri()),
                "size": data.len(),
                "signature": signature,
            }},
        });
        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(manifest))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/download/{file}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(data.to_vec()))
            .mount(server)
            .await;
    }

    fn config(server: &MockServer, keys: &Keys, current: &str) -> UpdateConfig {
        UpdateConfig::new(format!("{}/latest.json", server.uri()).parse().unwrap(), &keys.public, current, None)
            .unwrap()
    }

    #[tokio::test]
    async fn a_signed_newer_release_downloads() {
        let dir = temp_dir("download");
        let (server, keys) = (MockServer::start().await, keys());
        let data = b"the new app".repeat(1000);
        let file = "WorkChat-1.2.0-test.exe";
        serve(&server, "1.2.0", file, &data, &sign(&keys, &data, "work-chat 1.2.0 WorkChat-1.2.0-test.exe")).await;

        assert!(config(&server, &keys, "1.2.0").check().await.unwrap().is_none(), "same version: up to date");
        let release = config(&server, &keys, "1.1.9").check().await.unwrap().expect("newer");
        assert_eq!(release.version, Version::new(1, 2, 0));
        assert_eq!(release.page.as_ref().map(Url::as_str), Some("https://example.org/releases/tag/v1"));
        let seen = std::sync::Mutex::new(0);
        let downloaded = config(&server, &keys, "1.1.9")
            .download_to(&dir, &release, |done, total| {
                assert_eq!(total, data.len() as u64);
                *seen.lock().unwrap() = done;
            })
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), data.len() as u64);
        assert_eq!(std::fs::read(&downloaded.path).unwrap(), data);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn tampered_or_mislabelled_updates_are_refused() {
        let dir = temp_dir("refused");
        let keys = keys();
        let data = b"the new app".to_vec();
        let file = "WorkChat-1.2.0-test2.exe";

        // Changed after signing.
        let server = MockServer::start().await;
        let mut tampered = data.clone();
        tampered[0] ^= 1;
        serve(&server, "1.2.0", file, &tampered, &sign(&keys, &data, "work-chat 1.2.0 WorkChat-1.2.0-test2.exe")).await;
        let release = config(&server, &keys, "1.0.0").check().await.unwrap().unwrap();
        let error = config(&server, &keys, "1.0.0").download_to(&dir, &release, |_, _| {}).await.unwrap_err();
        assert!(format!("{error:#}").contains("signature does not match"), "{error:#}");
        assert!(!dir.join(file).exists(), "a bad download is deleted");

        // An older release's validly signed file, offered as a newer one.
        let server = MockServer::start().await;
        serve(&server, "1.2.0", file, &data, &sign(&keys, &data, "work-chat 1.1.0 WorkChat-1.2.0-test2.exe")).await;
        let release = config(&server, &keys, "1.0.0").check().await.unwrap().unwrap();
        let error = config(&server, &keys, "1.0.0").download_to(&dir, &release, |_, _| {}).await.unwrap_err();
        assert!(format!("{error:#}").contains("is for"), "{error:#}");

        // Signed with another key.
        let server = MockServer::start().await;
        let other = self::keys();
        serve(&server, "1.2.0", file, &data, &sign(&other, &data, "work-chat 1.2.0 WorkChat-1.2.0-test2.exe")).await;
        let release = config(&server, &keys, "1.0.0").check().await.unwrap().unwrap();
        assert!(config(&server, &keys, "1.0.0").download_to(&dir, &release, |_, _| {}).await.is_err());
    }

    #[tokio::test]
    async fn no_release_yet_is_up_to_date() {
        let (server, keys) = (MockServer::start().await, keys());
        assert!(config(&server, &keys, "0.1.0").check().await.unwrap().is_none());
    }

    #[test]
    fn plain_http_only_to_this_computer() {
        let keys = keys();
        let feed = |url: &str| UpdateConfig::new(url.parse().unwrap(), &keys.public, "0.1.0", None);
        assert!(feed("http://example.org/latest.json").is_err());
        assert!(feed("http://127.0.0.1:8080/latest.json").is_ok());
        assert!(feed("https://github.com/o/r/releases/latest/download/latest.json").is_ok());
        assert_eq!(
            github_urls("https://github.com/acme/work-chat").unwrap().0,
            "https://github.com/acme/work-chat/releases/latest/download/latest.json"
        );
        assert_eq!(
            github_urls("https://github.com/acme/work-chat.git/").unwrap().1,
            "https://github.com/acme/work-chat/releases/latest"
        );
        assert!(github_urls("https://github.com/acme/../x").is_none());
        assert!(github_urls("https://gitlab.com/acme/x").is_none() && github_urls("https://github.com/acme").is_none());
    }

    fn tar_gz(entries: &[(&str, Option<&[u8]>)], symlink: Option<(&str, &str)>) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (name, data) in entries {
            let mut header = tar::Header::new_gnu();
            match data {
                Some(data) => {
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_size(data.len() as u64);
                    header.set_mode(if name.contains("MacOS") { 0o755 } else { 0o644 });
                    header.set_cksum();
                    if name.contains("..") {
                        // The writer refuses such paths; a hostile archive has them anyway.
                        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
                        header.set_cksum();
                        builder.append(&header, *data).unwrap();
                    } else {
                        builder.append_data(&mut header, name, *data).unwrap();
                    }
                }
                None => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_size(0);
                    header.set_mode(0o755);
                    header.set_cksum();
                    builder.append_data(&mut header, name, &[][..]).unwrap();
                }
            }
        }
        if let Some((name, target)) = symlink {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            builder.append_link(&mut header, name, target).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn a_bundle_unpacks_whole_and_nothing_outside_it() {
        let dir = temp_dir("unpack");
        let archive = dir.join("WorkChat-1.0.0-macos.app.tar.gz");
        std::fs::write(
            &archive,
            tar_gz(
                &[
                    ("Work Chat.app/", None),
                    ("Work Chat.app/Contents/Info.plist", Some(b"plist")),
                    ("Work Chat.app/Contents/MacOS/work-chat", Some(b"binary")),
                ],
                None,
            ),
        )
        .unwrap();
        let into = dir.join(".Work Chat.app.update");
        unpack_bundle(&archive, &into).unwrap();
        assert_eq!(std::fs::read(into.join("Contents/MacOS/work-chat")).unwrap(), b"binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(into.join("Contents/MacOS/work-chat")).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "the program stays executable");
        }

        for (bad, why) in [
            (tar_gz(&[("Work Chat.app/../evil", Some(b"x"))], None), "a path above the app"),
            (tar_gz(&[("Work Chat.app/a", Some(b"x")), ("Other.app/b", Some(b"x"))], None), "two apps"),
            (tar_gz(&[("evil.sh", Some(b"x"))], None), "not an app"),
            (tar_gz(&[("Work Chat.app/", None)], Some(("Work Chat.app/link", "/etc"))), "a link"),
        ] {
            std::fs::write(&archive, bad).unwrap();
            let _ = std::fs::remove_dir_all(&into);
            assert!(unpack_bundle(&archive, &into).is_err(), "{why}");
        }
        assert!(!dir.join("evil").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_linux_program_comes_out_of_its_archive() {
        let dir = temp_dir("linux");
        let archive = dir.join("WorkChat-1.0.0-linux-x86_64.tar.gz");
        let tarball = tar_gz(
            &[
                ("WorkChat-1.0.0-linux-x86_64/share/applications/x.desktop", Some(b"x")),
                ("WorkChat-1.0.0-linux-x86_64/bin/work-chat", Some(b"program")),
            ],
            None,
        );
        std::fs::write(&archive, tarball).unwrap();
        unpack_executable(&archive, &dir.join("work-chat.new")).unwrap();
        assert_eq!(std::fs::read(dir.join("work-chat.new")).unwrap(), b"program");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn executables_are_replaced_in_place() {
        for aside in [false, true] {
            let dir = temp_dir(&format!("replace-{aside}"));
            let (installed, new, retired) =
                (dir.join("work-chat.exe"), dir.join("work-chat.exe.new"), dir.join("work-chat.exe.old"));
            std::fs::write(&installed, b"old").unwrap();
            std::fs::write(&new, b"new").unwrap();
            replace_file(&new, &installed, &retired, aside).unwrap();
            assert_eq!(std::fs::read(&installed).unwrap(), b"new");
            assert!(!new.exists());
            assert_eq!(retired.exists(), aside, "Windows keeps the old one aside until the next start");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundle_swaps_in_one_step() {
        let dir = temp_dir("swap");
        let (installed, staged) = (dir.join("Work Chat.app"), dir.join(".Work Chat.app.update"));
        std::fs::create_dir_all(installed.join("Contents")).unwrap();
        std::fs::write(installed.join("Contents/version"), b"old").unwrap();
        std::fs::create_dir_all(staged.join("Contents")).unwrap();
        std::fs::write(staged.join("Contents/version"), b"new").unwrap();
        let staged =
            Staged { new: staged, installed: Installed { path: installed.clone() }, version: Version::new(1, 0, 0) };
        staged.swap_in().unwrap();
        assert_eq!(std::fs::read(installed.join("Contents/version")).unwrap(), b"new");
        assert!(!staged.new.exists(), "the old version is deleted");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A staged update changed after it was checked is not installed.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_unsigned_bundle_is_never_swapped_in() {
        let dir = temp_dir("unsigned");
        let (installed, staged) = (dir.join("Work Chat.app"), dir.join(".Work Chat.app.update"));
        std::fs::create_dir_all(installed.join("Contents")).unwrap();
        std::fs::write(installed.join("Contents/version"), b"old").unwrap();
        std::fs::create_dir_all(staged.join("Contents")).unwrap();
        std::fs::write(staged.join("Contents/version"), b"tampered").unwrap();
        let staged =
            Staged { new: staged, installed: Installed { path: installed.clone() }, version: Version::new(1, 0, 0) };
        assert!(staged.apply().is_err());
        assert_eq!(std::fs::read(installed.join("Contents/version")).unwrap(), b"old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn where_the_app_lives_decides_how_it_updates() {
        let dir = temp_dir("locate");
        if cfg!(target_os = "macos") {
            let exe = dir.join("Work Chat.app/Contents/MacOS/work-chat");
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            assert_eq!(Installed::at(&exe).unwrap().path, dir.join("Work Chat.app"));
            assert_eq!(Installed::at(&exe).unwrap().staging(), dir.join(".Work Chat.app.update"));
            assert!(Installed::at(&dir.join("target/debug/work-chat")).is_err(), "not in a bundle");
            assert!(Installed::at(Path::new("/Volumes/Work Chat/Work Chat.app/Contents/MacOS/work-chat")).is_err());
        } else {
            let exe = dir.join("work-chat");
            assert_eq!(Installed::at(&exe).unwrap().staging(), dir.join("work-chat.new"));
        }
        assert!(
            Installed::at(Path::new("/nonexistent/Work Chat.app/Contents/MacOS/work-chat")).is_err(),
            "can't write there"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
