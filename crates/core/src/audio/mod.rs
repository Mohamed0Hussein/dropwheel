//! Reading, writing and measuring sound.
//!
//! Everything streams: a [`read::Reader`] decodes a block at a time, the settings of a
//! [`Render`] are applied to it, and a [`write::Writer`] encodes it. An hour of sound
//! takes no more memory than a second.
//!
//! Sound is carried as interleaved `f32` in one or two channels; surround sound is mixed
//! down to stereo.

pub mod read;
mod resample;
pub mod strip;
pub mod tags;
pub mod write;

use std::fs::File;
use std::io::Seek;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::action::{Options, Trim};
use crate::error::{Error, Result};
use crate::kind::FileKind::{self, *};
use crate::output;
use read::Reader;
use write::Writer;

/// Shape of a stream of samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub rate: u32,
    /// One or two.
    pub channels: usize,
}

/// Bitrates offered to the lossy encoders, in kbps.
const LADDER: [u32; 12] = [32, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
/// Bitrate of a conversion, for stereo. Opus needs less for the same quality.
const CONVERT_KBPS: u32 = 192;
const CONVERT_OPUS_KBPS: u32 = 128;
/// Below this, two channels sound worse than one.
const STEREO_KBPS: u32 = 64;
/// Normalising brings the loudest sample here: -1 dBFS, which leaves lossy encoders room.
const NORMAL_PEAK: f32 = 0.891;

/// Whether this PC can write `kind`. MP3 and M4A use Windows' own encoders, which are
/// missing elsewhere and on "N" editions without the Media Feature Pack.
pub fn can_encode(kind: FileKind) -> bool {
    match kind {
        Wav | Flac | Ogg | Opus => true,
        #[cfg(windows)]
        Mp3 => dropwheel_mf::can_encode(dropwheel_mf::Format::Mp3),
        #[cfg(windows)]
        M4a => dropwheel_mf::can_encode(dropwheel_mf::Format::M4a),
        _ => false,
    }
}

fn is_lossless(kind: FileKind) -> bool {
    matches!(kind, Wav | Aiff | Flac)
}

/// The format an edited `kind` file is saved in: its own where it can be written, or
/// the nearest that can.
pub fn rewrite_as(kind: FileKind) -> FileKind {
    let preferred = match kind {
        Aiff => Wav,
        Aac => M4a,
        k => k,
    };
    if can_encode(preferred) {
        preferred
    } else {
        Ogg
    }
}

/// What compressing `kind` writes. Lossless sound turns into a lossy format, since
/// there is nothing else to take away.
pub fn compress_as(kind: FileKind) -> FileKind {
    if is_lossless(kind) {
        rewrite_as(Mp3)
    } else {
        rewrite_as(kind)
    }
}

/// How to encode the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoding {
    pub format: FileKind,
    /// Used by lossy formats only.
    pub kbps: u32,
    pub mono: bool,
}

impl Encoding {
    /// A plain conversion to `format`.
    pub fn convert(format: FileKind, spec: Spec) -> Self {
        let stereo = if format == Opus {
            CONVERT_OPUS_KBPS
        } else {
            CONVERT_KBPS
        };
        Encoding {
            format,
            kbps: if spec.channels == 1 {
                stereo / 2
            } else {
                stereo
            },
            mono: false,
        }
    }

    /// Saves an edited file close to its original quality: the next bitrate up from the
    /// one it had.
    pub fn like(kind: FileKind, source: &Reader) -> Self {
        let kbps = if is_lossless(kind) {
            CONVERT_KBPS
        } else {
            let had = source.kbps().unwrap_or(CONVERT_KBPS);
            LADDER.into_iter().find(|k| *k >= had).unwrap_or(320)
        };
        Encoding {
            format: rewrite_as(kind),
            kbps,
            mono: false,
        }
    }

    /// The Compress dialog's percentage: 1 is 32 kbps and 100 is 320 kbps.
    pub fn percent(kind: FileKind, percent: u8) -> Self {
        let top = LADDER.len() - 1;
        let step = (usize::from(percent.clamp(1, 100)) * top + 50) / 100;
        Self::compressed(kind, LADDER[step.min(top)])
    }

    /// The highest bitrate that keeps `seconds` of sound within `bytes`, or the lowest
    /// there is.
    pub fn fit(kind: FileKind, seconds: f64, bytes: u64) -> Self {
        // Containers and tags take a little too.
        let room = bytes as f64 * 0.96 * 8.0 / 1000.0 / seconds.max(0.001);
        let kbps = LADDER
            .into_iter()
            .rev()
            .find(|k| f64::from(*k) <= room)
            .unwrap_or(LADDER[0]);
        Self::compressed(kind, kbps)
    }

    fn compressed(kind: FileKind, kbps: u32) -> Self {
        let format = compress_as(kind);
        // Windows' AAC encoder starts at 96 kbps.
        let kbps = if format == M4a {
            kbps.clamp(96, 192)
        } else {
            kbps
        };
        Encoding {
            format,
            kbps,
            mono: kbps < STEREO_KBPS,
        }
    }

