//! In-app video playback.
//!
//! On macOS AVFoundation decodes (in hardware, with sound) and hands back
//! CoreVideo frames, which gpui's `surface` element draws without copying.
//! Other platforms have no player yet; the viewer offers the system player
//! there.

#[cfg(target_os = "macos")]
pub use macos::VideoPlayer;

#[cfg(target_os = "macos")]
mod macos {
    use std::{path::Path, ptr::NonNull};

    use anyhow::{Result, bail};
    use gpui::SurfaceSource;
    use objc2::{AnyThread as _, MainThreadMarker, rc::Retained, runtime::AnyObject};
    use objc2_av_foundation::{AVPlayer, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput};
    use objc2_core_foundation::{CFRetained, CFString};
    use objc2_core_media::CMTime;
    use objc2_core_video::{
        CVGetCurrentHostTime, CVPixelBuffer, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

    /// One playing video. Lives on the main thread, like every AppKit object.
    pub struct VideoPlayer {
        player: Retained<AVPlayer>,
        item: Retained<AVPlayerItem>,
        output: Retained<AVPlayerItemVideoOutput>,
        frame: Option<CFRetained<CVPixelBuffer>>,
    }

    impl VideoPlayer {
        pub fn open(path: &Path) -> Result<Self> {
            let Some(mtm) = MainThreadMarker::new() else {
                bail!("video playback must start on the main thread");
            };
            let Some(path) = path.to_str() else { bail!("the file path is not valid UTF-8") };
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            // SAFETY: plain AVFoundation calls on the main thread with valid
            // objects; the attributes dictionary has the documented key/value
            // types.
            unsafe {
                let item = AVPlayerItem::playerItemWithURL(&url, mtm);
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
                Ok(Self { player, item, output, frame: None })
            }
        }

        /// The frame to show now; the previous one while no new one is due.
        pub fn frame(&mut self) -> Option<SurfaceSource> {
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
            // SAFETY: valid object.
            unsafe {
                (self.item.status() == AVPlayerItemStatus::Failed).then(|| {
                    self.item
                        .error()
                        .map(|error| error.localizedDescription().to_string())
                        .unwrap_or_else(|| "This video can't be played".to_owned())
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

        pub fn seek(&self, seconds: f64) {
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
