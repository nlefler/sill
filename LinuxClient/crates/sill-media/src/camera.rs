//! This computer's camera: read through FFmpeg's device input (Video4Linux), and encoded as HEVC by libx265 for the Mac's
//! Sill Camera. Both belong to one thread each: reading waits for the next picture.

use crate::nal;
use ffmpeg_next as ff;
use ff::ffi as sys;
use sill_proto::ParameterSets;
use std::ffi::CString;

/// Why there is no picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraError {
    /// Another program has it.
    Busy,
    Missing(String),
}

fn words(r: i32) -> String {
    ff::Error::from(r).to_string()
}

/// One picture in planar 4:2:0, BT.709, video range.
#[derive(Clone, Debug)]
pub struct Yuv {
    pub width: u32,
    pub height: u32,
    pub planes: [Vec<u8>; 3],
    /// When it was taken, in seconds since 1970.
    pub at: f64,
}

impl Yuv {
    /// Flipped left to right.
    pub fn mirror(&mut self) {
        let w = self.width as usize;
        for (i, p) in self.planes.iter_mut().enumerate() {
            p.chunks_mut(if i == 0 { w } else { w / 2 }).for_each(<[u8]>::reverse);
        }
    }
}

/// A camera that is open.
pub struct CameraInput {
    fmt: *mut sys::AVFormatContext,
    dec: *mut sys::AVCodecContext,
    sws: *mut sys::SwsContext,
    packet: *mut sys::AVPacket,
    frame: *mut sys::AVFrame,
    base: f64,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for CameraInput {}

/// The cameras to try, in order.
fn devices() -> Vec<String> {
    let mut n: Vec<u32> = std::fs::read_dir("/dev").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.strip_prefix("video")?.parse().ok()).collect();
    n.sort_unstable();
    n.into_iter().map(|n| format!("/dev/video{n}")).collect()
}

impl CameraInput {
    /// The first camera that gives pictures, at `width` x `height` if it can, else at 1280 x 720, else as it likes.
    pub fn open(width: u32, height: u32, fps: u32) -> Result<CameraInput, CameraError> {
        let mut why = CameraError::Missing("no camera".into());
        for d in devices() {
            for kind in [Some("mjpeg"), None] {
                match Self::open_at("video4linux2", &d, kind, (width, height), fps) {
                    Ok(c) if (c.width, c.height) == (width, height) => return Ok(c),
                    Ok(c) => {
                        drop(c);
                        return Self::open_at("video4linux2", &d, kind, (1280, 720), fps);
                    }
                    Err(CameraError::Busy) => why = CameraError::Busy,
                    Err(e) => {
                        if why != CameraError::Busy {
                            why = e;
                        }
                    }
                }
            }
        }
        Err(why)
    }

    /// One input of FFmpeg's devices by name; its size may differ from the one asked for.
    pub fn open_at(format: &str, url: &str, codec: Option<&str>, (w, h): (u32, u32), fps: u32) -> Result<CameraInput, CameraError> {
        ff::init().map_err(|e| CameraError::Missing(e.to_string()))?;
        ff::device::register_all();
        let missing = |s: &str| CameraError::Missing(s.to_string());
        unsafe {
            let (cf, cu) = (CString::new(format).unwrap(), CString::new(url).map_err(|_| missing("a bad name"))?);
            let input = sys::av_find_input_format(cf.as_ptr());
            if input.is_null() {
                return Err(missing("FFmpeg reads no cameras here"));
            }
            let mut opts = ff::Dictionary::new();
            if format == "video4linux2" {
                opts.set("video_size", &format!("{w}x{h}"));
                opts.set("framerate", &fps.to_string());
                // Wall-clock times.
                opts.set("timestamps", "abs");
                if let Some(c) = codec {
                    opts.set("input_format", c);
                }
            }
            let mut raw = opts.disown();
            let mut me = CameraInput { fmt: std::ptr::null_mut(), dec: std::ptr::null_mut(), sws: std::ptr::null_mut(), packet: sys::av_packet_alloc(), frame: sys::av_frame_alloc(), base: 0.0, width: 0, height: 0 };
            let r = sys::avformat_open_input(&mut me.fmt, cu.as_ptr(), input, &mut raw);
            sys::av_dict_free(&mut raw);
            if r < 0 {
                return Err(if r == -EBUSY { CameraError::Busy } else { missing(&words(r)) });
            }
            if (*me.fmt).nb_streams == 0 {
                return Err(missing("no pictures"));
            }
            let st = *(*me.fmt).streams;
            let codec = sys::avcodec_find_decoder((*(*st).codecpar).codec_id);
            if codec.is_null() {
                return Err(missing("pictures FFmpeg can\u{2019}t read"));
            }
            me.dec = sys::avcodec_alloc_context3(codec);
            let r = sys::avcodec_parameters_to_context(me.dec, (*st).codecpar);
            let r = if r < 0 { r } else { sys::avcodec_open2(me.dec, codec, std::ptr::null_mut()) };
            if r < 0 {
                return Err(missing(&words(r)));
            }
            me.base = (*st).time_base.num as f64 / (*st).time_base.den.max(1) as f64;
            // Even, as 4:2:0 wants it.
            (me.width, me.height) = ((*me.dec).width as u32 & !1, (*me.dec).height as u32 & !1);
            if me.width == 0 || me.height == 0 {
                return Err(missing("no picture size"));
            }
            Ok(me)
        }
    }

