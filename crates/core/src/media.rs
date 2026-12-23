//! Downloading media. Bytes are decrypted in memory; the SDK's own media
//! cache lives inside the encrypted store.

use std::{
    hash::Hash,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result};
use matrix_sdk::{
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{MxcUri, OwnedMxcUri, api::client::media::get_content_thumbnail::v3::Method, events::room::MediaSource},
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
        self.mxc().as_str()
    }

    fn mxc(&self) -> &MxcUri {
        match &self.source {
            MediaSource::Plain(uri) => uri,
            MediaSource::Encrypted(file) => &file.url,
        }
    }

    /// The server-side thumbnail `size` asks for: none of encrypted media,
    /// which the server can't see, nor of the original.
    fn thumbnail(&self, size: MediaSize) -> Option<(u32, u32, Method)> {
        match (size, &self.source) {
            (MediaSize::Thumbnail { width, height }, MediaSource::Plain(_)) => Some((width, height, Method::Scale)),
            (MediaSize::Square(side), MediaSource::Plain(_)) => Some((side, side, Method::Crop)),
            _ => None,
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

/// How far a download into memory got, to look at while it runs. Clones
/// share it.
#[derive(Clone, Debug, Default)]
pub struct Progress(matrix_sdk::SharedObservable<matrix_sdk::TransmissionProgress>);

impl Progress {
    /// The part received, 0 to 1; `None` before the first of it, or when
    /// the server didn't say how much there is.
    pub fn fraction(&self) -> Option<f32> {
        let progress = self.0.get();
        (progress.current > 0 && progress.total > 0)
            .then(|| (progress.current as f64 / progress.total as f64).min(1.) as f32)
    }
}

impl Session {
    /// Download (and decrypt) media into memory.
    pub async fn fetch_media(&self, media: &Media, size: MediaSize) -> Result<Vec<u8>> {
        self.fetch_media_with_progress(media, size, Progress::default()).await
    }

    /// [`Self::fetch_media`], telling `progress` how far the download got.
    pub async fn fetch_media_with_progress(
        &self,
        media: &Media,
        size: MediaSize,
        progress: Progress,
    ) -> Result<Vec<u8>> {
        let bytes = self.fetch_rendition(media, size, progress).await?;
        if media.is_encrypted() && size != MediaSize::Original {
            return tokio::task::spawn_blocking(move || shrink(bytes, size)).await.context("scaling an image");
        }
        Ok(bytes)
    }

    async fn fetch_rendition(&self, media: &Media, size: MediaSize, progress: Progress) -> Result<Vec<u8>> {
        let format = media.thumbnail(size).map_or(MediaFormat::File, |(width, height, method)| {
            MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(method, width.into(), height.into()))
        });
        let request = MediaRequestParameters { source: media.source.clone(), format };
        self.client()
            .media()
            .get_media_content(&request, true)
            .with_recv_progress_observable(progress.0)
            .await
            .context("downloading media")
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
        while let Some(chunk) = next_chunk(&mut response).await? {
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
    /// Read the body with [`next_chunk`]: the request's own time limit is
    /// [`DOWNLOAD_TIME`], long enough for a big file on a slow line.
    async fn download(&self, media: &Media, size: MediaSize) -> Result<reqwest::Response> {
        let client = self.client();
        let (server, id) = media.mxc().parts().context("not a valid media address")?;
        let thumbnail = media.thumbnail(size);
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
                .append_pair("method", method.as_str());
        }
        let send = async || {
            let token = client.access_token().context("not signed in")?;
            // The answer's head must come within the stall limit too: the
            // long limit is for the body, which `next_chunk` watches.
            let send = client.http_client().raw().get(url.clone()).bearer_auth(token).timeout(DOWNLOAD_TIME).send();
            tokio::time::timeout(DOWNLOAD_STALL, send)
                .await
                .context("the server didn't answer")?
                .context("downloading media")
        };
        let mut response = send().await?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            // The token may have just expired: once more with a new one.
            client.refresh_access_token().await.ok();
            response = send().await?;
        }
        response.error_for_status().context("downloading media")
    }

    /// Decrypt a picture or video into the private "opened files" folder,
    /// for the video player, the clipboard or another app that needs a path.
    /// The folder is wiped at start, sign-out and exit; until then, opening
    /// it again reuses the file. The download streams to disk, so a big
    /// video never sits whole in memory. The file is named for what it
    /// holds, never for the name its sender gave it, and anything but a
    /// picture or video is refused. A "video" sent as `report.doc` can't be
    /// handed to a word processor this way.
    pub async fn decrypt_media_to_private_file(&self, media: &Media) -> Result<PathBuf> {
        self.decrypt_media_into(open_dir()?.join(folder_name(media.uri())), media).await
    }

    /// A video for the built-in player: from the media cache, in memory, if
    /// it is there; else downloaded and decrypted into a folder of the
    /// player's own as it arrives, for playing while it does, and put in
    /// the cache once it is all there and checked. The player deletes the
    /// folder when it is done with it. A copy on the clipboard, or one
    /// opened in another app, is never in it.
    ///
    /// Only a video the player can play is written past its first bytes.
    /// An encrypted file's hash covers all of it, so what plays before the
    /// end is not yet checked: a failed check ends the stream with an error
    /// and deletes the file. Dropping the stream stops the download.
    pub async fn stream_media_for_player(&self, media: &Media) -> Result<MediaStream> {
        let request = MediaRequestParameters { source: media.source.clone(), format: MediaFormat::File };
        if let Some(video) = self.client().media().get_cached_media_content(&request).await? {
            return MediaStream::cached(video);
        }
        let dir = open_dir()?.join("player").join(folder_name(media.uri()));
        create_private_dir(&dir)?;
        let mut response = self.download(media, MediaSize::Original).await?;
        let state = Arc::new(Mutex::new(StreamState { total: response.content_length(), ..StreamState::default() }));
        let (path, file) = {
            // Under the session's end lock: once signed out (and the
            // private folder wiped), nothing decrypted lands again.
            let ended = crate::session::lock_ended(self.ended());
            anyhow::ensure!(!*ended, "signed out");
            create_private_temp(&dir.join("media")).context("writing the video for the player")?
        };
        let (chunks, received) = tokio::sync::mpsc::channel(16);
        let download = tokio::spawn(async move {
            let last = loop {
                match next_chunk(&mut response).await {
                    Ok(Some(data)) => {
                        if chunks.send(Chunk::Data(data)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => break Chunk::End,
                    Err(error) => break Chunk::Failed(format!("{error:#}")),
                }
            };
            chunks.send(last).await.ok();
        });
        let written = tokio::task::spawn_blocking({
            let (state, path, source) = (state.clone(), path.clone(), media.source.clone());
            move || {
                let written =
                    write_stream(Received { chunks: received, data: Default::default() }, file, &source, &state);
                if written.is_err() {
                    std::fs::remove_file(&path).ok();
                }
                let mut state = lock(&state);
                state.total = written.is_ok().then_some(state.written).or(state.total);
                state.end = Some(written.as_ref().map(drop).map_err(|error| format!("{error:#}")));
                written.is_ok().then_some(state.written)
            }
        });
        let (client, path_to_cache) = (self.client().clone(), path.clone());
        tokio::spawn(async move {
            if let Ok(Some(size)) = written.await
                && let Err(error) = cache_video(&client, &request, &path_to_cache, size).await
            {
                tracing::warn!("could not keep the video in the media cache: {error:#}");
            }
        });
        let source = Source::File { path, file: Mutex::default() };
        Ok(MediaStream { source, state, download: Some(download.abort_handle()) })
    }

    async fn decrypt_media_into(&self, dir: PathBuf, media: &Media) -> Result<PathBuf> {
        if let Some(existing) = MediaKind::ALL.iter().map(|kind| dir.join(kind.file_name())).find(|path| path.exists())
        {
            return Ok(existing);
        }
        create_private_dir(&dir)?;
        let raw = dir.join("media");
        self.write_media(media, &raw, Place::Replace, |_| {}).await.context("writing file for external app")?;
        let kind = std::fs::File::open(&raw).and_then(|file| {
            let mut head = Vec::with_capacity(MediaKind::HEAD);
            std::io::Read::read_to_end(&mut std::io::Read::take(file, MediaKind::HEAD as u64), &mut head)?;
            Ok(MediaKind::sniff(&head))
        });
        match kind {
            Ok(Some(kind)) => {
                let path = dir.join(kind.file_name());
                std::fs::rename(&raw, &path).context("naming the decrypted file")?;
                Ok(path)
            }
            other => {
                std::fs::remove_file(&raw).ok();
                other.context("reading the decrypted file")?;
                anyhow::bail!("the file is not a picture or video")
            }
        }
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
            while let Some(chunk) = next_chunk(&mut response).await? {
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
                anyhow::ensure!(!*crate::session::lock_ended(&ended), "signed out");
                // Decrypting a big file takes a while: not under the
                // session's end lock, which token saves and sign-out wait on.
                let decrypted = match &source {
                    MediaSource::Encrypted(file) => Some(decrypt_file(&part, &to, file.as_ref().clone().into())?),
                    MediaSource::Plain(_) => None,
                };
                let ready = decrypted.as_deref().unwrap_or(&part);
                // Only putting it in place is: once signed out (and the
                // private folder wiped), nothing decrypted lands again.
                let placed = {
                    let ended = crate::session::lock_ended(&ended);
                    if *ended { Err(anyhow::anyhow!("signed out")) } else { place.put(ready, &to).map_err(Into::into) }
                };
                if let (Err(_), Some(decrypted)) = (&placed, &decrypted) {
                    std::fs::remove_file(decrypted).ok();
                }
                placed?;
                mark_downloaded(&to);
                Ok(())
            }
        })
        .await;
        std::fs::remove_file(&part).ok();
        finished.context("writing the file")?
    }
}

/// The longest one media download may take. The SDK's HTTP client allows
/// any request 30 seconds in all, body included, which no big file on an
/// ordinary line meets; this replaces it for media.
const DOWNLOAD_TIME: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// The longest a download may go without receiving anything before it is
/// given up as stalled.
const DOWNLOAD_STALL: std::time::Duration = std::time::Duration::from_secs(60);

/// The next piece of a media download, or an error once nothing has come for
/// [`DOWNLOAD_STALL`].
async fn next_chunk(response: &mut reqwest::Response) -> Result<Option<matrix_sdk::bytes::Bytes>> {
    tokio::time::timeout(DOWNLOAD_STALL, response.chunk())
        .await
        .context("the download stalled")?
        .context("downloading media")
}

/// Put a streamed video, all there and checked, in the media cache: read
/// whole, as the SDK keeps media, unless it is over the cache's limit for
/// one file. The player may have deleted it already: then it isn't kept.
async fn cache_video(
    client: &matrix_sdk::Client,
    request: &MediaRequestParameters,
    path: &Path,
    size: u64,
) -> Result<()> {
    let limit = client.media().media_retention_policy().await?.computed_max_file_size();
    if limit.is_some_and(|limit| size > limit) {
        return Ok(());
    }
    let Ok(video) = tokio::fs::read(path).await else { return Ok(()) };
    let store = client.media_store().lock().await?;
    store.add_media_content(request, video, matrix_sdk_base::media::store::IgnoreMediaRetentionPolicy::No).await?;
    Ok(())
}

/// A video for the player ([`Session::stream_media_for_player`]):
/// decrypting into the player's private folder as it downloads, or whole
/// from the media cache. Dropping it stops the download.
pub struct MediaStream {
    source: Source,
    state: Arc<Mutex<StreamState>>,
    download: Option<tokio::task::AbortHandle>,
}

enum Source {
    File { path: PathBuf, file: Mutex<Option<std::fs::File>> },
    Memory(Vec<u8>),
}

/// How far a [`MediaStream`] got.
#[derive(Clone, Debug, Default)]
pub struct StreamState {
    /// Decrypted bytes in the file, from its start.
    pub written: u64,
    /// The whole video's size: as the server said, or once it is all there.
    pub total: Option<u64>,
    /// Its type identifier (UTI), once its first bytes show a video the
    /// player plays.
    pub video_type: Option<&'static str>,
    /// Set when it ends: all there and checked, or why not.
    pub end: Option<Result<(), String>>,
}

impl MediaStream {
    /// A video from the media cache, all there: refused unless it is one
    /// the player plays.
    fn cached(video: Vec<u8>) -> Result<Self> {
        let head = &video[..video.len().min(MediaKind::HEAD)];
        let kind = MediaKind::sniff(head).and_then(MediaKind::video_type);
        let video_type = Some(kind.context("not a video the player can play")?);
        let size = Some(video.len() as u64);
        let state = StreamState { written: video.len() as u64, total: size, video_type, end: Some(Ok(())) };
        Ok(Self { source: Source::Memory(video), state: Arc::new(Mutex::new(state)), download: None })
    }

    /// The decrypted file, growing from its start; none for a video from
    /// the media cache, which stays in memory.
    pub fn path(&self) -> Option<&Path> {
        match &self.source {
            Source::File { path, .. } => Some(path),
            Source::Memory(_) => None,
        }
    }

    pub fn state(&self) -> StreamState {
        lock(&self.state).clone()
    }

    /// Fill `bytes` from `offset`, within what [`StreamState::written`] says is there.
    pub fn read_at(&self, bytes: &mut [u8], offset: u64) -> std::io::Result<()> {
        match &self.source {
            Source::File { path, file } => {
                use std::io::{Read as _, Seek as _};
                let mut file = file.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let file = match &mut *file {
                    Some(file) => file,
                    none => none.insert(std::fs::File::open(path)?),
                };
                file.seek(std::io::SeekFrom::Start(offset))?;
                file.read_exact(bytes)
            }
            Source::Memory(video) => {
                let start = usize::try_from(offset).ok().filter(|start| start + bytes.len() <= video.len());
                let start = start.ok_or(std::io::ErrorKind::UnexpectedEof)?;
                bytes.copy_from_slice(&video[start..start + bytes.len()]);
                Ok(())
            }
        }
    }
}

impl Drop for MediaStream {
    fn drop(&mut self) {
        if let Some(download) = &self.download {
            download.abort();
        }
    }
}

fn lock(state: &Mutex<StreamState>) -> std::sync::MutexGuard<'_, StreamState> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the download hands the decrypting thread.
enum Chunk {
    Data(matrix_sdk::bytes::Bytes),
    End,
    Failed(String),
}

/// The download as a blocking reader, for the SDK's decryptor: it waits
/// for each chunk, and fails, never ends, if the download stopped short.
struct Received {
    chunks: tokio::sync::mpsc::Receiver<Chunk>,
    data: matrix_sdk::bytes::Bytes,
}

impl std::io::Read for Received {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.data.is_empty() {
            match self.chunks.blocking_recv() {
                Some(Chunk::Data(data)) => self.data = data,
                Some(Chunk::End) => return Ok(0),
                Some(Chunk::Failed(error)) => return Err(std::io::Error::other(error)),
                None => return Err(std::io::Error::other("the download stopped")),
            }
        }
        let n = out.len().min(self.data.len());
        out[..n].copy_from_slice(&self.data.split_to(n));
        Ok(n)
    }
}

