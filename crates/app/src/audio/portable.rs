//! Voice messages off macOS: the system's audio through cpal (WASAPI on
//! Windows, ALSA or PulseAudio on Linux) and Opus through libopus, the
//! reference codec, built from source with the usual hardening. Recorded
//! and decoded audio stays in memory.
//!
//! Also built on macOS with the `portable` feature, for its tests.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};

use anyhow::{Context as _, Result, anyhow, bail};
use cpal::{
    FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _},
};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use work_chat_core::voice::{OPUS_RATE, OggOpus};

use super::MicAccess;

const BITRATE: i32 = 32_000;
/// 20 ms at 48 kHz.
const FRAME: usize = 960;
/// The longest Opus packet: 120 ms.
const MAX_PACKET_SAMPLES: usize = 5760;

pub fn encode_opus(samples: &[f32], rate: f64) -> Result<(Vec<Vec<u8>>, u16)> {
    if samples.is_empty() {
        bail!("nothing was recorded");
    }
    let mut encoder =
        Encoder::new(OPUS_RATE, Channels::Mono, Application::Voip).context("Opus encoding is not available")?;
    encoder.set_bitrate(Bitrate::Bits(BITRATE)).context("setting the bitrate")?;
    let pre_skip = u16::try_from(encoder.get_lookahead().context("reading the encoder delay")?).unwrap_or(0);
    let mut pcm = resample(samples, rate, f64::from(OPUS_RATE));
    // Whole frames; the last one padded with silence.
    pcm.resize(pcm.len().div_ceil(FRAME) * FRAME, 0.0);
    let mut out = [0u8; 4000];
    let mut packets = Vec::with_capacity(pcm.len() / FRAME);
    for frame in pcm.as_chunks::<FRAME>().0 {
        let len = encoder.encode_float(frame, &mut out).context("encoding the recording")?;
        packets.push(out[..len].to_vec());
    }
    pcm.fill(0.0);
    Ok((packets, pre_skip))
}

/// Decode someone's voice message. Mono whatever the stream holds: libopus
/// mixes stereo down.
pub fn decode_opus(ogg: &OggOpus) -> Result<Vec<f32>> {
    let mut decoder = Decoder::new(OPUS_RATE, Channels::Mono).context("Opus decoding is not available")?;
    let mut out = vec![0.0f32; MAX_PACKET_SAMPLES];
    let mut samples = Vec::with_capacity(ogg.packets.len() * FRAME);
    for packet in &ogg.packets {
        let len = decoder.decode_float(packet, &mut out, false).context("this voice message is damaged")?;
        samples.extend_from_slice(&out[..len]);
        // Fifteen minutes, with room for the last packet.
        if samples.len() > (super::MAX_SECONDS as usize + 1) * OPUS_RATE as usize {
            bail!("this voice message is too long");
        }
    }
    Ok(samples)
}

/// Neither Linux nor Windows asks the user per app here; a microphone the
/// system keeps from apps shows up as a recording that fails to start.
pub fn microphone_access() -> MicAccess {
    MicAccess::Allowed
}

pub fn request_microphone(done: impl Fn(bool) + Send + 'static) {
    done(true);
}

/// `samples` at `from` Hz, at `to` Hz: linear interpolation, which is
/// plenty for speech.
fn resample(samples: &[f32], from: f64, to: f64) -> Vec<f32> {
    if samples.is_empty() || from <= 0.0 || (from - to).abs() < f64::EPSILON {
        return samples.to_vec();
    }
    let len = (samples.len() as f64 * to / from).round() as usize;
    let step = from / to;
    (0..len)
        .map(|i| {
            let at = i as f64 * step;
            let ix = at as usize;
            let next = samples.get(ix + 1).or(samples.last()).copied().unwrap_or(0.0);
            let here = samples.get(ix).copied().unwrap_or(next);
            here + (next - here) * (at - ix as f64) as f32
        })
        .collect()
}

