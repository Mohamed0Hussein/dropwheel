use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// What a file is, judged by its content first and its extension second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Jpeg,
    Png,
    Webp,
    Bmp,
    Tiff,
    Gif,
    Ico,
    Avif,
    Heic,
    Pdf,
    Docx,
    Txt,
    Mp3,
    M4a,
    Aac,
    Wav,
    Aiff,
    Flac,
    Ogg,
    Opus,
    /// Any video container: MP4, M4V, MOV, MKV, WEBM, AVI or WMV.
    Video,
    Unknown,
}

/// Enough to cover a PDF header preceded by junk and a long ISO-BMFF `ftyp` box.
const SNIFF_LEN: usize = 1024;

impl FileKind {
    /// Detects the kind of the file at `path` by reading its first bytes.
    ///
    /// Binary formats are only recognised by their signature, so a corrupt `photo.jpg` is
    /// [`FileKind::Unknown`] rather than a JPEG that fails later. Plain text has no
    /// signature and is recognised by extension.
    pub fn detect(path: &Path) -> Result<FileKind> {
        let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
        let mut head = Vec::with_capacity(SNIFF_LEN);
        file.by_ref()
            .take(SNIFF_LEN as u64)
            .read_to_end(&mut head)
            .map_err(|e| Error::io(path, e))?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        Ok(Self::classify(&head, ext))
    }

    /// Classifies a file from its leading bytes and its extension (without the dot).
    pub fn classify(head: &[u8], extension: &str) -> FileKind {
        let ext = extension.to_ascii_lowercase();
        match Self::sniff(head) {
            Some(Sniffed::Zip) if ext == "docx" => FileKind::Docx,
            Some(Sniffed::Zip) => FileKind::Unknown,
            // Sound in an MP4 with a general brand; only the extension marks it.
            Some(Sniffed::Kind(FileKind::Video)) if matches!(ext.as_str(), "m4a" | "m4b") => {
                FileKind::M4a
            }
            Some(Sniffed::Kind(kind)) => kind,
            None if is_text_extension(&ext) && looks_like_text(head) => FileKind::Txt,
            // MP3 and AAC frames have only a weak signature, so the extension has a say.
            None => sniff_frames(head, &ext).unwrap_or(FileKind::Unknown),
        }
    }

