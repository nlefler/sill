//! A Mac of today, as far as the mock plays one: three desktop stops, the last a Virtual Desktop, files both
//! ways, controllers, its side of the stats, app dates, settings that answer.

use ring::digest;
use sill_net::b64;
use sill_proto::*;
use std::collections::BTreeMap;

/// The Mac's side of one connection.
pub struct Mac {
    pub list: WindowList,
    pub settings: HostSettingsState,
    /// Files being received: id to (transfer, name, size, bytes so far).
    taking: BTreeMap<u32, (u32, String, u64, Vec<u8>)>,
    names: BTreeMap<u32, Vec<String>>,
    pads: Vec<i64>,
    /// The device's Get Files, until it takes what was offered for it.
    picked: Option<u32>,
    /// The Connection Test's padding from the device.
    padding: Burst,
    clock: std::time::Instant,
}

/// What Get Files gives: one small text file.
pub const GIVEN: &[u8] = b"From the mock Mac.\n";
pub const GIVEN_NAME: &str = "From Mac.txt";

pub fn sha256(bytes: &[u8]) -> String {
    b64::url_encode(digest::digest(&digest::SHA256, bytes).as_ref())
}

fn msg<T: serde::Serialize>(kind: Kind, v: &T) -> Message {
    Message::new(kind, 0.0, false, encode_json(v))
}

impl Mac {
    pub fn new(video: bool) -> Mac {
        let window = |id, title: &str, app: &str, bundle: &str| WindowInfo {
            id, title: title.into(), app_name: app.into(), bundle_id: bundle.into(), width: 800, height: 600,
            full_screen: Some(false), minimized: Some(false),
        };
        let list = WindowList {
            mac_name: "Mock Mac".into(),
            windows: vec![window(7, "Notes", "Notes", "com.apple.Notes"), window(8, "Inbox", "Mail", "com.apple.mail")],
            active: if video { StreamSource::None } else { StreamSource::Desktop },
            launch_id: Some("mock-launch".into()),
            host_version: Some("0.7.1".into()),
            protocol: Some(PROTOCOL),
            gestures: Some(1),
            clipboard: Some(2),
            key_repeat: Some(3),
            pinch: Some(1),
            special_keys: Some(1),
            stats: Some(1),
            desktop_displays: Some(3),
            desktop_display: Some(1),
            desktop_display_names: Some(vec!["Built-in Display".into(), "Studio Display".into(), "Virtual Desktop".into()]),
            desktop_virtual: Some(3),
            files: Some(2),
            desktop_pick: Some(1),
            desktop_start: Some(1),
            app_dates: Some(1),
            device_takes: Some(1),
            mac_battery: Some(MacBattery { percent: Some(57), charging: Some(true), low_power: None }),
            gamepads: Some(1),
            microphone: Some(1),
            camera: Some(1),
            native_touch: Some(1),
            sync: Some(2),
            connection_test: Some(1),
            ..Default::default()
        };
        let settings = HostSettingsState {
            settings: StreamSettings {
                max_fps: 60, bitrate: 15_000_000, capture_scale: 2.0,
                virtual_desktop: Some(true), virtual_desktop_apps: Some(true), fill_picture: Some(false),
                send_audio: Some(false), hdr: Some("off".into()),
                ..Default::default()
            },
            software_encoder: true,
            microphone: Some(MicrophoneState { state: "idle".into(), ..Default::default() }),
            camera: Some(CameraState { state: "idle".into(), ..Default::default() }),
            hdr: Some(HdrState { choices: Some(vec!["off".into(), "pq".into()]), ..Default::default() }),
            session_paired: Some(true),
            frame_rates: Some(vec![30, 60, 120]),
            virtual_desktop_state: Some(VirtualDesktopState { available: true, note: None, shown: true, size: Some("1280x800@2".into()), hz: Some(60) }),
            ..Default::default()
        };
        Mac { list, settings, taking: BTreeMap::new(), names: BTreeMap::new(), pads: vec![], picked: None, padding: Burst::default(), clock: std::time::Instant::now() }
    }

    fn listed(&self) -> Message {
        msg(Kind::WindowList, &self.list)
    }

