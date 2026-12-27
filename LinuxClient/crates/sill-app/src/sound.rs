//! The Mac's sound (kind 43): a thread that decodes each packet and lays it on a timeline where [`Playout`] says, and
//! one that hands the timeline to the computer's sound server as it takes it. The output is open only while there is
//! sound, and closes after ten seconds without any.

use sill_media::aac::AacDecoder;
use sill_media::playout::{change, fade, Output, Playout, RATE};
use sill_media::pulse::PulseStream;
use sill_proto::{AudioFormat, AudioMessage};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where samples go: written in order, blocking while there is no room.
pub trait Sink: Send {
    fn write(&mut self, samples: &[[f32; 2]]) -> Result<(), String>;
    /// How long until a sample written now is heard, in seconds.
    fn latency(&mut self) -> Result<f64, String>;
}

impl Sink for PulseStream {
    fn write(&mut self, samples: &[[f32; 2]]) -> Result<(), String> {
        PulseStream::write(self, samples)
    }
    fn latency(&mut self) -> Result<f64, String> {
        PulseStream::latency(self)
    }
}

pub type OpenSink = Arc<dyn Fn() -> Result<Box<dyn Sink>, String> + Send + Sync>;

/// The computer's own sound server, 25 ms of it buffered.
pub fn system_output() -> OpenSink {
    Arc::new(|| PulseStream::playback("Sound from the Mac", 1200).map(|s| Box::new(s) as Box<dyn Sink>))
}

/// What goes to the output at a time: 5 ms.
const CHUNK: usize = 240;
const IDLE: f64 = 10.0;
/// After an output that would not open.
const RETRY: f64 = 5.0;

enum Msg {
    Audio(AudioMessage, f64, Instant),
    Frame(f64, Instant),
    Link { rtt: f64, away: bool, refresh: f64, fps: f64 },
    Mute(bool),
    Session,
}

/// What the window and the stats say of the sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundStatus {
    /// The last whole second: how far the sound trailed the picture (-1: none played), and packets too late to play.
    /// `None` until sound has played this session.
    pub second: Option<(i64, i64)>,
    /// Why no sound plays although some comes.
    pub trouble: Option<String>,
}

pub struct SoundWorker {
    tx: Sender<Msg>,
    status: Arc<Mutex<SoundStatus>>,
}

impl SoundWorker {
    pub fn spawn(open: OpenSink) -> SoundWorker {
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new(SoundStatus::default()));
        let st = status.clone();
        std::thread::Builder::new().name("sill-sound".into()).spawn(move || Worker::new(open, st).run(rx)).expect("spawn sound thread");
        SoundWorker { tx, status }
    }
    pub fn audio(&self, m: AudioMessage, stamp: f64, came: Instant) {
        let _ = self.tx.send(Msg::Audio(m, stamp, came));
    }
    /// A picture came: the sound is never ahead of it.
    pub fn frame(&self, stamp: f64) {
        let _ = self.tx.send(Msg::Frame(stamp, Instant::now()));
    }
    pub fn link(&self, rtt: f64, away: bool, refresh: f64, fps: f64) {
        let _ = self.tx.send(Msg::Link { rtt, away, refresh, fps });
    }
    pub fn mute(&self, on: bool) {
        let _ = self.tx.send(Msg::Mute(on));
    }
    /// Another session, or none: everything known of the last one's sound goes.
    pub fn session(&self) {
        let _ = self.tx.send(Msg::Session);
    }
    pub fn status(&self) -> SoundStatus {
        self.status.lock().unwrap().clone()
    }
}

/// The samples between the two threads, by their number since the output opened.
#[derive(Default)]
struct Timeline {
    /// The next sample the output takes.
    cursor: i64,
    /// From `cursor` on.
    ahead: VecDeque<[f32; 2]>,
    /// When sample 0 is heard, smoothed, and the most the output held lately; `None` until its first piece.
    heard: Option<(f64, f64)>,
    stop: bool,
    failed: Option<String>,
}