/// A stream format cpal hands out, read as `f32`.
fn build_input(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    on_data: impl FnMut(&[f32]) + Send + 'static,
) -> Result<Stream> {
    fn build<T>(
        device: &cpal::Device,
        config: StreamConfig,
        mut on_data: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Stream>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let mut buffer = Vec::new();
        device
            .build_input_stream(
                config,
                move |data: &[T], _: &_| {
                    buffer.clear();
                    buffer.extend(data.iter().map(|s| f32::from_sample(*s)));
                    on_data(&buffer);
                },
                |error| tracing::warn!("microphone: {error}"),
                None,
            )
            .map_err(|error| anyhow!("the microphone didn\u{2019}t start: {error}. {}", super::TURN_ON))
    }
    match format {
        SampleFormat::F32 => build::<f32>(device, config, on_data),
        SampleFormat::I16 => build::<i16>(device, config, on_data),
        SampleFormat::U16 => build::<u16>(device, config, on_data),
        SampleFormat::I32 => build::<i32>(device, config, on_data),
        SampleFormat::F64 => build::<f64>(device, config, on_data),
        other => bail!("the microphone\u{2019}s format ({other:?}) isn\u{2019}t supported"),
    }
}

/// Recording from the microphone, into memory. Dropping it stops and
/// throws the audio away.
pub struct Recorder {
    stream: Option<Stream>,
    samples: Arc<Mutex<Vec<f32>>>,
    /// The latest loudness, as `f32` bits.
    level: Arc<AtomicU32>,
    rate: f64,
}

impl Recorder {
    pub fn start() -> Result<Self> {
        let device = cpal::default_host()
            .default_input_device()
            .with_context(|| format!("no microphone is available. {}", super::TURN_ON))?;
        let supported = device.default_input_config().context("the microphone can\u{2019}t be used")?;
        let (rate, channels) = (f64::from(supported.sample_rate()), usize::from(supported.channels()));
        if rate <= 0.0 || channels == 0 {
            bail!("no microphone is available");
        }
        let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
        let level = Arc::new(AtomicU32::new(0));
        let max = (rate as u64 * super::MAX_SECONDS) as usize;
        let (into, loudness) = (samples.clone(), level.clone());
        let stream = build_input(&device, supported.config(), supported.sample_format(), move |data| {
            let frames = data.len() / channels;
            if frames == 0 {
                return;
            }
            let mono: Vec<f32> =
                data.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect();
            let rms = (mono.iter().map(|s| s * s).sum::<f32>() / frames as f32).sqrt();
            loudness.store(rms.to_bits(), Ordering::Relaxed);
            if let Ok(mut all) = into.lock()
                && all.len() < max
            {
                let room = max - all.len();
                all.extend_from_slice(&mono[..frames.min(room)]);
            }
        })?;
        stream.play().map_err(|error| anyhow!("the microphone didn\u{2019}t start: {error}. {}", super::TURN_ON))?;
        Ok(Self { stream: Some(stream), samples, level, rate })
    }

    pub fn seconds(&self) -> f64 {
        self.samples.lock().map_or(0, |s| s.len()) as f64 / self.rate
    }

    /// How loud it is now, from 0 to about 1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Stop and hand over what was recorded, and its sample rate.
    pub fn finish(mut self) -> (Vec<f32>, f64) {
        self.stream.take();
        let samples = self.samples.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default();
        (samples, self.rate)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stream.take();
        if let Ok(mut samples) = self.samples.lock() {
            samples.fill(0.0);
            samples.clear();
        }
    }
}

/// What the player and its audio callback share.
struct Playback {
    samples: Vec<f32>,
    rate: f64,
    /// Where playback is, in source samples, as `f64` bits.
    position: AtomicU64,
    playing: AtomicBool,
    /// Speed, as `f32` bits.
    speed: AtomicU32,
}

impl Playback {
    fn position(&self) -> f64 {
        f64::from_bits(self.position.load(Ordering::Relaxed))
    }

    fn set_position(&self, samples: f64) {
        self.position.store(samples.to_bits(), Ordering::Relaxed);
    }

