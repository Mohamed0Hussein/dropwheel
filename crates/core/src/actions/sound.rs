//! Tools for sound only: trimming and volume.

use std::path::{Path, PathBuf};

use crate::action::{Action, ActionGroup, Options, Params, Volume};
use crate::audio::{self, Encoding, Render, read::Reader};
use crate::error::{Error, Result};
use crate::kind::FileKind;

pub struct TrimSound;
pub struct ChangeVolume;

pub static TRIM: TrimSound = TrimSound;
pub static VOLUME: ChangeVolume = ChangeVolume;

const MAX_GAIN_DB: f32 = 40.0;

/// Detects `input` and prepares to save it close to how it is.
fn open(input: &Path, action: &'static str) -> Result<(FileKind, Render)> {
    let kind = FileKind::detect(input)?;
    if !kind.is_audio() {
        return Err(Error::Unsupported { action, kind });
    }
    let encoding = Encoding::like(kind, &Reader::open(input, kind)?);
    Ok((kind, Render::new(encoding)))
}

impl Action for TrimSound {
    fn id(&self) -> &'static str {
        "trim"
    }

    fn label(&self) -> &'static str {
        "TRIM"
    }

    fn group(&self) -> ActionGroup {
        ActionGroup::Tools
    }

    fn applicable(&self, kind: FileKind) -> bool {
        kind.is_audio()
    }

    fn run(&self, input: &Path, opts: &Options, out: &Path) -> Result<PathBuf> {
        let Params::Trim(trim) = opts.params else {
            return Err(Error::InvalidOptions(
                "trim needs a start and an end".into(),
            ));
        };
        let (kind, mut render) = open(input, "Trim")?;
        render.trim = trim;
        audio::save(input, kind, &render, "trimmed", opts, out)
    }
}

impl Action for ChangeVolume {
    fn id(&self) -> &'static str {
        "volume"
    }

    fn label(&self) -> &'static str {
        "VOLUME"
    }

    fn group(&self) -> ActionGroup {
        ActionGroup::Tools
    }

    fn applicable(&self, kind: FileKind) -> bool {
        kind.is_audio()
    }

    fn run(&self, input: &Path, opts: &Options, out: &Path) -> Result<PathBuf> {
        let Params::Volume(Volume {
            gain_db,
            normalize,
            mono,
        }) = opts.params
        else {
            return Err(Error::InvalidOptions("volume needs a level".into()));
        };
        // Not a number is refused too.
        if !(-MAX_GAIN_DB..=MAX_GAIN_DB).contains(&gain_db) {
            return Err(Error::InvalidOptions(format!(
                "the volume can change by at most {MAX_GAIN_DB} dB"
            )));
        }
        let (kind, mut render) = open(input, "Volume")?;
        render.gain = 10f32.powf(gain_db / 20.0);
        render.normalize = normalize;
        render.encoding.mono = mono;
        audio::save(input, kind, &render, "volume", opts, out)
    }
}
