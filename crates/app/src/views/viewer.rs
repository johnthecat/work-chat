//! The media viewer: every photo and video of the open chat, full screen in
//! a window of its own, with arrows (and ← →) between them, pinch / click /
//! ⌘-scroll zoom with panning, and an in-app player for videos (macOS; the
//! system's player elsewhere).
//!
//! It closes with Escape, its close button or a click beside the media, and
//! when another window of the app's comes forward (the main window by ⌘`, a
//! notification or an AI agent, the settings), which it would otherwise
//! cover. Switching to another app leaves it open, behind that app.

use std::{cell::Cell, path::PathBuf, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement as _, PinchEvent, Pixels, Point, Render, ScrollEvent, SharedString, Size,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, canvas, div, img, point, prelude::FluentBuilder as _, px, size,
};
use gpui_component::{Icon, h_flex, spinner::Spinner, v_flex};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{Session, media::MediaSize, timeline::MediaItem};

use super::{layout::HEADER_HEIGHT, ui};
#[cfg(target_os = "macos")]
use crate::video::VideoPlayer;
use crate::{
    format,
    media::{MediaCache, MediaState},
    runtime, theme,
};
#[cfg(target_os = "macos")]
use work_chat_core::media::MediaStream;

/// One photo or video the viewer can show.
#[derive(Clone)]
pub struct GalleryItem {
    pub item: MediaItem,
    pub is_video: bool,
    pub sender_name: String,
    pub timestamp: u64,
}

pub enum ViewerEvent {
    Close,
    /// Hand the file to the default app (no built-in player here): the
    /// copy already decrypted into the private temp folder, if there is one.
    OpenExternally(MediaItem, Option<PathBuf>),
}

/// Most the media can be magnified, relative to fitting the stage.
const MAX_ZOOM: f32 = 8.;
/// What a click on a photo zooms to.
const CLICK_ZOOM: f32 = 2.5;
/// Room left around fitted media.
const STAGE_PADDING: f32 = 24.;
/// How much of what is behind the viewer its black backdrop hides: little,
/// the chat shows through.
const BACKDROP_OPACITY: f32 = 0.4;
/// The bands under the header, the video controls and the caption: dark
/// enough that their text reads over whatever shows through.
const BAND_OPACITY: f32 = 0.6;

/// A press on the stage, which becomes a click or a drag (pan).
struct Drag {
    start: Point<Pixels>,
    start_pan: Point<Pixels>,
    moved: bool,
    on_media: bool,
}

enum Video {
    None,
    Loading,
    #[cfg(target_os = "macos")]
    Playing(VideoPlayer),
    /// Handed to the system's player, from this decrypted copy.
    #[cfg(not(target_os = "macos"))]
    External(PathBuf),
    Failed(SharedString),
}

pub struct MediaViewer {
    session: Session,
    gallery: Vec<GalleryItem>,
    index: usize,
    focus: FocusHandle,
    /// 1 = fit the stage.
    zoom: f32,
    /// Offset of the media's center from the stage's center.
    pan: Point<Pixels>,
    /// The current media's size in logical pixels, once known.
    natural: Option<Size<Pixels>>,
    stage: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
    video: Video,
    /// Where the seek bar was drawn, for clicks on it.
    #[cfg(target_os = "macos")]
    seek_bar: Rc<Cell<Bounds<Pixels>>>,
    /// The decrypted copy the player plays, deleted as soon as the viewer
    /// moves on or closes: it needn't wait for the private folder's wipe at
    /// sign-out or exit. (Off macOS, the system player opens the file in its
    /// own time, so it stays until then.)
    #[cfg(target_os = "macos")]
    played_file: Option<PathBuf>,
    scrubbing: bool,
    _load: Option<Task<()>>,
}

impl Drop for MediaViewer {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        self.forget_played_file();
    }
}

impl EventEmitter<ViewerEvent> for MediaViewer {}

