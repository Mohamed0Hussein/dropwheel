//! Video to GIF, through Windows' own decoders.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex};

use dropwheel_core::image::codecs::gif::GifDecoder;
use dropwheel_core::image::{AnimationDecoder, DynamicImage, Frame};
use dropwheel_core::{Error, Options, Result, actions};

fn to_gif(input: &Path, opts: &Options) -> Result<std::path::PathBuf> {
    let out = input.parent().unwrap();
    actions::find("convert.gif").unwrap().run(input, opts, out)
}

fn frames(gif: &Path) -> Vec<Frame> {
    let file = BufReader::new(File::open(gif).unwrap());
    let decoder = GifDecoder::new(file).unwrap();
    decoder.into_frames().collect_frames().unwrap()
}

/// The colours of the quadrants: top left, top right, bottom left, bottom right.
fn quadrants(frame: &Frame) -> [&'static str; 4] {
    let image = DynamicImage::ImageRgba8(frame.buffer().clone());
    let (w, h) = (image.width(), image.height());
    [(1, 1), (3, 1), (1, 3), (3, 3)]
        .map(|(x, y)| common::quadrant(common::colour_at(&image, w * x / 4, h * y / 4)))
}

#[test]
fn a_second_of_video_is_a_second_of_gif() {
    for name in ["clip.mp4", "clip.wmv"] {
        let (_dir, input) = common::staged(name, None);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let opts = Options::default().with_progress(move |f| log.lock().unwrap().push(f));
        let out = to_gif(&input, &opts).unwrap();
        assert!(out.ends_with("clip_converted.gif"));

        let frames = frames(&out);
        assert_eq!(frames.len(), 12, "{name}");
        let first = frames[0].buffer();
        assert_eq!((first.width(), first.height()), (128, 96), "{name}");
        for frame in &frames {
            assert_eq!(quadrants(frame), ["red", "green", "blue", "white"]);
        }
        let ms: u32 = frames.iter().map(|f| f.delay().numer_denom_ms().0).sum();
        assert!(ms.abs_diff(1000) <= 50, "{name}: {ms}");
        // Loops for ever.
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.windows(16).any(|w| w == b"NETSCAPE2.0\x03\x01\0\0\0"));

        let seen = seen.lock().unwrap();
        assert!(seen.len() > 5 && seen.is_sorted(), "{seen:?}");
    }
}

#[test]
fn phone_rotation_is_applied() {
    let (_dir, input) = common::staged("rotated.mov", None);
    let frames = frames(&to_gif(&input, &Options::default()).unwrap());
    let first = frames[0].buffer();
    assert_eq!((first.width(), first.height()), (96, 128));
    // Turned a quarter anticlockwise.
    assert_eq!(quadrants(&frames[0]), ["green", "white", "red", "blue"]);
}

/// WebM needs a Store extension that not every PC has.
#[test]
fn webm_converts_or_names_the_missing_extension() {
    let (_dir, input) = common::staged("clip.webm", None);
    match to_gif(&input, &Options::default()) {
        Ok(out) => assert_eq!(frames(&out).len(), 12),
        Err(e) => assert!(e.to_string().contains("VP9 Video Extensions"), "{e}"),
    }
}

#[test]
fn names_do_not_matter() {
    for name in ["renamed.avi", "a #1 100% صورة.mp4"] {
        let (_dir, input) = common::staged("clip.mp4", Some(name));
        assert_eq!(
            frames(&to_gif(&input, &Options::default()).unwrap()).len(),
            12
        );
    }
}

#[test]
fn failures_leave_nothing_behind() {
    let only_input = |dir: &tempfile::TempDir| std::fs::read_dir(dir.path()).unwrap().count() == 1;

    let (dir, input) = common::staged("clip.mp4", None);
    let opts = Options::default();
    let cancel = opts.cancel.clone();
    let opts = opts.with_progress(move |_| cancel.cancel());
    assert!(matches!(to_gif(&input, &opts), Err(Error::Cancelled)));
    assert!(only_input(&dir));

    let whole = std::fs::read(&input).unwrap();
    std::fs::write(&input, &whole[..64]).unwrap();
    let err = to_gif(&input, &Options::default()).unwrap_err();
    assert_eq!(err.code(), "decode", "{err}");
    assert!(only_input(&dir));
}