/// Decrypt `from` into `to` as it comes, counting what is written in
/// `state`; refused at its first bytes unless they show a video the player
/// plays. Encrypted media fails at its end if its hash doesn't match.
fn write_stream(
    mut from: impl std::io::Read,
    mut to: std::fs::File,
    source: &MediaSource,
    state: &Mutex<StreamState>,
) -> Result<()> {
    use std::io::{Read as _, Write as _};
    let mut reader: Box<dyn std::io::Read + '_> = match source {
        MediaSource::Encrypted(file) => {
            Box::new(matrix_sdk_base::crypto::AttachmentDecryptor::new(&mut from, file.as_ref().clone().into())?)
        }
        MediaSource::Plain(_) => Box::new(&mut from),
    };
    // Kept back until they show a video the player plays.
    let mut head = Vec::with_capacity(MediaKind::HEAD);
    let mut sniffed = false;
    let mut buffer = vec![0; 64 << 10];
    loop {
        let read = reader.read(&mut buffer).context("decrypting the video")?;
        let mut chunk = &buffer[..read];
        if !sniffed {
            head.extend_from_slice(chunk);
            if head.len() < MediaKind::HEAD && read > 0 {
                continue;
            }
            let kind = MediaKind::sniff(&head[..head.len().min(MediaKind::HEAD)]).and_then(MediaKind::video_type);
            lock(state).video_type = Some(kind.context("not a video the player can play")?);
            sniffed = true;
            chunk = &head;
        }
        // Written before it is counted: the player never reads past the file.
        to.write_all(chunk)?;
        lock(state).written += chunk.len() as u64;
        if read == 0 {
            return Ok(());
        }
    }
}

