//! Voice message audio: record from the microphone, encode to Opus, decode
//! and play back. Everything stays in memory: nothing is written to disk.
//!
//! On macOS this is AVFoundation's engine and converter (Apple's own Opus
//! codec), so no codec of our own decodes what other people send. Elsewhere
//! it is cpal and libopus (`portable`).

use anyhow::Result;
use work_chat_core::voice::Voice;

/// The longest voice message, in seconds.
pub const MAX_SECONDS: u64 = 15 * 60;

/// What a recorder and its audio callback share: the mono samples so far,
/// up to [`MAX_SECONDS`], and how loud the latest ones were.
struct Capture {
    samples: std::sync::Mutex<Vec<f32>>,
    /// The latest loudness, as `f32` bits.
    level: std::sync::atomic::AtomicU32,
    rate: f64,
    max: usize,
}

impl Capture {
    fn new(rate: f64) -> Self {
        Self { samples: Default::default(), level: Default::default(), rate, max: (rate as u64 * MAX_SECONDS) as usize }
    }

    /// Take in some mono samples, from the audio callback.
    fn push(&self, mono: &[f32]) {
        if mono.is_empty() {
            return;
        }
        let rms = (mono.iter().map(|s| s * s).sum::<f32>() / mono.len() as f32).sqrt();
        self.level.store(rms.to_bits(), std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut all) = self.samples.lock()
            && all.len() < self.max
        {
            let room = self.max - all.len();
            all.extend_from_slice(&mono[..mono.len().min(room)]);
        }
    }

    fn seconds(&self) -> f64 {
        self.samples.lock().map_or(0, |s| s.len()) as f64 / self.rate
    }

    /// How loud it is now, from 0 to about 1.
    fn level(&self) -> f32 {
        f32::from_bits(self.level.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// What was recorded, and its sample rate.
    fn take(&self) -> (Vec<f32>, f64) {
        (self.samples.lock().map_or_default(|mut s| std::mem::take(&mut *s)), self.rate)
    }

    /// Overwrite what was recorded, for a recording thrown away.
    fn wipe(&self) {
        if let Ok(mut samples) = self.samples.lock() {
            samples.fill(0.0);
            samples.clear();
        }
    }
}

/// A WAV file (16-bit, mono) of `samples` at `rate`, for the player.
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// A received voice message, ready for the player: a WAV file and the
/// loudness over time.
pub struct Decoded {
    pub wav: Vec<u8>,
    pub waveform: Vec<f32>,
    pub seconds: f64,
}

/// Decode an Ogg Opus voice message.
pub fn decode(bytes: &[u8]) -> Result<Decoded> {
    let ogg = work_chat_core::voice::read_ogg_opus(bytes)?;
    let mut samples = imp::decode_opus(&ogg)?;
    // The decoder's start-up delay, then any padding after the end.
    let skip = usize::from(ogg.pre_skip).min(samples.len());
    samples.drain(..skip);
    if ogg.samples > 0 {
        samples.truncate(usize::try_from(ogg.samples).unwrap_or(usize::MAX));
    }
    let rate = work_chat_core::voice::OPUS_RATE;
    Ok(Decoded {
        waveform: work_chat_core::voice::waveform(&samples, work_chat_core::voice::WAVEFORM_BARS),
        seconds: samples.len() as f64 / f64::from(rate),
        wav: wav(&samples, rate),
    })
}

/// Encode recorded audio (mono, at `rate`) as a voice message.
pub fn encode(samples: &[f32], rate: f64) -> Result<Voice> {
    let (packets, pre_skip) = imp::encode_opus(samples, rate)?;
    let out_samples = (samples.len() as f64 * f64::from(work_chat_core::voice::OPUS_RATE) / rate) as u64;
    Ok(Voice {
        packets,
        pre_skip,
        samples: out_samples,
        waveform: work_chat_core::voice::waveform(samples, work_chat_core::voice::WAVEFORM_BARS),
    })
}

pub use imp::{Player, Recorder, microphone_access, request_microphone};

/// Where the user turns microphone access back on, in the user's language.
pub fn turn_on() -> String {
    if cfg!(target_os = "macos") {
        t!("audio-turn-on-macos")
    } else if cfg!(windows) {
        t!("audio-turn-on-windows")
    } else {
        t!("audio-turn-on-linux")
    }
}

/// Whether the app may use the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "only macOS asks for microphone access; elsewhere it is always allowed")
)]
pub enum MicAccess {
    NotAsked,
    Allowed,
    Denied,
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{
        cell::{Cell, RefCell},
        ptr::NonNull,
        sync::Arc,
    };

