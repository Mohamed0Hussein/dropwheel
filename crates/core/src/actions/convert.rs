use std::path::{Path, PathBuf};

use super::{documents, support, video};
use crate::action::{Action, ActionGroup, Options, Params};
use crate::audio::{self, Encoding, Render, read::Reader};
use crate::error::{Error, Result};
use crate::imaging::{self, EncodeOptions};
use crate::kind::FileKind::{self, *};

/// Converts a file to another format.
pub struct Convert {
    id: &'static str,
    target: FileKind,
}

impl Convert {
    const fn new(id: &'static str, target: FileKind) -> Self {
        Convert { id, target }
    }

    pub fn target(&self) -> FileKind {
        self.target
    }
}

pub static DOCX: Convert = Convert::new("convert.docx", Docx);
pub static PDF: Convert = Convert::new("convert.pdf", Pdf);
pub static TXT: Convert = Convert::new("convert.txt", Txt);
pub static JPG: Convert = Convert::new("convert.jpg", Jpeg);
pub static PNG: Convert = Convert::new("convert.png", Png);
pub static WEBP: Convert = Convert::new("convert.webp", Webp);
pub static BMP: Convert = Convert::new("convert.bmp", Bmp);
pub static TIFF: Convert = Convert::new("convert.tiff", Tiff);
pub static AVIF: Convert = Convert::new("convert.avif", Avif);
pub static HEIC: Convert = Convert::new("convert.heic", Heic);
pub static MP3: Convert = Convert::new("convert.mp3", Mp3);
pub static M4A: Convert = Convert::new("convert.m4a", M4a);
pub static WAV: Convert = Convert::new("convert.wav", Wav);
pub static FLAC: Convert = Convert::new("convert.flac", Flac);
pub static OGG: Convert = Convert::new("convert.ogg", Ogg);
pub static OPUS: Convert = Convert::new("convert.opus", Opus);
pub static GIF: Convert = Convert::new("convert.gif", Gif);

/// The formats a file of kind `source` can sensibly be converted to.
///
/// Images go to other image formats or a PDF page. A PDF gives its text or page images.
/// DOCX and TXT go to each other and to PDF. Image to text would need OCR, which is out of
/// scope. Sound goes to any sound format, and a video
/// becomes an animated GIF.
pub fn targets(source: FileKind) -> &'static [FileKind] {
    match source {
        Jpeg | Png | Webp | Bmp | Tiff | Gif | Ico | Avif | Heic => {
            &[Pdf, Jpeg, Png, Webp, Bmp, Tiff, Avif, Heic]
        }
        Pdf => &[Docx, Txt, Jpeg, Png, Webp, Bmp, Tiff],
        Docx => &[Pdf, Txt],
        Txt => &[Docx, Pdf],
        Mp3 | M4a | Aac | Wav | Aiff | Flac | Ogg | Opus => &[Mp3, M4a, Wav, Flac, Ogg, Opus],
        Video => &[Gif],
        Unknown => &[],
    }
}

impl Action for Convert {
    fn id(&self) -> &'static str {
        self.id
    }

    fn label(&self) -> &'static str {
        self.target.label()
    }

    fn group(&self) -> ActionGroup {
        ActionGroup::Convert
    }

    fn applicable(&self, kind: FileKind) -> bool {
        kind != self.target
            && targets(kind).contains(&self.target)
            // Writing HEIC needs Microsoft's HEVC encoder, which may not be installed.
            && (self.target != Heic || imaging::can_encode(Heic))
            && (!self.target.is_audio() || audio::can_encode(self.target))
    }

    fn run(&self, input: &Path, opts: &Options, out: &Path) -> Result<PathBuf> {
        if opts.params != Params::None {
            return Err(Error::InvalidOptions("conversions take no settings".into()));
        }
        let kind = FileKind::detect(input)?;
        if !self.applicable(kind) {
            return Err(Error::Unsupported {
                action: "This conversion",
                kind,
            });
        }
        if kind.is_audio() {
            let spec = Reader::open(input, kind)?.spec();
            let render = Render::new(Encoding::convert(self.target, spec));
            return audio::save(input, kind, &render, "converted", opts, out);
        }
        if kind == Video {
            return video::to_gif(input, opts, out);
        }
        match (kind.is_image(), self.target.is_image()) {
            (true, true) => {}
            (true, false) => return documents::image_to_pdf(input, kind, opts, out),
            (false, true) => return documents::pdf_to_images(input, self.target, opts, out),
            (false, false) => return documents::document(input, kind, self.target, opts, out),
        }
        let (_, decoded) = support::load(input, opts)?;
        let encode = EncodeOptions {
            quality: if self.target == Avif { 80 } else { 90 },
            // Photos stay lossy in WebP; graphics stay pixel-exact.
            lossless: !matches!(kind, Jpeg | Webp | Avif | Heic),
            palette: None,
            icc: decoded.icc.as_deref(),
        };
        support::save(
            input,
            out,
            "converted",
            &decoded.image,
            self.target,
            &encode,
            opts,
        )
    }
}
