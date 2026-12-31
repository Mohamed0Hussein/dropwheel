//! Video to animated GIF. Windows decodes; everything after the pixels happens here.

use std::path::{Path, PathBuf};

use crate::action::Options;
use crate::error::Result;

#[cfg(windows)]
pub fn to_gif(input: &Path, opts: &Options, out: &Path) -> Result<PathBuf> {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, ImageError, RgbaImage};

    use crate::error::Error;
    use crate::kind::FileKind;
    use crate::output;

    /// Longest side of the GIF. Smaller videos are not enlarged.
    const MAX_SIDE: u32 = 480;
    /// NeuQuant's 1 (best) to 30 (fastest); 10 is its usual balance.
    const PALETTE_SPEED: i32 = 10;

    let unreadable = |reason: String| Error::Decode {
        path: input.to_path_buf(),
        kind: FileKind::Video,
        reason,
    };
    let decode_error = |e: dropwheel_mf::Error| unreadable(e.to_string());
    let encode_error = |e| match e {
        ImageError::IoError(io) => Error::io(out, io),
        other => Error::Encode {
            kind: FileKind::Gif,
            reason: other.to_string(),
        },
    };

    opts.check_cancelled()?;
    let mut video = dropwheel_mf::video::Reader::open(input, MAX_SIDE).map_err(decode_error)?;
    let (width, height) = video.size();
    output::write_new(input, out, "converted", "gif", |sink| {
        // ponytail: every frame is stored whole with its own palette. Storing only the
        // changed area would shrink screen recordings, if size becomes a complaint.
        let mut gif = GifEncoder::new_with_speed(sink, PALETTE_SPEED);
        gif.set_repeat(Repeat::Infinite).map_err(encode_error)?;
        let mut write = |rgba: Vec<u8>, from: i64, to: i64| {
            let image = RgbaImage::from_raw(width, height, rgba)
                .ok_or_else(|| unreadable("a frame has the wrong size".into()))?;
            let delay = Delay::from_numer_denom_ms(delay_ms(from, to), 1);
            gif.encode_frame(Frame::from_parts(image, 0, 0, delay))
                .map_err(encode_error)
        };

        let mut sampler = Sampler::default();
        // A frame is written once the next one shows how long it stays up.
        let mut held: Option<(Vec<u8>, i64)> = None;
        let mut end = 0;
        while let Some(frame) = video.next_frame().map_err(decode_error)? {
            opts.check_cancelled()?;
            end = frame.time + frame.duration;
            if !sampler.takes(frame.time) {
                continue;
            }
            if let Some((rgba, from)) = held.replace((frame.rgba, frame.time)) {
                write(rgba, from, frame.time)?;
            }
            if video.duration() > 0 {
                opts.report(frame.time as f32 / video.duration() as f32);
            }
        }
        let (rgba, from) = held.ok_or_else(|| unreadable("it has no pictures in it".into()))?;
        write(rgba, from, end)
    })
}

#[cfg(not(windows))]
pub fn to_gif(input: &Path, _opts: &Options, _out: &Path) -> Result<PathBuf> {
    Err(crate::error::Error::Decode {
        path: input.to_path_buf(),
        kind: crate::kind::FileKind::Video,
        reason: "videos are opened through Windows' own codecs".into(),
    })
}

/// Media Foundation counts time in units of 100 ns.
#[cfg_attr(not(windows), allow(dead_code))]
const SECOND: i64 = 10_000_000;
#[cfg_attr(not(windows), allow(dead_code))]
const FPS: i64 = 12;

/// Thins a video to at most [`FPS`] frames a second: the first frame in each slot.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Default)]
struct Sampler {
    next_slot: i64,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Sampler {
    fn takes(&mut self, time: i64) -> bool {
        // Timestamps are rounded, so a frame may come a hair before its slot starts.
        let slot = (time + SECOND / 1000) * FPS / SECOND;
        let take = slot >= self.next_slot;
        if take {
            self.next_slot = slot + 1;
        }
        take
    }
}

/// How long a GIF frame lasts. GIF counts in hundredths of a second; rounding the two
/// ends rather than the difference keeps long videos from drifting. Viewers slow down
/// frames shorter than 20 ms, and the field holds at most 655 s.
#[cfg_attr(not(windows), allow(dead_code))]
fn delay_ms(from: i64, to: i64) -> u32 {
    let hundredths = |t: i64| (t + SECOND / 200) / (SECOND / 100);
    (hundredths(to) - hundredths(from)).clamp(2, 65_535) as u32 * 10
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(fps: i64, seconds: i64) -> Vec<i64> {
        let mut sampler = Sampler::default();
        (0..fps * seconds)
            .map(|n| n * SECOND / fps)
            .filter(|t| sampler.takes(*t))
            .collect()
    }

    #[test]
    fn samples_at_most_twelve_a_second() {
        for fps in [24, 25, 30, 60] {
            assert_eq!(taken(fps, 10).len(), 120, "{fps}");
        }
        assert_eq!(taken(5, 10).len(), 50);
    }

    #[test]
    fn delays_add_up() {
        let times = taken(30, 100);
        let total: u32 = times.windows(2).map(|w| delay_ms(w[0], w[1])).sum();
        assert!(total.abs_diff((times[times.len() - 1] / 10_000) as u32) <= 10);
        assert_eq!(delay_ms(0, 0), 20);
        assert_eq!(delay_ms(0, i64::MAX / 2), 655_350);
    }
}
