//! In-memory cache of decoded-ready images. Decrypted media never touches
//! the disk here; the cache is cleared on sign-out and bounded in size.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{App, AppContext as _, Context, Entity, Global, Image, ImageFormat, Task};
use work_chat_core::{
    Connection, Session,
    media::{Media, MediaSize, Progress},
};

use crate::runtime;

/// Rough upper bound on the memory images take: the file, and the pixels
/// gpui decodes it to once drawn, which are usually far bigger. Images on
/// screen stay whatever this says (see [`IN_USE`]); it bounds the rest.
const MAX_BYTES: usize = 256 * 1024 * 1024;

/// The most pixels an image may have to be drawn, over all its frames: a
/// 108-megapixel phone photo fits, and so does a 480 by 270 GIF of 900
/// frames. A file is small however many pixels its header claims, and gpui
/// would decode all of them, 4 bytes each, a full canvas for every frame.
const MAX_PIXELS: u64 = 120_000_000;

/// An image asked for this recently is taken to be on screen, and is never
/// evicted to make room: evicting it would only fetch it again, and evict
/// another, without end.
const IN_USE: Duration = Duration::from_secs(2);

/// How long a failed image stays failed before it is asked for again. It
/// is asked for at once when the connection comes back.
const RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub enum MediaState {
    /// Downloading, this far. Whoever shows that looks again by itself: the
    /// cache tells of an image once, when it is there.
    Loading(Progress),
    Ready(Arc<Image>),
    Failed,
}

struct Entry {
    state: MediaState,
    /// What it takes in memory (see [`footprint`]); 0 unless ready.
    bytes: usize,
    /// When it was last asked for, or when it failed.
    used: Instant,
    /// Which download fills it: a result for an entry since replaced (the
    /// session changed, or it was asked for again) is dropped.
    fetch: u64,
}

pub struct MediaCache {
    session: Option<Session>,
    /// By media, then size: a lookup needs no copy of the media.
    entries: HashMap<Media, HashMap<MediaSize, Entry>>,
    /// The sum of the entries' `bytes`.
    total: usize,
    /// Numbers the downloads, for [`Entry::fetch`].
    fetches: u64,
    /// Asks again for failed images once the connection is back.
    _connection: Option<Task<()>>,
}

struct GlobalMediaCache(Entity<MediaCache>);
impl Global for GlobalMediaCache {}

impl MediaCache {
    pub fn init(cx: &mut App) {
        let cache =
            cx.new(|_| Self { session: None, entries: HashMap::new(), total: 0, fetches: 0, _connection: None });
        cx.set_global(GlobalMediaCache(cache));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalMediaCache>().0.clone()
    }

    pub fn session(&self) -> Option<Session> {
        self.session.clone()
    }

    /// Point the cache at a session, dropping everything from the previous one.
    pub fn set_session(&mut self, session: Option<Session>, cx: &mut Context<Self>) {
        self._connection = session.as_ref().map(|session| {
            runtime::follow(
                cx,
                || session.connection(),
                |this, connection, cx| {
                    if connection == Connection::Online {
                        this.forget_failures(cx);
                    }
                },
            )
        });
        self.session = session;
        self.entries
            .drain()
            .flat_map(|(_, sizes)| sizes.into_values())
            .for_each(|entry| forget_decoded(entry.state, cx));
        self.total = 0;
        cx.notify();
    }

    /// The image for `media`, starting a download if needed.
    pub fn image(&mut self, media: &Media, size: MediaSize, cx: &mut Context<Self>) -> MediaState {
        let now = Instant::now();
        if let Some(entry) = self.entries.get_mut(media).and_then(|sizes| sizes.get_mut(&size)) {
            let retry = matches!(entry.state, MediaState::Failed) && now.duration_since(entry.used) >= RETRY_AFTER;
            if !retry {
                if !matches!(entry.state, MediaState::Failed) {
                    entry.used = now;
                }
                return entry.state.clone();
            }
        }
        let Some(session) = self.session.clone() else { return MediaState::Failed };
        self.fetches += 1;
        let fetch = self.fetches;
        let progress = Progress::default();
        let replaced = self
            .entries
            .entry(media.clone())
            .or_default()
            .insert(size, Entry { state: MediaState::Loading(progress.clone()), bytes: 0, used: now, fetch });
        if let Some(replaced) = replaced {
            self.total = self.total.saturating_sub(replaced.bytes);
        }

        let media = media.clone();
        let key = media.clone();
        let download = progress.clone();
        let download = async move { session.fetch_media_with_progress(&media, size, download).await };
        runtime::run(cx, download, move |this, result, cx| {
            // The session changed while downloading, or the image was asked
            // for again: this result is not the one awaited.
            let Some(entry) =
                this.entries.get_mut(&key).and_then(|sizes| sizes.get_mut(&size)).filter(|entry| entry.fetch == fetch)
            else {
                return;
            };
            let (state, bytes) = match result {
                Ok(bytes) => match (sniff_format(&bytes), footprint(&bytes)) {
                    (Some(format), Some(len)) => (MediaState::Ready(Arc::new(Image::from_bytes(format, bytes))), len),
                    (Some(_), None) => {
                        tracing::info!(
                            "not drawing an image of over {MAX_PIXELS} pixels, or of a size it doesn't give"
                        );
                        (MediaState::Failed, 0)
                    }
                    (None, _) => (MediaState::Failed, 0),
                },
                Err(error) => {
                    tracing::debug!(%error, "media download failed");
                    (MediaState::Failed, 0)
                }
            };
            entry.state = state;
            let before = std::mem::replace(&mut entry.bytes, bytes);
            entry.used = Instant::now();
            this.total = this.total.saturating_sub(before).saturating_add(bytes);
            this.evict(cx);
            cx.notify();
        })
        .detach();
        MediaState::Loading(progress)
    }

