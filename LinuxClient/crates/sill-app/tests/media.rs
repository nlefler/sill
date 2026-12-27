//! Sound, microphone, camera and touch end to end against the mock Mac, with a sound card, a microphone and a camera
//! that are not the computer's own.

use sill_app::client;
use sill_app::seam::{AppCommand, UiEvent, UiSink};
use sill_app::sharing::{Cam, Devices, Mic};
use sill_app::sound::Sink;
use sill_media::aac::{AacDecoder, AacEncoder};
use sill_media::camera::CameraInput;
use sill_media::{Decoder, DecoderPref};
use sill_mockhost::{MockConfig, MockHost};
use sill_net::{Identity, PinMode, SessionConfig};
use sill_proto::*;
use sill_ui_state::{Model, PrefPick, SettingPick, UiIntent};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Heard = Arc<Mutex<Vec<[f32; 2]>>>;

/// Plays into memory, as fast as time passes.
struct Card(Instant, usize, Heard);
impl Sink for Card {
    fn write(&mut self, s: &[[f32; 2]]) -> Result<(), String> {
        self.2.lock().unwrap().extend_from_slice(s);
        self.1 += s.len();
        let ahead = self.1 as f64 / 48_000.0 - self.0.elapsed().as_secs_f64();
        std::thread::sleep(Duration::from_secs_f64((ahead - 0.02).max(0.0)));
        Ok(())
    }
    fn latency(&mut self) -> Result<f64, String> {
        Ok((self.1 as f64 / 48_000.0 - self.0.elapsed().as_secs_f64()).max(0.0))
    }
}