impl Timeline {
    fn lay(&mut self, start: i64, samples: &[[f32; 2]]) {
        for (i, s) in samples.iter().enumerate() {
            let at = start + i as i64 - self.cursor;
            // Gone out already (the output ran late): lost, like any late sample.
            let Ok(at) = usize::try_from(at) else { continue };
            // Never more than a few seconds ahead, whatever a stamp says.
            if at > 5 * RATE as usize {
                return;
            }
            if self.ahead.len() <= at {
                self.ahead.resize(at + 1, [0.0; 2]);
            }
            self.ahead[at] = *s;
        }
    }
    fn take(&mut self, out: &mut [[f32; 2]]) {
        for s in out.iter_mut() {
            *s = self.ahead.pop_front().unwrap_or([0.0; 2]);
        }
        self.cursor += out.len() as i64;
    }
}

struct Worker {
    open: OpenSink,
    status: Arc<Mutex<SoundStatus>>,
    clock: Instant,
    p: Playout,
    format: Option<AudioFormat>,
    dec: Option<AacDecoder>,
    kept: HashMap<u64, Vec<[f32; 2]>>,
    out: Option<Arc<Mutex<Timeline>>>,
    /// The last sample laid, and when sound last came.
    last: f64,
    retry_at: f64,
    second_at: f64,
    muted: bool,
}

impl Worker {
    fn new(open: OpenSink, status: Arc<Mutex<SoundStatus>>) -> Worker {
        Worker {
            open,
            status,
            clock: Instant::now(),
            p: Playout::new(),
            format: None,
            dec: None,
            kept: HashMap::new(),
            out: None,
            last: 0.0,
            retry_at: 0.0,
            second_at: 1.0,
            muted: false,
        }
    }

    fn at(&self, i: Instant) -> f64 {
        i.saturating_duration_since(self.clock).as_secs_f64()
    }
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            let now = self.now();
            // Idle, it sleeps until something comes.
            let wait = match (&self.out, self.p.deadline()) {
                (None, _) => 3600.0,
                (_, Some(d)) => (d - now).clamp(0.0, 0.005),
                _ => 0.005,
            };
            match rx.recv_timeout(Duration::from_secs_f64(wait)) {
                Ok(m) => self.on(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.read_output();
            let now = self.now();
            let o = self.p.tick(now);
            self.lay(o);
            if self.out.is_some() && now - self.last > IDLE {
                self.close();
            }
            if now >= self.second_at {
                self.second_at = now + 1.0;
                let s = self.p.take_second();
                let mut st = self.status.lock().unwrap();
                st.second = self.p.placed_this_session.then_some((if s.placed == 0 { -1 } else { s.behind_ms.unwrap_or(-1) }, s.late as i64));
            }
        }
        self.close();
    }

    fn on(&mut self, m: Msg) {
        match m {
            Msg::Frame(stamp, came) => {
                // Without sound this session there is nothing to hold to the picture.
                if self.format.is_some() {
                    self.p.frame(stamp, self.at(came));
                }
            }
            Msg::Link { rtt, away, refresh, fps } => {
                self.p.rtt(rtt);
                self.p.away(away);
                self.p.picture(refresh, fps);
            }
            Msg::Mute(on) => {
                if self.muted != on {
                    self.muted = on;
                    self.p.mute(on);
                    self.close();
                }
            }
            Msg::Session => {
                self.close();
                self.p = Playout::new();
                self.p.mute(self.muted);
                (self.format, self.dec) = (None, None);
                *self.status.lock().unwrap() = SoundStatus::default();
            }
            Msg::Audio(AudioMessage::Format(f), ..) => {
                if !f.playable() {
                    self.trouble(Some("The Mac sends sound this computer can\u{2019}t play.".into()));
                    self.format = None;
                    return;
                }
                let cookie = f.cookie_bytes().unwrap_or_default();
                if self.p.format(f.epoch as u16, f.frames_per_packet as usize, f.priming_frames as usize, &cookie) || self.dec.is_none() {
                    match AacDecoder::new((!cookie.is_empty()).then_some(&cookie), f.channels as u32, f.frames_per_packet as usize) {
                        Ok(d) => {
                            self.dec = Some(d);
                            self.trouble(None);
                        }
                        Err(e) => {
                            self.dec = None;
                            self.trouble(Some(format!("The sound can\u{2019}t be decoded: {e}")));
                        }
                    }
                }
                self.format = Some(f);
            }
            Msg::Audio(AudioMessage::Packets(p), stamp, came) => {
                let Some(per) = self.format.as_ref().map(|f| f.frames_per_packet as f64) else { return };
                if self.dec.is_none() {
                    return;
                }
                let came = self.at(came);
                if !self.muted && self.out.is_none() {
                    if self.now() < self.retry_at {
                        return;
                    }
                    self.start();
                }
                self.last = self.now();
                for (i, packet) in p.packets.iter().enumerate() {
                    self.read_output();
                    let now = self.now();
                    let stamp = stamp + i as f64 * per / RATE;
                    let plan = self.p.packet(p.epoch, p.seq.wrapping_add(i as u32), stamp, p.segment_start && i == 0, came, now);
                    if plan.decode {
                        let d = self.dec.as_mut().unwrap();
                        if plan.reset_first {
                            d.reset();
                        }
                        let samples = d.decode(packet);
                        if samples.is_err() {
                            self.p.decode_failed();
                        }
                        if let Some(id) = plan.id {
                            let mut s = samples.unwrap_or_default();
                            s.resize(per as usize, [0.0; 2]);
                            s.drain(..plan.drop_front);
                            self.kept.insert(id, s);
                        }
                    }
                    self.lay(plan.output);
                }
            }
        }
    }

