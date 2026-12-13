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
    store::{create_private_dir, create_private_temp, open_dir},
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
    /// possible for unencrypted media; encrypted media is downloaded whole
    /// and scaled here.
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
        let bytes = self.fetch_rendition(media, size).await?;
        if media.is_encrypted() && size != MediaSize::Original {
            return tokio::task::spawn_blocking(move || shrink(bytes, size)).await.context("scaling an image");
        }
        Ok(bytes)
    }

    async fn fetch_rendition(&self, media: &Media, size: MediaSize) -> Result<Vec<u8>> {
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
        let mut response = self.download(media, size).await?;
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

    /// Start a download straight from the homeserver, past the SDK's cache,
    /// for reading in chunks. Encrypted media arrives still encrypted.
    async fn download(&self, media: &Media, size: MediaSize) -> Result<reqwest::Response> {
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
        response.context("downloading media")
    }

    /// Decrypt a file into the private "opened files" folder, for the video
    /// player or another app that needs a path. The folder is wiped at
    /// start, sign-out and exit; until then, opening the file again reuses
    /// it. The download streams to disk, so a big video never sits whole
    /// in memory.
    pub async fn decrypt_to_private_file(&self, media: &Media, filename: &str) -> Result<PathBuf> {
        use tokio::io::AsyncWriteExt as _;
        let dir = open_dir()?.join(folder_name(media.uri()));
        let path = dir.join(sanitize(filename));
        if path.exists() {
            return Ok(path);
        }
        create_private_dir(&dir)?;
        let (part, file) = create_private_temp(&path)?;
        let downloaded = async {
            let mut response = self.download(media, MediaSize::Original).await?;
            let mut file = tokio::fs::File::from_std(file);
            while let Some(chunk) = response.chunk().await.context("downloading media")? {
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            anyhow::Ok(())
        }
        .await;
        let finished = tokio::task::spawn_blocking({
            let (ended, source, part, path) = (self.ended().clone(), media.source.clone(), part.clone(), path.clone());
            move || {
                downloaded?;
                // Under the session's end lock: once signed out (and the
                // folder wiped), nothing decrypted lands there again.
                let ended = crate::session::lock_ended(&ended);
                anyhow::ensure!(!*ended, "signed out");
                match &source {
                    MediaSource::Encrypted(file) => decrypt_file(&part, &path, file.as_ref().clone().into())?,
                    MediaSource::Plain(_) => std::fs::rename(&part, &path)?,
                }
                mark_downloaded(&path);
                Ok(())
            }
        })
        .await;
        std::fs::remove_file(&part).ok();
        finished.context("writing file for external app")??;
        Ok(path)
    }
}

/// Decrypt the file at `from` into a new private file at `to`. The
/// decryptor checks the file's hash at the end, so a tampered or cut-short
/// download leaves nothing at `to`.
fn decrypt_file(from: &Path, to: &Path, info: matrix_sdk_base::crypto::MediaEncryptionInfo) -> Result<()> {
    let mut encrypted = std::io::BufReader::new(std::fs::File::open(from)?);
    let (tmp, mut out) = create_private_temp(to)?;
    let decrypted = (|| {
        let mut reader = matrix_sdk_base::crypto::AttachmentDecryptor::new(&mut encrypted, info)?;
        std::io::copy(&mut reader, &mut out)?;
        out.sync_all()?;
        std::fs::rename(&tmp, to)?;
        anyhow::Ok(())
    })();
    if decrypted.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    decrypted.context("decrypting media")
}

/// Encrypted media has no server-side thumbnails, so a small rendition is
/// made here from the original: a preview then keeps a small picture
/// decoded in memory rather than a full-size photo. Only JPEG and PNG
/// photos are scaled (animations stay as they are); anything that can't
/// be is kept whole.
fn shrink(bytes: Vec<u8>, size: MediaSize) -> Vec<u8> {
    use image::{DynamicImage, ImageDecoder as _, ImageFormat, imageops::FilterType};
    let (width, height) = match size {
        MediaSize::Thumbnail { width, height } => (width, height),
        MediaSize::Square(side) => (side, side),
        MediaSize::Original => return bytes,
    };
    let big =
        imagesize::blob_size(&bytes).is_ok_and(|found| found.width.max(found.height) > width.max(height) as usize);
    if !big {
        return bytes;
    }
    let shrunk = (|| {
        let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?;
        anyhow::ensure!(matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png)), "not a photo");
        let mut decoder = reader.into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        let image = match size {
            MediaSize::Square(side) => image.resize_to_fill(side, side, FilterType::Triangle),
            _ => image.thumbnail(width, height),
        };
        let mut out = std::io::Cursor::new(Vec::new());
        if image.color().has_alpha() {
            image.write_to(&mut out, ImageFormat::Png)?;
        } else {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&image.to_rgb8())?;
        }
        anyhow::Ok(out.into_inner())
    })();
    shrunk.unwrap_or_else(|error| {
        tracing::debug!(%error, "kept an image at full size");
        bytes
    })
}

#[cfg(test)]
mod shrink_tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, height).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn big_photos_shrink_to_the_size_asked() {
        let small = shrink(jpeg(2000, 1000), MediaSize::Thumbnail { width: 800, height: 600 });
        let found = imagesize::blob_size(&small).unwrap();
        assert_eq!((found.width, found.height), (800, 400));
        let square = shrink(jpeg(2000, 1000), MediaSize::Square(96));
        let found = imagesize::blob_size(&square).unwrap();
        assert_eq!((found.width, found.height), (96, 96));
    }

    #[test]
    fn small_pictures_and_other_files_stay_as_they_are() {
        let photo = jpeg(300, 200);
        assert_eq!(shrink(photo.clone(), MediaSize::Thumbnail { width: 800, height: 600 }), photo);
        let gif = b"GIF89a\x00\x10\x00\x10".to_vec();
        assert_eq!(shrink(gif.clone(), MediaSize::Square(8)), gif);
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