    /// What it sends back for `m`.
    pub fn answer(&mut self, m: &Message) -> Vec<Message> {
        match m.kind {
            Kind::SelectSource => match decode_json::<StreamSource>(&m.payload) {
                Some(s) => {
                    self.list.active = s;
                    vec![self.listed()]
                }
                None => vec![],
            },
            Kind::NextDisplay => {
                let n = self.list.desktop_displays.unwrap_or(1);
                self.list.desktop_display = Some(self.list.desktop_display.unwrap_or(1) % n + 1);
                self.list.active = StreamSource::Desktop;
                vec![self.listed()]
            }
            Kind::BringToDesktop => {
                self.list.active = StreamSource::Desktop;
                vec![self.listed()]
            }
            Kind::ChangeSettings => self.change(&m.payload),
            Kind::MacStats => match decode_json::<StatsAsk>(&m.payload) {
                Some(StatsAsk { stop: Some(true) }) | None => vec![],
                Some(_) => vec![msg(Kind::MacStats, &MacStats {
                    mac_os: Some("27.2.1".into()), model: Some("Mac16,1".into()), encoder: Some("hardware".into()),
                    captured: Some(60), encoded: Some(58), skipped: Some(2), encode_ms: Some(3.4), encode_max_ms: Some(6.1),
                    asked: Some(120), held_by: Some("display".into()), display_hz: Some(60), sent: Some(58), dropped: Some(0),
                    link: Some("wifi".into()), link_mbps: Some(1200), asked_mbps: Some(15), ..Default::default()
                })],
            },
            Kind::AppDates => match decode_json::<AppDatesAsk>(&m.payload) {
                Some(a) => vec![msg(Kind::AppDates, &AppDates { of: a.of, dates: [("com.apple.mail".to_string(), 1.8e9), ("com.apple.Notes".to_string(), 1.7e9)].into(), ..Default::default() })],
                None => vec![],
            },
            Kind::FileTransfer => FileTransfer::read(&m.payload).map(|t| self.file_message(t)).unwrap_or_default(),
            Kind::FileChunk => {
                let Some(c) = FileChunk::decode(&m.payload) else { return vec![] };
                let Some((transfer, _, _, bytes)) = self.taking.get_mut(&c.id) else { return vec![] };
                if c.offset != bytes.len() as u64 {
                    return vec![msg(Kind::FileTransfer, &FileTransfer::cancel(*transfer, "damaged"))];
                }
                bytes.extend_from_slice(&c.bytes);
                vec![msg(Kind::FileTransfer, &FileTransfer::ack(*transfer, c.id, bytes.len() as u64))]
            }
            Kind::ConnectionTest => self.test(&m.payload),
            Kind::Touches => match decode_json::<TouchFrame>(&m.payload).and_then(|t| t.on) {
                Some(on) => {
                    self.list.native_touch = Some(1 + on as i64);
                    vec![self.listed()]
                }
                None => vec![],
            },
            // An app here listens as soon as a microphone is offered, and stops when it goes; the same for the camera.
            Kind::Microphone => {
                let state = match MicrophoneMessage::decode(&m.payload) {
                    Some(MicrophoneMessage::Format(f)) if f.codec.is_none() => "inUse",
                    Some(MicrophoneMessage::End) => "idle",
                    _ => return vec![],
                };
                self.settings.microphone = Some(MicrophoneState { state: state.into(), ..Default::default() });
                vec![msg(Kind::HostSettings, &self.settings)]
            }
            Kind::Camera => {
                let Some(CameraMessage::Format(f)) = CameraMessage::decode(&m.payload) else { return vec![] };
                if f.codec.is_some() {
                    return vec![];
                }
                let on = f.stop != Some(true);
                let new = CameraState { state: if on { "inUse" } else { "idle" }.into(), app: on.then(|| "FaceTime".into()), ..Default::default() };
                if self.settings.camera.as_ref() == Some(&new) {
                    return vec![];
                }
                self.settings.camera = Some(new);
                let demand = CameraDemand { width: Some(640), height: Some(360), fps: Some(30), ..Default::default() };
                let ask = CameraMessage::Demand(demand).message(0.0, false);
                ask.into_iter().chain([msg(Kind::HostSettings, &self.settings)]).collect()
            }
            Kind::Gamepad => match PadList::decode(&m.payload) {
                Some(l) => {
                    self.pads = l.pads.unwrap_or_default().iter().filter_map(|p| p.slot).collect();
                    let players = self.pads.iter().enumerate().map(|(i, s)| PadPlayer { slot: Some(*s), player: Some(i as i64 + 1) }).collect();
                    vec![Message::new(Kind::Gamepad, 0.0, false, PadStatus { state: Some("on".into()), players: Some(players) }.encode())]
                }
                None => vec![],
            },
            _ => vec![],
        }
    }