    /// Drop the images used longest ago until the cache is within
    /// [`MAX_BYTES`], or only images in use are left.
    fn evict(&mut self, cx: &mut App) {
        let now = Instant::now();
        while self.total > MAX_BYTES {
            let oldest = self
                .entries
                .iter()
                .flat_map(|(media, sizes)| sizes.iter().map(move |(size, entry)| (media, size, entry)))
                .filter(|(_, _, entry)| entry.bytes > 0 && now.duration_since(entry.used) >= IN_USE)
                .min_by_key(|(_, _, entry)| entry.used)
                .map(|(media, size, _)| (media.clone(), *size));
            let Some((media, size)) = oldest else { break };
            let Some(sizes) = self.entries.get_mut(&media) else { break };
            if let Some(entry) = sizes.remove(&size) {
                self.total = self.total.saturating_sub(entry.bytes);
                forget_decoded(entry.state, cx);
            }
            if sizes.is_empty() {
                self.entries.remove(&media);
            }
        }
    }

    /// Forget images that failed, so they are asked for again when next
    /// drawn: a picture that failed offline shouldn't stay broken.
    fn forget_failures(&mut self, cx: &mut Context<Self>) {
        let mut forgot = false;
        self.entries.retain(|_, sizes| {
            sizes.retain(|_, entry| {
                let failed = matches!(entry.state, MediaState::Failed);
                forgot |= failed;
                !failed
            });
            !sizes.is_empty()
        });
        if forgot {
            cx.notify();
        }
    }
}

/// What an image costs in memory: its file, plus 4 bytes a pixel of every
/// frame once decoded. None if that is over [`MAX_PIXELS`] (too big to
/// draw), or if its size can't be read: then it isn't drawn either, rather
/// than handed to a decoder that might find a size after all.
fn footprint(bytes: &[u8]) -> Option<usize> {
    let size = imagesize::blob_size(bytes).ok()?;
    let pixels = (size.width as u64).saturating_mul(size.height as u64).saturating_mul(frames(bytes));
    if pixels > MAX_PIXELS {
        return None;
    }
    // At most MAX_PIXELS * 4 (under 2^29) plus the file: fits any usize.
    Some(bytes.len().saturating_add(usize::try_from(pixels * 4).unwrap_or(usize::MAX)))
}

/// How many frames gpui decodes from an image, each a full canvas: every
/// frame of a GIF or of an animated WebP, else one. Counted from the file's
/// structure, without decoding; a file cut short counts the frames begun.
fn frames(bytes: &[u8]) -> u64 {
    let frames = match bytes {
        [b'G', b'I', b'F', ..] => gif_frames(bytes),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp_frames(bytes),
        _ => 1,
    };
    frames.max(1)
}

/// A GIF's image descriptors, found by skipping its colour tables and the
/// data and extension blocks between them.
fn gif_frames(bytes: &[u8]) -> u64 {
    // A colour table follows a descriptor whose packed byte has its top
    // bit set: 3 bytes for each of 2^(n+1) colours.
    let table = |packed: u8| if packed & 0x80 != 0 { 3usize << ((packed & 7) + 1) } else { 0 };
    // Data sub-blocks: a length byte and that many bytes, until a length
    // of 0. Where the next block starts, if the file goes that far.
    let skip_blocks = |mut at: usize| -> Option<usize> {
        loop {
            let len = usize::from(*bytes.get(at)?);
            at += 1;
            if len == 0 {
                return Some(at);
            }
            at += len;
        }
    };
    let Some(&packed) = bytes.get(10) else { return 0 };
    // The header and the logical screen descriptor, 13 bytes.
    let mut at = 13 + table(packed);
    let mut frames = 0;
    loop {
        let next = match bytes.get(at) {
            // An extension: its label, then data sub-blocks.
            Some(0x21) => skip_blocks(at + 2),
            // An image: a 10-byte descriptor, its colour table, the LZW
            // code size, then data sub-blocks.
            Some(0x2c) => {
                frames += 1;
                let Some(&packed) = bytes.get(at + 9) else { return frames };
                skip_blocks(at + 10 + table(packed) + 1)
            }
            // The trailer, or something no decoder reads past.
            _ => None,
        };
        let Some(next) = next else { return frames };
        at = next;
    }
}

