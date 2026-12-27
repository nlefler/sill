//! Recording the stream: a thread that writes what comes off the wire to MP4 files, so the disk never holds up the
//! picture. A new picture size starts another file.

use sill_media::Recorder;
use sill_proto::ParameterSets;
use sill_ui_state::files::{clean_name, numbered};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

enum Msg {
    Params(ParameterSets),
    Frame { payload: Vec<u8>, timestamp: f64, keyframe: bool },
}

pub struct Recording {
    tx: Sender<Msg>,
    /// No keyframe has come since it began, so nothing is written yet.
    pub waiting: bool,
}

/// Recordings whose files are not closed yet.
static OPEN: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Wait for the files of recordings that ended to be closed: the app's last act.
pub fn wait_closed(most: Duration) {
    let _ = OPEN.1.wait_timeout_while(OPEN.0.lock().unwrap(), most, |n| *n > 0);
}

/// `~/Videos`, or the folder the desktop calls that, with `Sill` under it.
pub fn default_folder() -> PathBuf {
    crate::files::desktop_folder("XDG_VIDEOS_DIR", "Videos")
}

impl Recording {
    /// `done` gets the files written, or why there are none, when the recording is dropped or fails.
    pub fn start(folder: PathBuf, mac: &str, sets: Option<ParameterSets>, done: impl FnOnce(Result<Vec<PathBuf>, String>) + Send + 'static) -> Recording {
        *OPEN.0.lock().unwrap() += 1;
        let (tx, rx) = channel();
        let name = clean_name(&format!("{} recording.mp4", if mac.is_empty() { "Mac" } else { mac }));
        std::thread::Builder::new()
            .name("sill-record".into())
            .spawn(move || {
                let mut sets = sets;
                let mut now: Option<Recorder> = None;
                let mut files = vec![];
                let mut failed = None;
                while let Ok(m) = rx.recv() {
                    let r = match m {
                        Msg::Params(p) => {
                            sets = Some(p);
                            Ok(())
                        }
                        Msg::Frame { payload, timestamp, keyframe } => write(&folder, &name, &sets, &mut now, &mut files, &payload, timestamp, keyframe),
                    };
                    if let Err(e) = r {
                        failed = Some(e);
                        break;
                    }
                }
                if let Some(r) = now {
                    match r.finish() {
                        Ok(f) => files.extend(f),
                        Err(e) => failed = Some(e),
                    }
                }
                done(match failed {
                    Some(e) if files.is_empty() => Err(e),
                    _ => Ok(files),
                });
                *OPEN.0.lock().unwrap() -= 1;
                OPEN.1.notify_all();
            })
            .expect("spawn record thread");
        Recording { tx, waiting: true }
    }

    pub fn params(&self, p: &ParameterSets) {
        let _ = self.tx.send(Msg::Params(p.clone()));
    }

    pub fn frame(&mut self, payload: &[u8], timestamp: f64, keyframe: bool) {
        self.waiting &= !keyframe;
        if !self.waiting {
            let _ = self.tx.send(Msg::Frame { payload: payload.to_vec(), timestamp, keyframe });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write(folder: &Path, name: &str, sets: &Option<ParameterSets>, now: &mut Option<Recorder>, files: &mut Vec<PathBuf>, payload: &[u8], timestamp: f64, keyframe: bool) -> Result<(), String> {
    let Some(sets) = sets else { return Ok(()) };
    if now.as_ref().is_some_and(|r| !r.fits(sets)) {
        files.extend(now.take().unwrap().finish()?);
    }
    if now.is_none() {
        if !keyframe {
            return Ok(());
        }
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let path = (1..10_000).map(|n| folder.join(numbered(name, n))).find(|p| std::fs::symlink_metadata(p).is_err()).ok_or("no free name")?;
        *now = Some(Recorder::new(&path, sets)?);
    }
    now.as_mut().unwrap().frame(payload, timestamp, keyframe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sill_media::clip;

    #[test]
    fn a_new_setup_starts_another_file_and_a_failure_says_why() {
        let dir = std::env::temp_dir().join(format!("sill-recording-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = clip::embedded_720p();
        let (tx, rx) = channel();
        let t2 = tx.clone();
        let mut r = Recording::start(dir.clone(), "Mini", None, move |f| t2.send(f).unwrap());
        r.params(&c.params);
        r.frame(&c.frames[1].payload, 0.0, false);
        assert!(r.waiting);
        for (i, f) in c.frames.iter().enumerate() {
            r.frame(&f.payload, i as f64 / 30.0, f.keyframe);
        }
        let mut other = c.params.clone();
        other.sets.push(vec![0x4E, 1, 0]);
        r.params(&other);
        r.frame(&c.frames[0].payload, 3.0, true);
        drop(r);
        assert_eq!(rx.recv().unwrap().unwrap(), [dir.join("Mini recording.mp4"), dir.join("Mini recording 2.mp4")]);
        // The folder's name is taken by a file.
        let mut r = Recording::start(dir.join("Mini recording.mp4"), "Mini", Some(c.params.clone()), move |f| tx.send(f).unwrap());
        r.frame(&c.frames[0].payload, 0.0, true);
        assert!(rx.recv().unwrap().is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