    fn trouble(&self, t: Option<String>) {
        self.status.lock().unwrap().trouble = t;
    }

    fn lay(&mut self, o: Output) {
        for id in o.discards {
            self.kept.remove(&id);
        }
        for s in o.schedules {
            let Some(k) = self.kept.get(&s.id) else { continue };
            let mut part = k[s.offset.min(k.len())..(s.offset + s.count).min(k.len())].to_vec();
            change(&mut part, s.change);
            if s.fade_in {
                fade(&mut part, true);
            }
            if s.fade_out {
                fade(&mut part, false);
            }
            if s.last {
                self.kept.remove(&s.id);
            }
            if let Some(t) = &self.out {
                t.lock().unwrap().lay(s.start, &part);
            }
        }
    }

    /// Where the output's timeline is now, and whether it failed.
    fn read_output(&mut self) {
        let Some(t) = self.out.clone() else { return };
        let (heard, failed) = {
            let mut t = t.lock().unwrap();
            (t.heard, t.failed.take())
        };
        if let Some(e) = failed {
            self.retry_at = self.now() + RETRY;
            self.trouble(Some(format!("This computer plays no sound: {e}")));
            self.close();
        } else if let Some((zero, latency)) = heard {
            self.trouble(None);
            self.p.latency(latency, CHUNK as f64 / RATE);
            let o = self.p.played(0.0, zero - latency, self.now());
            self.lay(o);
        }
    }

    /// The output starts for a sound that just came: that sound is held until it can be heard whole.
    fn start(&mut self) {
        let o = self.p.reset();
        self.lay(o);
        self.p.wake();
        let t = Arc::new(Mutex::new(Timeline::default()));
        self.out = Some(t.clone());
        let (open, clock) = (self.open.clone(), self.clock);
        let made = std::thread::Builder::new().name("sill-sound-out".into()).spawn(move || {
            if let Err(e) = feed(&open, &t, clock) {
                t.lock().unwrap().failed = Some(e);
            }
        });
        if let Err(e) = made {
            self.trouble(Some(e.to_string()));
            self.out = None;
        }
    }

    fn close(&mut self) {
        if let Some(t) = self.out.take() {
            t.lock().unwrap().stop = true;
        }
        self.p.reset();
        self.kept.clear();
    }
}