/// An animated WebP's frames: its ANMF chunks.
fn webp_frames(bytes: &[u8]) -> u64 {
    let mut at = 12;
    let mut frames = 0;
    while let Some(&[a, b, c, d, s0, s1, s2, s3]) = bytes.get(at..at + 8).and_then(|header| header.first_chunk()) {
        if [a, b, c, d] == *b"ANMF" {
            frames += 1;
        }
        // Chunks are padded to an even length.
        let size = u32::from_le_bytes([s0, s1, s2, s3]) as usize;
        at = at.saturating_add(8).saturating_add(size).saturating_add(size & 1);
    }
    frames
}

/// gpui keeps every decoded image it has drawn until told otherwise: drop
/// it there too, so neither the size bound nor sign-out leaves pictures in
/// memory.
fn forget_decoded(state: MediaState, cx: &mut App) {
    if let MediaState::Ready(image) = state {
        gpui::ImageSource::Image(image).remove_asset(cx);
    }
}

fn sniff_format(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        [b'B', b'M', ..] => ImageFormat::Bmp,
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => ImageFormat::Tiff,
        // No SVG: its renderer would read local files that a crafted
        // image links to.
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{MAX_PIXELS, footprint, frames};

    /// A PNG header claiming `width` x `height`, with no pixels after it.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    #[test]
    fn images_too_big_to_draw_are_refused() {
        let small = png(100, 50);
        assert_eq!(footprint(&small), Some(small.len() + 100 * 50 * 4));
        // A few bytes claiming billions of pixels: never decoded.
        assert_eq!(footprint(&png(u32::MAX, u32::MAX)), None);
        assert_eq!(footprint(&png(50_000, 50_000)), None);
        // A 108-megapixel photo is still drawn.
        assert!(footprint(&png(12_000, 9_000)).is_some_and(|len| len as u64 > 12_000 * 9_000 * 4));
        const { assert!(12_000 * 9_000 <= MAX_PIXELS) };
        // A size that can't be read is not drawn either.
        assert_eq!(footprint(b"\x89PNG\r\n\x1a\n"), None);
    }

    /// A GIF of `width` x `height` with `count` one-pixel frames, each
    /// after a graphic control extension, and a global colour table.
    fn gif(width: u16, height: u16, count: usize) -> Vec<u8> {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(&[0x80, 0, 0]);
        bytes.extend_from_slice(&[0; 6]); // two colours
        for _ in 0..count {
            bytes.extend_from_slice(&[0x21, 0xf9, 4, 0, 0, 0, 0, 0]);
            bytes.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
            bytes.extend_from_slice(&[2, 2, 0x44, 0x01, 0]);
        }
        bytes.push(0x3b);
        bytes
    }

    /// An animated WebP's chunks: a VP8X header and `count` ANMF frames.
    fn webp(width: u32, height: u32, count: usize) -> Vec<u8> {
        let mut chunks = b"VP8X".to_vec();
        chunks.extend_from_slice(&10u32.to_le_bytes());
        chunks.extend_from_slice(&[0x02, 0, 0, 0]);
        chunks.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
        chunks.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
        for _ in 0..count {
            chunks.extend_from_slice(b"ANMF");
            chunks.extend_from_slice(&3u32.to_le_bytes());
            chunks.extend_from_slice(&[0, 0, 0, 0]); // 3 bytes and the padding
        }
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&(u32::try_from(chunks.len()).unwrap() + 4).to_le_bytes());
        bytes.extend_from_slice(b"WEBP");
        bytes.extend_from_slice(&chunks);
        bytes
    }

    /// Every frame of an animation is a full canvas once decoded: a small
    /// file of many frames, each changing one pixel, is refused.
    #[test]
    fn animations_count_every_frame() {
        assert_eq!(frames(&gif(10, 10, 3)), 3);
        assert_eq!(frames(&webp(10, 10, 2)), 2);
        assert_eq!(frames(&png(10, 10)), 1);
        // Cut short in its second frame: two begun.
        let mut cut = gif(10, 10, 3);
        cut.truncate(13 + 6 + 23 + 8 + 5); // header, table, a frame, half a descriptor
        assert_eq!(frames(&cut), 2);
        let small = gif(480, 270, 10);
        assert_eq!(footprint(&small), Some(small.len() + 480 * 270 * 4 * 10));
        assert_eq!(footprint(&gif(10_000, 10_000, 200)), None);
        assert_eq!(footprint(&webp(10_000, 10_000, 2)), None);
        assert!(footprint(&webp(1_000, 1_000, 2)).is_some());
    }
}