    /// Waits for the next picture.
    pub fn next_picture(&mut self) -> Result<Yuv, CameraError> {
        let gone = |r: i32| if r == -EBUSY { CameraError::Busy } else { CameraError::Missing(words(r)) };
        unsafe {
            for _ in 0..100 {
                let r = sys::av_read_frame(self.fmt, self.packet);
                if r == sys::AVERROR(sys::EAGAIN) {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                }
                if r < 0 {
                    return Err(gone(r));
                }
                let pts = (*self.packet).pts;
                let sent = sys::avcodec_send_packet(self.dec, self.packet);
                sys::av_packet_unref(self.packet);
                // A picture damaged on the USB cable is only skipped.
                if sent < 0 || sys::avcodec_receive_frame(self.dec, self.frame) < 0 {
                    continue;
                }
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                let taken = pts as f64 * self.base;
                // A driver whose clock is no clock is not believed.
                let at = if (now - 2.0..=now + 0.05).contains(&taken) { taken } else { now };
                let y = self.convert(at);
                sys::av_frame_unref(self.frame);
                return y;
            }
        }
        Err(CameraError::Missing("no picture came".into()))
    }

    unsafe fn convert(&mut self, at: f64) -> Result<Yuv, CameraError> {
        let f = &*self.frame;
        let (w, h) = (self.width as i32, self.height as i32);
        // The old full-range names say what `color_range` says too.
        use sys::AVPixelFormat::*;
        let raw: sys::AVPixelFormat = std::mem::transmute(f.format);
        let (from, full) = match raw {
            AV_PIX_FMT_YUVJ420P => (AV_PIX_FMT_YUV420P, true),
            AV_PIX_FMT_YUVJ422P => (AV_PIX_FMT_YUV422P, true),
            AV_PIX_FMT_YUVJ444P => (AV_PIX_FMT_YUV444P, true),
            other => (other, f.color_range == sys::AVColorRange::AVCOL_RANGE_JPEG),
        };
        self.sws = sys::sws_getCachedContext(self.sws, f.width, f.height, from, w, h, AV_PIX_FMT_YUV420P, sys::SwsFlags::SWS_BILINEAR as i32, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
        if self.sws.is_null() {
            return Err(CameraError::Missing("pictures of a kind Sill can\u{2019}t convert".into()));
        }
        // Cameras speak BT.601 unless they say otherwise.
        let of = if f.colorspace == sys::AVColorSpace::AVCOL_SPC_BT709 { 1 } else { 5 };
        sys::sws_setColorspaceDetails(self.sws, sys::sws_getCoefficients(of), full as i32, sys::sws_getCoefficients(1), 0, 0, 1 << 16, 1 << 16);
        let (cw, ch) = (w as usize / 2, h as usize / 2);
        let mut planes = [vec![0u8; w as usize * h as usize], vec![0u8; cw * ch], vec![0u8; cw * ch]];
        let to = [planes[0].as_mut_ptr(), planes[1].as_mut_ptr(), planes[2].as_mut_ptr(), std::ptr::null_mut()];
        let strides = [w, w / 2, w / 2, 0];
        let r = sys::sws_scale(self.sws, f.data.as_ptr() as *const *const u8, f.linesize.as_ptr(), 0, f.height, to.as_ptr(), strides.as_ptr());
        if r < 0 {
            return Err(CameraError::Missing(words(r)));
        }
        Ok(Yuv { width: self.width, height: self.height, planes, at })
    }
}

const EBUSY: i32 = 16;

impl Drop for CameraInput {
    fn drop(&mut self) {
        unsafe {
            sys::sws_freeContext(self.sws);
            sys::av_frame_free(&mut self.frame);
            sys::av_packet_free(&mut self.packet);
            sys::avcodec_free_context(&mut self.dec);
            sys::avformat_close_input(&mut self.fmt);
        }
    }
}

/// HEVC in real time: no picture waits for a later one, and a keyframe comes when asked for.
pub struct HevcEncoder {
    ctx: *mut sys::AVCodecContext,
    packet: *mut sys::AVPacket,
    frame: *mut sys::AVFrame,
    n: i64,
    /// VPS, SPS and PPS, with 4-byte lengths before each unit of a picture.
    pub sets: ParameterSets,
}

unsafe impl Send for HevcEncoder {}

/// Whether this FFmpeg has the encoder; distributions differ.
pub fn encoder_available() -> bool {
    ff::init().is_ok() && unsafe { !sys::avcodec_find_encoder_by_name(c"libx265".as_ptr()).is_null() }
}

impl HevcEncoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate: i64) -> Result<HevcEncoder, String> {
        ff::init().map_err(|e| e.to_string())?;
        unsafe {
            let codec = sys::avcodec_find_encoder_by_name(c"libx265".as_ptr());
            if codec.is_null() {
                return Err("FFmpeg here has no HEVC encoder (libx265)".into());
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            let mut me = HevcEncoder { ctx, packet: sys::av_packet_alloc(), frame: sys::av_frame_alloc(), n: 0, sets: ParameterSets { nal_unit_header_length: 4, sets: vec![] } };
            let c = &mut *ctx;
            (c.width, c.height) = (width as i32, height as i32);
            c.pix_fmt = sys::AVPixelFormat::AV_PIX_FMT_YUV420P;
            c.time_base = sys::AVRational { num: 1, den: fps as i32 };
            c.framerate = sys::AVRational { num: fps as i32, den: 1 };
            c.bit_rate = bitrate;
            c.color_range = sys::AVColorRange::AVCOL_RANGE_MPEG;
            c.colorspace = sys::AVColorSpace::AVCOL_SPC_BT709;
            c.color_primaries = sys::AVColorPrimaries::AVCOL_PRI_BT709;
            c.color_trc = sys::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            c.flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            let kbps = bitrate / 1000;
            let mut o = ff::Dictionary::new();
            o.set("preset", "ultrafast");
            o.set("tune", "zerolatency");
            o.set("forced-idr", "1");
            // A quarter second of buffer: a moving picture may not swell far past the rate. Four threads at most.
            o.set("x265-params", &format!("bframes=0:keyint=-1:scenecut=0:repeat-headers=0:log-level=error:vbv-maxrate={kbps}:vbv-bufsize={}:pools=4", kbps / 4));
            let mut raw = o.disown();
            let r = sys::avcodec_open2(ctx, codec, &mut raw);
            sys::av_dict_free(&mut raw);
            if r < 0 {
                return Err(format!("libx265: {}", words(r)));
            }
            let extra = std::slice::from_raw_parts((*ctx).extradata, (*ctx).extradata_size.max(0) as usize);
            me.sets.sets = nal::split_annex_b(extra).into_iter().filter(|n| nal::nal_type(n).is_some_and(|t| (32..=34).contains(&t))).map(<[u8]>::to_vec).collect();
            if me.sets.sets.len() < 3 {
                return Err("libx265 gave no stream setup".into());
            }
            let f = &mut *me.frame;
            (f.format, f.width, f.height) = (sys::AVPixelFormat::AV_PIX_FMT_YUV420P as i32, width as i32, height as i32);
            let r = sys::av_frame_get_buffer(me.frame, 0);
            if r < 0 {
                return Err(words(r));
            }
            Ok(me)
        }
    }

