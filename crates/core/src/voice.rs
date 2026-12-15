//! Voice messages: wrap Opus packets in an Ogg file (RFC 7845), the way
//! other Matrix clients send them, and read one back. Everything stays in
//! memory; recording and the codec itself are the app's business.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use matrix_sdk::ruma::OwnedEventId;

/// Opus always runs at 48 kHz.
pub const OPUS_RATE: u32 = 48_000;
/// How many bars a voice message's waveform has.
pub const WAVEFORM_BARS: usize = 64;

/// A voice message ready to send: Opus packets, mono, at 48 kHz.
pub struct Voice {
    pub packets: Vec<Vec<u8>>,
    /// Samples the decoder must drop at the start (the encoder's delay).
    pub pre_skip: u16,
    /// How many samples of real audio there are, after the pre-skip.
    pub samples: u64,
    /// Loudness, from 0 to 1, over the length of the message.
    pub waveform: Vec<f32>,
}

impl Voice {
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.samples * 1000 / u64::from(OPUS_RATE))
    }

    /// The Ogg Opus file.
    pub fn to_ogg(&self) -> Result<Vec<u8>> {
        ogg_opus(&self.packets, self.pre_skip, self.samples)
    }
}

/// An Ogg Opus file read back: its packets and what the header says.
#[derive(Debug)]
pub struct OggOpus {
    pub channels: u8,
    pub pre_skip: u16,
    pub packets: Vec<Vec<u8>>,
    /// Samples to play, after the pre-skip; from the last page's position.
    pub samples: u64,
}

const SERIAL: u32 = 0x6d63_7663;

fn ogg_opus(packets: &[Vec<u8>], pre_skip: u16, samples: u64) -> Result<Vec<u8>> {
    use ogg::writing::{PacketWriteEndInfo, PacketWriter};

    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1); // version
    head.push(1); // channels
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&OPUS_RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    head.push(0); // channel mapping family: mono or stereo

    let vendor = b"work-chat";
    let mut tags = Vec::new();
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes()); // no comments

    let mut out = Vec::new();
    let mut writer = PacketWriter::new(&mut out);
    writer.write_packet(head, SERIAL, PacketWriteEndInfo::EndPage, 0)?;
    writer.write_packet(tags, SERIAL, PacketWriteEndInfo::EndPage, 0)?;

    // The granule position counts samples, pre-skip included; the last page
    // marks where the real audio ends, so trailing padding is dropped.
    let end = u64::from(pre_skip) + samples;
    let mut position = 0u64;
    for (index, packet) in packets.iter().enumerate() {
        let frames = packet_samples(packet).context("an Opus packet is malformed")?;
        position += u64::from(frames);
        let last = index + 1 == packets.len();
        let info = if last {
            PacketWriteEndInfo::EndStream
        } else if (index + 1) % 50 == 0 {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        let granule = if last { end.min(position) } else { position };
        writer.write_packet(packet.clone(), SERIAL, info, granule)?;
    }
    drop(writer);
    Ok(out)
}

/// Read an Ogg Opus file into its packets.
/// The longest voice message that is played: recordings stop at 15
/// minutes. Decoded, a minute takes about 11 MB a channel.
pub const MAX_VOICE_SECONDS: u32 = 20 * 60;

/// Read an Ogg Opus voice message, refusing one longer than
/// [`MAX_VOICE_SECONDS`] before anything is decoded: an Opus packet of a
/// byte or two can stand for 120 ms of sound, so a small file could
/// otherwise decode to gigabytes.
pub fn read_ogg_opus(bytes: &[u8]) -> Result<OggOpus> {
    let mut reader = ogg::reading::PacketReader::new(std::io::Cursor::new(bytes));
    let head = reader.read_packet()?.context("the file is empty")?;
    let data = &head.data;
    if data.len() < 19 || &data[..8] != b"OpusHead" {
        bail!("not an Ogg Opus file");
    }
    let channels = data[9];
    let pre_skip = u16::from_le_bytes([data[10], data[11]]);
    let serial = head.stream_serial();
    // The comment header; nothing in it is needed.
    reader.read_packet()?.context("the file ends after its header")?;
    let mut packets = Vec::new();
    let mut granule = 0;
    let mut length: u64 = 0;
    let most = u64::from(MAX_VOICE_SECONDS) * u64::from(OPUS_RATE);
    while let Some(packet) = reader.read_packet()? {
        if packet.stream_serial() != serial {
            continue;
        }
        length += u64::from(packet_samples(&packet.data).context("an Opus packet is malformed")?);
        if length > most {
            bail!("the voice message is longer than {} minutes", MAX_VOICE_SECONDS / 60);
        }
        if packet.last_in_page() {
            granule = packet.absgp_page();
        }
        packets.push(packet.data);
    }
    let samples = granule.saturating_sub(u64::from(pre_skip));
    Ok(OggOpus { channels, pre_skip, packets, samples })
}

/// How many 48 kHz samples an Opus packet holds (RFC 6716, section 3.1).
pub fn packet_samples(packet: &[u8]) -> Option<u32> {
    let toc = *packet.first()?;
    let config = toc >> 3;
    // Frame length in units of 2.5 ms (120 samples).
    let units = match config {
        0..=11 => [4, 8, 16, 24][usize::from(config % 4)],
        12..=15 => [4, 8][usize::from(config % 2)],
        _ => [1, 2, 4, 8][usize::from(config % 4)],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(*packet.get(1)? & 0x3f),
    };
    let samples = units * 120 * frames;
    // A packet holds at most 120 ms.
    (frames > 0 && samples <= 5760).then_some(samples)
}

