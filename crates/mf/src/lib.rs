//! Windows Media Foundation, for the sound formats whose encoders come with Windows:
//! MP3 and AAC in an M4A file.
//!
//! Windows' "N" editions leave Media Foundation out, so nothing here is linked: its
//! functions are looked up when first needed, and [`can_encode`] says whether that worked.
//!
//! The whole crate is empty on other platforms.

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{HGLOBAL, HMODULE};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFCollection, IMFMediaBuffer, IMFMediaType, IMFSample,
    IMFSinkWriter, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_TRANSCODE_CONTAINERTYPE,
    MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_MP3, MFAudioFormat_PCM, MFMediaType_Audio,
    MFSTARTUP_LITE, MFT_ENUM_FLAG_ALL, MFTranscodeContainerType_MP3,
    MFTranscodeContainerType_MPEG4,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IStream, STATFLAG_NONAME, STATSTG,
    STREAM_SEEK_SET,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, s, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Mp3,
    /// AAC in an MPEG-4 file.
    M4a,
}

#[derive(Debug)]
pub struct Error {
    /// The HRESULT, for the log.
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (0x{:08X})", self.message, self.code)
    }
}

impl std::error::Error for Error {}

impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Self {
        Error {
            code: e.code().0,
            message: e.message(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn missing(message: &str) -> Error {
    Error {
        code: 0,
        message: message.into(),
    }
}

type Out = *mut *mut c_void;

/// The Media Foundation functions used, with interfaces as raw pointers.
struct Api {
    create_attributes: unsafe extern "system" fn(Out, u32) -> HRESULT,
    create_media_type: unsafe extern "system" fn(Out) -> HRESULT,
    create_sample: unsafe extern "system" fn(Out) -> HRESULT,
    create_memory_buffer: unsafe extern "system" fn(u32, Out) -> HRESULT,
    create_byte_stream: unsafe extern "system" fn(*mut c_void, Out) -> HRESULT,
    create_sink_writer: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, Out) -> HRESULT,
    output_types: unsafe extern "system" fn(*const GUID, u32, *mut c_void, Out) -> HRESULT,
}

/// The address of `name` in `module`, as the function type the caller expects.
///
/// # Safety
/// `F` must be the function's real type.
unsafe fn address<F: Copy>(module: HMODULE, name: PCSTR) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: `name` is a constant, null-terminated string and `module` stays loaded.
    let found = unsafe { GetProcAddress(module, name) }?;
    // SAFETY: both are function pointers of the same size; the caller vouches for the type.
    Some(unsafe { std::mem::transmute_copy(&found) })
}

/// Loads and starts Media Foundation once, for as long as the process lives.
fn api() -> Result<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: only system libraries are loaded, and every function is given the
        // signature it has in the Windows SDK.
        unsafe {
            let load = |name| LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok();
            let platform = load(w!("mfplat.dll"))?;
            let read_write = load(w!("mfreadwrite.dll"))?;
            let transcode = load(w!("mf.dll"))?;
            let startup: unsafe extern "system" fn(u32, u32) -> HRESULT =
                address(platform, s!("MFStartup"))?;
            let api = Api {
                create_attributes: address(platform, s!("MFCreateAttributes"))?,
                create_media_type: address(platform, s!("MFCreateMediaType"))?,
                create_sample: address(platform, s!("MFCreateSample"))?,
                create_memory_buffer: address(platform, s!("MFCreateMemoryBuffer"))?,
                create_byte_stream: address(platform, s!("MFCreateMFByteStreamOnStream"))?,
                create_sink_writer: address(read_write, s!("MFCreateSinkWriterFromURL"))?,
                output_types: address(transcode, s!("MFTranscodeGetAudioOutputAvailableTypes"))?,
            };
            startup(MF_VERSION, MFSTARTUP_LITE).is_ok().then_some(api)
        }
    })
    .as_ref()
    .ok_or_else(|| missing("Windows' media features are not installed"))
}

/// Calls a function that returns an interface through its last parameter.
fn make<T: Interface>(call: impl FnOnce(Out) -> HRESULT) -> Result<T> {
    let mut raw = std::ptr::null_mut();
    call(&mut raw).ok()?;
    if raw.is_null() {
        return Err(missing("Windows returned nothing"));
    }
    // SAFETY: the call succeeded, so `raw` is an owned reference to the interface the
    // function is documented to return, which the caller names as `T`.
    Ok(unsafe { T::from_raw(raw) })
}

/// Initialises COM for the calling thread for as long as it lives. Jobs run on their own
/// threads, so the multithreaded apartment is right; a thread that already joined another
/// apartment keeps it.
struct Com {
    owned: bool,
}

impl Com {
    fn init() -> Self {
        // SAFETY: plain COM initialisation; balanced in Drop when it succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Com { owned: hr.is_ok() }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: balances the successful CoInitializeEx in `init`.
            unsafe { CoUninitialize() };
        }
    }
}