    /// The picture's units, each after its 4-byte length, and whether it is a keyframe.
    pub fn encode(&mut self, y: &Yuv, keyframe: bool) -> Result<(Vec<u8>, bool), String> {
        unsafe {
            let c = &*self.ctx;
            if (y.width as i32, y.height as i32) != (c.width, c.height) {
                return Err("another size".into());
            }
            let r = sys::av_frame_make_writable(self.frame);
            if r < 0 {
                return Err(words(r));
            }
            let f = &mut *self.frame;
            for (i, p) in y.planes.iter().enumerate() {
                let w = if i == 0 { y.width } else { y.width / 2 } as usize;
                for (row, line) in p.chunks(w).enumerate() {
                    std::ptr::copy_nonoverlapping(line.as_ptr(), f.data[i].add(row * f.linesize[i] as usize), w);
                }
            }
            f.pts = self.n;
            f.pict_type = if keyframe || self.n == 0 { sys::AVPictureType::AV_PICTURE_TYPE_I } else { sys::AVPictureType::AV_PICTURE_TYPE_NONE };
            self.n += 1;
            let r = sys::avcodec_send_frame(self.ctx, self.frame);
            let r = if r < 0 { r } else { sys::avcodec_receive_packet(self.ctx, self.packet) };
            if r < 0 {
                return Err(words(r));
            }
            let p = &*self.packet;
            let data = std::slice::from_raw_parts(p.data, p.size as usize);
            let (mut out, mut key) = (Vec::with_capacity(data.len() + 16), false);
            // The slices alone: the setup goes with the format, and the encoder's notes to nobody.
            for n in nal::split_annex_b(data).into_iter().filter(|n| nal::nal_type(n).is_some_and(|t| t < 32)) {
                key |= nal::is_irap(n);
                out.extend_from_slice(&(n.len() as u32).to_be_bytes());
                out.extend_from_slice(n);
            }
            sys::av_packet_unref(self.packet);
            if out.is_empty() { Err("an empty picture".into()) } else { Ok((out, key)) }
        }
    }
}