/// Loudness over time, as `bars` values from 0 to 1, for drawing.
pub fn waveform(samples: &[f32], bars: usize) -> Vec<f32> {
    if samples.is_empty() || bars == 0 {
        return Vec::new();
    }
    let chunk = samples.len().div_ceil(bars);
    let levels: Vec<f32> = samples
        .chunks(chunk)
        .map(|chunk| (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32).sqrt())
        .collect();
    let peak = levels.iter().copied().fold(0.0f32, f32::max);
    if peak <= f32::EPSILON {
        return vec![0.0; levels.len()];
    }
    levels.iter().map(|level| (level / peak).clamp(0.0, 1.0)).collect()
}

impl crate::timeline::RoomTimeline {
    /// Send a voice message through the send queue.
    pub async fn send_voice(&self, voice: Voice, reply_to: Option<OwnedEventId>) -> Result<()> {
        crate::activity::act(
            format!(
                "send voice message: {} seconds, reply {}, {}",
                voice.samples / 48_000,
                reply_to.is_some(),
                self.place()
            ),
            async move {
                use matrix_sdk::{
                    attachment::{AttachmentInfo, BaseAudioInfo},
                    ruma::UInt,
                };
                use matrix_sdk_ui::timeline::{AttachmentConfig, AttachmentSource};

                let bytes = voice.to_ogg()?;
                let info = AttachmentInfo::Voice(BaseAudioInfo {
                    duration: Some(voice.duration()),
                    size: UInt::new(bytes.len() as u64),
                    waveform: Some(voice.waveform),
                });
                let config = AttachmentConfig { info: Some(info), in_reply_to: reply_to, ..Default::default() };
                let mime: mime_guess::Mime = "audio/ogg".parse().context("the audio type")?;
                self.timeline
                    .send_attachment(
                        AttachmentSource::Data { bytes, filename: "Voice message.ogg".to_owned() },
                        mime,
                        config,
                    )
                    .use_send_queue()
                    .await
                    .context("sending the voice message")
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_bombs_are_refused_before_decoding() {
        // A packet of two bytes standing for 120 ms (CELT 20 ms, 6 frames):
        // 10,001 of them, 20 kB, would decode to over 20 minutes.
        let packet = vec![0b1111_1011, 6];
        assert_eq!(packet_samples(&packet), Some(5760));
        let long = MAX_VOICE_SECONDS as usize * OPUS_RATE as usize / 5760 + 1;
        let bomb = ogg_opus(&vec![packet.clone(); long], 312, 0).unwrap();
        assert!(bomb.len() < 100_000);
        let error = read_ogg_opus(&bomb).err().map(|error| error.to_string());
        assert!(error.is_some_and(|error| error.contains("longer than")));
        // Just under the limit is read.
        let fine = ogg_opus(&vec![packet; long - 1], 312, 0).unwrap();
        assert_eq!(read_ogg_opus(&fine).unwrap().packets.len(), long - 1);
        // So is nothing at all.
        assert!(read_ogg_opus(&ogg_opus(&[], 312, 0).unwrap()).is_ok());
    }

    #[test]
    fn packet_lengths_follow_the_toc_byte() {
        // CELT, 20 ms, one frame.
        assert_eq!(packet_samples(&[0b1111_1000]), Some(960));
        // SILK, 60 ms, one frame.
        assert_eq!(packet_samples(&[0b0001_1000]), Some(2880));
        // CELT, 20 ms, two frames.
        assert_eq!(packet_samples(&[0b1111_1001]), Some(1920));
        // Code 3 with three 20 ms frames.
        assert_eq!(packet_samples(&[0b1111_1011, 3]), Some(2880));
        // Code 3 claiming 7 frames of 20 ms: longer than allowed.
        assert_eq!(packet_samples(&[0b1111_1011, 7]), None);
        assert_eq!(packet_samples(&[]), None);
    }

    #[test]
    fn ogg_round_trips_packets_and_length() {
        let packets: Vec<Vec<u8>> = (0..120u8).map(|i| vec![0b1111_1000, i, i ^ 0x55]).collect();
        let voice = Voice { packets: packets.clone(), pre_skip: 312, samples: 114_000, waveform: vec![] };
        let bytes = voice.to_ogg().unwrap();
        let read = read_ogg_opus(&bytes).unwrap();
        assert_eq!(read.channels, 1);
        assert_eq!(read.pre_skip, 312);
        assert_eq!(read.packets, packets);
        assert_eq!(read.samples, 114_000);
        assert_eq!(voice.duration(), Duration::from_millis(2375));
    }

    #[test]
    fn waveform_is_normalised() {
        let mut samples = vec![0.0f32; 1000];
        samples[500..].iter_mut().for_each(|s| *s = 0.5);
        let bars = waveform(&samples, 10);
        assert_eq!(bars.len(), 10);
        assert_eq!(bars[0], 0.0);
        assert!((bars[9] - 1.0).abs() < 1e-6);
    }

    /// Writes the encoder test output as an Ogg file, for checking with
    /// macOS's `afinfo`: VOICE_PACKETS=<file of u32-length-prefixed packets>.
    #[test]
    #[ignore]
    fn write_ogg_from_packets() {
        let path = std::env::var("VOICE_PACKETS").unwrap();
        let raw = std::fs::read(&path).unwrap();
        let mut packets = Vec::new();
        let mut rest = &raw[..];
        while rest.len() >= 4 {
            let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            packets.push(rest[4..4 + len].to_vec());
            rest = &rest[4 + len..];
        }
        let samples = packets.len() as u64 * 960 - 312 - 274;
        let voice = Voice { packets, pre_skip: 312, samples, waveform: vec![] };
        std::fs::write(format!("{path}.ogg"), voice.to_ogg().unwrap()).unwrap();
    }
}