/// The output thread: the timeline's next piece, again and again, and when it will be heard.
fn feed(open: &OpenSink, t: &Mutex<Timeline>, clock: Instant) -> Result<(), String> {
    let mut sink = open()?;
    let mut piece = [[0.0f32; 2]; CHUNK];
    // The most it held in each of the last seconds: what a sample laid now may still wait for.
    let mut most: VecDeque<(u64, f64)> = VecDeque::new();
    loop {
        let latency = sink.latency()?;
        let now = clock.elapsed().as_secs_f64();
        let sec = now as u64;
        match most.back_mut() {
            Some(b) if b.0 == sec => b.1 = b.1.max(latency),
            _ => most.push_back((sec, latency)),
        }
        while most.len() > 5 {
            most.pop_front();
        }
        // In steps of 4 ms, so a reading a hair higher moves nothing.
        let held = (most.iter().map(|b| b.1).fold(0.0, f64::max) / 0.004).ceil() * 0.004;
        {
            let mut t = t.lock().unwrap();
            if t.stop {
                return Ok(());
            }
            let zero = now + latency - t.cursor as f64 / RATE;
            t.heard = Some(match t.heard {
                Some((z, _)) if (z - zero).abs() < 0.020 => (z + (zero - z) * 0.02, held),
                _ => (zero, held),
            });
            t.take(&mut piece);
        }
        sink.write(&piece)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sill_media::aac::AacEncoder;
    use sill_proto::{base64_encode, AudioPackets, AAC_ELD};

    /// A sound card of 20 ms that keeps what it played, with when.
    struct Card {
        began: Instant,
        written: usize,
        heard: Arc<Mutex<Vec<[f32; 2]>>>,
    }
    impl Sink for Card {
        fn write(&mut self, s: &[[f32; 2]]) -> Result<(), String> {
            self.heard.lock().unwrap().extend_from_slice(s);
            self.written += s.len();
            let ahead = self.written as f64 / RATE - self.began.elapsed().as_secs_f64();
            if ahead > 0.020 {
                std::thread::sleep(Duration::from_secs_f64(ahead - 0.020));
            }
            Ok(())
        }
        fn latency(&mut self) -> Result<f64, String> {
            Ok((self.written as f64 / RATE - self.began.elapsed().as_secs_f64()).max(0.0))
        }
    }

    fn send_tone(w: &SoundWorker, seconds: f64) {
        let mut e = AacEncoder::new(2, 128_000).expect("libfdk-aac");
        w.audio(
            AudioMessage::Format(AudioFormat {
                codec: AAC_ELD.into(),
                sample_rate: 48_000,
                channels: 2,
                frames_per_packet: 480,
                priming_frames: 240,
                bitrate: 128_000,
                epoch: 1,
                cookie: Some(base64_encode(&e.cookie)),
                ..Default::default()
            }),
            0.0,
            Instant::now(),
        );
        let t0 = Instant::now();
        for n in 0..(seconds * 100.0) as u32 {
            let pcm: Vec<f32> = (0..480).flat_map(|i| [((n * 480 + i) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5; 2]).collect();
            let packet = e.encode(&pcm).unwrap();
            let due = Duration::from_millis(n as u64 * 10);
            std::thread::sleep(due.saturating_sub(t0.elapsed()));
            w.audio(AudioMessage::Packets(AudioPackets { epoch: 1, seq: n, segment_start: n == 0, packets: vec![packet] }), 5000.0 + n as f64 * 0.01, Instant::now());
        }
    }

    #[test]
    fn a_tone_plays_whole_and_unbroken() {
        let heard = Arc::new(Mutex::new(vec![]));
        let h = heard.clone();
        let w = SoundWorker::spawn(Arc::new(move || Ok(Box::new(Card { began: Instant::now(), written: 0, heard: h.clone() }))));
        send_tone(&w, 2.2);
        std::thread::sleep(Duration::from_millis(150));
        let x = heard.lock().unwrap().clone();
        let first = x.iter().position(|s| s[0].abs() > 0.05).expect("sound") + 480;
        let last = x.iter().rposition(|s| s[0].abs() > 0.05).unwrap() - 480;
        assert!(last - first > 90_000, "{} samples", last - first);
        // A break would leave a stretch of the tone (109 samples a turn) without its peak.
        let quiet = x[first..last].chunks(120).filter(|c| c.iter().all(|s| s[0].abs() < 0.45)).count();
        assert!(quiet <= 2, "{quiet} breaks");
        let st = w.status();
        assert!(st.trouble.is_none() && st.second.is_some_and(|(_, late)| late <= 1), "{st:?}");
    }

    #[test]
    fn without_an_output_it_says_why_and_mute_opens_none() {
        let opened = Arc::new(Mutex::new(0));
        let o = opened.clone();
        let w = SoundWorker::spawn(Arc::new(move || {
            *o.lock().unwrap() += 1;
            Err("Connection refused".into())
        }));
        w.mute(true);
        send_tone(&w, 0.1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*opened.lock().unwrap(), 0);
        w.mute(false);
        send_tone(&w, 0.3);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*opened.lock().unwrap(), 1, "tried once, then after a while");
        assert_eq!(w.status().trouble.as_deref(), Some("This computer plays no sound: Connection refused"));
    }
}