    fn sniff(head: &[u8]) -> Option<Sniffed> {
        let kind = |k| Some(Sniffed::Kind(k));
        if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return kind(FileKind::Jpeg);
        }
        if head.starts_with(b"\x89PNG\r\n\x1a\n") {
            return kind(FileKind::Png);
        }
        if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
            return kind(FileKind::Gif);
        }
        if head.len() >= 12
            && head.starts_with(b"RIFF")
            && head.get(8..12) == Some(b"WEBP".as_slice())
        {
            return kind(FileKind::Webp);
        }
        if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE".as_slice()) {
            return kind(FileKind::Wav);
        }
        if head.starts_with(b"FORM") && matches!(head.get(8..12), Some(b"AIFF") | Some(b"AIFC")) {
            return kind(FileKind::Aiff);
        }
        if head.starts_with(b"fLaC") {
            return kind(FileKind::Flac);
        }
        if head.starts_with(b"OggS") {
            return sniff_ogg(head).map(Sniffed::Kind);
        }
        if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"AVI ".as_slice()) {
            return kind(FileKind::Video);
        }
        // Matroska and WebM share the EBML header; WMV is an ASF file.
        if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
            || head.starts_with(&[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11])
        {
            return kind(FileKind::Video);
        }
        // "BM" alone is too weak; also require the reserved header fields to be zero.
        if head.starts_with(b"BM") && head.get(6..10) == Some([0u8; 4].as_slice()) {
            return kind(FileKind::Bmp);
        }
        if [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
            .iter()
            .any(|sig| head.starts_with(*sig))
        {
            return kind(FileKind::Tiff);
        }
        if head.starts_with(&[0, 0, 1, 0]) && head.get(4..6).is_some_and(|n| n != [0, 0]) {
            return kind(FileKind::Ico);
        }
        if let Some(kind) = sniff_iso_bmff(head) {
            return Some(Sniffed::Kind(kind));
        }
        // PDF readers accept the header anywhere in the first kilobyte.
        if head.windows(5).any(|w| w == b"%PDF-") {
            return kind(FileKind::Pdf);
        }
        if head.starts_with(b"PK\x03\x04") {
            return Some(Sniffed::Zip);
        }
        None
    }

    pub fn is_image(self) -> bool {
        matches!(
            self,
            FileKind::Jpeg
                | FileKind::Png
                | FileKind::Webp
                | FileKind::Bmp
                | FileKind::Tiff
                | FileKind::Gif
                | FileKind::Ico
                | FileKind::Avif
                | FileKind::Heic
        )
    }

    pub fn is_audio(self) -> bool {
        matches!(
            self,
            FileKind::Mp3
                | FileKind::M4a
                | FileKind::Aac
                | FileKind::Wav
                | FileKind::Aiff
                | FileKind::Flac
                | FileKind::Ogg
                | FileKind::Opus
        )
    }

    /// The extension used when writing this kind, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            FileKind::Jpeg => "jpg",
            FileKind::Png => "png",
            FileKind::Webp => "webp",
            FileKind::Bmp => "bmp",
            FileKind::Tiff => "tiff",
            FileKind::Gif => "gif",
            FileKind::Ico => "ico",
            FileKind::Avif => "avif",
            FileKind::Heic => "heic",
            FileKind::Pdf => "pdf",
            FileKind::Docx => "docx",
            FileKind::Txt => "txt",
            FileKind::Mp3 => "mp3",
            FileKind::M4a => "m4a",
            FileKind::Aac => "aac",
            FileKind::Wav => "wav",
            FileKind::Aiff => "aiff",
            FileKind::Flac => "flac",
            FileKind::Ogg => "ogg",
            FileKind::Opus => "opus",
            FileKind::Video => "mp4",
            FileKind::Unknown => "bin",
        }
    }

    /// Short upper-case name shown in the UI.
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Jpeg => "JPG",
            FileKind::Png => "PNG",
            FileKind::Webp => "WEBP",
            FileKind::Bmp => "BMP",
            FileKind::Tiff => "TIFF",
            FileKind::Gif => "GIF",
            FileKind::Ico => "ICO",
            FileKind::Avif => "AVIF",
            FileKind::Heic => "HEIC",
            FileKind::Pdf => "PDF",
            FileKind::Docx => "DOCX",
            FileKind::Txt => "TXT",
            FileKind::Mp3 => "MP3",
            FileKind::M4a => "M4A",
            FileKind::Aac => "AAC",
            FileKind::Wav => "WAV",
            FileKind::Aiff => "AIFF",
            FileKind::Flac => "FLAC",
            FileKind::Ogg => "OGG",
            FileKind::Opus => "OPUS",
            FileKind::Video => "VIDEO",
            FileKind::Unknown => "unknown",
        }
    }
}

enum Sniffed {
    Kind(FileKind),
    /// A zip container; only the extension can tell a DOCX from any other zip.
    Zip,
}

/// The leading `ftyp` brands of MP4, M4V, MOV and phone recordings. Only the major brand
/// counts: audio (`M4A `) and Canon raw photos (`crx `) list `isom` as compatible.
const VIDEO_BRANDS: [&[u8]; 11] = [
    b"iso", b"mp4", b"avc1", b"M4V", b"qt  ", b"3gp", b"3g2", b"MSNV", b"dash", b"f4v ", b"XAVC",
];

/// AVIF, HEIC and MP4 are all ISO-BMFF files told apart by the brands in their `ftyp` box.
fn sniff_iso_bmff(head: &[u8]) -> Option<FileKind> {
    let first_box = head.get(4..8)?;
    // Old QuickTime files have no `ftyp` box.
    if [b"moov", b"mdat", b"wide"].iter().any(|b| first_box == *b) {
        return Some(FileKind::Video);
    }
    if first_box != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(head.get(0..4)?.try_into().ok()?) as usize;
    let ftyp = head.get(8..size.min(head.len()))?;
    let major = ftyp.get(0..4)?;
    // Skip the 4-byte minor version to reach the compatible brands.
    let (compatible, _) = ftyp.get(8..).unwrap_or_default().as_chunks::<4>();
    let brands: Vec<&[u8]> = std::iter::once(major)
        .chain(compatible.iter().map(<[u8; 4]>::as_slice))
        .collect();

    let has = |names: &[&[u8; 4]]| brands.iter().any(|b| names.iter().any(|n| b == n));
    if has(&[b"avif", b"avis"]) {
        Some(FileKind::Avif)
    } else if has(&[
        b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1",
    ]) {
        Some(FileKind::Heic)
    } else if matches!(major, b"M4A " | b"M4B ") {
        Some(FileKind::M4a)
    } else if VIDEO_BRANDS.iter().any(|b| major.starts_with(b)) {
        Some(FileKind::Video)
    } else {
        None
    }
}

