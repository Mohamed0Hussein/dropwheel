//! Encoding: WAV, FLAC, Ogg Vorbis and Opus here, MP3 and M4A through Windows.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::num::{NonZeroU8, NonZeroU32};

use flac_codec::encode::{FlacSampleWriter, Options as FlacOptions};
use ogg::{PacketWriteEndInfo, PacketWriter};
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder};

use super::resample::Resampler;
use super::{Encoding, Spec};
use crate::error::{Error, Result};
use crate::kind::FileKind::{self, *};

type Sink<'a> = BufWriter<&'a mut File>;

/// Files hold one stream, so any number does.
const OGG_SERIAL: u32 = 0x4457_484C;
const OPUS_RATE: u32 = 48_000;
/// 20 ms, the usual Opus frame.
const OPUS_FRAME: usize = 960;
/// About a second of sound per Ogg page.
const OPUS_PAGE_PACKETS: u32 = 50;

/// The sample rate `format` is written at for sound at `rate`.
fn rate_for(format: FileKind, rate: u32) -> u32 {
    match format {
        Opus => OPUS_RATE,
        Mp3 if matches!(rate, 32_000 | 44_100 | 48_000) => rate,
        M4a if matches!(rate, 44_100 | 48_000) => rate,
        Mp3 | M4a if rate.is_multiple_of(11_025) => 44_100,
        Mp3 | M4a => 48_000,
        Ogg => rate.clamp(8_000, 48_000),
        _ => rate,
    }
}

pub struct Writer<'a> {
    format: FileKind,
    resampler: Option<Resampler>,
    resampled: Vec<f32>,
    encoder: Encoder<'a>,
}

enum Encoder<'a> {
    Wav {
        out: hound::WavWriter<Sink<'a>>,
        scale: f32,
    },
    Flac {
        out: Box<FlacSampleWriter<Sink<'a>>>,
        scale: f32,
        ints: Vec<i32>,
    },
    Vorbis {
        out: Box<VorbisEncoder<Sink<'a>>>,
        planes: Vec<Vec<f32>>,
    },
    Opus(Box<OpusWriter<'a>>),
    #[cfg(windows)]
    Windows {
        out: dropwheel_mf::Encoder,
        ints: Vec<i16>,
        file: &'a mut File,
    },
}

/// Full scale is `scale`; anything louder is held at the limit.
fn to_int(sample: f32, scale: f32) -> i32 {
    (sample * scale).round().clamp(-scale, scale - 1.0) as i32
}

impl<'a> Writer<'a> {
    /// `bits` is the depth of lossless output: more than 16 gives 24.
    pub fn new(file: &'a mut File, encoding: &Encoding, spec: Spec, bits: u32) -> Result<Self> {
        let format = encoding.format;
        let fail = |reason: String| Error::Encode {
            kind: format,
            reason,
        };
        let rate = rate_for(format, spec.rate);
        let resampler = (rate != spec.rate)
            .then(|| Resampler::new(spec, rate))
            .transpose()
            .map_err(fail)?;
        let bits: u16 = if bits > 16 { 24 } else { 16 };
        let scale = f32::from(1u16 << 15) * if bits == 24 { 256.0 } else { 1.0 };
        let channels = spec.channels as u8;
        let encoder = match format {
            Wav => Encoder::Wav {
                out: hound::WavWriter::new(
                    BufWriter::new(file),
                    hound::WavSpec {
                        channels: u16::from(channels),
                        sample_rate: rate,
                        bits_per_sample: bits,
                        sample_format: hound::SampleFormat::Int,
                    },
                )
                .map_err(|e| fail(e.to_string()))?,
                scale,
            },
            Flac => Encoder::Flac {
                out: FlacSampleWriter::new(
                    BufWriter::new(file),
                    FlacOptions::default(),
                    rate,
                    u32::from(bits),
                    channels,
                    None,
                )
                .map(Box::new)
                .map_err(|e| fail(e.to_string()))?,
                scale,
                ints: Vec::new(),
            },
            Ogg => Encoder::Vorbis {
                out: Box::new(
                    vorbis(BufWriter::new(file), rate, channels, encoding.kbps).map_err(fail)?,
                ),
                planes: vec![Vec::new(); spec.channels],
            },
            Opus => Encoder::Opus(Box::new(
                OpusWriter::new(BufWriter::new(file), spec, encoding.kbps).map_err(fail)?,
            )),
            #[cfg(windows)]
            Mp3 | M4a => Encoder::Windows {
                out: dropwheel_mf::Encoder::new(
                    if format == Mp3 {
                        dropwheel_mf::Format::Mp3
                    } else {
                        dropwheel_mf::Format::M4a
                    },
                    rate,
                    u32::from(channels),
                    encoding.kbps,
                )
                .map_err(|e| fail(e.to_string()))?,
                ints: Vec::new(),
                file,
            },
            _ => return Err(fail("this PC has no encoder for it".into())),
        };
        Ok(Writer {
            format,
            resampler,
            resampled: Vec::new(),
            encoder,
        })
    }

    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        let result = match &mut self.resampler {
            Some(r) => {
                self.resampled.clear();
                r.push(samples, &mut self.resampled)
                    .and_then(|()| self.encoder.write(&self.resampled))
            }
            None => self.encoder.write(samples),
        };
        result.map_err(|reason| Error::Encode {
            kind: self.format,
            reason,
        })
    }

    pub fn finish(mut self) -> Result<()> {
        let rest = match &mut self.resampler {
            Some(r) => {
                self.resampled.clear();
                r.finish(&mut self.resampled)
                    .and_then(|()| self.encoder.write(&self.resampled))
            }
            None => Ok(()),
        };
        rest.and_then(|()| self.encoder.finish())
            .map_err(|reason| Error::Encode {
                kind: self.format,
                reason,
            })
    }
}