/// What a decrypted picture or video holds, read from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaKind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Heic,
    Bmp,
    Tiff,
    Avif,
    Mp4,
    QuickTime,
    ThreeGp,
    Matroska,
    WebM,
    Avi,
    Asf,
    Mpeg,
    MpegTs,
    Ogg,
}

impl MediaKind {
    const ALL: [Self; 18] = [
        Self::Png,
        Self::Jpeg,
        Self::Gif,
        Self::Webp,
        Self::Heic,
        Self::Bmp,
        Self::Tiff,
        Self::Avif,
        Self::Mp4,
        Self::QuickTime,
        Self::ThreeGp,
        Self::Matroska,
        Self::WebM,
        Self::Avi,
        Self::Asf,
        Self::Mpeg,
        Self::MpegTs,
        Self::Ogg,
    ];

    /// How much of a file [`Self::sniff`] reads: a transport stream shows
    /// itself by its second packet, 188 bytes in, and a Matroska file its
    /// kind within its header.
    const HEAD: usize = 512;

    fn sniff(head: &[u8]) -> Option<Self> {
        const TS_PACKET: usize = 188;
        Some(match head {
            // Matroska, or WebM: its header names the kind ("doctype").
            [0x1a, 0x45, 0xdf, 0xa3, rest @ ..] if rest.windows(4).take(64).any(|w| w == b"webm") => Self::WebM,
            [0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, ..] => Self::Asf,
            // An MPEG program stream: a pack header, or a sequence header.
            [0, 0, 1, 0xba | 0xb3, ..] => Self::Mpeg,
            [0x47, ..] if head.get(TS_PACKET) == Some(&0x47) => Self::MpegTs,
            [b'O', b'g', b'g', b'S', ..] => Self::Ogg,
            [0x89, b'P', b'N', b'G', ..] => Self::Png,
            [0xff, 0xd8, 0xff, ..] => Self::Jpeg,
            [b'G', b'I', b'F', b'8', ..] => Self::Gif,
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Self::Webp,
            [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', b' ', ..] => Self::Avi,
            [b'B', b'M', ..] => Self::Bmp,
            [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => Self::Tiff,
            [0x1a, 0x45, 0xdf, 0xa3, ..] => Self::Matroska,
            // ISO base media (MP4, QuickTime, HEIF): a box size, then "ftyp"
            // and the major brand.
            [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] if brand.len() >= 4 => match &brand[..4] {
                b"qt  " => Self::QuickTime,
                b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"mif1" | b"msf1" => Self::Heic,
                b"avif" | b"avis" => Self::Avif,
                [b'3', b'g', ..] => Self::ThreeGp,
                _ => Self::Mp4,
            },
            _ => return None,
        })
    }

    fn file_name(self) -> &'static str {
        match self {
            Self::Png => "media.png",
            Self::Jpeg => "media.jpg",
            Self::Gif => "media.gif",
            Self::Webp => "media.webp",
            Self::Heic => "media.heic",
            Self::Bmp => "media.bmp",
            Self::Tiff => "media.tiff",
            Self::Avif => "media.avif",
            Self::Mp4 => "media.mp4",
            Self::QuickTime => "media.mov",
            Self::ThreeGp => "media.3gp",
            Self::Matroska => "media.mkv",
            Self::WebM => "media.webm",
            Self::Avi => "media.avi",
            Self::Asf => "media.wmv",
            Self::Mpeg => "media.mpg",
            Self::MpegTs => "media.ts",
            Self::Ogg => "media.ogv",
        }
    }

    /// The type identifier (UTI) AVFoundation knows a video by, for the
    /// kinds it plays.
    fn video_type(self) -> Option<&'static str> {
        Some(match self {
            Self::Mp4 => "public.mpeg-4",
            Self::QuickTime => "com.apple.quicktime-movie",
            Self::ThreeGp => "public.3gpp",
            Self::Mpeg => "public.mpeg",
            Self::MpegTs => "public.mpeg-2-transport-stream",
            _ => return None,
        })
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

/// Decrypt the file at `from` into a new private, hidden file beside `to`,
/// and return that file's path, for the caller to put in place. The
/// decryptor checks the file's hash at the end, so a tampered or cut-short
/// download leaves nothing behind.
fn decrypt_file(from: &Path, to: &Path, info: matrix_sdk_base::crypto::MediaEncryptionInfo) -> Result<PathBuf> {
    let mut encrypted = std::io::BufReader::new(std::fs::File::open(from)?);
    let (tmp, mut out) = create_private_temp(to)?;
    let decrypted = (|| {
        let mut reader = matrix_sdk_base::crypto::AttachmentDecryptor::new(&mut encrypted, info)?;
        std::io::copy(&mut reader, &mut out)?;
        out.sync_all()?;
        anyhow::Ok(())
    })();
    if decrypted.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    decrypted.context("decrypting media")?;
    Ok(tmp)
}

/// The media cache: pictures, videos and files already shown, kept in the
/// encrypted store so they show again without downloading. Over its limit
/// (Settings → Storage), the media unused longest go, as do any unused for
/// 60 days (the SDK's default), and one file may fill it.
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
    // One file may take up to the whole limit: a video, as big as the cache allows.
    let policy = matrix_sdk::media::MediaRetentionPolicy::new().with_max_cache_size(limit).with_max_file_size(None);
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
                if is_invisible(c) || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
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
    if is_windows_device(&base) { format!("_{name}") } else { name }
}

/// Whether Windows takes a file of this name, before its first dot and in
/// capitals, for a device: `CON`, `NUL`, `COM1`… and also `COM¹`, `LPT²`.
fn is_windows_device(base: &str) -> bool {
    if matches!(base, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let Some(number) = base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")) else { return false };
    let mut chars = number.chars();
    matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

/// Characters that change how a name reads without showing: controls,
/// direction overrides and isolates (`invoice\u{202E}fdp.exe` shows as
/// `invoiceexe.pdf`), and zero-width marks and joiners.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
        )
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

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_download_tells_how_far_it_got() {
        use matrix_sdk::{
            media::{MediaFormat, MediaRequestParameters},
            ruma::{events::room::MediaSource, owned_mxc_uri},
            test_utils::mocks::MatrixMockServer,
        };
        let server = MatrixMockServer::new().await;
        server.mock_authed_media_download().ok_bytes(vec![7; 50_000]).mount().await;
        let client = server.client_builder().build().await;
        let source = MediaSource::Plain(owned_mxc_uri!("mxc://localhost/photo"));
        let request = MediaRequestParameters { source, format: MediaFormat::File };

        let progress = super::Progress::default();
        assert_eq!(progress.fraction(), None);
        let media = client.media();
        let download = media.get_media_content(&request, false).with_recv_progress_observable(progress.0.clone());
        assert_eq!(download.await.unwrap().len(), 50_000);
        assert_eq!(progress.fraction(), Some(1.));
    }

    use super::{MediaKind, download_name, folder_name, numbered};
    use super::{clear_media_cache, media_cache_size, set_media_cache_limit};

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

    /// `plain`, encrypted as an upload is, and its source.
    fn encrypted(plain: &[u8]) -> (Vec<u8>, matrix_sdk::ruma::events::room::MediaSource) {
        use std::io::Read as _;
        let mut source = std::io::Cursor::new(plain.to_vec());
        let mut encryptor = matrix_sdk_base::crypto::AttachmentEncryptor::new(&mut source);
        let mut encrypted = Vec::new();
        encryptor.read_to_end(&mut encrypted).unwrap();
        let info = encryptor.finish();
        let file = matrix_sdk::ruma::events::room::EncryptedFile::new(
            matrix_sdk::ruma::owned_mxc_uri!("mxc://acme.test/video"),
            info.encryption_info,
            info.hashes,
        );
        (encrypted, matrix_sdk::ruma::events::room::MediaSource::Encrypted(Box::new(file)))
    }

    /// Stream `bytes` in uneven chunks, then `last` (none: the download
    /// stopped short): how it ended, the file written, and the state.
    fn streamed(
        bytes: &[u8],
        last: Option<super::Chunk>,
        source: &matrix_sdk::ruma::events::room::MediaSource,
    ) -> (anyhow::Result<()>, Vec<u8>, super::StreamState) {
        use super::{Chunk, Received, StreamState, lock, write_stream};
        let pieces: Vec<_> = bytes.chunks(9_973).map(|piece| Chunk::Data(piece.to_vec().into())).collect();
        let (send, chunks) = tokio::sync::mpsc::channel(pieces.len() + 1);
        for chunk in pieces.into_iter().chain(last) {
            assert!(send.try_send(chunk).is_ok());
        }
        drop(send);
        let path = std::env::temp_dir().join(format!("work-chat-stream-{}-{}", std::process::id(), bytes.len()));
        let state = std::sync::Mutex::new(StreamState::default());
        let file = std::fs::File::create(&path).unwrap();
        let ended = write_stream(Received { chunks, data: Default::default() }, file, source, &state);
        let written = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).ok();
        (ended, written, lock(&state).clone())
    }

