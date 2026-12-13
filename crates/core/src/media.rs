//! Downloading media. Bytes are decrypted in memory; the SDK's own media
//! cache lives inside the encrypted store.

use std::{
    hash::Hash,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use matrix_sdk::{
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{OwnedMxcUri, UInt, api::client::media::get_content_thumbnail::v3::Method, events::room::MediaSource},
};

use crate::{
    Session,
    store::{create_private_dir, open_dir, write_private},
};

/// A piece of media on the homeserver, possibly end-to-end encrypted.
#[derive(Clone, Debug)]
pub struct Media {
    source: MediaSource,
}

impl Media {
    pub(crate) fn new(source: MediaSource) -> Self {
        Self { source }
    }

    pub(crate) fn from_mxc(uri: OwnedMxcUri) -> Self {
        Self { source: MediaSource::Plain(uri) }
    }

    /// The `mxc://` URI; stable and unique, so usable as a cache key.
    pub fn uri(&self) -> &str {
        match &self.source {
            MediaSource::Plain(uri) => uri.as_str(),
            MediaSource::Encrypted(file) => file.url.as_str(),
        }
    }

    /// End-to-end encrypted: its server can't make thumbnails of it.
    pub fn is_encrypted(&self) -> bool {
        matches!(self.source, MediaSource::Encrypted(_))
    }
}

impl PartialEq for Media {
    fn eq(&self, other: &Self) -> bool {
        self.uri() == other.uri()
    }
}
impl Eq for Media {}
impl Hash for Media {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.uri().hash(state);
    }
}

/// Which rendition to download.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaSize {
    /// A server-side thumbnail scaled to fit these pixel dimensions. Only
    /// possible for unencrypted media; encrypted media falls back to the
    /// original file.
    Thumbnail {
        width: u32,
        height: u32,
    },
    /// A square server-side thumbnail cropped from the middle, for round
    /// avatars: a scaled portrait photo would overflow its circle.
    Square(u32),
    Original,
}

impl Session {
    /// Download (and decrypt) media into memory.
    pub async fn fetch_media(&self, media: &Media, size: MediaSize) -> Result<Vec<u8>> {
        let format = match (size, &media.source) {
            (MediaSize::Thumbnail { width, height }, MediaSource::Plain(_)) => {
                MediaFormat::Thumbnail(MediaThumbnailSettings::new(UInt::from(width), UInt::from(height)))
            }
            (MediaSize::Square(side), MediaSource::Plain(_)) => MediaFormat::Thumbnail(
                MediaThumbnailSettings::with_method(Method::Crop, UInt::from(side), UInt::from(side)),
            ),
            _ => MediaFormat::File,
        };
        let request = MediaRequestParameters { source: media.source.clone(), format };
        self.client().media().get_media_content(&request, true).await.context("downloading media")
    }

    /// Like [`Self::fetch_media`], but the download stops once it is over
    /// `max` bytes, whatever size its sender gave; not cached. For files
    /// someone else picks, such as an AI agent.
    pub async fn fetch_media_at_most(&self, media: &Media, size: MediaSize, max: usize) -> Result<Vec<u8>> {
        let client = self.client();
        let uri = match &media.source {
            MediaSource::Plain(uri) => uri,
            MediaSource::Encrypted(file) => &file.url,
        };
        let (server, id) = uri.parts().context("not a valid media address")?;
        let thumbnail = match (size, &media.source) {
            (MediaSize::Thumbnail { width, height }, MediaSource::Plain(_)) => Some((width, height, "scale")),
            (MediaSize::Square(side), MediaSource::Plain(_)) => Some((side, side, "crop")),
            _ => None,
        };
        let mut url = client.homeserver();
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("the homeserver's address can't have a path"))?
            .pop_if_empty()
            .extend(["_matrix", "client", "v1", "media"])
            .push(if thumbnail.is_some() { "thumbnail" } else { "download" })
            .extend([server.as_str(), id]);
        if let Some((width, height, method)) = thumbnail {
            url.query_pairs_mut()
                .append_pair("width", &width.to_string())
                .append_pair("height", &height.to_string())
                .append_pair("method", method);
        }
        let mut response = None;
        for retry in [false, true] {
            let token = client.access_token().context("not signed in")?;
            let reply = client.http_client().raw().get(url.clone()).bearer_auth(token).send().await;
            let reply = reply.context("downloading media")?;
            if reply.status() == reqwest::StatusCode::UNAUTHORIZED && !retry {
                // The token may have just expired: once more with a new one.
                client.refresh_access_token().await.ok();
                continue;
            }
            response = Some(reply.error_for_status().context("downloading media")?);
            break;
        }
        let mut response = response.context("downloading media")?;
        let too_big = || anyhow::anyhow!("the file is over {max} bytes");
        if response.content_length().is_some_and(|length| length > max as u64) {
            return Err(too_big());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.context("downloading media")? {
            if bytes.len() + chunk.len() > max {
                return Err(too_big());
            }
            bytes.extend_from_slice(&chunk);
        }
        let MediaSource::Encrypted(file) = &media.source else { return Ok(bytes) };
        let mut decrypted = Vec::with_capacity(bytes.len());
        let mut encrypted = std::io::Cursor::new(bytes);
        let mut reader =
            matrix_sdk_base::crypto::AttachmentDecryptor::new(&mut encrypted, file.as_ref().clone().into())
                .context("decrypting media")?;
        std::io::Read::read_to_end(&mut reader, &mut decrypted).context("decrypting media")?;
        Ok(decrypted)
    }

