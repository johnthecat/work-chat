//! Received files in the downloads folder (Settings → Storage): whether
//! each is there already, and downloading it. Files are never opened from
//! a chat: once downloaded, the file manager shows them, and what to do
//! with one (open it, unpack it, move it) is the user's call.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use work_chat_core::timeline::MediaItem;

use crate::{media::MediaCache, runtime};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileState {
    /// Being looked for in the downloads folder.
    Checking,
    NotDownloaded,
    Downloading {
        received: u64,
    },
    Downloaded(PathBuf),
    Failed,
}

struct Entry {
    state: FileState,
    /// Pressed while still being looked for: downloaded if it isn't there.
    wanted: bool,
    /// The look or the download; dropped (and so stopped) with the entry.
    _task: Option<Task<()>>,
}

pub struct Downloads {
    /// By the media's `mxc://` address.
    entries: HashMap<String, Entry>,
    folder: PathBuf,
}

struct GlobalDownloads(Entity<Downloads>);
impl Global for GlobalDownloads {}

impl Downloads {
    pub fn init(cx: &mut App) {
        let downloads = cx.new(|cx| {
            // Another folder picked: what was found in the old one no
            // longer says anything. Downloads under way finish there.
            cx.observe_global::<crate::settings::AppSettings>(|this: &mut Self, cx| {
                let folder = crate::settings::get(cx).downloads_folder();
                if folder != this.folder {
                    this.folder = folder;
                    this.entries.retain(|_, entry| matches!(entry.state, FileState::Downloading { .. }));
                    cx.notify();
                }
            })
            .detach();
            Self { entries: HashMap::new(), folder: crate::settings::get(cx).downloads_folder() }
        });
        cx.set_global(GlobalDownloads(downloads));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalDownloads>().0.clone()
    }

    /// Forget everything and stop the downloads under way: signed out.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        cx.notify();
    }

    /// Where `item` stands, looking for it in the downloads folder the
    /// first time.
    pub fn state(&mut self, item: &MediaItem, cx: &mut Context<Self>) -> FileState {
        let key = item.media.uri();
        if let Some(entry) = self.entries.get(key) {
            return entry.state.clone();
        }
        let (media, filename, size, folder) =
            (item.media.clone(), item.filename.clone(), item.size_bytes, self.folder.clone());
        let look =
            async move { anyhow::Ok(work_chat_core::media::find_download(&media, &filename, size, &folder).await) };
        let (looked_for, wanted) = (key.to_owned(), item.clone());
        let task = runtime::run(cx, look, move |this, found, cx| {
            let Some(entry) = this.entries.get_mut(&looked_for) else { return };
            match found.ok().flatten() {
                Some(path) => entry.state = FileState::Downloaded(path),
                None if entry.wanted => return this.download(&wanted, cx),
                None => entry.state = FileState::NotDownloaded,
            }
            cx.notify();
        });
        self.entries.insert(key.to_owned(), Entry { state: FileState::Checking, wanted: false, _task: Some(task) });
        FileState::Checking
    }

    /// The file's row was pressed: download it, or show the copy in the
    /// downloads folder.
    pub fn press(&mut self, item: &MediaItem, cx: &mut Context<Self>) {
        match self.state(item, cx) {
            FileState::Checking => {
                if let Some(entry) = self.entries.get_mut(item.media.uri()) {
                    entry.wanted = true;
                }
            }
            FileState::NotDownloaded | FileState::Failed => self.download(item, cx),
            FileState::Downloading { .. } => {}
            FileState::Downloaded(path) if path.exists() => {
                tracing::info!(target: work_chat_core::activity::TARGET, "show a downloaded file in its folder");
                cx.reveal_path(&path);
            }
            // Moved or deleted since: downloaded again.
            FileState::Downloaded(_) => self.download(item, cx),
        }
    }

    fn download(&mut self, item: &MediaItem, cx: &mut Context<Self>) {
        let Some(session) = MediaCache::global(cx).read(cx).session() else { return };
        tracing::info!(
            target: work_chat_core::activity::TARGET,
            "download a file: {}, {} bytes",
            item.mimetype.as_deref().unwrap_or("no type"),
            item.size_bytes.map_or_else(|| "unknown".to_owned(), |size| size.to_string()),
        );
        let key = item.media.uri().to_owned();
        let (progress, mut seen) = tokio::sync::watch::channel(0u64);
        let (media, filename, folder) = (item.media.clone(), item.filename.clone(), self.folder.clone());
        let work = async move {
            session.download_into(&media, &filename, &folder, move |received| _ = progress.send_replace(received)).await
        };
        let done_key = key.clone();
        let finished = runtime::run(cx, work, move |this, result, cx| {
            let Some(entry) = this.entries.get_mut(&done_key) else { return };
            entry.state = match result {
                Ok(path) => FileState::Downloaded(path),
                Err(error) => {
                    tracing::warn!("could not download a file: {error:#}");
                    FileState::Failed
                }
            };
            cx.notify();
        });
        // How far it got, a few times a second.
        let progress_key = key.clone();
        let progress = cx.spawn(async move |this, cx| {
            while seen.changed().await.is_ok() {
                let received = *seen.borrow_and_update();
                let alive = this.update(cx, |this, cx| {
                    if let Some(Entry { state: FileState::Downloading { received: shown }, .. }) =
                        this.entries.get_mut(&progress_key)
                    {
                        *shown = received;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(150)).await;
            }
        });
        let task = cx.spawn(async move |_, _| {
            futures_util::future::join(finished, progress).await;
        });
        self.entries
            .insert(key, Entry { state: FileState::Downloading { received: 0 }, wanted: false, _task: Some(task) });
        cx.notify();
    }
}
