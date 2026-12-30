//! Changing the sample rate, for encoders that only take some.

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _};

use super::Spec;

const CHUNK: usize = 1024;

pub struct Resampler {
    fft: Fft<f32>,
    channels: usize,
    ratio: f64,
    waiting: Vec<f32>,
    chunk: Vec<f32>,
    /// Frames of filter run-in still to drop.
    skip: usize,
    taken: u64,
    given: u64,
}

impl Resampler {
    pub fn new(from: Spec, to: u32) -> Result<Self, String> {
        let fft = Fft::new(
            from.rate as usize,
            to as usize,
            CHUNK,
            from.channels,
            FixedSync::Input,
        )
        .map_err(|e| e.to_string())?;
        Ok(Resampler {
            chunk: vec![0.0; fft.output_frames_max() * from.channels],
            skip: fft.output_delay(),
            ratio: f64::from(to) / f64::from(from.rate),
            channels: from.channels,
            waiting: Vec::new(),
            taken: 0,
            given: 0,
            fft,
        })
    }

    /// Takes `samples` and appends what is ready to `out`.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<(), String> {
        self.taken += (samples.len() / self.channels) as u64;
        self.waiting.extend_from_slice(samples);
        self.drain(out)
    }

    /// Appends the rest, so that the length matches the input's exactly.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        let total = (self.taken as f64 * self.ratio).round() as u64;
        while self.given < total {
            let need = self.fft.input_frames_next() * self.channels;
            self.waiting.resize(need.max(self.waiting.len()), 0.0);
            self.drain(out)?;
        }
        let excess = (self.given - total) as usize * self.channels;
        out.truncate(out.len().saturating_sub(excess));
        Ok(())
    }

    fn drain(&mut self, out: &mut Vec<f32>) -> Result<(), String> {
        let mut used = 0;
        loop {
            let frames = self.fft.input_frames_next();
            let Some(input) = self.waiting.get(used..used + frames * self.channels) else {
                break;
            };
            let room = self.chunk.len() / self.channels;
            let from =
                InterleavedSlice::new(input, self.channels, frames).map_err(|e| e.to_string())?;
            let mut to = InterleavedSlice::new_mut(&mut self.chunk, self.channels, room)
                .map_err(|e| e.to_string())?;
            let (_, made) = self
                .fft
                .process_into_buffer(&from, &mut to, None)
                .map_err(|e| e.to_string())?;
            used += frames * self.channels;
            let skip = self.skip.min(made);
            self.skip -= skip;
            self.given += (made - skip) as u64;
            out.extend_from_slice(&self.chunk[skip * self.channels..made * self.channels]);
        }
        self.waiting.drain(..used);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_and_level_survive() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (8_000, 48_000)] {
            let spec = Spec {
                rate: from,
                channels: 2,
            };
            let tone: Vec<f32> = (0..from)
                .flat_map(|i| {
                    let s = (i as f32 * 440.0 * std::f32::consts::TAU / from as f32).sin() * 0.5;
                    [s, -s]
                })
                .collect();
            let mut r = Resampler::new(spec, to).unwrap();
            let mut out = Vec::new();
            for part in tone.chunks(1998) {
                r.push(part, &mut out).unwrap();
            }
            r.finish(&mut out).unwrap();
            assert_eq!(out.len(), to as usize * 2, "{from} to {to}");
            // In step with the original, not just as long.
            for i in (to as usize / 10)..(to as usize * 9 / 10) {
                let want = (i as f32 * 440.0 * std::f32::consts::TAU / to as f32).sin() * 0.5;
                assert!((out[i * 2] - want).abs() < 0.02, "{from} to {to} at {i}");
            }
        }
    }
}
