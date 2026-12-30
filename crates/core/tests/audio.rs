//! Sound: every readable format to every writable one, and the tools.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use dropwheel_core::actions::{self, compress, metadata};
use dropwheel_core::audio::{self, read::Reader};
use dropwheel_core::{Compress, FileKind, Options, Params, Trim, Volume};

const SOURCES: [&str; 8] = [
    "tone.wav",
    "tone.aiff",
    "tone.flac",
    "tone.mp3",
    "tone.m4a",
    "tone.aac",
    "tone.ogg",
    "tone.opus",
];

fn run(id: &str, input: &Path, params: Params) -> PathBuf {
    let before = std::fs::read(input).unwrap();
    let out = actions::find(id)
        .unwrap()
        .run(input, &Options::new(params), input.parent().unwrap())
        .unwrap_or_else(|e| panic!("{id} on {}: {e}", input.display()));
    assert_eq!(
        std::fs::read(input).unwrap(),
        before,
        "{id} changed its input"
    );
    out
}

struct Sound {
    rate: u32,
    channels: Vec<Vec<f32>>,
}

fn listen(path: &Path) -> Sound {
    let kind = FileKind::detect(path).unwrap();
    let mut reader = Reader::open(path, kind).unwrap();
    let spec = reader.spec();
    let mut channels = vec![Vec::new(); spec.channels];
    while let Some(block) = reader.next_block().unwrap() {
        for frame in block.chunks(spec.channels) {
            for (channel, sample) in channels.iter_mut().zip(frame) {
                channel.push(*sample);
            }
        }
    }
    Sound {
        rate: spec.rate,
        channels,
    }
}

impl Sound {
    fn seconds(&self) -> f64 {
        self.channels[0].len() as f64 / f64::from(self.rate)
    }

    /// The strength of `pitch` in the middle of a channel, as the peak of a sine.
    fn level(&self, channel: usize, pitch: f32) -> f32 {
        let samples = &self.channels[channel];
        let middle = &samples[samples.len() / 4..samples.len() * 3 / 4];
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (i, s) in middle.iter().enumerate() {
            let angle = i as f32 * pitch * std::f32::consts::TAU / self.rate as f32;
            re += s * angle.cos();
            im += s * angle.sin();
        }
        re.hypot(im) * 2.0 / middle.len() as f32
    }

    fn peak(&self, from: f64, to: f64) -> f32 {
        let at = |s: f64| ((s * f64::from(self.rate)) as usize).min(self.channels[0].len());
        self.channels
            .iter()
            .flat_map(|c| &c[at(from)..at(to)])
            .fold(0.0f32, |p, s| p.max(s.abs()))
    }

    /// 440 Hz on the left, 880 Hz at half the level on the right, one second long.
    fn assert_is_the_tone(&self, what: &str) {
        assert_eq!(self.channels.len(), 2, "{what}");
        let seconds = self.seconds();
        assert!((0.97..1.12).contains(&seconds), "{what}: {seconds} s");
        for (channel, pitch, other, want) in [(0, 440.0, 880.0, 0.5), (1, 880.0, 440.0, 0.25)] {
            let level = self.level(channel, pitch);
            assert!((level - want).abs() < 0.05, "{what}: {pitch} Hz at {level}");
            let leak = self.level(channel, other);
            assert!(leak < 0.03, "{what}: {other} Hz leaks at {leak}");
        }
    }
}

fn targets() -> Vec<FileKind> {
    use FileKind::*;
    let all = [Mp3, M4a, Wav, Flac, Ogg, Opus];
    let available: Vec<_> = all.into_iter().filter(|k| audio::can_encode(*k)).collect();
    // CI runs on a Windows with Media Foundation, and must not skip its formats quietly.
    if std::env::var_os("DROPWHEEL_REQUIRE_MF").is_some() {
        assert_eq!(
            available.len(),
            all.len(),
            "only {available:?} can be written"
        );
    }
    available
}

#[test]
fn reads_every_format() {
    for source in SOURCES {
        listen(&common::fixture(source)).assert_is_the_tone(source);
    }
}