impl Focusable for MediaViewer {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MediaViewer {
    pub fn new(
        session: Session,
        gallery: Vec<GalleryItem>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active() {
                close_if_covering(window.window_handle(), cx);
            }
        })
        .detach();
        let mut this = Self {
            session,
            index: index.min(gallery.len().saturating_sub(1)),
            gallery,
            focus,
            zoom: 1.,
            pan: Point::default(),
            natural: None,
            stage: Rc::default(),
            drag: None,
            video: Video::None,
            #[cfg(target_os = "macos")]
            seek_bar: Rc::default(),
            #[cfg(target_os = "macos")]
            played_file: None,
            scrubbing: false,
            _load: None,
        };
        this.show_current(cx);
        this
    }

    fn current(&self) -> Option<&GalleryItem> {
        self.gallery.get(self.index)
    }

    fn go(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(index) = self.index.checked_add_signed(delta) else { return };
        if index < self.gallery.len() && index != self.index {
            self.index = index;
            self.show_current(cx);
        }
    }

    fn show_current(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.;
        self.pan = Point::default();
        self.natural = None;
        self.drag = None;
        self.scrubbing = false;
        self.video = Video::None;
        #[cfg(target_os = "macos")]
        self.forget_played_file();
        self._load = None;
        let Some(current) = self.current().cloned() else { return };
        if current.is_video {
            self.load_video(current.item, cx);
        }
        cx.notify();
    }

    /// Videos are decrypted into the private temp folder (wiped at sign-out
    /// and exit) because the player reads from a file. The file is named
    /// for what it holds, never for its sender's name for it, and only a
    /// picture or video is written at all. On macOS into the player's own
    /// folder, which it deletes once done.
    fn load_video(&mut self, item: MediaItem, cx: &mut Context<Self>) {
        self.video = Video::Loading;
        let session = self.session.clone();
        let media = item.media.clone();
        #[cfg(target_os = "macos")]
        let decrypt = async move { session.stream_media_for_player(&media).await };
        #[cfg(not(target_os = "macos"))]
        let decrypt = async move { session.decrypt_media_to_private_file(&media).await };
        self._load = Some(runtime::run(cx, decrypt, move |this, result, cx| {
            this.video_ready(result, item, cx);
            cx.notify();
        }));
    }

    /// Stop the player and delete the decrypted copy it played.
    #[cfg(target_os = "macos")]
    fn forget_played_file(&mut self) {
        self.video = Video::None;
        if let Some(folder) = self.played_file.take().as_deref().and_then(std::path::Path::parent)
            && let Err(error) = std::fs::remove_dir_all(folder)
        {
            tracing::warn!("could not delete a played video: {error}");
        }
    }

    #[cfg(target_os = "macos")]
    fn video_ready(&mut self, stream: anyhow::Result<MediaStream>, _: MediaItem, _: &mut Context<Self>) {
        if let Ok(stream) = &stream {
            self.played_file = stream.path().map(PathBuf::from);
        }
        self.video = match stream.and_then(VideoPlayer::stream) {
            Ok(player) => {
                player.play();
                Video::Playing(player)
            }
            Err(error) => {
                tracing::warn!("could not play video: {error:#}");
                Video::Failed(t!("video-cannot-play").into())
            }
        };
    }

    /// Off macOS the system player plays it, from the copy just
    /// decrypted, so it isn't decrypted twice.
    #[cfg(not(target_os = "macos"))]
    fn video_ready(&mut self, path: anyhow::Result<PathBuf>, item: MediaItem, cx: &mut Context<Self>) {
        match path {
            Ok(path) => {
                self.video = Video::External(path.clone());
                cx.emit(ViewerEvent::OpenExternally(item, Some(path)));
            }
            Err(error) => {
                tracing::warn!("could not load video: {error:#}");
                self.video = Video::Failed(t!("viewer-video-cannot-load").into());
            }
        }
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Video::Playing(player) = &self.video {
            player.toggle();
            cx.notify();
        }
        let _ = cx;
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Video::Playing(player) = &self.video {
            player.set_muted(!player.is_muted());
            cx.notify();
        }
        let _ = cx;
    }

    fn seek_by(&mut self, seconds: f64, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Video::Playing(player) = &self.video {
            let target = player.position() + seconds;
            player.seek(target.clamp(0., player.duration().unwrap_or(target)));
            cx.notify();
        }
        let _ = (seconds, cx);
    }

    /// Seek to the point of the bar under the mouse.
    #[cfg(target_os = "macos")]
    fn seek_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Video::Playing(player) = &self.video
            && let Some(duration) = player.duration()
        {
            let bar = self.seek_bar.get();
            if bar.size.width > px(0.) {
                let fraction = ((x - bar.origin.x) / bar.size.width).clamp(0., 1.);
                player.seek(duration * f64::from(fraction));
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let video = self.current().is_some_and(|c| c.is_video);
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(ViewerEvent::Close),
            "left" if video && event.keystroke.modifiers.shift => self.seek_by(-5., cx),
            "right" if video && event.keystroke.modifiers.shift => self.seek_by(5., cx),
            "left" => self.go(-1, cx),
            "right" => self.go(1, cx),
            "space" if video => self.toggle_play(cx),
            "m" if video => self.toggle_mute(cx),
            "=" | "+" => self.zoom_by(1.25, None, cx),
            "-" => self.zoom_by(0.8, None, cx),
            "0" => self.reset_zoom(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Where the media sits in the stage at the current zoom and pan,
    /// relative to the stage. At zoom 1 it fits the stage (small media keep
    /// their own size).
    fn placement(&self, natural: Size<Pixels>) -> Option<Bounds<Pixels>> {
        let stage = self.stage.get().size;
        let (stage_w, stage_h) = (f32::from(stage.width), f32::from(stage.height));
        let (nat_w, nat_h) = (f32::from(natural.width), f32::from(natural.height));
        if stage_w <= 0. || nat_w <= 0. || nat_h <= 0. {
            return None;
        }
        let room_w = (stage_w - 2. * STAGE_PADDING).max(1.);
        let room_h = (stage_h - 2. * STAGE_PADDING).max(1.);
        let fit = (room_w / nat_w).min(room_h / nat_h).min(1.);
        let (w, h) = (nat_w * fit * self.zoom, nat_h * fit * self.zoom);
        let center_x = stage_w / 2. + f32::from(self.pan.x);
        let center_y = stage_h / 2. + f32::from(self.pan.y);
        Some(Bounds::new(point(px(center_x - w / 2.), px(center_y - h / 2.)), size(px(w), px(h))))
    }

    /// Keep zoomed media covering the stage: no panning past its edges.
    fn clamp_pan(&mut self) {
        if self.zoom <= 1. {
            self.pan = Point::default();
            return;
        }
        let Some(natural) = self.natural else { return };
        let Some(placed) = self.placement(natural) else { return };
        let stage = self.stage.get().size;
        let limit = |media: Pixels, stage: Pixels| (f32::from(media - stage) / 2.).max(0.);
        let max_x = limit(placed.size.width, stage.width);
        let max_y = limit(placed.size.height, stage.height);
        self.pan.x = px(f32::from(self.pan.x).clamp(-max_x, max_x));
        self.pan.y = px(f32::from(self.pan.y).clamp(-max_y, max_y));
    }

    /// Zoom by `factor`, keeping the point under `anchor` (window
    /// coordinates) where it is. `None` zooms around the stage's center.
    fn zoom_by(&mut self, factor: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let stage = self.stage.get();
        let old = self.zoom;
        let new = (old * factor).clamp(1., MAX_ZOOM);
        if new == old {
            return;
        }
        // The anchor relative to the stage's center; the media's center is
        // `pan` from there.
        let (ax, ay) = match anchor {
            Some(p) => (
                f32::from(p.x - stage.origin.x - stage.size.width / 2.),
                f32::from(p.y - stage.origin.y - stage.size.height / 2.),
            ),
            None => (0., 0.),
        };
        let k = new / old;
        self.pan = point(px(ax - (ax - f32::from(self.pan.x)) * k), px(ay - (ay - f32::from(self.pan.y)) * k));
        self.zoom = new;
        self.clamp_pan();
        cx.notify();
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.;
        self.pan = Point::default();
        cx.notify();
    }

    /// A click (not a drag) on the media: photos zoom in or back out,
    /// videos play or pause.
    fn media_clicked(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.current().is_some_and(|c| c.is_video) {
            self.toggle_play(cx);
        } else if self.zoom > 1. {
            self.reset_zoom(cx);
        } else {
            self.zoom_by(CLICK_ZOOM, Some(at), cx);
        }
    }

    fn on_stage_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stage = self.stage.get();
        let on_media = self
            .natural
            .and_then(|natural| self.placement(natural))
            .is_some_and(|placed| Bounds::new(stage.origin + placed.origin, placed.size).contains(&event.position));
        self.drag = Some(Drag { start: event.position, start_pan: self.pan, moved: false, on_media });
        cx.stop_propagation();
    }

    fn on_stage_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let delta = event.position - drag.start;
        if !drag.moved && f32::from(delta.x).hypot(f32::from(delta.y)) < 4. {
            return;
        }
        drag.moved = true;
        if self.zoom > 1. {
            self.pan = drag.start_pan + delta;
            self.clamp_pan();
            cx.notify();
        }
    }

    fn on_stage_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if drag.moved {
            return;
        }
        if drag.on_media {
            self.media_clicked(event.position, cx);
        } else {
            // A click on the dark area around the media.
            cx.emit(ViewerEvent::Close);
        }
    }

    fn on_stage_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(16.));
        if event.modifiers.control || event.modifiers.platform {
            // Mouse wheel zoom.
            self.zoom_by((-f32::from(delta.y) * 0.01).exp(), Some(event.position), cx);
        } else if self.zoom > 1. {
            self.pan += delta;
            self.clamp_pan();
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn on_stage_pinch(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by(1. + event.delta, Some(event.position), cx);
        cx.stop_propagation();
    }

    /// The media at its placement in the stage, once both sizes are known;
    /// until then the stage's first layout runs with nothing in it.
    fn place(&self, element: impl Styled + IntoElement) -> AnyElement {
        let Some(Bounds { origin, size }) = self.natural.and_then(|natural| self.placement(natural)) else {
            return div().into_any_element();
        };
        element.absolute().left(origin.x).top(origin.y).w(size.width).h(size.height).into_any_element()
    }

    fn picture(&mut self, current: &GalleryItem, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if current.is_video {
            return self.video_view(current, window, cx);
        }
        let state =
            MediaCache::global(cx).update(cx, |cache, cx| cache.image(&current.item.media, MediaSize::Original, cx));
        let image = match state {
            MediaState::Ready(image) => image,
            MediaState::Loading(progress) => {
                // The download doesn't tell when it gets further.
                window.request_animation_frame();
                return ui::centered(downloading(progress.fraction())).into_any_element();
            }
            MediaState::Failed => {
                return ui::centered(div().text_color(night().text_muted).child(t!("viewer-image-failed")))
                    .into_any_element();
            }
        };
        if self.natural.is_none() {
            let pixels = current.item.width.zip(current.item.height).or_else(|| {
                imagesize::blob_size(&image.bytes).ok().map(|size| (size.width as u32, size.height as u32))
            });
            self.natural = pixels.map(|(w, h)| logical_size(w, h, window));
        }
        self.place(img(image).object_fit(ObjectFit::Fill))
    }

    fn video_view(&mut self, current: &GalleryItem, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &mut self.video {
            #[cfg(target_os = "macos")]
            Video::Playing(player) => {
                if let Some(error) = player.failed() {
                    self.video = Video::Failed(error.into());
                    return self.video_view(current, window, cx);
                }
                let frame = player.frame();
                if player.is_playing() || player.is_loading() || frame.is_none() || self.scrubbing {
                    window.request_animation_frame();
                }
                if self.natural.is_none() {
                    let pixels = player.frame_size().or_else(|| current.item.width.zip(current.item.height));
                    self.natural = pixels.map(|(w, h)| logical_size(w, h, window));
                }
                let buffering = player.is_buffering();
                match frame {
                    Some(frame) => div()
                        .absolute()
                        .inset_0()
                        .child(self.place(gpui::surface(frame).object_fit(ObjectFit::Fill)))
                        // Waiting for the video to download further.
                        .when(buffering, |this| this.child(ui::cover().child(spinner_disc())))
                        .into_any_element(),
                    None => self.poster(current, window, cx),
                }
            }
            Video::Failed(message) => {
                let message = message.clone();
                open_elsewhere(message, t!("viewer-open-default-app"), current.item.clone(), None, cx)
            }
            #[cfg(not(target_os = "macos"))]
            Video::External(path) => {
                let path = path.clone();
                open_elsewhere(
                    t!("viewer-playing-elsewhere").into(),
                    t!("viewer-open-again"),
                    current.item.clone(),
                    Some(path),
                    cx,
                )
            }
            Video::Loading | Video::None => self.poster(current, window, cx),
        }
    }

    /// Until the video’s first frame: its thumbnail, opaque and exactly
    /// where the video will show, under a spinner.
    fn poster(&mut self, current: &GalleryItem, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let poster = current.item.thumbnail.as_ref().and_then(|thumb| {
            match MediaCache::global(cx).update(cx, |cache, cx| cache.image(thumb, MediaSize::Original, cx)) {
                MediaState::Ready(image) => Some(image),
                _ => None,
            }
        });
        // The video’s own size, as the player will place it; the
        // thumbnail’s only when the message doesn’t say.
        let natural = self.natural.or_else(|| {
            let pixels = current.item.width.zip(current.item.height).or_else(|| {
                let size = imagesize::blob_size(&poster.as_ref()?.bytes).ok()?;
                Some((size.width as u32, size.height as u32))
            });
            pixels.map(|(w, h)| logical_size(w, h, window))
        });
        let placed = natural.and_then(|natural| self.placement(natural));
        div()
            .absolute()
            .inset_0()
            .children(poster.zip(placed).map(|(image, Bounds { origin, size })| {
                // Covering: a thumbnail of another shape is cropped, not stretched.
                img(image)
                    .object_fit(ObjectFit::Cover)
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .w(size.width)
                    .h(size.height)
            }))
            .child(ui::cover().child(spinner_disc()))
            .into_any_element()
    }

    /// Play/pause, the seek bar, time and mute, under a playing video.
    #[cfg(target_os = "macos")]
    fn controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Video::Playing(player) = &self.video else { return None };
        let position = player.position();
        let duration = player.duration();
        let fraction = duration.map_or(0., |d| (position / d).clamp(0., 1.)) as f32;
        let loaded = player.loaded() as f32;
        let clock = |seconds: f64| format::duration(seconds.max(0.) as u64);
        let time = match duration {
            Some(d) => format!("{} / {}", clock(position), clock(d)),
            None => clock(position),
        };
        let bounds = self.seek_bar.clone();
        let play = if player.is_playing() { Lucide::Pause } else { Lucide::Play };
        let mute = if player.is_muted() { Lucide::VolumeX } else { Lucide::Volume2 };
        let seek = div().id("viewer-seek").flex_1().h(px(20.)).relative().flex().items_center().cursor_pointer();
        Some(
            band()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(night_button("viewer-play", play, cx, |this, cx| this.toggle_play(cx)))
                .child(
                    seek.child(seek_track(fraction, loaded))
                        .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().inset_0())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.scrubbing = true;
                                this.seek_to(event.position.x, cx);
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                            if this.scrubbing && event.pressed_button == Some(MouseButton::Left) {
                                this.seek_to(event.position.x, cx);
                            } else {
                                this.scrubbing = false;
                            }
                        })),
                )
                .child(muted(time).flex_none())
                .child(night_button("viewer-mute", mute, cx, |this, cx| this.toggle_mute(cx)))
                .into_any_element(),
        )
    }

    #[cfg(not(target_os = "macos"))]
    fn controls(&self, _: &mut Context<Self>) -> Option<AnyElement> {
        None
    }
}