    /// The size of `seconds` of sound in this encoding.
    pub fn bytes(&self, seconds: f64) -> u64 {
        (seconds * f64::from(self.kbps) * 1000.0 / 8.0) as u64
    }
}

/// Changes to make on the way from one file to another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Render {
    pub trim: Trim,
    pub gain: f32,
    pub normalize: bool,
    pub encoding: Encoding,
}

impl Render {
    pub fn new(encoding: Encoding) -> Self {
        Render {
            trim: Trim::default(),
            gain: 1.0,
            normalize: false,
            encoding,
        }
    }
}

/// Decodes the kept part of `input`, handing blocks to `each` with the number of frames
/// before them, and returns how many frames there were.
fn play(
    input: &Path,
    kind: FileKind,
    trim: &Trim,
    opts: &Options,
    progress: (f32, f32),
    mut each: impl FnMut(&[f32], u64) -> Result<()>,
) -> Result<u64> {
    let mut reader = Reader::open(input, kind)?;
    let Spec { rate, channels } = reader.spec();
    let at = |seconds: f64| (seconds * f64::from(rate)).round() as u64;
    let first = at(trim.start);
    let last = trim.end.map_or(u64::MAX, at);
    let expected = reader.seconds().map_or(u64::MAX, at).min(last).max(1);

    let mut position = 0u64;
    let mut kept = 0u64;
    while position < last {
        opts.check_cancelled()?;
        let Some(block) = reader.next_block()? else {
            break;
        };
        let frames = (block.len() / channels) as u64;
        let from = first.saturating_sub(position).min(frames);
        let to = (last - position).min(frames);
        position += frames;
        if from < to {
            each(
                &block[from as usize * channels..to as usize * channels],
                kept,
            )?;
            kept += to - from;
        }
        let done = (position as f32 / expected as f32).min(1.0);
        opts.report(progress.0 + (progress.1 - progress.0) * done);
    }
    if kept == 0 {
        return Err(if position == 0 {
            Error::Decode {
                path: input.to_path_buf(),
                kind,
                reason: "it holds no sound".into(),
            }
        } else {
            Error::InvalidOptions("the file ends before the part to keep".into())
        });
    }
    Ok(kept)
}

/// Runs `input` through `render` and saves the result, with the tags of the original.
pub fn save(
    input: &Path,
    kind: FileKind,
    render: &Render,
    suffix: &str,
    opts: &Options,
    out: &Path,
) -> Result<PathBuf> {
    let trim = &render.trim;
    let sane = |s: f64| s.is_finite() && s >= 0.0;
    if !(sane(trim.start) && sane(trim.fade_in) && sane(trim.fade_out))
        || trim.end.is_some_and(|e| !sane(e) || e <= trim.start)
        || !render.gain.is_finite()
    {
        return Err(Error::InvalidOptions("the times do not make sense".into()));
    }

    // Normalising needs the peak and fading out needs the end, so listen first.
    let mut gain = render.gain;
    let mut total = None;
    let mut start = 0.0;
    if render.normalize || trim.fade_out > 0.0 {
        start = 0.4;
        let mut peak = 0.0f32;
        total = Some(play(input, kind, trim, opts, (0.0, start), |block, _| {
            peak = block.iter().fold(peak, |p, s| p.max(s.abs()));
            Ok(())
        })?);
        if render.normalize {
            // Leave silence alone.
            gain = if peak > 1e-5 { NORMAL_PEAK / peak } else { 1.0 };
        }
    }

    let reader = Reader::open(input, kind)?;
    let spec = reader.spec();
    let bits = reader.bits();
    drop(reader);
    let mono = render.encoding.mono && spec.channels == 2;
    let shape = Spec {
        rate: spec.rate,
        channels: if mono { 1 } else { spec.channels },
    };
    let fade_in = trim.fade_in * f64::from(spec.rate);
    let fade_out = trim.fade_out * f64::from(spec.rate);
    let level = |frame: u64| -> f32 {
        let mut level = 1.0f64;
        if fade_in > 0.0 {
            level = level.min(frame as f64 / fade_in);
        }
        if let Some(total) = total
            && fade_out > 0.0
        {
            level = level.min(total.saturating_sub(frame) as f64 / fade_out);
        }
        level as f32 * gain
    };
    let plain = gain == 1.0 && fade_in <= 0.0 && fade_out <= 0.0;

    let encode = |file: &mut File| -> Result<()> {
        let mut writer = Writer::new(file, &render.encoding, shape, bits)?;
        let mut mixed = Vec::new();
        play(input, kind, trim, opts, (start, 0.95), |block, before| {
            if plain && !mono {
                return writer.write(block);
            }
            mixed.clear();
            for (i, frame) in block.chunks_exact(spec.channels).enumerate() {
                let level = level(before + i as u64);
                if mono {
                    mixed.push(frame.iter().sum::<f32>() / 2.0 * level);
                } else {
                    mixed.extend(frame.iter().map(|s| s * level));
                }
            }
            writer.write(&mixed)
        })?;
        writer.finish()
    };

    let format = render.encoding.format;
    let source_tags = tags::carried(input, plain);
    output::write_file(input, out, suffix, format.extension(), |file| {
        encode(file)?;
        opts.check_cancelled()?;
        if let Some(tags) = source_tags
            && tags::write(file, tags, format).is_err()
        {
            // Some odd tag the new format has no place for. The sound matters more: write
            // it again without them, since a failed attempt may have touched the file.
            file.set_len(0).map_err(|e| Error::io(out, e))?;
            file.rewind().map_err(|e| Error::io(out, e))?;
            encode(file)?;
        }
        Ok(())
    })
}

