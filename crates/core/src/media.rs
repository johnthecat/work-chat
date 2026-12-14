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
        let dir = open_dir()?.join(folder_name(media.uri()));
        let path = dir.join(sanitize(filename));
        if path.exists() {
            return Ok(path);
        }
        create_private_dir(&dir)?;
        self.write_media(media, &path, Place::Replace, |_| {}).await.context("writing file for external app")?;
        Ok(path)
    }

    /// Save a received file at `to`, which the user picked in the system's
    /// save dialog: a file already there is replaced, as that dialog asked.
    pub async fn save_media(&self, media: &Media, to: &Path) -> Result<()> {
        self.write_media(media, to, Place::Replace, |_| {}).await.context("saving the file")
    }

    /// Download a received file into `dir` (the downloads folder) under its
    /// own name, or a numbered one (`name (1).pdf`) when another file has
    /// it; never over a file. `progress` hears the bytes received so far.
    pub async fn download_into(
        &self,
        media: &Media,
        filename: &str,
        dir: &Path,
        progress: impl Fn(u64) + Send + Sync,
    ) -> Result<PathBuf> {
        std::fs::create_dir_all(dir).context("making the downloads folder")?;
        let name = download_name(filename);
        let path = (0..MAX_COPIES)
            .map(|copy| dir.join(numbered(&name, copy)))
            .find(|path| std::fs::symlink_metadata(path).is_err())
            .context("too many files of this name in the downloads folder")?;
        self.write_media(media, &path, Place::New, progress).await.context("downloading the file")?;
        Ok(path)
    }

    /// Download `media` and write it, decrypted, to `to`. Streams to disk,
    /// so a big file never sits whole in memory; until it is all there and
    /// checked it is a hidden file beside `to`, removed if anything fails.
    async fn write_media(&self, media: &Media, to: &Path, place: Place, progress: impl Fn(u64) + Send) -> Result<()> {
        use tokio::io::AsyncWriteExt as _;
        let (part, file) = create_private_temp(to)?;
        let downloaded = async {
            let mut response = self.download(media, MediaSize::Original).await?;
            let mut file = tokio::fs::File::from_std(file);
            let mut received = 0;
            while let Some(chunk) = response.chunk().await.context("downloading media")? {
                file.write_all(&chunk).await?;
                received += chunk.len() as u64;
                progress(received);
            }
            file.flush().await?;
            anyhow::Ok(())
        }
        .await;
        let finished = tokio::task::spawn_blocking({
            let (ended, source, part, to) = (self.ended().clone(), media.source.clone(), part.clone(), to.to_owned());
            move || {
                downloaded?;
                // Under the session's end lock: once signed out (and the
                // private folder wiped), nothing decrypted lands again.
                let ended = crate::session::lock_ended(&ended);
                anyhow::ensure!(!*ended, "signed out");
                match &source {
                    MediaSource::Encrypted(file) => decrypt_file(&part, &to, file.as_ref().clone().into(), place)?,
                    MediaSource::Plain(_) => place.put(&part, &to)?,
                }
                mark_downloaded(&to);
                Ok(())
            }
        })
        .await;
        std::fs::remove_file(&part).ok();
        finished.context("writing the file")?
    }
}

/// How many numbered copies of a name the downloads folder is searched
/// for, and may get.
const MAX_COPIES: usize = 100;

/// Whether a finished file may replace one at its path.
#[derive(Clone, Copy)]
enum Place {
    Replace,
    /// Fail rather than replace a file that took the name meanwhile.
    New,
}

impl Place {
    /// Move the finished file `from` to `to`.
    fn put(self, from: &Path, to: &Path) -> std::io::Result<()> {
        match self {
            Self::Replace => std::fs::rename(from, to),
            // A hard link fails when the name is taken, which a rename
            // doesn't; some drives (FAT, network shares) have none.
            Self::New => match std::fs::hard_link(from, to) {
                Ok(()) => std::fs::remove_file(from),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(error),
                Err(_) if std::fs::symlink_metadata(to).is_ok() => Err(std::io::ErrorKind::AlreadyExists.into()),
                Err(_) => std::fs::rename(from, to),
            },
        }
    }
}

/// Decrypt the file at `from` into a new private file at `to`. The
/// decryptor checks the file's hash at the end, so a tampered or cut-short
/// download leaves nothing at `to`.
fn decrypt_file(
    from: &Path,
    to: &Path,
    info: matrix_sdk_base::crypto::MediaEncryptionInfo,
    place: Place,
) -> Result<()> {
    let mut encrypted = std::io::BufReader::new(std::fs::File::open(from)?);
    let (tmp, mut out) = create_private_temp(to)?;
    let decrypted = (|| {
        let mut reader = matrix_sdk_base::crypto::AttachmentDecryptor::new(&mut encrypted, info)?;
        std::io::copy(&mut reader, &mut out)?;
        out.sync_all()?;
        place.put(&tmp, to)?;
        anyhow::Ok(())
    })();
    if decrypted.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    decrypted.context("decrypting media")
}