/// Ogg is a container; the first packet, right after the page header, names the codec.
fn sniff_ogg(head: &[u8]) -> Option<FileKind> {
    let segments = usize::from(*head.get(26)?);
    let packet = head.get(27 + segments..)?;
    if packet.starts_with(b"OpusHead") {
        Some(FileKind::Opus)
    } else if packet.starts_with(b"\x01vorbis") {
        Some(FileKind::Ogg)
    } else {
        None
    }
}

/// Audio without a signature of its own: MPEG frames, which start with eleven set bits,
/// possibly after an ID3 tag, and MP4 files that only their extension marks as sound.
fn sniff_frames(head: &[u8], ext: &str) -> Option<FileKind> {
    if head.get(4..8) == Some(b"ftyp") {
        return matches!(ext, "m4a" | "m4b").then_some(FileKind::M4a);
    }
    if head.starts_with(b"ID3") && matches!(head.get(3), Some(2..=4)) {
        return Some(match ext {
            "aac" => FileKind::Aac,
            "flac" => FileKind::Flac,
            _ => FileKind::Mp3,
        });
    }
    let (&first, &second) = (head.first()?, head.get(1)?);
    if first != 0xFF {
        return None;
    }
    // The two layer bits are zero in AAC's ADTS header and never in MP3's.
    match ext {
        "aac" if second & 0xF6 == 0xF0 => Some(FileKind::Aac),
        "mp3" if second & 0xE0 == 0xE0 && second & 0x06 == 0x02 => Some(FileKind::Mp3),
        _ => None,
    }
}

fn is_text_extension(ext: &str) -> bool {
    matches!(ext, "txt" | "text" | "log" | "md")
}

