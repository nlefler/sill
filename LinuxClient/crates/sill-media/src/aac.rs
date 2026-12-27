//! AAC-ELD: the Mac's sound decoded by FFmpeg, and this computer's microphone encoded by libfdk-aac. FFmpeg has no
//! encoder for it, and distributions differ on shipping fdk's, so that library is opened when a microphone is first
//! wanted, never linked: without it everything else works, and the switch says why.

use ff::ffi as sys;
use ffmpeg_next as ff;
use std::ffi::{c_int, c_uint, c_void};

/// One epoch's decoder. Gives stereo; one channel plays on both sides.
pub struct AacDecoder {
    ctx: *mut sys::AVCodecContext,
    frame: *mut sys::AVFrame,
}

// Owned by one thread at a time; nothing in it is tied to the one that made it.
unsafe impl Send for AacDecoder {}

/// An AudioSpecificConfig for AAC-ELD at 48 kHz, for a cookie that is none.
fn plain_config(channels: u32, frames: usize) -> Vec<u8> {
    // 5 bits 31 and 6 bits 7 (type 39), 4 bits rate index 3, 4 bits channels, 1 bit for 480 frames, then zeros.
    let v: u32 = 31 << 27 | 7 << 21 | 3 << 17 | channels << 13 | ((frames == 480) as u32) << 12;
    v.to_be_bytes().to_vec()
}

impl AacDecoder {
    /// `cookie`: the codec's own setup bytes; ones FFmpeg does not take are replaced by what the format says.
    pub fn new(cookie: Option<&[u8]>, channels: u32, frames: usize) -> Result<AacDecoder, String> {
        let plain = plain_config(channels, frames);
        match cookie.map(|c| Self::open(c, channels)) {
            Some(Ok(d)) => Ok(d),
            _ => Self::open(&plain, channels),
        }
    }

    fn open(config: &[u8], channels: u32) -> Result<AacDecoder, String> {
        ff::init().map_err(|e| e.to_string())?;
        unsafe {
            let codec = sys::avcodec_find_decoder(sys::AVCodecID::AV_CODEC_ID_AAC);
            if codec.is_null() {
                return Err("this FFmpeg has no AAC decoder".into());
            }
            let me = AacDecoder { ctx: sys::avcodec_alloc_context3(codec), frame: sys::av_frame_alloc() };
            if me.ctx.is_null() || me.frame.is_null() {
                return Err("out of memory".into());
            }
            let mem = sys::av_mallocz(config.len() + sys::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
            if mem.is_null() {
                return Err("out of memory".into());
            }
            std::ptr::copy_nonoverlapping(config.as_ptr(), mem, config.len());
            ((*me.ctx).extradata, (*me.ctx).extradata_size) = (mem, config.len() as c_int);
            (*me.ctx).sample_rate = 48_000;
            sys::av_channel_layout_default(&mut (*me.ctx).ch_layout, channels as c_int);
            let r = sys::avcodec_open2(me.ctx, codec, std::ptr::null_mut());
            if r < 0 {
                return Err(ff::Error::from(r).to_string());
            }
            Ok(me)
        }
    }

    pub fn reset(&mut self) {
        unsafe { sys::avcodec_flush_buffers(self.ctx) }
    }

    /// One packet's frames, or why there are none.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<[f32; 2]>, String> {
        let mut p = ff::Packet::copy(packet);
        let mut out = vec![];
        unsafe {
            use ff::packet::Mut;
            let r = sys::avcodec_send_packet(self.ctx, p.as_mut_ptr());
            if r < 0 {
                return Err(ff::Error::from(r).to_string());
            }
            while sys::avcodec_receive_frame(self.ctx, self.frame) >= 0 {
                let f = &*self.frame;
                let n = f.nb_samples.max(0) as usize;
                if f.format != sys::AVSampleFormat::AV_SAMPLE_FMT_FLTP as c_int || f.data[0].is_null() {
                    return Err("samples of another kind".into());
                }
                let left = std::slice::from_raw_parts(f.data[0] as *const f32, n);
                let right = if f.ch_layout.nb_channels > 1 && !f.data[1].is_null() { std::slice::from_raw_parts(f.data[1] as *const f32, n) } else { left };
                out.extend(left.iter().zip(right).map(|(l, r)| [*l, *r]));
            }
        }
        if out.is_empty() { Err("no samples".into()) } else { Ok(out) }
    }
}

