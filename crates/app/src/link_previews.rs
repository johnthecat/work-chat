//! Previews of web links, as the homeserver describes them. Kept in memory
//! only, cleared on sign-out; asked for only while the setting is on.

use std::collections::HashMap;

use gpui::{App, AppContext as _, Context, Entity, Global};
use work_chat_core::link_preview::LinkPreview;

use crate::{media::MediaCache, runtime};

/// More than this many remembered links and the oldest are forgotten.
const MAX_ENTRIES: usize = 500;

#[derive(Clone)]
pub enum PreviewState {
    Loading,
    Ready(LinkPreview),
    /// Nothing to show, or the server couldn't fetch it.
    None,
}

pub struct LinkPreviews {
    entries: HashMap<String, PreviewState>,
    order: Vec<String>,
}

struct GlobalLinkPreviews(Entity<LinkPreviews>);
impl Global for GlobalLinkPreviews {}

impl LinkPreviews {
    pub fn init(cx: &mut App) {
        let previews = cx.new(|_| Self { entries: HashMap::new(), order: Vec::new() });
        cx.set_global(GlobalLinkPreviews(previews));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalLinkPreviews>().0.clone()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.entries.clear();
        self.order.clear();
        cx.notify();
    }

    /// The preview of `url`, asking the server the first time.
    pub fn get(&mut self, url: &str, cx: &mut Context<Self>) -> PreviewState {
        if let Some(state) = self.entries.get(url) {
            return state.clone();
        }
        let Some(session) = MediaCache::global(cx).read(cx).session() else {
            return PreviewState::None;
        };
        if self.order.len() >= MAX_ENTRIES {
            for old in self.order.drain(..MAX_ENTRIES / 2) {
                self.entries.remove(&old);
            }
        }
        self.entries.insert(url.to_owned(), PreviewState::Loading);
        self.order.push(url.to_owned());
        let key = url.to_owned();
        let task = runtime::spawn(cx, async move { session.link_preview(&key).await });
        let key = url.to_owned();
        cx.spawn(async move |this, cx| {
            let state = match task.await.and_then(|r| r) {
                Ok(Some(preview)) => PreviewState::Ready(preview),
                Ok(None) => PreviewState::None,
                Err(error) => {
                    tracing::debug!(%error, "no link preview");
                    PreviewState::None
                }
            };
            this.update(cx, |this, cx| {
                // Cleared (signed out) meanwhile: drop it.
                if let std::collections::hash_map::Entry::Occupied(mut e) = this.entries.entry(key) {
                    e.insert(state);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        PreviewState::Loading
    }
}