    /// Decrypt a file into the private "opened files" folder, for the video
    /// player or another app that needs a path. The folder is wiped at
    /// start, sign-out and exit.
    pub async fn decrypt_to_private_file(&self, media: &Media, filename: &str) -> Result<PathBuf> {
        let bytes = self.fetch_media(media, MediaSize::Original).await?;
        // Written under the session's end lock: once signed out (and the
        // folder wiped), nothing decrypted lands there again.
        let ended = crate::session::lock_ended(self.ended());
        anyhow::ensure!(!*ended, "signed out");
        let dir = open_dir()?.join(folder_name(media.uri()));
        create_private_dir(&dir)?;
        let path = dir.join(sanitize(filename));
        write_private(&path, &bytes).context("writing file for external app")?;
        mark_downloaded(&path);
        drop(ended);
        Ok(path)
    }
}

/// Whether a received file of this name is a plain document or media type
/// that its default app only displays. Anything else (programs, scripts,
/// shortcuts, installers, web pages, macro-enabled documents, archives,
/// unknown types) could run code when opened, so the user is asked first.
pub fn opens_safely(filename: &str) -> bool {
    const SAFE: &[&str] = &[
        // Documents
        "pdf", "txt", "md", "csv", "log", "rtf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp",
        //
        // Images
        "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "bmp", "tif", "tiff", //
        // Video and audio
        "mp4", "m4v", "mov", "webm", "mkv", "avi", "mp3", "m4a", "aac", "ogg", "oga", "opus", "wav", "flac",
    ];
    // iWork documents; elsewhere `.key` is as likely a private key or anything.
    const SAFE_ON_MAC: &[&str] = &["pages", "numbers", "key"];
    let Some((_, extension)) = filename.rsplit_once('.') else { return false };
    let extension = extension.to_ascii_lowercase();
    SAFE.contains(&extension.as_str()) || (cfg!(target_os = "macos") && SAFE_ON_MAC.contains(&extension.as_str()))
}

/// Tag a file as coming from the internet, so the OS applies its usual
/// checks (Gatekeeper, SmartScreen) if the user opens it anyway.
fn mark_downloaded(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or_default(|d| d.as_secs());
        let value = format!("0081;{secs:x};Work Chat;");
        let (Ok(path), Ok(name)) =
            (std::ffi::CString::new(path.as_os_str().as_bytes()), std::ffi::CString::new("com.apple.quarantine"))
        else {
            return;
        };
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let result = unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
        if result != 0 {
            tracing::warn!("could not mark an opened file as downloaded: {}", std::io::Error::last_os_error().kind());
        }
    }
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(error) = std::fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            tracing::warn!("could not mark an opened file as downloaded: {}", error.kind());
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// A short folder name for a file's media: a hash of its URI, so paths stay
/// well inside Windows' 260 characters.
fn folder_name(uri: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(uri.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// A file name that is valid everywhere: letters, digits, `.`, `-` and `_`
/// only (ASCII digits: Windows reads `COM¹` as a device), no leading or
/// trailing dot, not a Windows device name, at most 120 characters.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_alphabetic() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let trimmed: String = cleaned.trim_matches('.').chars().take(120).collect();
    let trimmed = trimmed.trim_end_matches('.');
    if trimmed.is_empty() {
        return "file".to_owned();
    }
    let stem = trimmed.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if device { format!("_{trimmed}") } else { trimmed.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::{folder_name, opens_safely, sanitize};

    #[test]
    fn file_names_are_valid_everywhere() {
        assert_eq!(sanitize("Report (final).pdf"), "Report__final_.pdf");
        assert_eq!(sanitize("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize("..."), "file");
        assert_eq!(sanitize("notes."), "notes");
        assert_eq!(sanitize("CON.txt"), "_CON.txt");
        assert_eq!(sanitize("nul"), "_nul");
        assert_eq!(sanitize("com1.log"), "_com1.log");
        assert_eq!(sanitize("COM\u{b9}.log"), "COM_.log");
        assert_eq!(sanitize("console.txt"), "console.txt");
        assert_eq!(sanitize("Отчёт.pdf"), "Отчёт.pdf");
        assert_eq!(sanitize(&"a".repeat(300)).len(), 120);
    }

    #[test]
    fn media_folders_are_short_and_distinct() {
        let a = folder_name("mxc://example.org/abc");
        assert_eq!(a.len(), 16);
        assert_ne!(a, folder_name("mxc://example.org/abd"));
    }

    #[test]
    fn only_plain_types_open_without_asking() {
        for name in ["report.pdf", "Photo.JPG", "clip.mp4", "notes.txt"] {
            assert!(opens_safely(name), "{name}");
        }
        for name in
            ["setup.exe", "clip.js", "a.hta", "run.bat", "link.lnk", "x.command", "page.html", "a.docm", "noext", "pdf"]
        {
            assert!(!opens_safely(name), "{name}");
        }
    }
}