impl Drop for AacDecoder {
    fn drop(&mut self) {
        unsafe {
            sys::av_frame_free(&mut self.frame);
            sys::avcodec_free_context(&mut self.ctx);
        }
    }
}

// -------------------------------------------------------------------- libfdk-aac, opened by name

type Enc = *mut c_void;

#[repr(C)]
struct Info {
    max_out: c_uint,
    max_anc: c_uint,
    fill: c_uint,
    channels: c_uint,
    frame_length: c_uint,
    delay: c_uint,
    delay_core: c_uint,
    conf: [u8; 64],
    conf_size: c_uint,
}

#[repr(C)]
struct BufDesc {
    count: c_int,
    bufs: *mut *mut c_void,
    ids: *mut c_int,
    sizes: *mut c_int,
    elements: *mut c_int,
}

#[repr(C)]
struct InArgs {
    samples: c_int,
    anc: c_int,
}

#[repr(C)]
#[derive(Default)]
struct OutArgs {
    bytes: c_int,
    samples: c_int,
    anc: c_int,
    reservoir: c_int,
}

struct Fdk {
    open: unsafe extern "C" fn(*mut Enc, c_uint, c_uint) -> c_int,
    close: unsafe extern "C" fn(*mut Enc) -> c_int,
    set: unsafe extern "C" fn(Enc, c_int, c_uint) -> c_int,
    encode: unsafe extern "C" fn(Enc, *const BufDesc, *const BufDesc, *const InArgs, *mut OutArgs) -> c_int,
    info: unsafe extern "C" fn(Enc, *mut Info) -> c_int,
    _lib: libloading::Library,
}

fn fdk() -> Result<&'static Fdk, String> {
    static LIB: std::sync::OnceLock<Result<Fdk, String>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let lib = libloading::Library::new("libfdk-aac.so.2").map_err(|_| "libfdk-aac is not installed".to_string())?;
        macro_rules! f {
            ($name:literal) => {
                *lib.get($name).map_err(|e| e.to_string())?
            };
        }
        Ok(Fdk { open: f!(b"aacEncOpen\0"), close: f!(b"aacEncClose\0"), set: f!(b"aacEncoder_SetParam\0"), encode: f!(b"aacEncEncode\0"), info: f!(b"aacEncInfo\0"), _lib: lib })
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Whether a microphone can be encoded here; why not, if not.
pub fn encoder_available() -> Result<(), String> {
    fdk().map(|_| ())
}

/// AAC-ELD, 480 frames a packet at 48 kHz.
pub struct AacEncoder {
    enc: Enc,
    channels: usize,
    pub cookie: Vec<u8>,
    pub priming: usize,
}

unsafe impl Send for AacEncoder {}

impl AacEncoder {
    pub const FRAMES: usize = 480;