/// Whether Windows can write `format`. Encodes a moment of silence the first time, since
/// having the functions does not mean having the encoders.
pub fn can_encode(format: Format) -> bool {
    static MP3: OnceLock<bool> = OnceLock::new();
    static M4A: OnceLock<bool> = OnceLock::new();
    let cell = match format {
        Format::Mp3 => &MP3,
        Format::M4a => &M4A,
    };
    *cell.get_or_init(|| {
        // Away from the caller's thread, which may belong to a window.
        std::thread::spawn(move || try_silence(format))
            .join()
            .is_ok_and(|result| result.is_ok_and(|bytes| !bytes.is_empty()))
    })
}

fn try_silence(format: Format) -> Result<Vec<u8>> {
    let mut encoder = Encoder::new(format, 44_100, 2, 128)?;
    encoder.write(&[0; 8820])?;
    encoder.finish()
}

pub static DEBUG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn dbg(bit: u32) -> bool {
    DEBUG.load(std::sync::atomic::Ordering::SeqCst) & bit != 0
}

/// Frames handed to Windows at a time.
const BLOCK: usize = 8192;

/// Encodes 16-bit sound into memory.
pub struct Encoder {
    writer: IMFSinkWriter,
    bytes: IStream,
    api: &'static Api,
    stream: u32,
    rate: u32,
    channels: u32,
    waiting: Vec<i16>,
    /// Frames written so far.
    position: u64,
    // Last, so that it outlives the interfaces above.
    _com: Com,
}

impl Encoder {
    /// `rate` is 44100 or 48000, or also 32000 for MP3; `channels` is 1 or 2. The nearest
    /// bitrate Windows offers is used.
    pub fn new(format: Format, rate: u32, channels: u32, kbps: u32) -> Result<Encoder> {
        let com = Com::init();
        let api = api()?;
        // SAFETY: the functions are called as the Windows SDK declares them, with live
        // interfaces, and the methods have no further preconditions.
        unsafe {
            let bytes = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
            let target: IMFByteStream = make(|out| (api.create_byte_stream)(bytes.as_raw(), out))?;
            let attributes: IMFAttributes = make(|out| (api.create_attributes)(out, 1))?;
            attributes.SetGUID(
                &MF_TRANSCODE_CONTAINERTYPE,
                &match format {
                    Format::Mp3 => MFTranscodeContainerType_MP3,
                    Format::M4a => MFTranscodeContainerType_MPEG4,
                },
            )?;
            let url: Vec<u16> = std::env::temp_dir().join(format!("dw{}.m4a", DEBUG.load(std::sync::atomic::Ordering::SeqCst))).to_string_lossy().encode_utf16().chain([0]).collect();
            let writer: IMFSinkWriter = make(|out| {
                if dbg(1) {
                    (api.create_sink_writer)(PCWSTR(url.as_ptr()), std::ptr::null_mut(), attributes.as_raw(), out)
                } else {
                    (api.create_sink_writer)(PCWSTR::null(), target.as_raw(), attributes.as_raw(), out)
                }
            })?;

            eprintln!("stage: sink writer made");
            let output = match format {
                Format::Mp3 => mp3_type(api, rate, channels, kbps)?,
                Format::M4a => aac_type(api, rate, channels, kbps)?,
            };
            eprintln!("stage: output type made");
            let stream = writer.AddStream(&output)?;
            eprintln!("stage: stream added");
            let input = audio_type(api, &MFAudioFormat_PCM, rate, channels)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels * 2)?;
            writer.SetInputMediaType(stream, &input, None)?;
            eprintln!("stage: input type set");
            writer.BeginWriting()?;
            eprintln!("stage: writing begun");
            Ok(Encoder {
                writer,
                bytes,
                api,
                stream,
                rate,
                channels,
                waiting: Vec::new(),
                position: 0,
                _com: com,
            })
        }
    }

    /// Adds interleaved samples.
    pub fn write(&mut self, samples: &[i16]) -> Result<()> {
        self.waiting.extend_from_slice(samples);
        let block = BLOCK * self.channels as usize;
        let whole = self.waiting.len() / block * block;
        let mut rest = std::mem::take(&mut self.waiting);
        for part in rest[..whole].chunks_exact(block) {
            self.send(part)?;
        }
        rest.drain(..whole);
        self.waiting = rest;
        Ok(())
    }

    fn send(&mut self, samples: &[i16]) -> Result<()> {
        let time = |frames: u64| (frames * 10_000_000 / u64::from(self.rate)) as i64;
        let len = std::mem::size_of_val(samples) as u32;
        let end = self.position + samples.len() as u64 / u64::from(self.channels);
        // SAFETY: the buffer is created with room for `len` bytes, and is locked while
        // exactly that many are copied into it.
        unsafe {
            let buffer: IMFMediaBuffer = make(|out| (self.api.create_memory_buffer)(len, out))?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(samples.as_ptr().cast::<u8>(), data, len as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample: IMFSample = make(|out| (self.api.create_sample)(out))?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time(self.position))?;
            sample.SetSampleDuration(time(end) - time(self.position))?;
            self.writer.WriteSample(self.stream, &sample)?;
        }
        self.position = end;
        Ok(())
    }

    /// Finishes the file and returns it.
    pub fn finish(mut self) -> Result<Vec<u8>> {
        let rest = std::mem::take(&mut self.waiting);
        if !rest.is_empty() {
            self.send(&rest)?;
        }
        // SAFETY: the stream is live, and each read gets a buffer of the length it is told.
        unsafe {
            eprintln!("stage: samples written");
            self.writer.Finalize()?;
            eprintln!("stage: finalized");
            let mut stat = STATSTG::default();
            self.bytes.Stat(&mut stat, STATFLAG_NONAME)?;
            self.bytes.Seek(0, STREAM_SEEK_SET, None)?;
            let mut out = vec![0u8; stat.cbSize as usize];
            let mut filled = 0;
            while filled < out.len() {
                let part = &mut out[filled..];
                let want = part.len().min(1 << 20) as u32;
                let mut got = 0;
                self.bytes
                    .Read(part.as_mut_ptr().cast(), want, Some(&mut got))
                    .ok()?;
                if got == 0 {
                    return Err(missing("the encoded sound could not be read back"));
                }
                filled += got as usize;
            }
            Ok(out)
        }
    }
}