/// The media cache: pictures, videos and files already shown, kept in the
/// encrypted store so they show again without downloading. Over its limit
/// (Settings → Storage), the media unused longest go, as do any unused for
/// 60 days, and any one over 20 MB is not kept (the SDK's defaults).
impl Session {
    /// How much room the media cache takes on disk, in bytes.
    pub async fn media_cache_size(&self) -> Result<u64> {
        media_cache_size(self.client()).await
    }

    /// Keep the media cache within `limit` bytes, freeing the room over it
    /// now.
    pub async fn limit_media_cache(&self, limit: Option<u64>) -> Result<()> {
        set_media_cache_limit(self.client(), limit).await?;
        self.client().media().clean().await?;
        Ok(())
    }

    /// Empty the media cache, but for media still being sent.
    pub async fn clear_media_cache(&self) -> Result<()> {
        clear_media_cache(self.client()).await
    }
}

async fn media_cache_size(client: &matrix_sdk::Client) -> Result<u64> {
    let store = client.media_store().lock().await?;
    Ok(store.get_size().await?.unwrap_or_default() as u64)
}

async fn clear_media_cache(client: &matrix_sdk::Client) -> Result<()> {
    let media = client.media();
    let policy = media.media_retention_policy().await?;
    // A cache allowed no room keeps nothing. (Media being sent is exempt
    // from the policy.)
    media.set_media_retention_policy(policy.with_max_cache_size(Some(0))).await?;
    let cleaned = media.clean().await;
    media.set_media_retention_policy(policy).await?;
    Ok(cleaned?)
}

/// Keep `client`'s media cache within `limit` bytes (`None`: no limit),
/// from now on. Without it, the SDK keeps every media it shows, forever.
pub(crate) async fn set_media_cache_limit(client: &matrix_sdk::Client, limit: Option<u64>) -> Result<()> {
    let policy = matrix_sdk::media::MediaRetentionPolicy::new().with_max_cache_size(limit);
    client.media().set_media_retention_policy(policy).await?;
    Ok(())
}

/// The copy of a received file already in `dir` (the downloads folder),
/// under its name or a numbered one: for an encrypted file, one whose
/// content is the same, checked against the hash its sender gave; for
/// another, one of the same size.
pub async fn find_download(media: &Media, filename: &str, size: Option<u64>, dir: &Path) -> Option<PathBuf> {
    let (source, name, dir) = (media.source.clone(), download_name(filename), dir.to_owned());
    let found = tokio::task::spawn_blocking(move || {
        (0..MAX_COPIES).map(|copy| dir.join(numbered(&name, copy))).find(|path| same_file(path, &source, size))
    });
    found.await.ok().flatten()
}

fn same_file(path: &Path, source: &MediaSource, size: Option<u64>) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    if !metadata.is_file() || size.is_some_and(|size| size != metadata.len()) {
        return false;
    }
    match source {
        MediaSource::Encrypted(file) => encrypts_to(path, file).unwrap_or(false),
        MediaSource::Plain(_) => size.is_some(),
    }
}

/// Whether the file at `path`, encrypted with `file`'s key, is the file
/// its sender uploaded: the hash of the result is the one the message
/// gives. AES-CTR, as Matrix attachments are encrypted.
fn encrypts_to(path: &Path, file: &matrix_sdk::ruma::events::room::EncryptedFile) -> Result<bool> {
    use aes::cipher::{KeyIvInit as _, StreamCipher as _};
    use matrix_sdk::ruma::events::room::{EncryptedFileHash, EncryptedFileHashAlgorithm, EncryptedFileInfo};
    use sha2::Digest as _;
    let EncryptedFileInfo::V2(info) = &file.info else { return Ok(false) };
    let Some(EncryptedFileHash::Sha256(expected)) = file.hashes.get(&EncryptedFileHashAlgorithm::Sha256) else {
        return Ok(false);
    };
    let mut cipher = ctr::Ctr128BE::<aes::Aes256>::new(info.k.as_inner().into(), info.iv.as_inner().into());
    let mut sha = sha2::Sha256::new();
    let mut input = std::fs::File::open(path)?;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut input, &mut buffer)?;
        if read == 0 {
            break;
        }
        cipher.apply_keystream(&mut buffer[..read]);
        sha.update(&buffer[..read]);
    }
    Ok(sha.finalize().as_slice() == expected.as_inner().as_slice())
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

