//! Decoding: Symphonia for everything but Opus, which `ropus` decodes from the packets
//! Symphonia finds.

use std::fs::File;
use std::path::{Path, PathBuf};

use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;

use super::Spec;
use crate::error::{Error, Result};
use crate::kind::FileKind;

/// Opus always decodes at this rate.
const OPUS_RATE: u32 = 48_000;
/// The longest Opus packet, 120 ms.
const OPUS_MAX_FRAMES: usize = 5760;

enum Decoder {
    Symphonia(Box<dyn AudioDecoder>),
    Opus(Box<ropus::Decoder>),
}

pub struct Reader {
    path: PathBuf,
    kind: FileKind,
    format: Box<dyn FormatReader>,
    decoder: Decoder,
    track: u32,
    spec: Spec,
    source_channels: u32,
    bits: u32,
    seconds: Option<f64>,
    /// The block last decoded, in the file's own channels, then in ours.
    raw: Vec<f32>,
    block: Vec<f32>,
    /// `block` was decoded by `open` and has not been handed out.
    pending: bool,
}

impl Reader {
    pub fn open(path: &Path, kind: FileKind) -> Result<Reader> {
        let failed = |reason: String| Error::Decode {
            path: path.to_path_buf(),
            kind,
            reason,
        };
        let file = File::open(path).map_err(|e| Error::io(path, e))?;
        let stream = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        hint.with_extension(kind.extension());
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| failed(e.to_string()))?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| failed("it holds no sound".into()))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| failed("its sound format is not known".into()))?;

        let channels = params.channels.as_ref().map_or(0, |c| c.count());
        let decoder = if params.codec == CODEC_ID_OPUS {
            let layout = match channels {
                1 => ropus::Channels::Mono,
                2 => ropus::Channels::Stereo,
                n => return Err(failed(format!("Opus with {n} channels is not supported"))),
            };
            let opus = ropus::Decoder::new(OPUS_RATE, layout).map_err(|e| failed(e.to_string()))?;
            Decoder::Opus(Box::new(opus))
        } else {
            let decoder = symphonia::default::get_codecs()
                .make_audio_decoder(params, &AudioDecoderOptions::default())
                .map_err(|e| failed(e.to_string()))?;
            Decoder::Symphonia(decoder)
        };

        let seconds = track
            .num_frames
            .zip(params.sample_rate)
            .filter(|(n, rate)| *n > 0 && *rate > 0)
            .map(|(n, rate)| n as f64 / f64::from(rate));
        let mut reader = Reader {
            path: path.to_path_buf(),
            kind,
            track: track.id,
            // Lossy formats have no bit depth of their own.
            bits: params.bits_per_sample.unwrap_or(16),
            decoder,
            spec: Spec {
                rate: 0,
                channels: 0,
            },
            source_channels: 0,
            seconds,
            format,
            raw: Vec::new(),
            block: Vec::new(),
            pending: false,
        };
        // Headers can be silent or wrong about the shape, so go by the first block.
        if !reader.advance()? {
            return Err(failed("it holds no sound".into()));
        }
        reader.pending = true;
        Ok(reader)
    }

    pub fn spec(&self) -> Spec {
        self.spec
    }

    pub fn source_channels(&self) -> u32 {
        self.source_channels
    }

    /// Bits per sample of lossless formats; 16 for the others.
    pub fn bits(&self) -> u32 {
        self.bits
    }

    /// The length according to the file's headers.
    pub fn seconds(&self) -> Option<f64> {
        self.seconds
    }

    /// The average bitrate, cover art included.
    pub fn kbps(&self) -> Option<u32> {
        let bytes = std::fs::metadata(&self.path).ok()?.len();
        let kbps = bytes as f64 * 8.0 / 1000.0 / self.seconds?;
        Some(kbps.round() as u32)
    }

    /// The next block of interleaved samples, never empty, or `None` at the end.
    pub fn next_block(&mut self) -> Result<Option<&[f32]>> {
        if std::mem::take(&mut self.pending) || self.advance()? {
            Ok(Some(&self.block))
        } else {
            Ok(None)
        }
    }

    /// Decodes into `block`. Damaged packets are skipped, as players do, and a file cut
    /// short ends where it was cut.
    fn advance(&mut self) -> Result<bool> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) | Err(SymphoniaError::ResetRequired) => return Ok(false),
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::IoError(e)) => return Err(Error::io(&self.path, e)),
                Err(SymphoniaError::DecodeError(_)) => return Ok(false),
                Err(e) => {
                    return Err(Error::Decode {
                        path: self.path.clone(),
                        kind: self.kind,
                        reason: e.to_string(),
                    });
                }
            };
            if packet.track_id != self.track {
                continue;
            }
            let Some((rate, channels)) = self.decode(&packet) else {
                continue;
            };
            if channels == 0 || rate == 0 || self.raw.len() < channels {
                continue;
            }
            let spec = Spec {
                rate,
                channels: channels.min(2),
            };
            if self.spec.rate == 0 {
                self.spec = spec;
                self.source_channels = channels as u32;
            } else if self.spec != spec {
                // A stream that changes shape halfway; nothing sensible follows.
                return Ok(false);
            }
            self.block.clear();
            if channels <= 2 {
                self.block.extend_from_slice(&self.raw);
            } else {
                mix_down(&self.raw, channels, &mut self.block);
            }
            return Ok(true);
        }
    }

    /// Decodes `packet` into `raw`, returning its rate and channels, or `None` when it is
    /// damaged.
    fn decode(&mut self, packet: &Packet) -> Option<(u32, usize)> {
        match &mut self.decoder {
            Decoder::Symphonia(decoder) => {
                let buffer = decoder.decode(packet).ok()?;
                buffer.copy_to_vec_interleaved(&mut self.raw);
                Some((buffer.spec().rate(), buffer.spec().channels().count()))
            }
            Decoder::Opus(decoder) => {
                let channels = decoder.channels().count();
                self.raw.resize(OPUS_MAX_FRAMES * channels, 0.0);
                let frames = decoder
                    .decode_float(&packet.data, &mut self.raw, ropus::DecodeMode::Normal)
                    .ok()?;
                // The encoder's run-in at the start and padding at the end.
                let end = frames.saturating_sub(packet.trim_end.get() as usize);
                let start = (packet.trim_start.get() as usize).min(end);
                self.raw.truncate(end * channels);
                self.raw.drain(..start * channels);
                Some((OPUS_RATE, channels))
            }
        }
    }
}