    use anyhow::{Context as _, Result, anyhow, bail};
    use block2::RcBlock;
    use objc2::{AnyThread as _, rc::Retained, runtime::Bool};
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    use objc2_avf_audio::{
        AVAudioBuffer, AVAudioCommonFormat, AVAudioCompressedBuffer, AVAudioConverter, AVAudioConverterInputStatus,
        AVAudioConverterOutputStatus, AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayer, AVAudioTime,
    };
    use objc2_core_audio_types::{AudioStreamBasicDescription, AudioStreamPacketDescription, kAudioFormatOpus};
    use objc2_foundation::{NSData, NSError};

    use super::{Capture, MicAccess};
    use work_chat_core::voice::{OPUS_RATE, OggOpus};

    const BITRATE: isize = 32_000;
    /// 20 ms at 48 kHz.
    const FRAMES_PER_PACKET: u32 = 960;

    fn describe(error: &NSError) -> String {
        error.localizedDescription().to_string()
    }

    fn opus_format(channels: u32) -> Result<Retained<AVAudioFormat>> {
        let mut desc = AudioStreamBasicDescription {
            mSampleRate: f64::from(OPUS_RATE),
            mFormatID: kAudioFormatOpus,
            mFormatFlags: 0,
            mBytesPerPacket: 0,
            mFramesPerPacket: FRAMES_PER_PACKET,
            mBytesPerFrame: 0,
            mChannelsPerFrame: channels,
            mBitsPerChannel: 0,
            mReserved: 0,
        };
        // SAFETY: the description outlives the call, which copies it.
        unsafe { AVAudioFormat::initWithStreamDescription(AVAudioFormat::alloc(), NonNull::from_mut(&mut desc)) }
            .with_context(|| t!("audio-opus-unavailable"))
    }