fn audio_type(api: &Api, subtype: &GUID, rate: u32, channels: u32) -> Result<IMFMediaType> {
    // SAFETY: plain attribute setters on a new media type.
    unsafe {
        let media: IMFMediaType = make(|out| (api.create_media_type)(out))?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        media.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        Ok(media)
    }
}

/// AAC-LC. The encoder takes exactly these four bitrates.
fn aac_type(api: &Api, rate: u32, channels: u32, kbps: u32) -> Result<IMFMediaType> {
    if dbg(4) {
        return listed(api, &MFAudioFormat_AAC, rate, channels, kbps);
    }
    let kbps = [96, 128, 160, 192]
        .into_iter()
        .min_by_key(|k: &u32| k.abs_diff(kbps))
        .unwrap_or(128);
    let media = audio_type(api, &MFAudioFormat_AAC, rate, channels)?;
    // SAFETY: plain attribute setters.
    unsafe {
        media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 1000 / 8)?;
        // AAC profile, level 2: enough for stereo at 48 kHz.
        if !dbg(2) {
            media.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
        }
    }
    Ok(media)
}

/// The MP3 encoder describes its output with data only it can fill in, so choose from the
/// types it lists.
fn mp3_type(api: &Api, rate: u32, channels: u32, kbps: u32) -> Result<IMFMediaType> {
    listed(api, &MFAudioFormat_MP3, rate, channels, kbps)
}

fn listed(
    api: &Api,
    subtype: &GUID,
    rate: u32,
    channels: u32,
    kbps: u32,
) -> Result<IMFMediaType> {
    // SAFETY: called as the Windows SDK declares it; the rest are attribute getters on
    // live interfaces.
    unsafe {
        let types: IMFCollection = make(|out| {
            (api.output_types)(
                subtype,
                MFT_ENUM_FLAG_ALL.0 as u32,
                std::ptr::null_mut(),
                out,
            )
        })?;
        let mut best: Option<(u32, IMFMediaType)> = None;
        for i in 0..types.GetElementCount()? {
            let media: IMFMediaType = types.GetElement(i)?.cast()?;
            if media.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? != rate
                || media.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? != channels
            {
                continue;
            }
            let has = media.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND)?;
            let off = has.abs_diff(kbps * 1000 / 8);
            if best.as_ref().is_none_or(|(b, _)| off < *b) {
                best = Some((off, media));
            }
        }
        best.map(|(_, media)| media)
            .ok_or_else(|| missing("Windows has no MP3 encoder for this sound"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix() {
        for bits in 0..8 {
            DEBUG.store(bits, std::sync::atomic::Ordering::SeqCst);
            let r = std::thread::spawn(|| try_silence(Format::M4a).map(|b| b.len())).join();
            eprintln!("cannot be matrix {bits}: {r:?}");
        }
        DEBUG.store(0, std::sync::atomic::Ordering::SeqCst);
    }

    #[test]
    fn encodes_when_media_foundation_is_there() {
        for (format, signature) in [(Format::Mp3, None), (Format::M4a, Some(b"ftyp"))] {
            if !can_encode(format) {
                assert!(
                    std::env::var_os("DROPWHEEL_REQUIRE_MF").is_none(),
                    "{format:?} cannot be written: {:?}",
                    try_silence(format).map(|b| b.len())
                );
                continue;
            }
            for (rate, channels, kbps) in [(48_000, 1, 96), (44_100, 2, 192)] {
                let mut e = Encoder::new(format, rate, channels, kbps).expect("encoder");
                for _ in 0..50 {
                    e.write(&vec![0; 1000 * channels as usize]).expect("write");
                }
                let bytes = e.finish().expect("finish");
                assert!(bytes.len() > 1000);
                if let Some(signature) = signature {
                    assert_eq!(&bytes[4..8], signature);
                }
            }
        }
    }
}
