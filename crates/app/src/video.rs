//! In-app video playback.
//!
//! On macOS AVFoundation decodes (in hardware, with sound) and hands back
//! CoreVideo frames, which gpui's `surface` element draws without copying.
//! It plays a video while it downloads: AVFoundation asks for its bytes
//! through a resource loader, which answers from the decrypted part and
//! holds what isn't there yet, so the player waits as for a slow network.
//! Other platforms have no player yet; the viewer offers the system player
//! there.

#[cfg(target_os = "macos")]
pub use macos::VideoPlayer;

#[cfg(target_os = "macos")]
mod macos {
    use std::{cell::RefCell, fs::File, os::unix::fs::FileExt as _, ptr::NonNull};

    use anyhow::{Result, bail};
    use dispatch2::DispatchQueue;
    use gpui::SurfaceSource;
    use objc2::{
        AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, Message as _, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, ProtocolObject},
    };
    use objc2_av_foundation::{
        AVAssetResourceLoader, AVAssetResourceLoaderDelegate, AVAssetResourceLoadingRequest, AVPlayer, AVPlayerItem,
        AVPlayerItemStatus, AVPlayerItemVideoOutput, AVPlayerTimeControlStatus, AVURLAsset,
    };
    use objc2_core_foundation::{CFRetained, CFString};
    use objc2_core_media::CMTime;
    use objc2_core_video::{
        CVGetCurrentHostTime, CVPixelBuffer, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    };
    use objc2_foundation::{NSData, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString, NSURL};
    use work_chat_core::media::{MediaStream, StreamState};

    /// The most bytes handed to one request per frame.
    const SLICE: u64 = 1 << 20;

    define_class!(
        /// Keeps AVFoundation's requests for the video's bytes until
        /// [`VideoPlayer::pump`] answers them. Called on the main queue.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "WorkChatVideoLoader"]
        #[ivars = RefCell<Vec<Retained<AVAssetResourceLoadingRequest>>>]
        struct Loader;

        unsafe impl NSObjectProtocol for Loader {}

        unsafe impl AVAssetResourceLoaderDelegate for Loader {
            #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
            fn should_wait(&self, _: &AVAssetResourceLoader, request: &AVAssetResourceLoadingRequest) -> bool {
                self.ivars().borrow_mut().push(request.retain());
                true
            }

            #[unsafe(method(resourceLoader:didCancelLoadingRequest:))]
            fn did_cancel(&self, _: &AVAssetResourceLoader, request: &AVAssetResourceLoadingRequest) {
                self.ivars().borrow_mut().retain(|kept| !std::ptr::eq(&**kept, request));
            }
        }
    );

    /// One playing video. Lives on the main thread, like every AppKit object.
    pub struct VideoPlayer {
        player: Retained<AVPlayer>,
        item: Retained<AVPlayerItem>,
        output: Retained<AVPlayerItemVideoOutput>,
        frame: Option<CFRetained<CVPixelBuffer>>,
        /// Held here: the asset holds its delegate weakly.
        loader: Retained<Loader>,
        stream: MediaStream,
        file: RefCell<Option<File>>,
    }

    impl VideoPlayer {
        /// Play `stream` as it downloads.
        pub fn stream(stream: MediaStream) -> Result<Self> {
            let Some(mtm) = MainThreadMarker::new() else {
                bail!("video playback must start on the main thread");
            };
            // A scheme of its own, so AVFoundation asks the loader for it.
            let url = NSURL::URLWithString(&NSString::from_str("workchat-video://stream"));
            let Some(url) = url else { bail!("the stream address is not valid") };
            let loader = Loader::alloc(mtm).set_ivars(RefCell::default());
            // SAFETY: NSObject's `init` on a freshly allocated object.
            let loader: Retained<Loader> = unsafe { msg_send![super(loader), init] };
            // SAFETY: plain AVFoundation calls on the main thread with valid
            // objects; the loader's delegate methods run on the main queue,
            // as its RefCell needs; the attributes dictionary has the
            // documented key/value types.
            unsafe {
                let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
                asset
                    .resourceLoader()
                    .setDelegate_queue(Some(ProtocolObject::from_ref(&*loader)), Some(DispatchQueue::main()));
                let item = AVPlayerItem::playerItemWithAsset(&asset, mtm);
                // gpui's renderer only draws bi-planar full-range YCbCr frames.
                let key: &CFString = kCVPixelBufferPixelFormatTypeKey;
                let key: &NSString = &*(key as *const CFString).cast::<NSString>();
                let format = NSNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange as i32);
                let format: &AnyObject = &format;
                let attributes = NSDictionary::from_slices(&[key], &[format]);
                let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                    AVPlayerItemVideoOutput::alloc(),
                    Some(&attributes),
                );
                item.addOutput(&output);
                let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
                // As AVFoundation asks of a loader that feeds the media: its
                // guesses of when data comes don't hold for one.
                player.setAutomaticallyWaitsToMinimizeStalling(false);
                Ok(Self { player, item, output, frame: None, loader, stream, file: RefCell::default() })
            }
        }

        /// Answer AVFoundation's requests with what has downloaded.
        fn pump(&self) {
            let state = self.stream.state();
            let waiting = std::mem::take(&mut *self.loader.ivars().borrow_mut());
            let waiting: Vec<_> = waiting.into_iter().filter(|request| !self.answer(request, &state)).collect();
            self.loader.ivars().borrow_mut().extend(waiting);
        }

        /// Answer what is there of `request`: whether it is done with.
        fn answer(&self, request: &AVAssetResourceLoadingRequest, state: &StreamState) -> bool {
            // SAFETY: valid objects, on the main thread.
            unsafe {
                if request.isCancelled() || request.isFinished() {
                    return true;
                }
                if matches!(state.end, Some(Err(_))) {
                    request.finishLoadingWithError(Some(&NSError::new(-1, &NSString::from_str("WorkChatVideo"))));
                    return true;
                }
                let (Some(video_type), Some(total)) = (state.video_type, state.total) else { return false };
                if let Some(info) = request.contentInformationRequest() {
                    info.setContentType(Some(&NSString::from_str(video_type)));
                    info.setContentLength(total as i64);
                    info.setByteRangeAccessSupported(true);
                }
                let Some(data) = request.dataRequest() else {
                    request.finishLoading();
                    return true;
                };
                let end = match data.requestsAllDataToEndOfResource() {
                    true => total,
                    false => (data.requestedOffset() as u64).saturating_add(data.requestedLength() as u64).min(total),
                };
                let from = data.currentOffset() as u64;
                let until = end.min(state.written).min(from + SLICE);
                if until > from {
                    let mut bytes = vec![0; (until - from) as usize];
                    if let Err(error) = self.read_at(&mut bytes, from) {
                        tracing::warn!("could not read the video for the player: {error}");
                        request.finishLoadingWithError(Some(&NSError::new(-1, &NSString::from_str("WorkChatVideo"))));
                        return true;
                    }
                    data.respondWithData(&NSData::with_bytes(&bytes));
                }
                if data.currentOffset() as u64 >= end {
                    request.finishLoading();
                    return true;
                }
                false
            }
        }

        fn read_at(&self, bytes: &mut [u8], offset: u64) -> std::io::Result<()> {
            let mut file = self.file.borrow_mut();
            let file = match &mut *file {
                Some(file) => file,
                none => none.insert(File::open(self.stream.path())?),
            };
            file.read_exact_at(bytes, offset)
        }

        /// How much of the video has downloaded, from 0 to 1.
        pub fn loaded(&self) -> f64 {
            let state = self.stream.state();
            match (&state.end, state.total) {
                (Some(Ok(())), _) => 1.,
                (_, Some(total)) if total > 0 => (state.written as f64 / total as f64).min(1.),
                _ => 0.,
            }
        }

        /// Whether it is still downloading, or AVFoundation waits for bytes:
        /// the player needs frames drawn until it isn't.
        pub fn is_loading(&self) -> bool {
            self.stream.state().end.is_none() || !self.loader.ivars().borrow().is_empty()
        }

        /// Whether it would play but waits for the video to download further.
        pub fn is_buffering(&self) -> bool {
            // SAFETY: valid objects.
            unsafe {
                self.player.rate() != 0.
                    && (self.player.timeControlStatus() == AVPlayerTimeControlStatus::WaitingToPlayAtSpecifiedRate
                        || self.item.isPlaybackBufferEmpty())
            }
        }

        /// The frame to show now; the previous one while no new one is due.
        pub fn frame(&mut self) -> Option<SurfaceSource> {
            self.pump();
            // SAFETY: valid objects; the returned buffer is +1 retained and
            // ownership moves into the CFRetained.
            unsafe {
                let now = self.output.itemTimeForMachAbsoluteTime(CVGetCurrentHostTime() as i64);
                if self.output.hasNewPixelBufferForItemTime(now)
                    && let Some(buffer) =
                        self.output.copyPixelBufferForItemTime_itemTimeForDisplay(now, std::ptr::null_mut())
                {
                    let raw = Retained::into_raw(buffer);
                    self.frame = Some(CFRetained::from_raw(NonNull::new_unchecked(raw)));
                }
            }
            self.frame.clone().map(SurfaceSource::from)
        }

        /// Pixel size of the current frame.
        pub fn frame_size(&self) -> Option<(u32, u32)> {
            let frame = self.frame.as_ref()?;
            let width = objc2_core_video::CVPixelBufferGetWidth(frame);
            let height = objc2_core_video::CVPixelBufferGetHeight(frame);
            (width > 0 && height > 0).then_some((width as u32, height as u32))
        }

        pub fn failed(&self) -> Option<String> {
            if let Some(Err(error)) = self.stream.state().end {
                tracing::warn!("the video stopped downloading: {error}");
                return Some(t!("video-cannot-play"));
            }
            // SAFETY: valid object.
            unsafe {
                (self.item.status() == AVPlayerItemStatus::Failed).then(|| {
                    self.item
                        .error()
                        .map(|error| error.localizedDescription().to_string())
                        .unwrap_or_else(|| t!("video-cannot-play"))
                })
            }
        }

        pub fn is_playing(&self) -> bool {
            // SAFETY: valid object.
            unsafe { self.player.rate() != 0. }
        }

        pub fn play(&self) {
            // Start over when play is pressed at the end.
            if self.duration().is_some_and(|d| self.position() >= d - 0.05) {
                self.seek(0.);
            }
            // SAFETY: valid object.
            unsafe { self.player.play() }
        }

        pub fn pause(&self) {
            // SAFETY: valid object.
            unsafe { self.player.pause() }
        }

        pub fn toggle(&self) {
            if self.is_playing() { self.pause() } else { self.play() }
        }

        /// Seconds from the start.
        pub fn position(&self) -> f64 {
            // SAFETY: valid object; CMTime is plain data.
            let seconds = unsafe { self.player.currentTime().seconds() };
            if seconds.is_finite() { seconds.max(0.) } else { 0. }
        }

        pub fn duration(&self) -> Option<f64> {
            // SAFETY: valid object; CMTime is plain data.
            let seconds = unsafe { self.item.duration().seconds() };
            (seconds.is_finite() && seconds > 0.).then_some(seconds)
        }

        /// Seek to `seconds`, or as far as has downloaded: bytes stand in
        /// for time there, less a second for the guess.
        pub fn seek(&self, seconds: f64) {
            let loaded = self.loaded();
            let seconds = match self.duration() {
                Some(duration) if loaded < 1. => seconds.min((duration * loaded - 1.).max(0.)),
                _ => seconds,
            };
            // SAFETY: valid object; zero tolerance gives an exact seek.
            unsafe {
                let time = CMTime::with_seconds(seconds, 600);
                let zero = CMTime::with_seconds(0., 600);
                self.player.seekToTime_toleranceBefore_toleranceAfter(time, zero, zero);
            }
        }

        pub fn is_muted(&self) -> bool {
            // SAFETY: valid object.
            unsafe { self.player.isMuted() }
        }

        pub fn set_muted(&self, muted: bool) {
            // SAFETY: valid object.
            unsafe { self.player.setMuted(muted) }
        }
    }

    impl Drop for VideoPlayer {
        fn drop(&mut self) {
            self.pause();
        }
    }
}