impl Encoder<'_> {
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        if samples.is_empty() {
            return Ok(());
        }
        match self {
            Encoder::Wav { out, scale } => {
                for s in samples {
                    out.write_sample(to_int(*s, *scale))
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            Encoder::Flac { out, scale, ints } => {
                ints.clear();
                ints.extend(samples.iter().map(|s| to_int(*s, *scale)));
                out.write(ints).map_err(|e| e.to_string())
            }
            Encoder::Vorbis { out, planes } => {
                let channels = planes.len();
                for (i, plane) in planes.iter_mut().enumerate() {
                    plane.clear();
                    plane.extend(samples.iter().skip(i).step_by(channels));
                }
                out.encode_audio_block(&*planes).map_err(|e| e.to_string())
            }
            Encoder::Opus(out) => out.write(samples),
            #[cfg(windows)]
            Encoder::Windows { out, ints, .. } => {
                ints.clear();
                ints.extend(samples.iter().map(|s| to_int(*s, 32768.0) as i16));
                out.write(ints).map_err(|e| e.to_string())
            }
        }
    }

    fn finish(self) -> Result<(), String> {
        match self {
            Encoder::Wav { out, .. } => out.finalize().map_err(|e| e.to_string()),
            Encoder::Flac { out, .. } => out.finalize().map_err(|e| e.to_string()),
            Encoder::Vorbis { out, .. } => out
                .finish()
                .map_err(|e| e.to_string())?
                .flush()
                .map_err(|e| e.to_string()),
            Encoder::Opus(out) => out.finish(),
            #[cfg(windows)]
            Encoder::Windows { out, file, .. } => {
                let bytes = out.finish().map_err(|e| e.to_string())?;
                file.write_all(&bytes).map_err(|e| e.to_string())
            }
        }
    }
}

fn vorbis(
    sink: Sink<'_>,
    rate: u32,
    channels: u8,
    kbps: u32,
) -> Result<VorbisEncoder<Sink<'_>>, String> {
    let nonzero = "the sound has no shape";
    let rate = NonZeroU32::new(rate).ok_or(nonzero)?;
    let channels = NonZeroU8::new(channels).ok_or(nonzero)?;
    let build = |sink, strategy| {
        VorbisEncoderBuilder::new_with_serial(rate, channels, sink, OGG_SERIAL as i32)
            .bitrate_management_strategy(strategy)
            .build()
            .map_err(|e| e.to_string())
    };
    // Every rate has a range of bitrates it can reach, and asking for one outside it
    // fails. Try on nothing first, then settle for the nearest quality.
    let target = NonZeroU32::new(kbps * 1000).ok_or(nonzero)?;
    let by_rate = VorbisBitrateManagementStrategy::Vbr {
        target_bitrate: target,
    };
    let reachable = VorbisEncoderBuilder::new_with_serial(rate, channels, std::io::sink(), 0)
        .bitrate_management_strategy(by_rate)
        .build()
        .is_ok();
    if reachable {
        return build(sink, by_rate);
    }
    let per_channel = kbps / u32::from(channels.get());
    let usual = 48 * rate.get() / 44_100;
    build(
        sink,
        VorbisBitrateManagementStrategy::QualityVbr {
            target_quality: if per_channel > usual { 1.0 } else { -0.1 },
        },
    )
}