    /// Fill `out` (`channels` interleaved, at `device_rate`) from where
    /// playback is. At the end it stops and goes back to the start, like
    /// the macOS player.
    fn fill(&self, out: &mut [f32], channels: usize, device_rate: f64) {
        if !self.playing.load(Ordering::Relaxed) || channels == 0 {
            out.fill(0.0);
            return;
        }
        let step = self.rate / device_rate * f64::from(f32::from_bits(self.speed.load(Ordering::Relaxed)));
        let mut at = self.position();
        for frame in out.chunks_mut(channels) {
            let ix = at as usize;
            let value = match (self.samples.get(ix), self.samples.get(ix + 1)) {
                (Some(here), Some(next)) => here + (next - here) * (at - ix as f64) as f32,
                (Some(here), None) => *here,
                _ => {
                    frame.fill(0.0);
                    continue;
                }
            };
            frame.fill(value);
            at += step;
        }
        if at as usize >= self.samples.len() {
            self.playing.store(false, Ordering::Relaxed);
            self.set_position(0.0);
        } else {
            self.set_position(at);
        }
    }
}

/// Plays a WAV file from memory (16-bit PCM, as [`super::wav`] writes).
pub struct Player {
    playback: Arc<Playback>,
    _stream: Stream,
}

impl Player {
    pub fn new(wav: &[u8]) -> Result<Self> {
        let (samples, rate) = read_wav(wav)?;
        let playback = Arc::new(Playback {
            samples,
            rate: f64::from(rate),
            position: AtomicU64::new(0f64.to_bits()),
            playing: AtomicBool::new(false),
            speed: AtomicU32::new(1f32.to_bits()),
        });
        let device = cpal::default_host().default_output_device().context("no speakers are available")?;
        let supported = device.default_output_config().context("the speakers can\u{2019}t be used")?;
        let config = supported.config();
        let (channels, device_rate) = (usize::from(config.channels), f64::from(config.sample_rate));
        let stream = build_output(&device, config, supported.sample_format(), {
            let playback = playback.clone();
            move |out| playback.fill(out, channels, device_rate)
        })?;
        stream.play().map_err(|error| anyhow!("can\u{2019}t play this: {error}"))?;
        Ok(Self { playback, _stream: stream })
    }

    pub fn play(&self) {
        self.playback.playing.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.playback.playing.store(false, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.playback.playing.load(Ordering::Relaxed)
    }

    /// Where playback is, in seconds.
    pub fn position(&self) -> f64 {
        self.playback.position() / self.playback.rate
    }

    pub fn seek(&self, seconds: f64) {
        let last = self.playback.samples.len().saturating_sub(1) as f64;
        self.playback.set_position((seconds.max(0.0) * self.playback.rate).min(last));
    }

    /// Playback speed, 1 being normal.
    pub fn set_rate(&self, rate: f32) {
        self.playback.speed.store(rate.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
    }
}

/// An output stream in whatever format the device takes, filled as `f32`.
fn build_output(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    fill: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<Stream> {
    fn build<T>(
        device: &cpal::Device,
        config: StreamConfig,
        mut fill: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Result<Stream>
    where
        T: SizedSample + FromSample<f32>,
    {
        let mut buffer = Vec::new();
        device
            .build_output_stream(
                config,
                move |out: &mut [T], _: &_| {
                    buffer.resize(out.len(), 0.0);
                    fill(&mut buffer);
                    for (out, sample) in out.iter_mut().zip(&buffer) {
                        *out = T::from_sample(*sample);
                    }
                },
                |error| tracing::warn!("speakers: {error}"),
                None,
            )
            .map_err(|error| anyhow!("can\u{2019}t play this: {error}"))
    }
    match format {
        SampleFormat::F32 => build::<f32>(device, config, fill),
        SampleFormat::I16 => build::<i16>(device, config, fill),
        SampleFormat::U16 => build::<u16>(device, config, fill),
        SampleFormat::I32 => build::<i32>(device, config, fill),
        SampleFormat::F64 => build::<f64>(device, config, fill),
        other => bail!("the speakers\u{2019} format ({other:?}) isn\u{2019}t supported"),
    }
}

/// The samples and rate of a mono 16-bit PCM WAV file.
fn read_wav(bytes: &[u8]) -> Result<(Vec<f32>, u32)> {
    let damaged = || anyhow!("can\u{2019}t play this: not a WAV file this app wrote");
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(damaged());
    }
    let (mut rate, mut format_ok, mut at) = (None, false, 12);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().map_err(|_| damaged())?) as usize;
        let body = bytes.get(at + 8..at + 8 + len).ok_or_else(damaged)?;
        match id {
            b"fmt " if body.len() >= 16 => {
                let pcm = u16::from_le_bytes([body[0], body[1]]) == 1;
                let mono = u16::from_le_bytes([body[2], body[3]]) == 1;
                let bits = u16::from_le_bytes([body[14], body[15]]);
                format_ok = pcm && mono && bits == 16;
                rate = Some(u32::from_le_bytes([body[4], body[5], body[6], body[7]]));
            }
            b"data" => {
                let (Some(rate), true) = (rate.filter(|r| *r > 0), format_ok) else {
                    return Err(damaged());
                };
                let samples =
                    body.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair).to_sample::<f32>()).collect();
                return Ok((samples, rate));
            }
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    Err(damaged())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: f64, seconds: f64) -> Vec<f32> {
        (0..(rate * seconds) as usize)
            .map(|i| (i as f64 * 440.0 * std::f64::consts::TAU / rate).sin() as f32 * 0.5)
            .collect()
    }

