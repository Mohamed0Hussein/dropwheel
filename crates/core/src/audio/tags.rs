//! Titles, artists, covers and the like, read and written with Lofty.

use std::fs::File;
use std::io::Seek;
use std::path::Path;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{FileType, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagExt};

use crate::kind::FileKind::{self, *};

fn file_type(kind: FileKind) -> Option<FileType> {
    Some(match kind {
        Mp3 => FileType::Mpeg,
        M4a => FileType::Mp4,
        Aac => FileType::Aac,
        Wav => FileType::Wav,
        Aiff => FileType::Aiff,
        Flac => FileType::Flac,
        Ogg => FileType::Vorbis,
        FileKind::Opus => FileType::Opus,
        _ => return None,
    })
}

/// Tags are optional extras: a file whose tags cannot be read counts as having none.
fn open(path: &Path) -> Option<TaggedFile> {
    let kind = FileKind::detect(path).ok()?;
    let mut options = ParseOptions::new();
    options.read_properties(false);
    Probe::with_file_type(
        std::io::BufReader::new(File::open(path).ok()?),
        file_type(kind)?,
    )
    .options(options)
    .read()
    .ok()
}

/// The tags of `path` that still hold for a copy in another encoding. `same_level` is
/// false when the volume changed, which makes stored loudness values wrong.
pub(super) fn carried(path: &Path, same_level: bool) -> Option<Tag> {
    let file = open(path)?;
    let mut tag = file.primary_tag().or_else(|| file.first_tag())?.clone();
    tag.retain(|item| match item.key() {
        ItemKey::EncoderSoftware | ItemKey::EncoderSettings => false,
        ItemKey::ReplayGainAlbumGain
        | ItemKey::ReplayGainAlbumPeak
        | ItemKey::ReplayGainTrackGain
        | ItemKey::ReplayGainTrackPeak => same_level,
        _ => true,
    });
    (!tag.is_empty()).then_some(tag)
}

/// Adds `tag` to the finished `file` of format `kind`.
pub(super) fn write(file: &mut File, mut tag: Tag, kind: FileKind) -> Result<(), String> {
    let kind = file_type(kind).ok_or("this format has no tags")?;
    tag.re_map(kind.primary_tag_type());
    file.rewind().map_err(|e| e.to_string())?;
    tag.save_to(file, WriteOptions::default())
        .map_err(|e| e.to_string())
}

/// Removes the tag blocks around MPEG and ADTS frames and in Ogg headers.
pub(super) fn remove(file: &mut File) -> Result<(), String> {
    file.rewind().map_err(|e| e.to_string())?;
    let types: Vec<_> = Probe::new(&mut *file)
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| e.to_string())?
        .tags()
        .iter()
        .map(Tag::tag_type)
        .collect();
    for tag_type in types {
        file.rewind().map_err(|e| e.to_string())?;
        tag_type
            .remove_from(file, WriteOptions::default())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Names and values for the Metadata dialog.
pub fn rows(path: &Path) -> Vec<(&'static str, String, String)> {
    let Some(file) = open(path) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for tag in file.tags() {
        for item in tag.items() {
            let value = match item.value() {
                ItemValue::Text(t) | ItemValue::Locator(t) => t.clone(),
                ItemValue::Binary(b) => format!("{} bytes", b.len()),
            };
            let row = ("Tags", words(&format!("{:?}", item.key())), value);
            // An MP3 often says the same in two kinds of tag.
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
        for picture in tag.pictures() {
            let kind = picture
                .mime_type()
                .map_or("picture", |m| m.as_str())
                .to_string();
            let value = format!("{kind}, {} bytes", picture.data().len());
            rows.push(("Tags", "Picture".into(), value));
        }
    }
    rows
}

/// `TrackTitle` as "Track title".
fn words(name: &str) -> String {
    let mut out = String::new();
    let mut previous_lower = false;
    for c in name.chars() {
        if c.is_uppercase() && previous_lower {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
        previous_lower = c.is_lowercase();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_read_as_words() {
        assert_eq!(words("TrackTitle"), "Track title");
        assert_eq!(words("Isrc"), "Isrc");
    }
}