/// Hears a tone of 440 Hz.
struct Tone(Instant, usize);
impl Mic for Tone {
    fn read(&mut self, s: &mut [f32]) -> Result<(), String> {
        for x in s.iter_mut() {
            *x = (self.1 as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5;
            self.1 += 1;
        }
        std::thread::sleep(Duration::from_secs_f64(self.1 as f64 / 48_000.0).saturating_sub(self.0.elapsed()));
        Ok(())
    }
    fn age(&mut self) -> f64 {
        0.0
    }
}

struct Rig {
    rt: tokio::runtime::Runtime,
    host: MockHost,
    client: client::Client,
    model: Arc<Mutex<Model>>,
    heard: Heard,
}

fn rig() -> Rig {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let host = rt.block_on(MockHost::start(MockConfig { frames: 0, modern: true, ..Default::default() })).unwrap();
    let opts = client::connect_options(Identity::generate_in_memory().unwrap(), "test", PinMode::Pinned(host.fingerprint), SessionConfig::default());
    let session = rt.block_on(sill_net::connect(("127.0.0.1", host.port()), opts)).unwrap();
    let model = Arc::new(Mutex::new(Model::default()));
    let m = model.clone();
    let ui: UiSink = Arc::new(move |e| {
        if let UiEvent::Model(x) = e {
            *m.lock().unwrap() = *x;
        }
    });
    let heard = Heard::default();
    let h = heard.clone();
    let devices = Devices {
        sound: Arc::new(move || Ok(Box::new(Card(Instant::now(), 0, h.clone())))),
        mic: Arc::new(|| Ok(Box::new(Tone(Instant::now(), 0)))),
        cam: Arc::new(|w, h, fps| CameraInput::open_at("lavfi", &format!("testsrc2=size={w}x{h}:rate={fps},realtime"), None, (w, h), fps).map(|c| Box::new(c) as Box<dyn Cam>)),
    };
    let client = client::start_with(rt.handle(), Some(session), None, DecoderPref::Software, ui, false, devices);
    let r = Rig { rt, host, client, model, heard };
    assert!(r.until(|m| m.settings.is_some() && m.microphone.is_some()), "connected");
    r
}

impl Rig {
    fn intent(&self, i: UiIntent) {
        self.client.cmds.send(AppCommand::Intent(i)).unwrap();
    }
    fn until(&self, pred: impl Fn(&Model) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if pred(&self.model.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
    fn got(&self, what: &str, pred: impl Fn(&[Message]) -> bool) -> Vec<Message> {
        assert!(self.rt.block_on(self.host.wait_for(Duration::from_secs(8), pred)), "{what}");
        self.host.received()
    }
}

fn mics(m: &[Message]) -> Vec<MicrophoneMessage> {
    m.iter().filter(|m| m.kind == Kind::Microphone).filter_map(|m| MicrophoneMessage::decode(&m.payload)).collect()
}
fn cams(m: &[Message]) -> Vec<CameraMessage> {
    m.iter().filter(|m| m.kind == Kind::Camera).filter_map(|m| CameraMessage::decode(&m.payload)).collect()
}

#[test]
fn the_macs_sound_plays_until_it_is_muted() {
    let r = rig();
    r.intent(UiIntent::Setting(SettingPick::SendAudio(true)));
    assert!(r.until(|m| m.settings.as_ref().is_some_and(|s| s.shown.send_audio == Some(true) && s.pending.is_empty())), "{:?} {:?}", r.model.lock().unwrap().settings, r.host.received().iter().filter(|m| m.kind == Kind::HostSettings).map(|m| String::from_utf8_lossy(&m.payload).into_owned()).collect::<Vec<_>>());
    let mut e = AacEncoder::new(2, 128_000).expect("libfdk-aac");
    let format = AudioFormat { codec: AAC_ELD.into(), sample_rate: 48_000, channels: 2, frames_per_packet: 480, priming_frames: e.priming as i64, bitrate: 128_000, epoch: 9, cookie: Some(base64_encode(&e.cookie)), ..Default::default() };
    let send = |m: AudioMessage, at: f64| r.host.send(&Message::new(Kind::Audio, at, false, m.encode().unwrap()));
    assert!(send(AudioMessage::Format(format), 0.0));
    let began = Instant::now();
    let mut play = |from: u32, to: u32| {
        for n in from..to {
            std::thread::sleep(Duration::from_millis(n as u64 * 10).saturating_sub(began.elapsed()));
            let pcm: Vec<f32> = (0..480).flat_map(|i| [((n * 480 + i) as f32 * 0.0576).sin() * 0.5; 2]).collect();
            let packets = vec![e.encode(&pcm).unwrap()];
            send(AudioMessage::Packets(AudioPackets { epoch: 9, seq: n, segment_start: n == 0, packets }), 100.0 + n as f64 * 0.01);
        }
    };
    play(0, 80);
    let loud = |h: &Heard| h.lock().unwrap().iter().filter(|s| s[0].abs() > 0.1).count();
    assert!(loud(&r.heard) > 20_000, "{}", loud(&r.heard));
    r.intent(UiIntent::Pref(PrefPick::MuteSound(true)));
    let got = r.got("the Mac hears of the mute", |m| m.iter().any(|m| m.kind == Kind::DeviceTakes));
    let takes: DeviceTakes = decode_json(&got.iter().rfind(|m| m.kind == Kind::DeviceTakes).unwrap().payload).unwrap();
    assert_eq!((takes.picture, takes.sound), (None, Some(false)));
    std::thread::sleep(Duration::from_millis(100));
    let was = loud(&r.heard);
    play(100, 120);
    assert_eq!(loud(&r.heard), was, "silent while muted");
}

#[test]
fn the_microphone_goes_as_sound_the_mac_can_decode() {
    let r = rig();
    r.intent(UiIntent::ShareMicrophone(true));
    let got = r.got("half a second of sound", |m| mics(m).iter().filter(|m| matches!(m, MicrophoneMessage::Packets(_))).count() >= 10);
    let m = mics(&got);
    assert_eq!(m[0], MicrophoneMessage::Format(MicrophoneFormat::offer(true, None)), "offered first");
    let Some(MicrophoneMessage::Format(f)) = m.iter().find(|m| matches!(m, MicrophoneMessage::Format(f) if f.codec.is_some())) else { panic!("no format") };
    let cookie = base64_decode(f.cookie.as_deref().unwrap()).unwrap();
    let mut d = AacDecoder::new(Some(&cookie), 1, 480).unwrap();
    let (mut pcm, mut next) = (vec![], 0);
    for p in &m {
        let MicrophoneMessage::Packets(p) = p else { continue };
        assert_eq!((p.epoch as i64, p.seq, p.segment_start), (f.epoch.unwrap(), next, next == 0));
        next += p.packets.len() as u32;
        p.packets.iter().for_each(|p| pcm.extend(d.decode(p).unwrap()));
    }
    let loudest = pcm[2400..].iter().map(|s| s[0].abs()).fold(0.0, f32::max);
    assert!((0.4..0.6).contains(&loudest), "{loudest}");
    assert!(r.until(|m| m.microphone.as_ref().is_some_and(|m| m.on && m.live)));
    let stamps: Vec<f64> = got.iter().filter(|m| m.kind == Kind::Microphone && m.payload[0] == 2).map(|m| m.timestamp).collect();
    let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    assert!(stamps.windows(2).all(|w| (0.03..0.09).contains(&(w[1] - w[0]))) && (wall - stamps[0]) < 5.0, "{stamps:?}");
    r.intent(UiIntent::ShareMicrophone(false));
    r.got("its end", |m| mics(m).last() == Some(&MicrophoneMessage::End));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(mics(&r.host.received()).last(), Some(&MicrophoneMessage::End), "nothing after it");
}

#[test]
fn the_camera_goes_as_pictures_the_mac_can_decode() {
    let r = rig();
    r.intent(UiIntent::ShareCamera(true));
    let pictures = |m: &[Message]| cams(m).iter().filter(|m| matches!(m, CameraMessage::Picture { .. })).count();
    r.got("pictures", |m| pictures(m) >= 10);
    // The Mac lost one and asks for a keyframe.
    std::thread::sleep(Duration::from_millis(900));
    let demand = CameraDemand { width: Some(640), height: Some(360), fps: Some(30), keyframe: Some(true), ..Default::default() };
    r.host.send(&CameraMessage::Demand(demand).message(0.0, false).unwrap());
    let keys = |m: &[Message]| m.iter().filter(|m| m.kind == Kind::Camera && m.payload[0] == 2 && m.is_keyframe).count();
    let got = r.got("a second keyframe", |m| keys(m) >= 2);
    let c = cams(&got);
    assert_eq!(c[0], CameraMessage::Format(CameraFormat::offer(true, Some("waiting"))));
    let Some(CameraMessage::Format(f)) = c.iter().find(|m| matches!(m, CameraMessage::Format(f) if f.codec.is_some())) else { panic!("no format") };
    assert_eq!((f.width, f.height, f.fps, f.codec.as_deref()), (Some(640), Some(360), Some(30), Some("hevc")));
    let sets = ParameterSets::decode(&base64_decode(f.parameter_sets.as_deref().unwrap()).unwrap()).unwrap();
    let mut d = Decoder::new(DecoderPref::Software).unwrap();
    d.set_parameter_sets(&sets);
    let (mut seen, mut next) = (0, 0);
    for (m, p) in got.iter().filter(|m| m.kind == Kind::Camera).zip(&c) {
        let CameraMessage::Picture { epoch, seq, data } = p else { continue };
        assert_eq!((*epoch as i64, *seq), (f.epoch.unwrap(), next));
        next += 1;
        let out = d.decode(data, m.timestamp, m.is_keyframe);
        assert!(out.interruption.is_none(), "{:?}", out.interruption);
        seen += out.frame.is_some() as u32;
    }
    assert!(seen >= next - 1, "{seen} of {next}");
    assert!(r.until(|m| m.camera.as_ref().is_some_and(|c| c.note.starts_with("FaceTime on Mock Mac"))));
    r.intent(UiIntent::ShareCamera(false));
    r.got("its end", |m| cams(m).last() == Some(&CameraMessage::Format(CameraFormat::stopped())));
}

#[test]
fn the_mac_is_told_of_touch_only_while_the_window_is_in_front() {
    let r = rig();
    assert!(r.until(|m| m.native_touch), "asked, and given");
    let ons = |m: &[Message]| m.iter().filter(|m| m.kind == Kind::Touches).filter_map(|m| decode_json::<TouchFrame>(&m.payload)?.on).collect::<Vec<_>>();
    r.client.cmds.send(AppCommand::Active(false)).unwrap();
    r.got("off", |m| ons(m) == [true, false]);
    r.client.cmds.send(AppCommand::Active(true)).unwrap();
    r.got("on again", |m| ons(m) == [true, false, true]);
    r.intent(UiIntent::Pref(PrefPick::NativeTouch(false)));
    r.got("Direct Touch", |m| ons(m).last() == Some(&false));
}

#[test]
fn a_connection_test_measures_both_ways_and_reports() {
    let r = rig();
    assert!(r.until(|m| m.offers.connection_test));
    r.intent(UiIntent::ConnectionTest(true));
    assert!(r.until(|m| m.test.live.is_some()), "it runs");
    let end = Instant::now() + Duration::from_secs(25);
    while r.model.lock().unwrap().test.report.is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let m = r.model.lock().unwrap().clone();
    assert!(m.test.live.is_none());
    let t = m.test.report.expect("a report");
    assert_eq!(t.mac.as_ref().unwrap().link.as_deref(), Some("ethernet"));
    assert!(t.between.trips.as_ref().unwrap().sent == 50, "{:?}", t.between);
    assert!(t.between.down.unwrap() > 1.0 && t.between.up.unwrap() > 1.0, "{:?}", t.between);
    // The mock's picture has no frames, and is a second long.
    assert_eq!((t.speed_skip.as_deref(), t.picture_skip.as_deref()), (None, Some("short")));
    let asked: Vec<String> = r.host.received().iter().filter(|m| m.kind == Kind::ConnectionTest).filter_map(|m| match TestMessage::decode(&m.payload) {
        Some(TestMessage::Ask(a)) => a.step,
        _ => None,
    }).collect();
    assert_eq!(asked, ["start", "down", "up", "upEnd", "picture", "result", "end"]);
    // Stopped: it ends at the Mac too, and the last report stays.
    r.intent(UiIntent::ConnectionTest(true));
    assert!(r.until(|m| m.test.live.is_some()));
    r.intent(UiIntent::ConnectionTest(false));
    assert!(r.until(|m| m.test.live.is_none() && m.test.report.is_some()));
}