/// A received file's name as it is saved in the downloads folder: as sent,
/// less what no system allows in a name (path separators, `:*?"<>|`,
/// control characters), leading dots (hidden files) and trailing dots or
/// spaces (Windows drops them), Windows device names (`CON`), and length
/// past 200 bytes, which leaves room for a ` (12)` and the folder.
pub fn download_name(name: &str) -> String {
    const MAX_BYTES: usize = 200;
    let cleaned: String =
        name.chars()
            .map(|c| {
                if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
    let cleaned = cleaned.trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']);
    let (stem, extension) = split_extension(cleaned);
    let extension = if extension.len() > 16 { "" } else { extension };
    let mut stem = stem.to_owned();
    if stem.len() + extension.len() > MAX_BYTES {
        while stem.len() + extension.len() > MAX_BYTES {
            stem.pop();
        }
        stem.truncate(stem.trim_end_matches(['.', ' ']).len());
    }
    let name = if stem.is_empty() { "file".to_owned() + extension } else { stem + extension };
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit());
    if device { format!("_{name}") } else { name }
}

/// `report.pdf` as `("report", ".pdf")`; a name with no extension, or
/// only one (`.bashrc`), has none.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// The `copy`th name for a file in a folder: the name itself, then
/// `report (1).pdf`, `report (2).pdf`, as browsers name them.
fn numbered(name: &str, copy: usize) -> String {
    if copy == 0 {
        return name.to_owned();
    }
    let (stem, extension) = split_extension(name);
    format!("{stem} ({copy}){extension}")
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
    use super::{clear_media_cache, media_cache_size, set_media_cache_limit};
    use super::{download_name, folder_name, numbered, opens_safely, sanitize};

    #[test]
    fn downloaded_files_keep_their_names_less_what_systems_refuse() {
        assert_eq!(download_name("Quarterly report (final).pdf"), "Quarterly report (final).pdf");
        assert_eq!(download_name("Отчёт 2026.xlsx"), "Отчёт 2026.xlsx");
        assert_eq!(download_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(download_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(download_name(".hidden"), "hidden");
        assert_eq!(download_name("notes. "), "notes");
        assert_eq!(download_name(""), "file");
        assert_eq!(download_name("CON.txt"), "_CON.txt");
        assert_eq!(download_name("line\nbreak.txt"), "line_break.txt");
        let long = format!("{}.pdf", "é".repeat(300));
        let cut = download_name(&long);
        assert!(cut.len() <= 200 && cut.ends_with("é.pdf"), "{cut}");
    }

    #[tokio::test]
    async fn clearing_the_media_cache_empties_it_and_keeps_its_limit() {
        use matrix_sdk::{
            media::{MediaFormat, MediaRequestParameters},
            ruma::events::room::MediaSource,
            test_utils::client::MockClientBuilder,
        };
        use matrix_sdk_base::media::store::IgnoreMediaRetentionPolicy;

        let dir = std::env::temp_dir().join(format!("work-chat-cache-test-{}", std::process::id()));
        let store = dir.clone();
        let client = MockClientBuilder::new(None).on_builder(|b| b.sqlite_store(store, None)).build().await;
        set_media_cache_limit(&client, Some(1 << 30)).await.unwrap();
        let request = |n: u32| MediaRequestParameters {
            source: MediaSource::Plain(format!("mxc://acme.test/{n}").into()),
            format: MediaFormat::File,
        };
        for n in 0..8 {
            let store = client.media_store().lock().await.unwrap();
            store.add_media_content(&request(n), vec![7; 1 << 20], IgnoreMediaRetentionPolicy::No).await.unwrap();
        }
        let full = media_cache_size(&client).await.unwrap();
        assert!(full >= 8 << 20, "{full} bytes kept");

        clear_media_cache(&client).await.unwrap();

        let store = client.media_store().lock().await.unwrap();
        for n in 0..8 {
            assert_eq!(store.get_media_content(&request(n)).await.unwrap(), None);
        }
        drop(store);
        let cleared = media_cache_size(&client).await.unwrap();
        assert!(cleared < full / 4, "{full} bytes before, {cleared} after");
        let limit = client.media().media_retention_policy().await.unwrap().max_cache_size;
        assert_eq!(limit, Some(1 << 30));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn copies_are_numbered_before_the_extension() {
        assert_eq!(numbered("report.pdf", 0), "report.pdf");
        assert_eq!(numbered("report.pdf", 2), "report (2).pdf");
        assert_eq!(numbered("Makefile", 1), "Makefile (1)");
        assert_eq!(numbered("archive.tar.gz", 1), "archive.tar (1).gz");
    }

    #[test]
    fn a_file_matches_the_encrypted_upload_it_came_from() {
        use std::io::Read as _;
        let dir = std::env::temp_dir().join(format!("work-chat-match-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = b"Acme quarterly numbers".repeat(5000);
        let mut source = std::io::Cursor::new(plain.clone());
        let mut encryptor = matrix_sdk_base::crypto::AttachmentEncryptor::new(&mut source);
        let mut encrypted = Vec::new();
        encryptor.read_to_end(&mut encrypted).unwrap();
        let info = encryptor.finish();
        let file = matrix_sdk::ruma::events::room::EncryptedFile::new(
            matrix_sdk::ruma::owned_mxc_uri!("mxc://acme.test/abc"),
            info.encryption_info,
            info.hashes,
        );
        let same = dir.join("same.txt");
        std::fs::write(&same, &plain).unwrap();
        assert!(super::encrypts_to(&same, &file).unwrap());
        let other = dir.join("other.txt");
        let mut changed = plain.clone();
        changed[100] ^= 1;
        std::fs::write(&other, &changed).unwrap();
        assert!(!super::encrypts_to(&other, &file).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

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
