//! Removing metadata without touching the sound.
//!
//! WAV, AIFF and FLAC are rebuilt from the parts that hold sound, so anything a
//! recorder or editor added goes, known or not. In M4A, which is full of absolute
//! positions, the parts are blanked where they are.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::tags;
use crate::action::Options;
use crate::error::{Error, Result};
use crate::kind::FileKind::{self, *};
use crate::output;

/// Saves a copy of `input` without metadata.
pub fn save(input: &Path, kind: FileKind, opts: &Options, out: &Path) -> Result<PathBuf> {
    let failed = |reason: String| Error::Decode {
        path: input.to_path_buf(),
        kind,
        reason,
    };
    // Refuse files that only look like sound from the outside.
    drop(super::read::Reader::open(input, kind)?);
    opts.check_cancelled()?;
    let mut data = std::fs::read(input).map_err(|e| Error::io(input, e))?;
    opts.report(0.3);
    let clean = match kind {
        Wav => Some(chunks(&data, u32::from_le_bytes, &WAV_KEEP).ok_or("its parts are damaged")),
        Aiff => Some(chunks(&data, u32::from_be_bytes, &AIFF_KEEP).ok_or("its parts are damaged")),
        Flac => Some(flac(&data).ok_or("its headers are damaged")),
        M4a => {
            blank_mp4(&mut data);
            Some(Ok(std::mem::take(&mut data)))
        }
        _ => None,
    };
    let clean = clean
        .transpose()
        .map_err(|reason| failed(reason.to_string()))?;
    opts.check_cancelled()?;
    opts.report(0.6);
    output::write_file(input, out, "clean", kind.extension(), |file| {
        file.write_all(clean.as_deref().unwrap_or(&data))
            .map_err(|e| Error::io(out, e))?;
        if clean.is_none() {
            tags::remove(file).map_err(failed)?;
        }
        Ok(())
    })
}

const WAV_KEEP: [&[u8; 4]; 3] = [b"fmt ", b"fact", b"data"];
const AIFF_KEEP: [&[u8; 4]; 3] = [b"FVER", b"COMM", b"SSND"];

/// The chunks of a RIFF or IFF file: name, position of the content, and its length.
fn walk(data: &[u8], size: fn([u8; 4]) -> u32) -> Vec<([u8; 4], usize, usize)> {
    let mut found = Vec::new();
    let mut at = 12;
    while let Some(head) = data.get(at..at + 8) {
        let name = [head[0], head[1], head[2], head[3]];
        let claimed = size([head[4], head[5], head[6], head[7]]) as usize;
        // Recorders that were cut off leave a wrong length on the last chunk.
        let len = claimed.min(data.len() - at - 8);
        found.push((name, at + 8, len));
        at += 8 + len + len % 2;
    }
    found
}