/// Pixel dimensions as logical size on this display, so 100% shows every
/// pixel once.
fn logical_size(width: u32, height: u32, window: &Window) -> Size<Pixels> {
    let scale = window.scale_factor();
    size(px(width as f32 / scale), px(height as f32 / scale))
}

/// A message where the video would be, with a button that hands the file
/// to the system's player: the copy already decrypted, if there is one.
fn open_elsewhere(
    message: SharedString,
    label: String,
    item: MediaItem,
    decrypted: Option<PathBuf>,
    cx: &mut Context<MediaViewer>,
) -> AnyElement {
    let button =
        h_flex().id("viewer-open-external").gap_2().px_4().py_2().rounded_lg().cursor_pointer().bg(night().hover);
    ui::centered(div().text_color(night().text_muted).child(message))
        .child(
            button
                .child(Icon::new(Lucide::ExternalLink).size(px(16.)))
                .child(label)
                // The stage beneath takes a press as a click beside the media.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if event.standard_click() {
                        cx.emit(ViewerEvent::OpenExternally(item.clone(), decrypted.clone()));
                    }
                })),
        )
        .into_any_element()
}

/// The viewer's window, which lost the focus: closed if another window of
/// the app's took it, which it would cover; left open if another app did.
/// Which window took it is known once the switch is over.
fn close_if_covering(own: gpui::AnyWindowHandle, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            if let Some(active) = cx.active_window()
                && active != own
                && !super::float::is_float(active, cx)
            {
                own.update(cx, |_, window, _| window.remove_window()).ok();
            }
        })
    })
    .detach();
}