/// Ogg Opus, as RFC 7845 lays it out.
struct OpusWriter<'a> {
    out: PacketWriter<'static, Sink<'a>>,
    encoder: ropus::Encoder,
    channels: usize,
    waiting: Vec<f32>,
    packet: Vec<u8>,
    /// Encoded but not written, since the last packet has to be marked as such.
    held: Option<Vec<u8>>,
    packets: u32,
    pre_skip: u64,
    /// Frames given to `write` and frames encoded.
    taken: u64,
    encoded: u64,
}

impl<'a> OpusWriter<'a> {
    fn new(sink: Sink<'a>, spec: Spec, kbps: u32) -> Result<Self, String> {
        let layout = if spec.channels == 1 {
            ropus::Channels::Mono
        } else {
            ropus::Channels::Stereo
        };
        let encoder = ropus::Encoder::builder(OPUS_RATE, layout, ropus::Application::Audio)
            .bitrate(ropus::Bitrate::Bits(kbps * 1000))
            .build()
            .map_err(|e| e.to_string())?;
        let pre_skip = encoder.lookahead();

        let mut head = b"OpusHead\x01".to_vec();
        head.push(spec.channels as u8);
        head.extend((pre_skip as u16).to_le_bytes());
        head.extend(spec.rate.to_le_bytes());
        head.extend([0, 0, 0]); // no gain, one stream
        let vendor = b"Dropwheel";
        let mut tags = b"OpusTags".to_vec();
        tags.extend((vendor.len() as u32).to_le_bytes());
        tags.extend(vendor);
        tags.extend(0u32.to_le_bytes());

        let mut out = PacketWriter::new(sink);
        for packet in [head, tags] {
            out.write_packet(packet, OGG_SERIAL, PacketWriteEndInfo::EndPage, 0)
                .map_err(|e| e.to_string())?;
        }
        Ok(OpusWriter {
            out,
            encoder,
            channels: spec.channels,
            waiting: Vec::new(),
            packet: vec![0; 4000],
            held: None,
            packets: 0,
            pre_skip: u64::from(pre_skip),
            taken: 0,
            encoded: 0,
        })
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        self.taken += (samples.len() / self.channels) as u64;
        self.waiting.extend_from_slice(samples);
        self.drain()
    }

    fn drain(&mut self) -> Result<(), String> {
        let size = OPUS_FRAME * self.channels;
        let whole = self.waiting.len() / size * size;
        for frame in self.waiting[..whole].chunks_exact(size) {
            let len = self
                .encoder
                .encode_float(frame, &mut self.packet)
                .map_err(|e| e.to_string())?;
            let before = self.encoded;
            self.encoded += OPUS_FRAME as u64;
            if let Some(held) = self.held.replace(self.packet[..len].to_vec()) {
                self.packets += 1;
                let end = if self.packets.is_multiple_of(OPUS_PAGE_PACKETS) {
                    PacketWriteEndInfo::EndPage
                } else {
                    PacketWriteEndInfo::NormalPacket
                };
                self.out
                    .write_packet(held, OGG_SERIAL, end, before)
                    .map_err(|e| e.to_string())?;
            }
        }
        self.waiting.drain(..whole);
        Ok(())
    }

    fn finish(mut self) -> Result<(), String> {
        // The end of the sound comes out `pre_skip` frames late, so feed silence after
        // it. The position of the last packet tells players where to stop.
        let end = self.pre_skip + self.taken;
        while self.encoded < end {
            let size = OPUS_FRAME * self.channels;
            self.waiting.resize(size.max(self.waiting.len()), 0.0);
            self.drain()?;
        }
        if let Some(held) = self.held.take() {
            self.out
                .write_packet(held, OGG_SERIAL, PacketWriteEndInfo::EndStream, end)
                .map_err(|e| e.to_string())?;
        }
        self.out.into_inner().flush().map_err(|e| e.to_string())
    }
}