    #[test]
    fn a_video_streams_decrypted_and_checked() {
        use super::Chunk;
        let mut video = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom".to_vec();
        video.extend((0..200_000u32).map(|i| (i % 251) as u8));
        let (bytes, source) = encrypted(&video);

        let (ended, written, state) = streamed(&bytes, Some(Chunk::End), &source);
        assert!(ended.is_ok());
        assert_eq!(written, video);
        assert_eq!((state.written, state.video_type), (video.len() as u64, Some("public.mpeg-4")));

        // A byte changed on the server: it plays up to the end, then fails.
        let mut tampered = bytes.clone();
        tampered[100_000] ^= 1;
        assert!(streamed(&tampered, Some(Chunk::End), &source).0.is_err());
        // The download failing or stopping short is never taken for the end.
        assert!(streamed(&bytes[..50_000], Some(Chunk::Failed("lost".into())), &source).0.is_err());
        assert!(streamed(&bytes[..50_000], None, &source).0.is_err());

        // From the media cache: read from memory, all there; a picture is refused.
        let cached = super::MediaStream::cached(video.clone()).unwrap();
        assert!(cached.path().is_none() && matches!(cached.state().end, Some(Ok(()))));
        let mut middle = [0; 16];
        cached.read_at(&mut middle, 1_000).unwrap();
        assert_eq!(middle, video[1_000..1_016]);
        assert!(cached.read_at(&mut middle, video.len() as u64 - 8).is_err());
        assert!(super::MediaStream::cached(b"\x89PNG\r\n\x1a\n".repeat(100)).is_err());

        // Not a video: refused before anything is written.
        let mut picture = b"\x89PNG\r\n\x1a\n".to_vec();
        picture.resize(100_000, 7);
        let (bytes, source) = encrypted(&picture);
        let (ended, written, state) = streamed(&bytes, Some(Chunk::End), &source);
        assert!(ended.is_err());
        assert!(written.is_empty() && state.written == 0);
    }

