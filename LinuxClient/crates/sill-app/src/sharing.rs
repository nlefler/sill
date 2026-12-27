//! This computer's microphone and camera for the Mac (kinds 48 and 46): a thread for each while it is captured, which
//! reads, encodes and sends. When that is, `sill_ui_state::sharing` decides; nothing is opened before.

use sill_media::aac::AacEncoder;
use sill_media::camera::{CameraError, CameraInput, HevcEncoder, Yuv};
use sill_media::pulse::PulseStream;
use sill_net::{Command, SessionHandle};
use sill_proto::{AudioPackets, CameraDemand, CameraFormat, CameraMessage, MicrophoneFormat, MicrophoneMessage};
use sill_ui_state::sharing::camera_format;
use sill_ui_state::Trouble;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Mono at 48 kHz, read as it comes.
pub trait Mic: Send {
    fn read(&mut self, samples: &mut [f32]) -> Result<(), String>;
    /// How old the next sample read is, in seconds.
    fn age(&mut self) -> f64;
}

impl Mic for PulseStream {
    fn read(&mut self, samples: &mut [f32]) -> Result<(), String> {
        PulseStream::read(self, samples)
    }
    fn age(&mut self) -> f64 {
        self.latency().unwrap_or(0.0).clamp(0.0, 1.0)
    }
}

pub trait Cam: Send {
    fn size(&self) -> (u32, u32);
    fn next(&mut self) -> Result<Yuv, CameraError>;
}

impl Cam for CameraInput {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    fn next(&mut self) -> Result<Yuv, CameraError> {
        self.next_picture()
    }
}

pub type OpenMic = Arc<dyn Fn() -> Result<Box<dyn Mic>, String> + Send + Sync>;
/// By the size and rate wanted.
pub type OpenCam = Arc<dyn Fn(u32, u32, u32) -> Result<Box<dyn Cam>, CameraError> + Send + Sync>;

/// How this computer is heard, seen and heard from.
#[derive(Clone)]
pub struct Devices {
    pub sound: crate::sound::OpenSink,
    pub mic: OpenMic,
    pub cam: OpenCam,
}

impl Devices {
    /// The computer's own.
    pub fn system() -> Devices {
        Devices {
            sound: crate::sound::system_output(),
            mic: Arc::new(|| PulseStream::record("Microphone for the Mac", 480).map(|s| Box::new(s) as Box<dyn Mic>)),
            cam: Arc::new(|w, h, fps| CameraInput::open(w, h, fps).map(|c| Box::new(c) as Box<dyn Cam>)),
        }
    }

    /// None at all, as on a computer without them.
    pub fn none() -> Devices {
        Devices {
            sound: Arc::new(|| Err("no sound here".into())),
            mic: Arc::new(|| Err("no microphone here".into())),
            cam: Arc::new(|_, _, _| Err(CameraError::Missing("no camera here".into()))),
        }
    }
}

fn wall() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn random() -> u16 {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 2];
    ring::rand::SystemRandom::new().fill(&mut b).expect("the system's random numbers");
    u16::from_be_bytes(b)
}

/// A thread that captures until it is dropped.
struct Capture {
    stop: Arc<AtomicBool>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// How long a device that failed is left alone.
const RETRY: Duration = Duration::from_secs(2);

/// Run `f` again and again, with a rest after each failure, until the stop.
fn capture(name: &str, trouble: Arc<Mutex<Trouble>>, mut f: impl FnMut(&AtomicBool) -> Result<(), Trouble> + Send + 'static) -> Capture {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while !s.load(Ordering::Relaxed) {
                if let Err(t) = f(&s) {
                    if !s.load(Ordering::Relaxed) {
                        *trouble.lock().unwrap() = t;
                    }
                    let until = Instant::now() + RETRY;
                    while !s.load(Ordering::Relaxed) && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        })
        .expect("spawn capture thread");
    Capture { stop }
}

/// Packets a message: 50 ms of sound.
const PACKETS: usize = 5;
/// About 0.2 s of sound: with more than that waiting, the newest is left out.
const MIC_UNSENT: u64 = 16 * 1024;