/// What the dialogs show about a sound.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub seconds: f64,
    pub rate: u32,
    /// Channels in the file, before any mixing down.
    pub channels: u32,
    /// Average bitrate; `None` when it cannot be told.
    pub kbps: Option<u32>,
    /// Loudest sample, from 0 to 1 (a little more in overdriven lossy files).
    pub peak: f32,
    /// Loudest sample of each of up to [`BINS`] equal stretches, for drawing.
    pub waveform: Vec<f32>,
}

/// Enough for a waveform one bar per few pixels wide.
const BINS: usize = 600;
/// Frames measured together before the length is known.
const GRAIN: usize = 512;

/// Decodes the whole of `input` to measure it.
pub fn info(input: &Path, opts: &Options) -> Result<Info> {
    let kind = FileKind::detect(input)?;
    let reader = Reader::open(input, kind)?;
    let Spec { rate, channels } = reader.spec();
    let source_channels = reader.source_channels();
    drop(reader);

    let mut grains: Vec<f32> = Vec::new();
    let (mut current, mut filled) = (0.0f32, 0usize);
    let frames = play(
        input,
        kind,
        &Trim::default(),
        opts,
        (0.0, 1.0),
        |block, _| {
            for frame in block.chunks_exact(channels) {
                current = frame.iter().fold(current, |p, s| p.max(s.abs()));
                filled += 1;
                if filled == GRAIN {
                    grains.push(current);
                    (current, filled) = (0.0, 0);
                }
            }
            Ok(())
        },
    )?;
    if filled > 0 {
        grains.push(current);
    }
    let loudest = |s: &[f32]| s.iter().copied().fold(0.0f32, f32::max);
    let bins = grains.len().min(BINS);
    let waveform = (0..bins)
        .map(|i| loudest(&grains[i * grains.len() / bins..(i + 1) * grains.len() / bins]))
        .collect();
    let seconds = frames as f64 / f64::from(rate);
    let bytes = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    Ok(Info {
        seconds,
        rate,
        channels: source_channels,
        kbps: (bytes > 0).then(|| (bytes as f64 * 8.0 / 1000.0 / seconds).round() as u32),
        peak: loudest(&grains),
        waveform,
    })
}

/// The length of `input` in seconds, from its headers where they tell and by decoding
/// it where they do not.
pub fn seconds(input: &Path, kind: FileKind, opts: &Options) -> Result<f64> {
    let reader = Reader::open(input, kind)?;
    if let Some(s) = reader.seconds() {
        return Ok(s);
    }
    let rate = reader.spec().rate;
    drop(reader);
    let frames = play(input, kind, &Trim::default(), opts, (0.0, 0.0), |_, _| {
        Ok(())
    })?;
    Ok(frames as f64 / f64::from(rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_climb_the_ladder() {
        let kbps = |p| Encoding::percent(Opus, p).kbps;
        assert_eq!(
            (kbps(1), kbps(50), kbps(70), kbps(100)),
            (32, 128, 192, 320)
        );
        assert!(Encoding::percent(Opus, 1).mono);
        assert!(!Encoding::percent(Opus, 50).mono);
    }

    #[test]
    fn target_sizes_pick_the_highest_bitrate_that_fits() {
        // A minute in a megabyte leaves room for 128 kbps.
        let e = Encoding::fit(Ogg, 60.0, 1_050_000);
        assert_eq!(e.kbps, 128);
        assert!(e.bytes(60.0) <= 1_050_000);
        assert_eq!(Encoding::fit(Ogg, 3600.0, 10).kbps, 32);
    }

    #[test]
    fn lossless_sound_compresses_to_a_lossy_format() {
        for kind in [Wav, Aiff, Flac] {
            assert!(matches!(compress_as(kind), Mp3 | Ogg));
        }
        assert_eq!(compress_as(Opus), Opus);
        assert_eq!(rewrite_as(Flac), Flac);
        assert_eq!(rewrite_as(Aiff), Wav);
    }
}