    fn float_format(rate: f64, channels: u32) -> Result<Retained<AVAudioFormat>> {
        // SAFETY: plain constructor.
        unsafe {
            AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                AVAudioFormat::alloc(),
                AVAudioCommonFormat::PCMFormatFloat32,
                rate,
                channels,
                false,
            )
        }
        .with_context(|| t!("audio-format-unavailable"))
    }

    pub fn encode_opus(samples: &[f32], rate: f64) -> Result<(Vec<Vec<u8>>, u16)> {
        if samples.is_empty() {
            bail!(t!("audio-nothing-recorded"));
        }
        let input_format = float_format(rate, 1)?;
        let opus = opus_format(1)?;
        let frames = u32::try_from(samples.len()).with_context(|| t!("audio-recording-too-long"))?;
        // SAFETY: AVFoundation calls with live objects; the buffer is filled
        // within its capacity, and the input block runs only during
        // `convert`, while everything it touches is alive.
        unsafe {
            let converter = AVAudioConverter::initFromFormat_toFormat(AVAudioConverter::alloc(), &input_format, &opus)
                .with_context(|| t!("audio-encoding-unavailable"))?;
            converter.setBitRate(BITRATE);
            let pcm =
                AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(AVAudioPCMBuffer::alloc(), &input_format, frames)
                    .with_context(|| t!("audio-allocating"))?;
            let channel = *pcm.floatChannelData();
            std::ptr::copy_nonoverlapping(samples.as_ptr(), channel.as_ptr(), samples.len());
            pcm.setFrameLength(frames);

            let fed = Cell::new(false);
            let block = RcBlock::new(|_: u32, status: NonNull<AVAudioConverterInputStatus>| -> *mut AVAudioBuffer {
                if fed.replace(true) {
                    status.write(AVAudioConverterInputStatus::EndOfStream);
                    return std::ptr::null_mut();
                }
                status.write(AVAudioConverterInputStatus::HaveData);
                Retained::as_ptr(&pcm) as *mut AVAudioBuffer
            });
            let max_packet = converter.maximumOutputPacketSize().max(1500);
            let mut packets = Vec::new();
            loop {
                let out = AVAudioCompressedBuffer::initWithFormat_packetCapacity_maximumPacketSize(
                    AVAudioCompressedBuffer::alloc(),
                    &opus,
                    32,
                    max_packet,
                );
                let mut error = None;
                let status = converter.convertToBuffer_error_withInputFromBlock(
                    &out,
                    Some(&mut error),
                    &*block as *const _ as *mut _,
                );
                if status == AVAudioConverterOutputStatus::Error {
                    return Err(anyhow!(t!(
                        "audio-encoding-failed",
                        error = error.as_deref().map_or_default(describe)
                    )));
                }
                let data = out.data().as_ptr().cast::<u8>();
                let descriptions = out.packetDescriptions();
                for index in 0..out.packetCount() as usize {
                    let desc = *descriptions.add(index);
                    let start = usize::try_from(desc.mStartOffset).with_context(|| t!("audio-bad-packet"))?;
                    let bytes = std::slice::from_raw_parts(data.add(start), desc.mDataByteSize as usize);
                    packets.push(bytes.to_vec());
                }
                if status != AVAudioConverterOutputStatus::HaveData {
                    break;
                }
            }
            let pre_skip = u16::try_from(converter.primeInfo().leadingFrames).unwrap_or(312);
            Ok((packets, pre_skip))
        }
    }

    pub fn decode_opus(ogg: &OggOpus) -> Result<Vec<f32>> {
        let channels = u32::from(ogg.channels);
        if !(1..=2).contains(&channels) {
            bail!(t!("audio-channels-unsupported", channels = channels));
        }
        let opus = opus_format(channels)?;
        let output_format = float_format(f64::from(OPUS_RATE), channels)?;
        // SAFETY: as in `encode_opus`; each input buffer stays alive in
        // `current` until the converter asks for the next one.
        unsafe {
            let converter = AVAudioConverter::initFromFormat_toFormat(AVAudioConverter::alloc(), &opus, &output_format)
                .with_context(|| t!("audio-decoding-unavailable"))?;
            let next = Cell::new(0usize);
            let current: RefCell<Option<Retained<AVAudioCompressedBuffer>>> = RefCell::new(None);
            let block = RcBlock::new(|_: u32, status: NonNull<AVAudioConverterInputStatus>| -> *mut AVAudioBuffer {
                let Some(packet) = ogg.packets.get(next.get()) else {
                    status.write(AVAudioConverterInputStatus::EndOfStream);
                    return std::ptr::null_mut();
                };
                next.update(|v| v + 1);
                let buffer = AVAudioCompressedBuffer::initWithFormat_packetCapacity_maximumPacketSize(
                    AVAudioCompressedBuffer::alloc(),
                    &opus,
                    1,
                    packet.len().max(1) as isize,
                );
                std::ptr::copy_nonoverlapping(packet.as_ptr(), buffer.data().as_ptr().cast::<u8>(), packet.len());
                *buffer.packetDescriptions() = AudioStreamPacketDescription {
                    mStartOffset: 0,
                    mVariableFramesInPacket: 0,
                    mDataByteSize: packet.len() as u32,
                };
                buffer.setPacketCount(1);
                buffer.setByteLength(packet.len() as u32);
                status.write(AVAudioConverterInputStatus::HaveData);
                let pointer = Retained::as_ptr(&buffer) as *mut AVAudioBuffer;
                *current.borrow_mut() = Some(buffer);
                pointer
            });
            let capacity = FRAMES_PER_PACKET * 32;
            // A received file can be packed with silence that decodes to
            // gigabytes: stop at the longest message we would record.
            let max_samples = OPUS_RATE as usize * super::MAX_SECONDS as usize;
            let mut samples = Vec::new();
            loop {
                let out = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    &output_format,
                    capacity,
                )
                .with_context(|| t!("audio-allocating"))?;
                let mut error = None;
                let status = converter.convertToBuffer_error_withInputFromBlock(
                    &out,
                    Some(&mut error),
                    &*block as *const _ as *mut _,
                );
                if status == AVAudioConverterOutputStatus::Error {
                    return Err(anyhow!(t!(
                        "audio-decoding-failed",
                        error = error.as_deref().map_or_default(describe)
                    )));
                }
                let frames = out.frameLength() as usize;
                let data = out.floatChannelData();
                let left = std::slice::from_raw_parts((*data).as_ptr(), frames);
                if channels == 2 {
                    let right = std::slice::from_raw_parts((*data.add(1)).as_ptr(), frames);
                    samples.extend(left.iter().zip(right).map(|(l, r)| (l + r) / 2.0));
                } else {
                    samples.extend_from_slice(left);
                }
                if samples.len() >= max_samples {
                    samples.truncate(max_samples);
                    break;
                }
                if status != AVAudioConverterOutputStatus::HaveData {
                    break;
                }
            }
            Ok(samples)
        }
    }

    pub fn microphone_access() -> MicAccess {
        // SAFETY: plain AVFoundation calls.
        unsafe {
            let Some(audio) = AVMediaTypeAudio else { return MicAccess::Denied };
            match AVCaptureDevice::authorizationStatusForMediaType(audio) {
                AVAuthorizationStatus::NotDetermined => MicAccess::NotAsked,
                AVAuthorizationStatus::Authorized => MicAccess::Allowed,
                _ => MicAccess::Denied,
            }
        }
    }

    /// Ask macOS for the microphone; `done` gets the answer, on some thread.
    pub fn request_microphone(done: impl Fn(bool) + Send + 'static) {
        let block = RcBlock::new(move |granted: Bool| done(granted.as_bool()));
        // SAFETY: plain AVFoundation call; the block is copied by it.
        unsafe {
            if let Some(audio) = AVMediaTypeAudio {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &block);
            }
        }
    }

    /// Recording from the microphone, into memory. Dropping it stops and
    /// throws the audio away.
    pub struct Recorder {
        engine: Retained<AVAudioEngine>,
        capture: Arc<Capture>,
    }

    impl Recorder {
        pub fn start() -> Result<Self> {
            // SAFETY: AVFoundation calls with live objects. The tap block
            // runs on an audio thread and only touches the shared buffers.
            unsafe {
                let engine = AVAudioEngine::new();
                let input = engine.inputNode();
                let format = input.outputFormatForBus(0);
                let rate = format.sampleRate();
                let channels = format.channelCount() as usize;
                if rate <= 0.0 || channels == 0 {
                    bail!(t!("audio-no-microphone"));
                }
                let capture = Arc::new(Capture::new(rate));
                let tap_capture = capture.clone();
                let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
                    let buffer = buffer.as_ref();
                    let frames = buffer.frameLength() as usize;
                    let data = buffer.floatChannelData();
                    if data.is_null() || frames == 0 {
                        return;
                    }
                    let mut mono = vec![0.0f32; frames];
                    for channel in 0..channels {
                        let samples = std::slice::from_raw_parts((*data.add(channel)).as_ptr(), frames);
                        for (out, sample) in mono.iter_mut().zip(samples) {
                            *out += sample / channels as f32;
                        }
                    }
                    tap_capture.push(&mono);
                });
                input.installTapOnBus_bufferSize_format_block(0, 4096, Some(&format), &*tap as *const _ as *mut _);
                engine.prepare();
                engine
                    .startAndReturnError()
                    .map_err(|error| anyhow!(t!("audio-microphone-failed", error = describe(&error))))?;
                Ok(Self { engine, capture })
            }
        }

        pub fn seconds(&self) -> f64 {
            self.capture.seconds()
        }

        /// How loud it is now, from 0 to about 1.
        pub fn level(&self) -> f32 {
            self.capture.level()
        }

        /// Stop and hand over what was recorded, and its sample rate.
        pub fn finish(self) -> (Vec<f32>, f64) {
            self.stop();
            self.capture.take()
        }

        fn stop(&self) {
            // SAFETY: plain AVFoundation calls.
            unsafe {
                self.engine.inputNode().removeTapOnBus(0);
                self.engine.stop();
            }
        }
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            self.stop();
            self.capture.wipe();
        }
    }

    /// Plays a WAV file from memory.
    pub struct Player {
        player: Retained<AVAudioPlayer>,
    }

    impl Player {
        pub fn new(wav: &[u8]) -> Result<Self> {
            let data = NSData::with_bytes(wav);
            // SAFETY: plain AVFoundation calls.
            let player = unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }
                .map_err(|error| anyhow!(t!("audio-cannot-play", error = describe(&error))))?;
            // SAFETY: as above.
            unsafe {
                player.setEnableRate(true);
                player.prepareToPlay();
            }
            Ok(Self { player })
        }

        pub fn play(&self) {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.play() };
        }

        pub fn pause(&self) {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.pause() };
        }

        pub fn is_playing(&self) -> bool {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.isPlaying() }
        }

        /// Where playback is, in seconds.
        pub fn position(&self) -> f64 {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.currentTime() }
        }

        pub fn seek(&self, seconds: f64) {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.setCurrentTime(seconds.max(0.0)) };
        }

        /// Playback speed, 1 being normal.
        pub fn set_rate(&self, rate: f32) {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.setRate(rate) };
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            // SAFETY: plain AVFoundation call.
            unsafe { self.player.stop() };
        }
    }
}

