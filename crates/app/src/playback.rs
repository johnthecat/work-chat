//! Voice message playback, one at a time across the app. The audio is
//! downloaded and decoded into memory when the user presses play.

use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, Global, Task};
use work_chat_core::media::{Media, MediaSize};

use crate::{
    audio::{self, Player},
    media::MediaCache,
    runtime,
};

/// How often the position is checked while playing.
const TICK: Duration = Duration::from_millis(100);

/// How many bars a voice message's waveform is drawn with.
pub const WAVEFORM_BARS: usize = 48;

/// What the bubble of one voice message shows.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceState {
    Idle,
    Loading,
    /// Position and length in seconds; playing or paused.
    Playing {
        position: f64,
        seconds: f64,
        paused: bool,
        rate: f32,
    },
    Failed(String),
}

/// How much of `seconds` playing has got through, from 0 to 1.
pub fn played(position: f64, seconds: f64) -> f64 {
    if seconds > 0.0 { (position / seconds).clamp(0.0, 1.0) } else { 0.0 }
}

/// What a bubble shows of the position: the whole second and the bars
/// played. Redrawing is needed only when this changes.
fn shown(position: f64, seconds: f64) -> (u64, usize) {
    (position.round() as u64, (played(position, seconds) * WAVEFORM_BARS as f64).round() as usize)
}

struct Current {
    key: String,
    player: Player,
    seconds: f64,
    paused: bool,
    /// What the bubble showed when last drawn.
    shown: (u64, usize),
}

pub struct Playback {
    current: Option<Current>,
    loading: Option<String>,
    failed: Option<(String, String)>,
    /// Loudness worked out from the audio, for messages sent without it.
    waveforms: std::collections::HashMap<String, Vec<f32>>,
    /// Playback speed, kept from one message to the next.
    rate: f32,
    _ticker: Option<Task<()>>,
}

struct GlobalPlayback(Entity<Playback>);
impl Global for GlobalPlayback {}

impl Playback {
    pub fn init(cx: &mut App) {
        let playback = cx.new(|_| Self {
            current: None,
            loading: None,
            failed: None,
            waveforms: Default::default(),
            rate: 1.0,
            _ticker: None,
        });
        cx.set_global(GlobalPlayback(playback));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalPlayback>().0.clone()
    }

    pub fn state(&self, key: &str) -> VoiceState {
        if let Some(current) = self.current.as_ref().filter(|c| c.key == key) {
            return VoiceState::Playing {
                position: current.player.position(),
                seconds: current.seconds,
                paused: current.paused,
                rate: self.rate,
            };
        }
        if self.loading.as_deref() == Some(key) {
            return VoiceState::Loading;
        }
        match &self.failed {
            Some((failed, message)) if failed == key => VoiceState::Failed(message.clone()),
            _ => VoiceState::Idle,
        }
    }

    pub fn waveform(&self, key: &str) -> Option<&[f32]> {
        self.waveforms.get(key).map(Vec::as_slice)
    }

    /// Stop whatever plays, e.g. on sign-out.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.waveforms.clear();
        self.current = None;
        self.loading = None;
        self._ticker = None;
        cx.notify();
    }

    /// Play, pause or resume the voice message `key`.
    pub fn toggle(&mut self, key: String, media: Media, cx: &mut Context<Self>) {
        if let Some(current) = self.current.as_mut().filter(|c| c.key == key) {
            if current.paused {
                current.player.play();
                current.paused = false;
                self.ensure_ticker(cx);
            } else {
                current.player.pause();
                current.paused = true;
            }
            cx.notify();
            return;
        }
        self.current = None;
        self.failed = None;
        let Some(session) = MediaCache::global(cx).read(cx).session() else { return };
        self.loading = Some(key.clone());
        cx.notify();
        let fetch = runtime::spawn(cx, async move { session.fetch_media(&media, MediaSize::Original).await });
        cx.spawn(async move |this, cx| {
            let decoded = match fetch.await.flatten() {
                Ok(bytes) => cx.background_executor().spawn(async move { audio::decode(&bytes) }).await,
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                // Another message was started meanwhile.
                if this.loading.as_deref() != Some(key.as_str()) {
                    return;
                }
                this.loading = None;
                match decoded.and_then(|d| Ok((Player::new(&d.wav)?, d.seconds, d.waveform))) {
                    Ok((player, seconds, waveform)) => {
                        this.waveforms.insert(key.clone(), waveform);
                        player.set_rate(this.rate);
                        player.play();
                        this.current = Some(Current { key, player, seconds, paused: false, shown: (0, 0) });
                        this.ensure_ticker(cx);
                    }
                    Err(error) => {
                        tracing::warn!("could not play a voice message: {error:#}");
                        this.failed = Some((key, "Can\u{2019}t play this voice message".to_owned()));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Step through 1×, 1.5× and 2×.
    pub fn cycle_rate(&mut self, cx: &mut Context<Self>) {
        self.rate = match self.rate {
            r if r < 1.25 => 1.5,
            r if r < 1.75 => 2.0,
            _ => 1.0,
        };
        if let Some(current) = &self.current {
            current.player.set_rate(self.rate);
        }
        cx.notify();
    }

    /// Jump to `fraction` (0 to 1) of the message, if it is the current one.
    pub fn seek(&mut self, key: &str, fraction: f64, cx: &mut Context<Self>) {
        if let Some(current) = self.current.as_ref().filter(|c| c.key == key) {
            current.player.seek(fraction.clamp(0.0, 1.0) * current.seconds);
            cx.notify();
        }
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let going = this
                    .update(cx, |this, cx| {
                        let Some(current) = &mut this.current else { return false };
                        if !current.paused && !current.player.is_playing() {
                            // Played to the end.
                            this.current = None;
                            cx.notify();
                            return false;
                        }
                        let shown = shown(current.player.position(), current.seconds);
                        if shown != current.shown {
                            current.shown = shown;
                            cx.notify();
                        }
                        !current.paused
                    })
                    .unwrap_or(false);
                if !going {
                    this.update(cx, |this, _| this._ticker = None).ok();
                    break;
                }
            }
        }));
    }
}