impl Drop for HevcEncoder {
    fn drop(&mut self) {
        unsafe {
            sys::av_frame_free(&mut self.frame);
            sys::av_packet_free(&mut self.packet);
            sys::avcodec_free_context(&mut self.ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Decoder, DecoderPref};

    /// FFmpeg's test picture through the camera's own path, encoded, and decoded as the Mac's are here.
    #[test]
    fn a_picture_goes_round() {
        let mut c = CameraInput::open_at("lavfi", "testsrc2=size=640x360:rate=30", None, (640, 360), 30).expect("lavfi");
        assert_eq!((c.width, c.height), (640, 360));
        let mut e = HevcEncoder::new(640, 360, 30, 1_000_000).expect("libx265");
        assert!((3..=16).contains(&e.sets.sets.len()) && e.sets.encode().len() < 1024);
        let mut d = Decoder::new(DecoderPref::Software).expect("a decoder");
        d.set_parameter_sets(&e.sets);
        let mut seen = 0;
        for n in 0..12 {
            let mut y = c.next_picture().unwrap();
            let first = y.planes[0][..640].to_vec();
            y.mirror();
            assert!(y.planes[0][..640].iter().rev().eq(first.iter()));
            let (data, key) = e.encode(&y, n == 6).unwrap();
            assert_eq!(key, n == 0 || n == 6, "picture {n}");
            seen += d.decode(&data, n as f64, key).frame.is_some() as usize;
        }
        assert!(seen >= 11, "{seen}");
    }

    #[test]
    fn no_camera_is_said() {
        assert!(matches!(CameraInput::open_at("video4linux2", "/dev/no-such-camera", None, (640, 360), 30), Err(CameraError::Missing(_))));
    }
}