#[test]
fn converts_everything_to_everything_with_its_tags() {
    for source in SOURCES {
        let (_dir, input) = common::staged(source, None);
        let kind = FileKind::detect(&input).unwrap();
        for target in targets().into_iter().filter(|t| *t != kind) {
            let what = format!("{source} to {}", target.label());
            let out = run(
                &format!("convert.{}", target.extension()),
                &input,
                Params::None,
            );
            assert_eq!(FileKind::detect(&out).unwrap(), target, "{what}");
            assert!(out.ends_with(format!("tone_converted.{}", target.extension())));
            listen(&out).assert_is_the_tone(&what);
            // Raw AAC has nowhere to keep tags.
            if source != "tone.aac" {
                let fields = metadata::read(&out).unwrap();
                for value in ["Tone", "مختبر الصوت"] {
                    assert!(
                        fields.iter().any(|f| f.value == value),
                        "{what}: no {value} in {fields:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn lossless_conversions_are_exact() {
    for (source, target) in [("tone.wav", "flac"), ("tone.flac", "wav")] {
        let (_dir, input) = common::staged(source, None);
        let out = run(&format!("convert.{target}"), &input, Params::None);
        assert!(listen(&input).channels == listen(&out).channels, "{source}");
    }
}

#[test]
fn compresses_by_quality() {
    for source in ["tone.wav", "tone.flac", "tone.mp3", "tone.opus"] {
        let (_dir, input) = common::staged(source, None);
        let sizes = [10, 60].map(|percent| {
            let out = run(
                "compress",
                &input,
                Params::Compress(Compress::Quality { percent }),
            );
            std::fs::metadata(out).unwrap().len()
        });
        assert!(sizes[0] < sizes[1], "{source}: {sizes:?}");
    }
}

#[test]
fn compresses_to_a_target_size() {
    let (dir, _) = common::staged("tone.wav", None);
    // Long enough for headers not to matter: a minute of noise, the hardest case.
    let input = dir.path().join("noise.wav");
    let mut seed = 1u32;
    let samples: Vec<u8> = (0..44_100 * 60)
        .flat_map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 18) as i16 - 8192).to_le_bytes()
        })
        .collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((samples.len() as u32 + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(44_100u32.to_le_bytes());
    wav.extend(88_200u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((samples.len() as u32).to_le_bytes());
    wav.extend(samples);
    std::fs::write(&input, wav).unwrap();

    let target = Compress::Size { bytes: 800_000 };
    let out = run("compress", &input, Params::Compress(target));
    let size = std::fs::metadata(&out).unwrap().len();
    assert!((300_000..=880_000).contains(&size), "{size}");
    let estimate = compress::estimate_sound(&input, target).unwrap();
    assert_eq!(estimate.kbps, Some(96));
}

#[test]
fn trims_and_fades() {
    for source in SOURCES {
        let (_dir, input) = common::staged(source, None);
        let out = run(
            "trim",
            &input,
            Params::Trim(Trim {
                start: 0.2,
                end: Some(0.8),
                fade_in: 0.0,
                fade_out: 0.3,
            }),
        );
        let sound = listen(&out);
        let seconds = sound.seconds();
        // AAC comes with up to a frame or two of padding.
        assert!((0.59..0.67).contains(&seconds), "{source}: {seconds}");
        assert!(sound.peak(0.1, 0.2) > 0.4, "{source}");
        assert!(sound.peak(0.57, 0.6) < 0.12, "{source}");
    }
}

#[test]
fn trimming_past_the_end_is_refused() {
    let (dir, input) = common::staged("tone.wav", None);
    let trim = |start, end| {
        actions::find("trim").unwrap().run(
            &input,
            &Options::new(Params::Trim(Trim {
                start,
                end,
                ..Trim::default()
            })),
            dir.path(),
        )
    };
    for (start, end) in [
        (5.0, None),
        (0.5, Some(0.5)),
        (-1.0, None),
        (f64::NAN, None),
    ] {
        assert_eq!(trim(start, end).unwrap_err().code(), "invalid_options");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn volume_changes_the_level() {
    let (_dir, input) = common::staged("tone.wav", None);
    let volume = |v| listen(&run("volume", &input, Params::Volume(v)));
    let quieter = volume(Volume {
        gain_db: -6.02,
        ..Volume::default()
    });
    assert!((quieter.level(0, 440.0) - 0.25).abs() < 0.01);
    let normal = volume(Volume {
        normalize: true,
        ..Volume::default()
    });
    assert!((normal.peak(0.0, 1.0) - 0.891).abs() < 0.002);
    let mono = volume(Volume {
        mono: true,
        ..Volume::default()
    });
    assert_eq!(mono.channels.len(), 1);
    assert!((mono.level(0, 440.0) - 0.25).abs() < 0.01);
    assert!((mono.level(0, 880.0) - 0.125).abs() < 0.01);
}

#[test]
fn metadata_is_shown_and_removed() {
    for source in SOURCES {
        let (_dir, input) = common::staged(source, None);
        if source != "tone.aac" {
            let fields = metadata::read(&input).unwrap();
            assert!(
                fields.iter().any(|f| f.value == "Tone"),
                "{source}: {fields:?}"
            );
        }
        let out = run("metadata", &input, Params::None);
        assert_eq!(
            FileKind::detect(&out).unwrap(),
            FileKind::detect(&input).unwrap()
        );
        // FFmpeg and encoders name themselves in Ogg's vendor string, which must stay.
        assert_eq!(metadata::read(&out).unwrap(), [], "{source}");
        let bytes = std::fs::read(&out).unwrap();
        for secret in ["مختبر", "made at home", "recorded by Sam"] {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "{source} still says {secret}"
            );
        }
        assert!(listen(&input).channels == listen(&out).channels, "{source}");
    }
}

#[test]
fn recorder_data_is_shown() {
    let fields = metadata::read(&common::fixture("tone.wav")).unwrap();
    assert!(
        fields
            .iter()
            .any(|f| f.group == "Recorder data" && f.name == "bext")
    );
}

#[test]
fn info_measures_the_sound() {
    let info = audio::info(&common::fixture("tone.wav"), &Options::default()).unwrap();
    assert_eq!((info.rate, info.channels), (44_100, 2));
    assert!((info.seconds - 1.0).abs() < 0.001);
    assert!((info.peak - 0.5).abs() < 0.01);
    assert!(info.waveform.len() > 50);
    assert!(info.waveform.iter().all(|p| *p > 0.4));
}