/// Rejects binary content saved with a `.txt` name. UTF-16 text has NULs, so allow it
/// when it carries a byte-order mark.
fn looks_like_text(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) || !head.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ftyp(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len();
        let mut v = (size as u32).to_be_bytes().to_vec();
        v.extend_from_slice(b"ftyp");
        v.extend_from_slice(major);
        v.extend_from_slice(&[0, 0, 0, 0]);
        for b in compatible {
            v.extend_from_slice(*b);
        }
        v
    }

    #[test]
    fn sniffs_signatures() {
        let cases: &[(&[u8], FileKind)] = &[
            (&[0xFF, 0xD8, 0xFF, 0xE0], FileKind::Jpeg),
            (b"\x89PNG\r\n\x1a\n\0\0", FileKind::Png),
            (b"GIF89a..", FileKind::Gif),
            (b"RIFF\x24\0\0\0WEBPVP8 ", FileKind::Webp),
            (b"BM\x36\0\0\0\0\0\0\0\x36\0", FileKind::Bmp),
            (b"II*\0\x08\0\0\0", FileKind::Tiff),
            (b"MM\0*\0\0\0\x08", FileKind::Tiff),
            (&[0, 0, 1, 0, 1, 0, 16, 16], FileKind::Ico),
            (b"RIFF\x24\0\0\0AVI LIST", FileKind::Video),
            (b"\x1A\x45\xDF\xA3\x01\0", FileKind::Video),
            (b"\x30\x26\xB2\x75\x8E\x66\xCF\x11", FileKind::Video),
            (b"\0\0\0\x08wide\0\0", FileKind::Video),
            (b"%PDF-1.7\n", FileKind::Pdf),
            (b"\r\n  junk %PDF-1.4", FileKind::Pdf),
            (b"RIFF\x24\0\0\0WAVEfmt ", FileKind::Wav),
            (b"FORM\0\0\0\x24AIFFCOMM", FileKind::Aiff),
            (b"fLaC\0\0\0\x22", FileKind::Flac),
            (b"ID3\x04\0\0\0\0\0\0", FileKind::Mp3),
        ];
        for (head, want) in cases {
            assert_eq!(FileKind::classify(head, "bin"), *want, "{head:?}");
        }
    }

    #[test]
    fn audio_without_a_strong_signature_needs_its_extension() {
        let mp3 = [0xFF, 0xFB, 0x90, 0x64];
        assert_eq!(FileKind::classify(&mp3, "mp3"), FileKind::Mp3);
        assert_eq!(FileKind::classify(&mp3, "aac"), FileKind::Unknown);
        assert_eq!(FileKind::classify(&mp3, "bin"), FileKind::Unknown);
        let adts = [0xFF, 0xF1, 0x50, 0x80];
        assert_eq!(FileKind::classify(&adts, "aac"), FileKind::Aac);
        assert_eq!(FileKind::classify(&adts, "mp3"), FileKind::Unknown);
        assert_eq!(FileKind::classify(b"ID3 is a tag", "txt"), FileKind::Txt);
    }

    #[test]
    fn mp4_is_audio_only_when_it_says_so() {
        assert_eq!(
            FileKind::classify(&ftyp(b"M4A ", &[]), "bin"),
            FileKind::M4a
        );
        assert_eq!(
            FileKind::classify(&ftyp(b"mp42", &[]), "m4a"),
            FileKind::M4a
        );
        assert_eq!(
            FileKind::classify(&ftyp(b"mp42", &[]), "mp4"),
            FileKind::Video
        );
    }

    #[test]
    fn ogg_goes_by_its_first_packet() {
        let page = |packet: &[u8]| {
            let mut v = b"OggS".to_vec();
            v.resize(26, 0);
            v.extend_from_slice(&[1, 30]);
            v.extend_from_slice(packet);
            v
        };
        assert_eq!(
            FileKind::classify(&page(b"OpusHead"), "ogg"),
            FileKind::Opus
        );
        assert_eq!(
            FileKind::classify(&page(b"\x01vorbis"), "ogg"),
            FileKind::Ogg
        );
        assert_eq!(
            FileKind::classify(&page(b"\x80theora"), "ogg"),
            FileKind::Unknown
        );
    }

    #[test]
    fn content_beats_extension() {
        assert_eq!(
            FileKind::classify(b"\x89PNG\r\n\x1a\n", "jpg"),
            FileKind::Png
        );
        assert_eq!(
            FileKind::classify(b"not a jpeg at all", "jpg"),
            FileKind::Unknown
        );
    }

    #[test]
    fn tells_avif_from_heic() {
        assert_eq!(
            FileKind::classify(&ftyp(b"avif", &[b"mif1"]), ""),
            FileKind::Avif
        );
        assert_eq!(
            FileKind::classify(&ftyp(b"mif1", &[b"avif"]), ""),
            FileKind::Avif
        );
        assert_eq!(
            FileKind::classify(&ftyp(b"heic", &[b"mif1"]), ""),
            FileKind::Heic
        );
        assert_eq!(
            FileKind::classify(&ftyp(b"mif1", &[b"heic"]), ""),
            FileKind::Heic
        );
    }

    #[test]
    fn tells_video_from_other_iso_bmff() {
        for brand in [b"isom", b"mp42", b"qt  ", b"M4V ", b"3gp5"] {
            assert_eq!(
                FileKind::classify(&ftyp(brand, &[b"mp41"]), ""),
                FileKind::Video
            );
        }
        // A Canon raw photo.
        assert_eq!(
            FileKind::classify(&ftyp(b"crx ", &[b"isom"]), ""),
            FileKind::Unknown
        );
    }

    #[test]
    fn zip_needs_docx_extension() {
        assert_eq!(FileKind::classify(b"PK\x03\x04", "DOCX"), FileKind::Docx);
        assert_eq!(FileKind::classify(b"PK\x03\x04", "zip"), FileKind::Unknown);
    }

    #[test]
    fn text_by_extension() {
        assert_eq!(FileKind::classify("مرحبا".as_bytes(), "txt"), FileKind::Txt);
        assert_eq!(FileKind::classify(b"", "txt"), FileKind::Txt);
        assert_eq!(
            FileKind::classify(&[0xFF, 0xFE, b'h', 0], "txt"),
            FileKind::Txt
        );
        assert_eq!(FileKind::classify(&[1, 0, 2, 0], "txt"), FileKind::Unknown);
        assert_eq!(FileKind::classify(b"hello", "exe"), FileKind::Unknown);
    }

    #[test]
    fn truncated_headers_do_not_panic() {
        for len in 0..=16 {
            let head = &ftyp(b"avif", &[])[..len.min(16)];
            let _ = FileKind::classify(head, "");
            let _ = FileKind::classify(&b"RIFF\0\0\0\0WEB"[..len.min(11)], "");
        }
        // An ftyp box claiming to be huge, or smaller than its own header.
        let mut huge = ftyp(b"avif", &[]);
        huge[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(FileKind::classify(&huge, ""), FileKind::Avif);
        let mut tiny = ftyp(b"avif", &[]);
        tiny[..4].copy_from_slice(&3u32.to_be_bytes());
        assert_eq!(FileKind::classify(&tiny, ""), FileKind::Unknown);
    }

    #[test]
    fn detects_files_with_unicode_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("صورة العائلة.PNG");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        assert_eq!(FileKind::detect(&path).unwrap(), FileKind::Png);
    }

    #[test]
    fn detect_missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = FileKind::detect(&dir.path().join("missing.png")).unwrap_err();
        assert_eq!(err.code(), "not_found");
    }
}