#[cfg(not(target_os = "macos"))]
use portable as imp;

// Off macOS; on macOS too with the portable feature, for its tests.
#[cfg(any(not(target_os = "macos"), feature = "portable"))]
mod portable;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    fn tone(rate: f64, seconds: f64) -> Vec<f32> {
        Vec::from_fn((rate * seconds) as usize, |i| {
            (i as f64 * 440.0 * std::f64::consts::TAU / rate).sin() as f32 * 0.5
        })
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn encodes_and_decodes_a_tone() {
        for rate in [48_000.0, 44_100.0] {
            let voice = encode(&tone(rate, 2.0), rate).unwrap();
            assert!(voice.packets.len() >= 99, "{} packets", voice.packets.len());
            assert_eq!(voice.duration().as_millis(), 2000);
            let decoded = decode(&voice.to_ogg().unwrap()).unwrap();
            assert!((decoded.seconds - 2.0).abs() < 0.03, "{} s", decoded.seconds);
            // Loud all the way through.
            assert!(decoded.waveform[10..50].iter().all(|v| *v > 0.5), "{:?}", decoded.waveform);
        }
    }

    /// A message recorded on a Mac plays on Linux and Windows, and the
    /// other way round: Apple’s Opus codec and libopus read each other.
    #[cfg(all(target_os = "macos", feature = "portable"))]
    #[test]
    fn mac_and_libopus_messages_play_on_each_other() {
        use work_chat_core::voice::OggOpus;
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        let input = tone(48_000.0, 1.0);
        for (encode, decode) in [
            (
                imp::encode_opus as fn(&[f32], f64) -> Result<(Vec<Vec<u8>>, u16)>,
                portable::decode_opus as fn(&OggOpus) -> Result<Vec<f32>>,
            ),
            (portable::encode_opus, imp::decode_opus),
        ] {
            let (packets, pre_skip) = encode(&input, 48_000.0).unwrap();
            let samples = decode(&OggOpus { channels: 1, pre_skip, packets, samples: 48_000 }).unwrap();
            let loud = &samples[usize::from(pre_skip) + 4_800..44_000];
            assert!((rms(loud) - 0.35).abs() < 0.08, "rms {}", rms(loud));
        }
    }

    #[test]
    fn wav_header_describes_the_samples() {
        let bytes = wav(&[0.0, 1.0, -1.0], 48_000);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(bytes.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([bytes[46], bytes[47]]), i16::MAX);
    }
}