    #[test]
    fn encodes_and_decodes_a_tone_with_libopus() {
        for rate in [48_000.0, 44_100.0, 16_000.0] {
            let (packets, pre_skip) = encode_opus(&tone(rate, 2.0), rate).unwrap();
            assert_eq!(packets.len(), 100, "{rate}: 2 s of 20 ms packets");
            let ogg = OggOpus { channels: 1, pre_skip, packets, samples: 96_000 };
            let samples = decode_opus(&ogg).unwrap();
            assert_eq!(samples.len(), 96_000);
            let loud = &samples[usize::from(pre_skip) + 4_800..90_000];
            let rms = (loud.iter().map(|s| s * s).sum::<f32>() / loud.len() as f32).sqrt();
            assert!((rms - 0.35).abs() < 0.08, "{rate}: rms {rms}");
        }
    }

    #[test]
    fn rejects_a_damaged_message() {
        let ogg = OggOpus { channels: 1, pre_skip: 0, packets: vec![vec![0xff; 3]], samples: 0 };
        assert!(decode_opus(&ogg).is_err());
    }

    #[test]
    fn reads_the_wav_files_it_writes() {
        let tone = tone(48_000.0, 0.1);
        let (samples, rate) = read_wav(&super::super::wav(&tone, 48_000)).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(samples.len(), tone.len());
        assert!(samples.iter().zip(&tone).all(|(a, b)| (a - b).abs() < 1e-3));
        assert!(read_wav(b"RIFF\0\0\0\0WAVE").is_err());
        assert!(read_wav(&[0; 3]).is_err());
    }

    #[test]
    fn resampling_keeps_the_duration() {
        let input = tone(44_100.0, 1.0);
        assert_eq!(resample(&input, 44_100.0, 48_000.0).len(), 48_000);
        assert_eq!(resample(&input, 44_100.0, 44_100.0), input);
    }

    #[test]
    fn playback_stops_at_the_end_and_rewinds() {
        let playback = Playback {
            samples: vec![0.5; 100],
            rate: 48_000.0,
            position: AtomicU64::new(0f64.to_bits()),
            playing: AtomicBool::new(true),
            speed: AtomicU32::new(2f32.to_bits()),
        };
        let mut out = vec![0.0; 2 * 40];
        playback.fill(&mut out, 2, 48_000.0);
        assert!(out.iter().all(|s| *s == 0.5));
        assert_eq!(playback.position(), 80.0, "twice the speed");
        playback.fill(&mut out, 2, 48_000.0);
        assert!(!playback.playing.load(Ordering::Relaxed));
        assert_eq!(playback.position(), 0.0);
    }
}