/// The viewer's window: over the whole display `parent` is on. It goes full
/// screen once open ([`super::window::fullscreen`]); on Windows it opens so.
pub fn window_options(parent: &Window, cx: &App) -> WindowOptions {
    let display = parent.display(cx);
    let bounds = display.as_ref().map_or_else(|| parent.bounds(), |display| display.bounds());
    WindowOptions {
        window_bounds: Some(if cfg!(windows) {
            WindowBounds::Fullscreen(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }),
        // No title: what is shown is nobody's business in the window lists.
        titlebar: None,
        focus: true,
        // macOS shows it once it can join a full-screen Space.
        show: !cfg!(target_os = "macos"),
        is_movable: false,
        display_id: display.map(|display| display.id()),
        app_id: Some(crate::APP_ID.to_owned()),
        // What is behind shows through the backdrop, dimmed.
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// A dark band across the viewer, under the media: the video controls, the
/// caption.
fn band() -> gpui::Div {
    div().flex_none().px_6().pt_3().pb_4().bg(theme::black().opacity(BAND_OPACITY))
}

/// A spinner on a dark disc, to show on any picture.
fn spinner_disc() -> gpui::Div {
    div().p_3().rounded_full().bg(theme::black().opacity(0.45)).child(Spinner::new())
}

/// A spinner, over how much has downloaded once that is known. The bar keeps
/// its place until then, so the spinner doesn't jump.
fn downloading(fraction: Option<f32>) -> gpui::Div {
    let part = div().h_full().rounded_full().bg(theme::accent()).w(gpui::relative(fraction.unwrap_or_default()));
    let track = div().w(px(160.)).h(px(4.)).rounded_full();
    let track = track.when(fraction.is_some(), |this| this.bg(theme::white().opacity(0.25)).child(part));
    v_flex().items_center().gap_4().child(Spinner::new()).child(track)
}

/// The seek bar's track: what has played, over what has downloaded (the
/// part a seek can reach), over the rest.
#[cfg(target_os = "macos")]
fn seek_track(played: f32, loaded: f32) -> gpui::Div {
    let part = |fraction: f32| div().absolute().top_0().left_0().h_full().rounded_full().w(gpui::relative(fraction));
    div()
        .h(px(4.))
        .w_full()
        .relative()
        .rounded_full()
        .bg(theme::white().opacity(0.25))
        .child(part(loaded.clamp(0., 1.)).bg(theme::white().opacity(0.25)))
        .child(part(played.clamp(0., 1.)).bg(theme::accent()))
}

/// The viewer is dark in both looks: it takes the night palette's colours.
fn night() -> &'static theme::Palette {
    theme::palette_of(theme::Look::Night)
}

/// A line that qualifies the main text, in the night palette's muted
/// colour: the shared one would follow the app's look.
fn muted(content: impl IntoElement) -> gpui::Div {
    ui::muted(content).text_color(night().text_muted)
}

/// A button that is only an icon, on the viewer's dark bands: in the header
/// and under a playing video. Not the app's ghost button, whose hover
/// follows the app's look.
fn night_button(
    id: &'static str,
    icon: Lucide,
    cx: &mut Context<MediaViewer>,
    press: impl Fn(&mut MediaViewer, &mut Context<MediaViewer>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let button = div().id(id).flex_none().p_1().rounded_md().cursor_pointer().hover(|this| this.bg(night().hover));
    button.child(Icon::new(icon).size(px(22.))).on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
        if event.standard_click() {
            press(this, cx);
        }
    }))
}

