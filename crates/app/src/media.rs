//! In-memory cache of decoded-ready images. Decrypted media never touches
//! the disk here; the cache is cleared on sign-out and bounded in size.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui::{App, AppContext as _, Context, Entity, Global, Image, ImageFormat};
use work_chat_core::{
    Session,
    media::{Media, MediaSize},
};

use crate::runtime;

/// Rough upper bound on the memory images take: the file, and the pixels
/// gpui decodes it to once drawn, which are usually far bigger.
const MAX_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub enum MediaState {
    Loading,
    Ready(Arc<Image>),
    Failed,
}

type Key = (Media, MediaSize);

pub struct MediaCache {
    session: Option<Session>,
    /// By media, then size: a lookup needs no copy of the media.
    entries: HashMap<Media, HashMap<MediaSize, MediaState>>,
    /// Ready entries, oldest first, with their size (see [`footprint`]).
    order: VecDeque<(Key, usize)>,
    total: usize,
}

struct GlobalMediaCache(Entity<MediaCache>);
impl Global for GlobalMediaCache {}

impl MediaCache {
    pub fn init(cx: &mut App) {
        let cache = cx.new(|_| Self { session: None, entries: HashMap::new(), order: VecDeque::new(), total: 0 });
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
        self.session = session;
        for (_, sizes) in self.entries.drain() {
            for (_, state) in sizes {
                forget_decoded(state, cx);
            }
        }
        self.order.clear();
        self.total = 0;
        cx.notify();
    }

    /// The image for `media`, starting a download if needed.
    pub fn image(&mut self, media: &Media, size: MediaSize, cx: &mut Context<Self>) -> MediaState {
        if let Some(state) = self.entries.get(media).and_then(|sizes| sizes.get(&size)) {
            return state.clone();
        }
        let Some(session) = self.session.clone() else {
            return MediaState::Failed;
        };
        self.entries.entry(media.clone()).or_default().insert(size, MediaState::Loading);

        let key = (media.clone(), size);
        let media = media.clone();
        runtime::run(cx, async move { session.fetch_media(&media, size).await }, move |this, result, cx| {
            // The session changed while downloading: drop the result.
            if !this.entries.get(&key.0).is_some_and(|sizes| sizes.contains_key(&key.1)) {
                return;
            }
            let state = match result {
                Ok(bytes) => match sniff_format(&bytes) {
                    Some(format) => {
                        let len = footprint(&bytes);
                        this.order.push_back((key.clone(), len));
                        this.total += len;
                        MediaState::Ready(Arc::new(Image::from_bytes(format, bytes)))
                    }
                    None => MediaState::Failed,
                },
                Err(error) => {
                    tracing::debug!(%error, "media download failed");
                    MediaState::Failed
                }
            };
            this.entries.entry(key.0).or_default().insert(key.1, state);
            this.evict(cx);
            cx.notify();
        })
        .detach();
        MediaState::Loading
    }

    fn evict(&mut self, cx: &mut App) {
        while self.total > MAX_BYTES {
            let Some(((media, size), len)) = self.order.pop_front() else {
                break;
            };
            if let Some(sizes) = self.entries.get_mut(&media) {
                if let Some(state) = sizes.remove(&size) {
                    forget_decoded(state, cx);
                }
                if sizes.is_empty() {
                    self.entries.remove(&media);
                }
            }
            self.total -= len;
        }
    }
}

/// What an image costs in memory: its file, plus 4 bytes a pixel once
/// decoded (one frame; an animation takes more).
fn footprint(bytes: &[u8]) -> usize {
    let pixels = imagesize::blob_size(bytes).map_or(0, |size| size.width * size.height);
    bytes.len() + pixels * 4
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