    #[test]
    fn download_names_carry_no_hidden_tricks() {
        // Shown as "invoiceexe.pdf" with the override kept.
        assert_eq!(download_name("invoice\u{202E}fdp.exe"), "invoice_fdp.exe");
        assert_eq!(download_name("a\u{200B}b\u{2066}c\u{FEFF}.txt"), "a_b_c_.txt");
        // Windows devices, superscript digits included.
        assert_eq!(download_name("COM\u{b9}.log"), "_COM\u{b9}.log");
        assert_eq!(download_name("lpt2.txt"), "_lpt2.txt");
        assert_eq!(download_name("COM10.txt"), "COM10.txt");
        assert_eq!(download_name("console.txt"), "console.txt");
    }

    #[test]
    fn opened_media_is_named_for_its_content() {
        let mp4 = [0, 0, 0, 0x20, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 2, 0];
        assert_eq!(MediaKind::sniff(&mp4).map(MediaKind::file_name), Some("media.mp4"));
        let mov = [0, 0, 0, 0x14, b'f', b't', b'y', b'p', b'q', b't', b' ', b' '];
        assert_eq!(MediaKind::sniff(&mov).map(MediaKind::file_name), Some("media.mov"));
        assert_eq!(MediaKind::sniff(&[0x1a, 0x45, 0xdf, 0xa3, 1]).map(MediaKind::file_name), Some("media.mkv"));
        assert_eq!(MediaKind::sniff(b"\x89PNG\r\n\x1a\n").map(MediaKind::file_name), Some("media.png"));
        let named = |head: &[u8]| MediaKind::sniff(head).map(MediaKind::file_name);
        // A picture in an ISO box is never named as a video.
        assert_eq!(named(b"\x00\x00\x00\x1cftypavif\x00\x00\x00\x00"), Some("media.avif"));
        assert_eq!(named(b"\x00\x00\x00\x1cftyp3gp4\x00\x00\x00\x00"), Some("media.3gp"));
        assert_eq!(named(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\x82\x84webm"), Some("media.webm"));
        assert_eq!(named(b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9"), Some("media.wmv"));
        assert_eq!(named(b"\x00\x00\x01\xba\x44"), Some("media.mpg"));
        assert_eq!(named(b"OggS\x00\x02"), Some("media.ogv"));
        let mut ts = vec![0u8; 2 * 188];
        (ts[0], ts[188]) = (0x47, 0x47);
        assert_eq!(named(&ts), Some("media.ts"));
        // One 0x47 byte alone is not a transport stream.
        assert_eq!(named(b"\x47\x00\x00"), None);
        // Whatever it is called, a document, program or page is no picture
        // or video, and is never written to be opened.
        for head in [
            &b"%PDF-1.7\n"[..],
            b"PK\x03\x04\x14\x00\x06\x00",       // docx, xlsx, zip
            b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1", // doc, xls, msi
            b"MZ\x90\x00\x03\x00\x00\x00",       // exe
            b"#!/bin/sh\n",
            b"<html><script>",
            b"{\\rtf1\\ansi",
            b"\x00\x00\x00\x20ftyp", // a box cut short
            b"",
        ] {
            assert_eq!(MediaKind::sniff(head), None, "{head:?}");
        }
        // Every kind has a name of its own, so a cached copy is found again.
        let names: std::collections::HashSet<_> = MediaKind::ALL.iter().map(|kind| kind.file_name()).collect();
        assert_eq!(names.len(), MediaKind::ALL.len());
    }

    #[test]
    fn media_folders_are_short_and_distinct() {
        let a = folder_name("mxc://example.org/abc");
        assert_eq!(a.len(), 16);
        assert_ne!(a, folder_name("mxc://example.org/abd"));
    }
}