/// A round arrow at a side of the viewer, to the photo or video `step`
/// away.
fn nav_arrow(id: &'static str, step: isize, cx: &mut Context<MediaViewer>) -> gpui::Stateful<gpui::Div> {
    let icon = if step < 0 { Lucide::ChevronLeft } else { Lucide::ChevronRight };
    let arrow = div().id(id).absolute().top_0().bottom_0().w(px(96.)).flex().items_center().justify_center();
    arrow
        .cursor_pointer()
        .child(ui::icon_disc(icon, 48.).bg(theme::black().opacity(0.45)))
        // It must not start a pan or a click on the stage beneath.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if event.standard_click() {
                this.go(step, cx);
            }
        }))
}

impl Render for MediaViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(current) = self.current().cloned() else { return div().into_any_element() };
        let picture = self.picture(&current, window, cx);
        let controls = self.controls(cx);
        let has_prev = self.index > 0;
        let has_next = self.index + 1 < self.gallery.len();
        // A profile photo has no time of its own.
        let when = (current.timestamp > 0).then(|| format::day_time(current.timestamp));
        let (index, total) = (self.index + 1, self.gallery.len());
        let counter = (total > 1).then(|| t!("viewer-counter", index = index, total = total));
        let zoomed = self.zoom > 1.;
        let stage_bounds = self.stage.clone();
        let entity = cx.entity_id();
        let (zoom_id, zoom_icon) = ("viewer-zoom-toggle", if zoomed { Lucide::ZoomOut } else { Lucide::ZoomIn });
        let header = h_flex().flex_none().h(px(HEADER_HEIGHT)).bg(theme::black().opacity(BAND_OPACITY)).px_4().gap_3();
        let sender =
            div().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(super::name::short(&current.sender_name));
        let stage = div().id("viewer-stage").flex_1().min_h_0().relative().overflow_hidden();

        let viewer = v_flex()
            .id("viewer")
            .track_focus(&self.focus)
            .size_full()
            .bg(theme::black().opacity(BACKDROP_OPACITY))
            .on_key_down(cx.listener(Self::on_key))
            .child(
                header
                    .child(v_flex().flex_1().min_w_0().child(sender).children(when.map(muted)))
                    .children(counter.map(muted))
                    .when(zoomed, |this| this.child(muted(format!("{:.0}%", self.zoom * 100.))))
                    .child(night_button(zoom_id, zoom_icon, cx, |this, cx| {
                        if this.zoom > 1. {
                            this.reset_zoom(cx);
                        } else {
                            this.zoom_by(CLICK_ZOOM, None, cx);
                        }
                    }))
                    .child(night_button("viewer-close", Lucide::X, cx, |_, cx| cx.emit(ViewerEvent::Close))),
            )
            .child(
                // Clicking the dark area around the media closes the viewer;
                // pinch, ⌘/Ctrl-scroll and clicks on a photo zoom, dragging
                // and scrolling pan.
                stage
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                if stage_bounds.replace(bounds) != bounds {
                                    cx.notify(entity);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(picture)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_stage_mouse_down))
                    .on_mouse_move(cx.listener(Self::on_stage_mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_stage_mouse_up))
                    .on_scroll(cx.listener(Self::on_stage_scroll))
                    .on_pinch(cx.listener(Self::on_stage_pinch))
                    .when(has_prev && !zoomed, |this| this.child(nav_arrow("viewer-prev", -1, cx).left_0()))
                    .when(has_next && !zoomed, |this| this.child(nav_arrow("viewer-next", 1, cx).right_0())),
            )
            .children(controls)
            .children(current.item.caption.clone().map(|caption| band().text_center().child(caption)));
        viewer.text_color(night().text).into_any_element()
    }
}