    /// A test of a quick Mac on a cable, its picture a second long.
    fn test(&mut self, payload: &[u8]) -> Vec<Message> {
        let ask = match TestMessage::decode(payload) {
            Some(TestMessage::Ask(a)) => a,
            Some(TestMessage::Padding(n)) => {
                self.padding.came(n, self.clock.elapsed().as_secs_f64());
                return vec![];
            }
            _ => return vec![],
        };
        let step = ask.step.clone().unwrap_or_default();
        let answer = TestAnswer { test: ask.test, to: ask.step, ..Default::default() };
        let say = |a: TestAnswer| TestMessage::Answer(a).message().unwrap();
        let picture = Picture { width: Some(1280), height: Some(720), fps: Some(60), mbps: Some(15), bitrate: Some(15_000_000), ..Default::default() };
        match step.as_str() {
            "start" => {
                let mac = Side { link: Some("ethernet".into()), speed: Some(1000), firewall: Some("off".into()), online: Some(true), ..Default::default() };
                vec![say(TestAnswer { mac: Some(mac), picture: Some(picture), ..answer })]
            }
            "down" => {
                let mut body = vec![0u8; TEST_PIECE - HEADER_LENGTH];
                body[0] = 3;
                let piece = Message::new(Kind::ConnectionTest, 0.0, false, body);
                let mut out = vec![piece; 400];
                out.push(say(TestAnswer { resent: Some(0.0), ..answer }));
                out
            }
            "up" => vec![say(answer)],
            "upEnd" => vec![say(TestAnswer { mbps: std::mem::take(&mut self.padding).mbps(), ..answer })],
            // Its second answer waits for the picture's end at the device.
            "picture" => {
                let done = Picture { sent: Some(60.0), encoded: Some(60.0), ..picture };
                vec![say(TestAnswer { seconds: Some(1.2), ..answer.clone() }), say(TestAnswer { picture: Some(done), ..answer })]
            }
            _ => vec![],
        }
    }

    fn change(&mut self, payload: &[u8]) -> Vec<Message> {
        let Some(c) = decode_json::<HostSettingsChange>(payload) else { return vec![] };
        let s = &mut self.settings.settings;
        if let Some(v) = c.max_fps {
            s.max_fps = v;
        }
        if let Some(v) = c.bitrate {
            s.bitrate = v;
        }
        if let Some(v) = c.prioritize_speed {
            s.prioritize_speed = v;
        }
        if c.virtual_desktop.is_some() {
            s.virtual_desktop = c.virtual_desktop;
        }
        if c.virtual_desktop_apps.is_some() {
            s.virtual_desktop_apps = c.virtual_desktop_apps;
        }
        if c.fill_picture.is_some() {
            s.fill_picture = c.fill_picture;
        }
        if c.send_audio.is_some() {
            s.send_audio = c.send_audio;
        }
        if c.hdr.is_some() {
            s.hdr = c.hdr;
        }
        let mut answer = self.settings.clone();
        answer.answering = c.token;
        vec![msg(Kind::HostSettings, &answer)]
    }

    fn file_message(&mut self, t: FileTransfer) -> Vec<Message> {
        // Its own Sill Folder holds the same as every device's.
        if t.op == "syncList" {
            return vec![msg(Kind::FileTransfer, &FileTransfer { op: "syncPlan".into(), steps: Some(vec![]), ..Default::default() })];
        }
        let Some(id) = t.transfer else { return vec![] };
        let send = |t: FileTransfer| msg(Kind::FileTransfer, &t);
        match t.op.as_str() {
            "offer" => {
                let files = t.files.unwrap_or_default();
                self.names.insert(id, vec![]);
                for f in files {
                    self.taking.insert(f.id, (id, f.name, f.size, vec![]));
                }
                vec![send(FileTransfer::accepted(id))]
            }
            "end" => {
                let Some((_, name, size, bytes)) = t.file.and_then(|f| self.taking.remove(&f)) else { return vec![] };
                if bytes.len() as u64 != size || t.sha256.as_deref() != Some(&sha256(&bytes)) {
                    return vec![send(FileTransfer::cancel(id, "damaged"))];
                }
                let names = self.names.entry(id).or_default();
                names.push(name);
                if self.taking.values().any(|f| f.0 == id) {
                    return vec![];
                }
                vec![send(FileTransfer::done(id, names.clone(), "Downloads"))]
            }
            "pick" => {
                self.picked = Some(id);
                vec![
                send(FileTransfer { op: "picking".into(), transfer: Some(id), ..Default::default() }),
                send(FileTransfer { asked: Some(true), ..FileTransfer::offer(id, vec![OfferedFile { id: 77, name: GIVEN_NAME.into(), size: GIVEN.len() as u64, ..Default::default() }], None) }),
                ]
            }
            "answer" if t.accept == Some(true) && self.picked.take_if(|p| *p == id).is_some() => vec![
                Message::new(Kind::FileChunk, 0.0, false, FileChunk { id: 77, total: GIVEN.len() as u64, offset: 0, bytes: GIVEN.to_vec() }.encode()),
                send(FileTransfer::end(id, 77, sha256(GIVEN))),
            ],
            _ => vec![],
        }
    }
}