fn record(mic: &OpenMic, h: &SessionHandle, epoch: &AtomicU16, trouble: &Mutex<Trouble>, stop: &AtomicBool) -> Result<(), Trouble> {
    let mut enc = AacEncoder::new(1, MicrophoneFormat::BITRATE as u32).map_err(|e| {
        eprintln!("sill: the microphone: {e}");
        Trouble::Missing
    })?;
    let mut src = mic().map_err(|e| {
        eprintln!("sill: the microphone: {e}");
        Trouble::Missing
    })?;
    *trouble.lock().unwrap() = Trouble::None;
    let epoch = epoch.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    h.send(Command::Microphone(MicrophoneMessage::Format(MicrophoneFormat::epoch(epoch, enc.priming as i64, &enc.cookie)), wall()));
    let mut seq = 0u32;
    let mut pcm = [0.0f32; AacEncoder::FRAMES];
    while !stop.load(Ordering::Relaxed) {
        let (mut packets, mut began) = (Vec::with_capacity(PACKETS), 0.0);
        for i in 0..PACKETS {
            src.read(&mut pcm).map_err(|_| Trouble::Missing)?;
            if i == 0 {
                began = wall() - src.age() - AacEncoder::FRAMES as f64 / 48_000.0;
            }
            packets.push(enc.encode(&pcm).map_err(|_| Trouble::Missing)?);
        }
        let first = seq;
        seq = seq.wrapping_add(PACKETS as u32);
        if h.unsent() <= MIC_UNSENT && !stop.load(Ordering::Relaxed) {
            h.send(Command::Microphone(MicrophoneMessage::Packets(AudioPackets { epoch, seq: first, segment_start: first == 0, packets }), began));
        }
    }
    Ok(())
}

/// The camera's last second, for the stats, and what the Mac last asked.
#[derive(Default)]
struct CamShared {
    demand: Mutex<CameraDemand>,
    mirror: AtomicBool,
    pictures: AtomicU64,
    bytes: AtomicU64,
    dropped: AtomicU64,
}

