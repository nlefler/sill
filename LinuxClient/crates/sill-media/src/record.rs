//! The stream written to an MP4 as it came, without decoding or encoding it again. A recording starts on a
//! keyframe; a new picture size or codec setup needs a new file: [`Recorder::fits`] says when.

use crate::nal;
use ffmpeg_next as ff;
use ff::ffi as sys;
use sill_proto::ParameterSets;
use std::path::{Path, PathBuf};

const TIME_BASE: ff::Rational = ff::Rational(1, 90_000);

pub struct Recorder {
    path: PathBuf,
    sets: ParameterSets,
    out: Option<ff::format::context::Output>,
    /// The first picture's time, and the last one's ticks.
    start: f64,
    last: i64,
    frames: u64,
    stream_base: ff::Rational,
}

impl Recorder {
    /// Nothing is written before [`frame`](Self::frame) has a keyframe.
    pub fn new(path: &Path, sets: &ParameterSets) -> Result<Recorder, String> {
        let size = sets.sets.iter().filter(|s| nal::nal_type(s) == Some(nal::NAL_SPS)).find_map(|s| nal::parse_sps(s)).ok_or("no picture size in the stream")?;
        ff::init().map_err(|e| e.to_string())?;
        // Never over a file that is there: the name is claimed with a new one.
        std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let made = (|| {
            let mut out = ff::format::output_as(path, "mp4").map_err(|e| e.to_string())?;
            let extra = nal::param_sets_annex_b(sets);
            {
                let mut st = out.add_stream(ff::encoder::find(ff::codec::Id::None)).map_err(|e| e.to_string())?;
                st.set_time_base(TIME_BASE);
                // The parameters have no safe setters; libavformat frees `extradata`, so it must be av_malloc's.
                unsafe {
                    let p = (*st.as_mut_ptr()).codecpar;
                    (*p).codec_type = sys::AVMediaType::AVMEDIA_TYPE_VIDEO;
                    (*p).codec_id = sys::AVCodecID::AV_CODEC_ID_HEVC;
                    (*p).codec_tag = u32::from_le_bytes(*b"hvc1");
                    ((*p).width, (*p).height) = (size.width as i32, size.height as i32);
                    let mem = sys::av_mallocz(extra.len() + sys::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
                    if mem.is_null() {
                        return Err("out of memory".to_string());
                    }
                    std::ptr::copy_nonoverlapping(extra.as_ptr(), mem, extra.len());
                    ((*p).extradata, (*p).extradata_size) = (mem, extra.len() as i32);
                }
            }
            // In fragments until it is closed, so a crash leaves a file that plays; then an ordinary MP4.
            let mut how = ff::Dictionary::new();
            how.set("movflags", "+hybrid_fragmented+frag_keyframe");
            out.write_header_with(how).map_err(|e| e.to_string())?;
            Ok(out)
        })();
        match made {
            Ok(out) => {
                let stream_base = out.stream(0).map_or(TIME_BASE, |s| s.time_base());
                Ok(Recorder { path: path.to_path_buf(), sets: sets.clone(), out: Some(out), start: 0.0, last: -1, frames: 0, stream_base })
            }
            Err(e) => {
                let _ = std::fs::remove_file(path);
                Err(e)
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the stream still fits this file.
    pub fn fits(&self, sets: &ParameterSets) -> bool {
        self.sets == *sets
    }

    /// One frame as it came off the wire. Deltas before the first keyframe are left out.
    pub fn frame(&mut self, payload: &[u8], timestamp: f64, keyframe: bool) -> Result<(), String> {
        if self.frames == 0 && !keyframe {
            return Ok(());
        }
        let Ok(data) = nal::to_annex_b(payload, self.sets.nal_unit_header_length) else { return Ok(()) };
        if self.frames == 0 {
            self.start = timestamp;
        }
        // Times only go forward in a file, whatever the Mac's clock does.
        let ticks = (((timestamp - self.start) * 90_000.0).round() as i64).max(self.last + 1);
        let mut p = ff::Packet::copy(&data);
        p.set_stream(0);
        p.set_pts(Some(ticks));
        p.set_dts(Some(ticks));
        // The last picture needs a length, or a player leaves it out: as long as the one before it.
        p.set_duration(if self.last >= 0 { ticks - self.last } else { 1_500 });
        if keyframe {
            p.set_flags(ff::packet::Flags::KEY);
        }
        p.rescale_ts(TIME_BASE, self.stream_base);
        p.write_interleaved(self.out.as_mut().ok_or("finished")?).map_err(|e| e.to_string())?;
        (self.last, self.frames) = (ticks, self.frames + 1);
        Ok(())
    }

    /// Close the file. `None`: no picture came, and the empty file is gone again.
    pub fn finish(mut self) -> Result<Option<PathBuf>, String> {
        self.close()?;
        Ok((self.frames > 0).then(|| self.path.clone()))
    }

    fn close(&mut self) -> Result<(), String> {
        let Some(mut out) = self.out.take() else { return Ok(()) };
        let r = out.write_trailer().map_err(|e| e.to_string());
        drop(out);
        if self.frames == 0 {
            let _ = std::fs::remove_file(&self.path);
        }
        r
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip;

    fn path(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sill-record-{name}-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn a_recording_plays_back_whole() {
        let c = clip::embedded_720p();
        let p = path("whole");
        let mut r = Recorder::new(&p, &c.params).unwrap();
        r.frame(&c.frames[1].payload, 99.0, false).unwrap(); // before the first keyframe
        for (i, f) in c.frames.iter().enumerate() {
            r.frame(&f.payload, 100.0 + i as f64 / 60.0, f.keyframe).unwrap();
        }
        assert!(Recorder::new(&p, &c.params).is_err(), "never over a file that is there");
        assert_eq!(r.finish().unwrap().as_deref(), Some(p.as_path()));

        let mut input = ff::format::input(&p).unwrap();
        let st = input.streams().best(ff::media::Type::Video).unwrap();
        assert_eq!(st.parameters().id(), ff::codec::Id::HEVC);
        let mut dec = ff::codec::context::Context::from_parameters(st.parameters()).unwrap().decoder().video().unwrap();
        let mut shown = 0;
        let mut frame = ff::frame::Video::empty();
        let packets: Vec<_> = input.packets().map(|(_, p)| p).collect();
        assert_eq!(packets.len(), c.frames.len());
        for p in &packets {
            dec.send_packet(p).unwrap();
            while dec.receive_frame(&mut frame).is_ok() {
                shown += 1;
            }
        }
        dec.send_eof().unwrap();
        while dec.receive_frame(&mut frame).is_ok() {
            shown += 1;
        }
        assert_eq!((shown, dec.width(), dec.height()), (c.frames.len(), 1280, 720));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn nothing_recorded_leaves_no_file() {
        let c = clip::embedded_720p();
        let p = path("empty");
        let r = Recorder::new(&p, &c.params).unwrap();
        assert!(r.fits(&c.params));
        assert_eq!(r.finish().unwrap(), None);
        assert!(!p.exists());
    }
}
