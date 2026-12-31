//! Reads the pictures of a video, turned upright and scaled down.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFMediaType, IMFSourceReader, MF_ACCESSMODE_READ,
    MF_FILEFLAGS_NONE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_OPENMODE_FAIL_IF_NOT_EXIST,
    MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_ENDOFSTREAM, MFMediaType_Video,
    MFVideoFormat_RGB32,
};
use windows::core::{GUID, Interface, PCWSTR};

use crate::{Api, Com, Error, Result, api, make, missing};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const MF_E_INVALIDSTREAMNUMBER: i32 = 0xC00D_36B3_u32 as i32;
const MF_E_INVALIDMEDIATYPE: i32 = 0xC00D_36B4_u32 as i32;
const MF_E_TOPO_CODEC_NOT_FOUND: i32 = 0xC00D_5212_u32 as i32;

/// One picture, 8-bit RGBA, rows packed. Times are in units of 100 ns from the start.
pub struct Frame {
    pub time: i64,
    pub duration: i64,
    pub rgba: Vec<u8>,
}

/// Decodes a video front to back.
pub struct Reader {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    stride: i32,
    duration: i64,
    start: Option<i64>,
    // Last, so that it outlives the reader.
    _com: Com,
}

impl Reader {
    /// Opens the video at `path`. Frames are scaled down to fit `max_side`, never up.
    pub fn open(path: &Path, max_side: u32) -> Result<Reader> {
        let com = Com::init();
        let api = api()?;
        let reader = source_reader(api, path)?;
        // SAFETY: Media Foundation calls on live interfaces, with out-pointers to locals.
        unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            let native = reader
                .SetStreamSelection(VIDEO, true)
                .and_then(|()| reader.GetNativeMediaType(VIDEO, 0))
                .map_err(|e| match e.code().0 {
                    MF_E_INVALIDSTREAMNUMBER => missing("there is no video in it"),
                    _ => e.into(),
                })?;
            let (width, height) = fit(&native, max_side)?;

            let wanted: IMFMediaType = make(|out| (api.create_media_type)(out))?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            wanted.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            wanted.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            reader
                .SetCurrentMediaType(VIDEO, None, &wanted)
                .map_err(|e| match e.code().0 {
                    MF_E_TOPO_CODEC_NOT_FOUND | MF_E_INVALIDMEDIATYPE => no_decoder(&native),
                    _ => e.into(),
                })?;

            let current = reader.GetCurrentMediaType(VIDEO)?;
            let (width, height) = unpack(current.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let stride = current
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(width as i32 * 4, |s| s as i32);
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|v| u64::try_from(&v).ok())
                .and_then(|v| i64::try_from(v).ok())
                .unwrap_or(0);
            Ok(Reader {
                reader,
                width,
                height,
                stride,
                duration,
                start: None,
                _com: com,
            })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// In units of 100 ns; 0 when the file does not say.
    pub fn duration(&self) -> i64 {
        self.duration
    }

    /// The next frame, or `None` at the end.
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        loop {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            // SAFETY: the out-pointers are locals that outlive the call.
            unsafe {
                self.reader.ReadSample(
                    VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
            }
            let Some(sample) = sample else {
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                // A gap in the stream; the next call continues after it.
                continue;
            };
            let start = *self.start.get_or_insert(time);
            // SAFETY: `data` is valid for `len` bytes between Lock and Unlock, and the
            // slice made from it is gone before Unlock.
            let rgba = unsafe {
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let rgba = if data.is_null() {
                    None
                } else {
                    self.to_rgba(std::slice::from_raw_parts(data, len as usize))
                };
                buffer.Unlock()?;
                rgba
            };
            return Ok(Some(Frame {
                time: (time - start).max(0),
                // SAFETY: a plain getter on a live interface.
                duration: unsafe { sample.GetSampleDuration() }.unwrap_or(0).max(0),
                rgba: rgba.ok_or_else(|| missing("a frame has the wrong size"))?,
            }));
        }
    }

    /// Repacks BGRX rows, which run bottom-up when the stride is negative.
    fn to_rgba(&self, data: &[u8]) -> Option<Vec<u8>> {
        let (row, height) = (self.width as usize * 4, self.height as usize);
        let stride = self.stride.unsigned_abs() as usize;
        let mut rgba = Vec::with_capacity(row * height);
        for y in 0..height {
            let y = if self.stride < 0 { height - 1 - y } else { y };
            let line = data.get(y * stride..y * stride + row)?;
            for p in line.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        Some(rgba)
    }
}

/// The upright size, with square pixels, that fits `max_side`.
fn fit(native: &IMFMediaType, max_side: u32) -> Result<(u32, u32)> {
    // SAFETY: plain getters on a live interface.
    let (size, aspect, rotation) = unsafe {
        (
            native.GetUINT64(&MF_MT_FRAME_SIZE)?,
            native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO),
            native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0),
        )
    };
    let (width, height) = unpack(size);
    if width == 0 || height == 0 {
        return Err(missing("the video has no pixels"));
    }
    let (num, den) = match aspect.map(unpack) {
        Ok((n, d)) if n > 0 && d > 0 => (n, d),
        _ => (1, 1),
    };
    let mut w = f64::from(width) * f64::from(num) / f64::from(den);
    let mut h = f64::from(height);
    if rotation % 180 == 90 {
        std::mem::swap(&mut w, &mut h);
    }
    let scale = (f64::from(max_side) / w.max(h)).min(1.0);
    let side = |v: f64| ((v * scale).round() as u32).clamp(1, max_side);
    Ok((side(w), side(h)))
}

fn pack(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// Windows can open the file but not decode what is inside.
fn no_decoder(native: &IMFMediaType) -> Error {
    // SAFETY: a plain getter on a live interface.
    let subtype = unsafe { native.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or(GUID::zeroed());
    // Video subtypes carry the codec's four-character code in their first field.
    let codec = subtype.data1.to_le_bytes();
    let extension = match &codec {
        b"HEVC" | b"HVC1" | b"HEV1" | b"hvc1" | b"hev1" => Some("HEVC Video Extensions"),
        b"VP90" | b"VP80" => Some("VP9 Video Extensions"),
        b"AV01" => Some("AV1 Video Extension"),
        _ => None,
    };
    match extension {
        Some(name) => missing(&format!(
            "Windows needs \"{name}\" from the Microsoft Store to open this video"
        )),
        None => missing("Windows has no decoder for this video"),
    }
}

fn source_reader(api: &Api, path: &Path) -> Result<IMFSourceReader> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the functions are called as the Windows SDK declares them, with live
    // interfaces and a null-terminated name that outlives the call.
    unsafe {
        let attributes: IMFAttributes = make(|out| (api.create_attributes)(out, 1))?;
        // Scales, turns and converts to RGB, on the CPU.
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        let file: IMFByteStream = make(|out| {
            (api.create_file)(
                MF_ACCESSMODE_READ.0,
                MF_OPENMODE_FAIL_IF_NOT_EXIST.0,
                MF_FILEFLAGS_NONE.0,
                PCWSTR(name.as_ptr()),
                out,
            )
        })?;
        make(|out| (api.create_source_reader)(file.as_raw(), attributes.as_raw(), out))
    }
}