fn film(cam: &OpenCam, h: &SessionHandle, away: bool, epoch: &AtomicU16, shared: &CamShared, trouble: &Mutex<Trouble>, stop: &AtomicBool) -> Result<(), Trouble> {
    let asked = |d: &CameraDemand| (d.width, d.height, d.fps, d.max_bitrate);
    let demand = *shared.demand.lock().unwrap();
    let (w, hi, fps, _) = camera_format(&demand, away, |_, _| true);
    let mut src = cam(w, hi, fps).map_err(|e| match e {
        CameraError::Busy => Trouble::Busy,
        CameraError::Missing(why) => {
            eprintln!("sill: the camera: {why}");
            Trouble::Missing
        }
    })?;
    let (w, hi) = src.size();
    let real = CameraDemand { width: Some(w as i64), height: Some(hi as i64), ..demand };
    let bitrate = camera_format(&real, away, |_, _| true).3;
    let mut enc = HevcEncoder::new(w, hi, fps, bitrate).map_err(|e| {
        eprintln!("sill: the camera: {e}");
        Trouble::Missing
    })?;
    *trouble.lock().unwrap() = Trouble::None;
    let epoch = epoch.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    h.send(Command::Camera(CameraMessage::Format(CameraFormat::epoch(epoch, (w, hi), fps, bitrate, &enc.sets)), wall(), false));
    let (mut seq, mut need_key, mut last_key) = (0u32, true, Instant::now());
    let mut taken: std::collections::VecDeque<(Instant, u64)> = Default::default();
    let mut next_at = f64::MIN;
    while !stop.load(Ordering::Relaxed) {
        let mut y = src.next().map_err(|e| if e == CameraError::Busy { Trouble::Busy } else { Trouble::Missing })?;
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut now_asked = shared.demand.lock().unwrap();
        if asked(&now_asked) != asked(&demand) {
            return Ok(()); // begins again, with the new size
        }
        // One keyframe a second for the asking.
        if now_asked.keyframe == Some(true) && last_key.elapsed() >= Duration::from_secs(1) {
            now_asked.keyframe = None;
            need_key = true;
        }
        drop(now_asked);
        // A camera that gives more pictures than were asked for.
        if y.at < next_at {
            continue;
        }
        next_at = (next_at + 1.0 / fps as f64).max(y.at - 0.5 / fps as f64);
        // A picture is left out before it is encoded when the last ones still wait: 40 ms of what the network takes.
        let now = Instant::now();
        taken.push_back((now, h.taken()));
        while taken.len() > 1 && now.duration_since(taken[0].0) > Duration::from_secs(1) {
            taken.pop_front();
        }
        let room = ((h.taken() - taken[0].1) as f64 * 0.040).max(16_384.0) as u64;
        if h.unsent() > room {
            shared.dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if shared.mirror.load(Ordering::Relaxed) {
            y.mirror();
        }
        let Ok((data, key)) = enc.encode(&y, need_key) else { return Err(Trouble::Missing) };
        if need_key && !key {
            continue;
        }
        let bytes = data.len();
        if bytes > CameraMessage::MAX_PICTURE {
            // Too much for one message: what follows cannot be drawn without it.
            shared.dropped.fetch_add(1, Ordering::Relaxed);
            need_key = true;
            continue;
        }
        if key {
            (need_key, last_key) = (false, now);
        }
        h.send(Command::Camera(CameraMessage::Picture { epoch, seq, data }, y.at, key));
        seq = seq.wrapping_add(1);
        shared.pictures.fetch_add(1, Ordering::Relaxed);
        shared.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }
    Ok(())
}

/// Both captures, as the hub runs them.
pub struct Sharing {
    devices: Devices,
    mic: Option<Capture>,
    cam: Option<Capture>,
    shared: Arc<CamShared>,
    trouble: (Arc<Mutex<Trouble>>, Arc<Mutex<Trouble>>),
    epoch: Arc<(AtomicU16, AtomicU16)>,
}

impl Sharing {
    pub fn new(devices: Devices) -> Sharing {
        Sharing { devices, mic: None, cam: None, shared: Default::default(), trouble: Default::default(), epoch: Arc::new((AtomicU16::new(random()), AtomicU16::new(random()))) }
    }

    pub fn microphone(&mut self, on: bool, h: &SessionHandle) {
        if !on {
            self.mic = None;
        } else if self.mic.is_none() {
            let (open, h, trouble, epoch) = (self.devices.mic.clone(), h.clone(), self.trouble.0.clone(), self.epoch.clone());
            self.mic = Some(capture("sill-mic", self.trouble.0.clone(), move |stop| {
                record(&open, &h, &epoch.0, &trouble, stop)
            }));
        }
    }

    pub fn camera(&mut self, demand: Option<CameraDemand>, mirror: bool, away: bool, h: &SessionHandle) {
        self.shared.mirror.store(mirror, Ordering::Relaxed);
        let Some(d) = demand else {
            self.cam = None;
            return;
        };
        if self.cam.is_none() {
            *self.shared.demand.lock().unwrap() = d;
            let (open, h, trouble, epoch, shared) = (self.devices.cam.clone(), h.clone(), self.trouble.1.clone(), self.epoch.clone(), self.shared.clone());
            self.cam = Some(capture("sill-camera", self.trouble.1.clone(), move |stop| {
                film(&open, &h, away, &epoch.1, &shared, &trouble, stop)
            }));
        }
    }

    /// The Mac asked anew, perhaps for a keyframe only.
    pub fn demand(&self, d: CameraDemand) {
        *self.shared.demand.lock().unwrap() = d;
    }

    pub fn stop(&mut self) {
        (self.mic, self.cam) = (None, None);
        (*self.trouble.0.lock().unwrap(), *self.trouble.1.lock().unwrap()) = (Trouble::None, Trouble::None);
    }

    /// A switch was just turned: whatever was wrong is tried again.
    pub fn retry(&mut self) {
        (*self.trouble.0.lock().unwrap(), *self.trouble.1.lock().unwrap()) = (Trouble::None, Trouble::None);
    }

    pub fn trouble(&self) -> (Trouble, Trouble) {
        (*self.trouble.0.lock().unwrap(), *self.trouble.1.lock().unwrap())
    }

    /// Pictures, kilobits and drops since the last call, while the camera runs.
    pub fn take_second(&self) -> Option<(i64, i64, i64)> {
        self.cam.as_ref()?;
        let t = |a: &AtomicU64| a.swap(0, Ordering::Relaxed) as i64;
        Some((t(&self.shared.pictures), t(&self.shared.bytes) * 8 / 1000, t(&self.shared.dropped)))
    }
}