/// A RIFF (little-endian) or IFF (big-endian) file with only the chunks in `keep`.
fn chunks(data: &[u8], size: fn([u8; 4]) -> u32, keep: &[&[u8; 4]]) -> Option<Vec<u8>> {
    // `size` tells which way round numbers are; write them the same way.
    let little = size([1, 0, 0, 0]) == 1;
    let bytes = |n: usize| {
        let n = n as u32;
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let mut out = data.get(..12)?.to_vec();
    for (name, at, len) in walk(data, size) {
        if keep.contains(&&name) {
            out.extend(name);
            out.extend(bytes(len));
            out.extend(data.get(at..at + len)?);
            if len % 2 == 1 {
                out.push(0);
            }
        }
    }
    let total = bytes(out.len() - 8);
    out[4..8].copy_from_slice(&total);
    Some(out)
}

/// Names and lengths of the parts of a WAV or AIFF file that are neither sound nor
/// tags the Metadata dialog lists already.
pub fn extra_chunks(data: &[u8], kind: FileKind) -> Vec<(String, usize)> {
    let (size, keep): (fn([u8; 4]) -> u32, _) = match kind {
        Wav => (u32::from_le_bytes, WAV_KEEP),
        Aiff => (u32::from_be_bytes, AIFF_KEEP),
        _ => return Vec::new(),
    };
    const LISTED: [&[u8; 4]; 7] = [
        b"LIST", b"id3 ", b"ID3 ", b"NAME", b"AUTH", b"ANNO", b"(c) ",
    ];
    // Filler that says nothing about anyone.
    const PADDING: [&[u8; 4]; 3] = [b"JUNK", b"junk", b"PAD "];
    walk(data, size)
        .into_iter()
        .filter(|(name, _, _)| {
            !keep.contains(&name) && !LISTED.contains(&name) && !PADDING.contains(&name)
        })
        .map(|(name, _, len)| (String::from_utf8_lossy(&name).trim().to_string(), len))
        .collect()
}

/// FLAC with only the stream information and seek table ahead of the sound.
fn flac(data: &[u8]) -> Option<Vec<u8>> {
    let mut at = 0;
    if data.starts_with(b"ID3") {
        // Four bytes of seven bits each.
        let size = data
            .get(6..10)?
            .iter()
            .fold(0usize, |n, b| n << 7 | usize::from(b & 0x7F));
        at = 10 + size;
    }
    if data.get(at..at + 4)? != b"fLaC" {
        return None;
    }
    at += 4;
    let mut kept: Vec<(u8, &[u8])> = Vec::new();
    loop {
        let head = data.get(at..at + 4)?;
        let len = usize::from(head[1]) << 16 | usize::from(head[2]) << 8 | usize::from(head[3]);
        let block = data.get(at..at + 4 + len)?;
        let kind = head[0] & 0x7F;
        if matches!(kind, 0 | 3) {
            kept.push((kind, block));
        }
        at += 4 + len;
        if head[0] & 0x80 != 0 {
            break;
        }
    }
    let mut out = b"fLaC".to_vec();
    let last = kept.len().checked_sub(1)?;
    for (i, (kind, block)) in kept.into_iter().enumerate() {
        out.push(if i == last { kind | 0x80 } else { kind });
        out.extend(&block[1..]);
    }
    out.extend(data.get(at..)?);
    Some(out)
}

/// Blanks the user data, metadata and dates in an MP4's `moov` box, keeping every
/// length, since the sample tables point at absolute positions.
fn blank_mp4(data: &mut [u8]) {
    boxes(
        data,
        0,
        data.len(),
        0,
        &mut |data, name, at, end| match name {
            b"udta" | b"meta" | b"uuid" => {
                data[at - 4..at].copy_from_slice(b"free");
                data[at..end].fill(0);
            }
            b"mvhd" | b"tkhd" | b"mdhd" => {
                // Created and modified, 32-bit in version 0 and 64-bit in version 1.
                let len = if data.get(at) == Some(&1) { 16 } else { 8 };
                if at + 4 + len <= end {
                    data[at + 4..at + 4 + len].fill(0);
                }
            }
            _ => {}
        },
    );
}

/// Calls `visit` with the name and content range of each box that may hold metadata,
/// going into the containers on the way.
fn boxes(
    data: &mut [u8],
    mut at: usize,
    end: usize,
    depth: usize,
    visit: &mut impl FnMut(&mut [u8], &[u8; 4], usize, usize),
) {
    while at + 8 <= end {
        let word = |i: usize| [data[i], data[i + 1], data[i + 2], data[i + 3]];
        let name = word(at + 4);
        let short = u32::from_be_bytes(word(at)) as usize;
        let (header, size) = match short {
            0 => (8, end - at),
            1 if at + 16 <= end => {
                let high = u32::from_be_bytes(word(at + 8)) as usize;
                let low = u32::from_be_bytes(word(at + 12)) as usize;
                (16, high.checked_shl(32).unwrap_or(usize::MAX) | low)
            }
            n => (8, n),
        };
        if size < header || size > end - at {
            return;
        }
        let content = at + header;
        visit(data, &name, content, at + size);
        if matches!(&name, b"moov" | b"trak" | b"mdia") && depth < 8 {
            boxes(data, content, at + size, depth + 1, visit);
        }
        at += size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
        for (name, content) in [(b"fmt ", &[7u8; 16][..])]
            .iter()
            .chain(extra)
            .chain(&[(b"data", &[1, 2, 3][..])])
        {
            v.extend(*name);
            v.extend((content.len() as u32).to_le_bytes());
            v.extend(*content);
            if content.len() % 2 == 1 {
                v.push(0);
            }
        }
        let n = v.len() as u32 - 8;
        v[4..8].copy_from_slice(&n.to_le_bytes());
        v
    }

    #[test]
    fn wav_keeps_only_sound() {
        let dirty = wav(&[(b"bext", b"studio"), (b"iXML", b"<a/>!")]);
        assert_eq!(
            extra_chunks(&dirty, Wav),
            [("bext".to_string(), 6), ("iXML".to_string(), 5)]
        );
        assert_eq!(
            chunks(&dirty, u32::from_le_bytes, &WAV_KEEP).unwrap(),
            wav(&[])
        );
    }

    #[test]
    fn mp4_is_blanked_in_place() {
        let make = |name: &[u8; 4], content: &[u8]| {
            let mut v = (content.len() as u32 + 8).to_be_bytes().to_vec();
            v.extend(name);
            v.extend(content);
            v
        };
        let mvhd = make(b"mvhd", &[[0u8; 4], [9; 4], [9; 4], [5; 4]].concat());
        let udta = make(b"udta", b"recorded at home");
        let moov = make(b"moov", &[mvhd, udta].concat());
        let mut data = [moov, make(b"mdat", b"home sound")].concat();
        let before = data.len();
        blank_mp4(&mut data);
        assert_eq!(data.len(), before);
        let has = |s: &[u8]| data.windows(s.len()).any(|w| w == s);
        assert!(!has(b"recorded") && !has(&[9; 4]));
        assert!(has(&[5; 4]) && has(b"home sound"));
    }

    #[test]
    fn nonsense_does_not_panic() {
        for len in 0..40 {
            let mut data = vec![0xFF; len];
            blank_mp4(&mut data);
            data.fill(0);
            blank_mp4(&mut data);
            let _ = chunks(&data, u32::from_le_bytes, &WAV_KEEP);
            let _ = flac(&data);
        }
        assert!(flac(b"fLaC\x80\0\0\xFF").is_none());
    }
}