/// Mixes surround sound to stereo. Channels come in the order front left, front right,
/// centre, bass, then pairs of surround channels; with three to five there is no bass.
fn mix_down(raw: &[f32], channels: usize, out: &mut Vec<f32>) {
    const SIDE: f32 = 0.707;
    let weights: Vec<(f32, f32)> = (0..channels)
        .map(|i| match (channels, i) {
            (_, 0) => (1.0, 0.0),
            (_, 1) => (0.0, 1.0),
            (4, 2) => (SIDE, 0.0),
            (4, 3) => (0.0, SIDE),
            (_, 2) => (SIDE, SIDE),
            (6.., 3) => (0.0, 0.0),
            // 6.1 has a single speaker at the back.
            (7, 4) => (SIDE, SIDE),
            (7, 5) => (SIDE, 0.0),
            (7, 6) => (0.0, SIDE),
            // Pairs start at 3 without a bass channel and at 4 with one.
            (n, i) if (i % 2 == 0) == (n >= 6) => (SIDE, 0.0),
            _ => (0.0, SIDE),
        })
        .collect();
    let total = weights
        .iter()
        .fold((0.0f32, 0.0f32), |t, w| (t.0 + w.0, t.1 + w.1));
    let scale = 1.0 / total.0.max(total.1);
    for frame in raw.chunks_exact(channels) {
        let (mut left, mut right) = (0.0, 0.0);
        for (sample, (l, r)) in frame.iter().zip(&weights) {
            left += sample * l;
            right += sample * r;
        }
        out.extend([left * scale, right * scale]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_mixes_without_clipping() {
        for channels in 3..=8 {
            let mut out = Vec::new();
            mix_down(&vec![1.0; channels], channels, &mut out);
            assert_eq!(out.len(), 2);
            assert!(
                out.iter().all(|s| (0.99..=1.001).contains(s)),
                "{channels}: {out:?}"
            );
        }
    }

    #[test]
    fn surround_keeps_left_and_right_apart() {
        let mut out = Vec::new();
        // 5.1 with sound in the front left and the left surround only.
        mix_down(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0], 6, &mut out);
        assert!(out[0] > 0.6 && out[1] == 0.0, "{out:?}");
    }
}