    pub fn new(channels: usize, bitrate: u32) -> Result<AacEncoder, String> {
        let f = fdk()?;
        unsafe {
            let mut enc: Enc = std::ptr::null_mut();
            let r = (f.open)(&mut enc, 0, channels as c_uint);
            if r != 0 {
                return Err(format!("libfdk-aac: {r:#x}"));
            }
            let mut me = AacEncoder { enc, channels, cookie: vec![], priming: 0 };
            // The type (39, ELD), rate, channels, 480 frames, bitrate, raw packets, no SBR, the better quality.
            for (what, v) in [(0x0100, 39), (0x0103, 48_000), (0x0106, channels as c_uint), (0x0105, 480), (0x0101, bitrate), (0x0300, 0), (0x0104, 0), (0x0200, 1)] {
                let r = (f.set)(enc, what, v);
                if r != 0 {
                    return Err(format!("libfdk-aac refuses {what:#x}: {r:#x}"));
                }
            }
            let r = (f.encode)(enc, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null_mut());
            let mut info: Info = std::mem::zeroed();
            if r != 0 || (f.info)(enc, &mut info) != 0 || info.frame_length != 480 || info.conf_size as usize > info.conf.len() {
                return Err(format!("libfdk-aac did not start: {r:#x}"));
            }
            me.cookie = info.conf[..info.conf_size as usize].to_vec();
            me.priming = info.delay as usize;
            Ok(me)
        }
    }

    /// `FRAMES` frames, interleaved.
    pub fn encode(&mut self, samples: &[f32]) -> Result<Vec<u8>, String> {
        if samples.len() != Self::FRAMES * self.channels {
            return Err("not one packet".into());
        }
        let f = fdk()?;
        let mut pcm: Vec<i16> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect();
        let mut out = vec![0u8; 2048];
        unsafe {
            let (mut ib, mut ob) = (pcm.as_mut_ptr() as *mut c_void, out.as_mut_ptr() as *mut c_void);
            let (mut iid, mut isize, mut iel) = (0, (pcm.len() * 2) as c_int, 2);
            let (mut oid, mut osize, mut oel) = (3, out.len() as c_int, 1);
            let i = BufDesc { count: 1, bufs: &mut ib, ids: &mut iid, sizes: &mut isize, elements: &mut iel };
            let o = BufDesc { count: 1, bufs: &mut ob, ids: &mut oid, sizes: &mut osize, elements: &mut oel };
            let args = InArgs { samples: pcm.len() as c_int, anc: 0 };
            let mut said = OutArgs::default();
            let r = (f.encode)(self.enc, &i, &o, &args, &mut said);
            if r != 0 || said.bytes <= 0 {
                return Err(format!("libfdk-aac: {r:#x}"));
            }
            out.truncate(said.bytes as usize);
        }
        Ok(out)
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        if let Ok(f) = fdk() {
            unsafe { (f.close)(&mut self.enc) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plain_config_is_what_an_encoder_says() {
        assert_eq!(plain_config(2, 480), [0xF8, 0xE6, 0x50, 0]);
        assert_eq!(plain_config(2, 512), [0xF8, 0xE6, 0x40, 0]);
        assert_eq!(plain_config(1, 480), [0xF8, 0xE6, 0x30, 0]);
    }

    /// The dev shell and CI have libfdk-aac.
    #[test]
    fn a_tone_goes_round() {
        for (channels, cookie) in [(1usize, true), (2, true), (2, false)] {
            let mut e = AacEncoder::new(channels, 64_000 * channels as u32).expect("libfdk-aac");
            assert_eq!(e.priming, 240);
            let junk = [0x03u8, 0x80];
            let mut d = AacDecoder::new(Some(if cookie { &e.cookie[..] } else { &junk }), channels as u32, 480).unwrap();
            let tone = |i: usize| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.4;
            let (mut heard, n) = (vec![], 60);
            for k in 0..n {
                let pcm: Vec<f32> = (0..480).flat_map(|j| vec![tone(k * 480 + j); channels]).collect();
                let got = d.decode(&e.encode(&pcm).unwrap()).unwrap();
                assert_eq!(got.len(), 480);
                heard.extend(got);
            }
            let worst = (4800..n * 480 - 480).map(|i| (heard[i + e.priming][0] - tone(i)).abs()).fold(0.0, f32::max);
            assert!(worst < 0.02, "{channels} channels: off by {worst}");
            assert_eq!(heard[5000][0], heard[5000][1]);
            d.reset();
            assert!(d.decode(&[]).is_err() || d.decode(&[0xFF; 3]).is_err());
        }
    }
}
