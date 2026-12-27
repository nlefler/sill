//! Sound out and in through PulseAudio's simple API, which PipeWire serves too. The library is opened by name when
//! sound is first wanted, never linked: a computer without it streams in silence and says why.

use std::ffi::{c_char, c_int, c_void, CStr, CString};

#[repr(C)]
struct Spec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct Attr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

type Raw = *mut c_void;

struct Lib {
    #[allow(clippy::type_complexity)]
    new: unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const Spec, *const c_void, *const Attr, *mut c_int) -> Raw,
    free: unsafe extern "C" fn(Raw),
    write: unsafe extern "C" fn(Raw, *const c_void, usize, *mut c_int) -> c_int,
    read: unsafe extern "C" fn(Raw, *mut c_void, usize, *mut c_int) -> c_int,
    latency: unsafe extern "C" fn(Raw, *mut c_int) -> u64,
    words: unsafe extern "C" fn(c_int) -> *const c_char,
    _libs: [libloading::Library; 2],
}

fn lib() -> Result<&'static Lib, String> {
    static LIB: std::sync::OnceLock<Result<Lib, String>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let open = |n: &str| libloading::Library::new(n).map_err(|_| "PulseAudio\u{2019}s library (libpulse) is not installed".to_string());
        let (s, p) = (open("libpulse-simple.so.0")?, open("libpulse.so.0")?);
        macro_rules! f {
            ($l:ident, $name:literal) => {
                *$l.get($name).map_err(|e| e.to_string())?
            };
        }
        Ok(Lib {
            new: f!(s, b"pa_simple_new\0"),
            free: f!(s, b"pa_simple_free\0"),
            write: f!(s, b"pa_simple_write\0"),
            read: f!(s, b"pa_simple_read\0"),
            latency: f!(s, b"pa_simple_get_latency\0"),
            words: f!(p, b"pa_strerror\0"),
            _libs: [s, p],
        })
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// A stream of 32-bit float at 48 kHz. Its calls block, so it has a thread of its own.
pub struct PulseStream {
    raw: Raw,
    lib: &'static Lib,
}

unsafe impl Send for PulseStream {}

impl PulseStream {
    fn open(playback: bool, channels: u8, name: &str, frames: u32) -> Result<PulseStream, String> {
        let lib = lib()?;
        let bytes = frames * channels as u32 * 4;
        let spec = Spec { format: 5, rate: 48_000, channels };
        let attr = Attr { maxlength: u32::MAX, tlength: bytes, prebuf: u32::MAX, minreq: u32::MAX, fragsize: bytes };
        let (app, name) = (CString::new("Sill").unwrap(), CString::new(name).map_err(|e| e.to_string())?);
        let mut err = 0;
        let raw = unsafe {
            (lib.new)(std::ptr::null(), app.as_ptr(), if playback { 1 } else { 2 }, std::ptr::null(), name.as_ptr(), &spec, std::ptr::null(), &attr, &mut err)
        };
        if raw.is_null() { Err(words(lib, err)) } else { Ok(PulseStream { raw, lib }) }
    }

    /// Stereo out, about `frames` of it buffered.
    pub fn playback(name: &str, frames: u32) -> Result<PulseStream, String> {
        Self::open(true, 2, name, frames)
    }
    /// Mono in, in pieces of `frames`.
    pub fn record(name: &str, frames: u32) -> Result<PulseStream, String> {
        Self::open(false, 1, name, frames)
    }

    /// Blocks until there is room.
    pub fn write(&mut self, samples: &[[f32; 2]]) -> Result<(), String> {
        let mut err = 0;
        let r = unsafe { (self.lib.write)(self.raw, samples.as_ptr().cast(), std::mem::size_of_val(samples), &mut err) };
        if r < 0 { Err(words(self.lib, err)) } else { Ok(()) }
    }

    /// Blocks until `samples` is full.
    pub fn read(&mut self, samples: &mut [f32]) -> Result<(), String> {
        let mut err = 0;
        let r = unsafe { (self.lib.read)(self.raw, samples.as_mut_ptr().cast(), std::mem::size_of_val(samples), &mut err) };
        if r < 0 { Err(words(self.lib, err)) } else { Ok(()) }
    }

    /// Playback: how long until a sample written now is heard. Recording: how old the next sample read is. Seconds.
    pub fn latency(&mut self) -> Result<f64, String> {
        let mut err = 0;
        let us = unsafe { (self.lib.latency)(self.raw, &mut err) };
        if us == u64::MAX { Err(words(self.lib, err)) } else { Ok(us as f64 / 1e6) }
    }
}

impl Drop for PulseStream {
    fn drop(&mut self) {
        unsafe { (self.lib.free)(self.raw) }
    }
}

fn words(lib: &Lib, err: c_int) -> String {
    unsafe {
        let p = (lib.words)(err);
        if p.is_null() { format!("PulseAudio error {err}") } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}
