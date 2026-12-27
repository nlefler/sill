//! The session's side of the client, a hub: reads events, feeds the decoder, keeps the viewport and the
//! keyframe asks, runs the controller (picks, settings, the Desktop auto-ask), dials and pairs, browses for
//! Macs, runs the reconnect ladder, and publishes a [`Model`] for the window.

use crate::conntest::{Setup, Tester};
use crate::files::{FilesWorker, Host, Msg as FileMsg};
use crate::pads::PadInput;
use crate::record::Recording;
use crate::pipeline::{DecodeMsg, DecodeNote};
use crate::seam::{AppCommand, UiEvent, UiSink};
use crate::sharing::{Devices, Sharing};
use crate::sound::SoundWorker;
use sill_discovery::policy::{dial_hosts_for, reconnect_matches};
use sill_discovery::{classify, connect_by_address, connect_saved, reconnect, Browser, BrowserEvent, ConnectOutcome, DialConfig, Row, RowClass, RowTable};
use sill_discovery::{ReconnectEnd, ReconnectInputs, Supervisor};
use sill_input::PointerFeed;
use sill_media::cursor::decode_cursor;
use sill_media::recovery::{self, Decision, KeyframeRecovery};
use sill_media::{Panel, StatsCollector, ViewportSender};
use sill_net::pairing::{pair_with_code, pair_with_link, PairLink, PairOptions};
use sill_net::saved::{SavedMac, SavedMacs};
use sill_net::{CloseReason, Command, ConnectOptions, Event, Fingerprint, Identity, PairError, PinMode, Session, SessionConfig, SessionHandle, StatsExtra};
use sill_proto::{PadState, ParameterSets, StreamSource};
use sill_ui_state::conntest::{copy_text, TestView};
use sill_ui_state::files::FilesView;
use sill_ui_state::{Clip, ConnState, Controller, Effect, MacRow, Model, PairingView, Prefs, UiIntent};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{mpsc, watch};

/// The port a typed address gets when it names none (the Mac's remote door).
pub const DEFAULT_PORT: u16 = 7455;

/// What the hub needs to dial, pair, browse and reconnect. Without one the session just runs.
pub struct Link {
    pub identity: Identity,
    pub device: String,
    pub saved: SavedMacs,
    pub browser: Option<Arc<dyn Browser>>,
    pub dial: DialConfig,
    pub session_config: SessionConfig,
    /// PBKDF2 rounds for a typed code (tests lower it).
    pub pair_rounds: Option<u32>,
    /// The saved Mac the starting session belongs to.
    pub current: Option<String>,
    /// Where this computer's switches are kept.
    pub prefs: Option<std::path::PathBuf>,
    /// Where files from the Mac go, and recordings.
    pub files: std::path::PathBuf,
    /// The Sill Folder; what a sync removes goes beside it.
    pub sync_folder: std::path::PathBuf,
    pub recordings: std::path::PathBuf,
}

pub struct Control {
    pub session: Option<Session>,
    pub cmds: UnboundedReceiver<AppCommand>,
    pub notes: UnboundedReceiver<DecodeNote>,
    pub decode: Sender<DecodeMsg>,
    pub stats: Arc<Mutex<StatsCollector>>,
    pub ui: UiSink,
    pub clock: Instant,
    /// The session is away from home (a VPN or the internet): 60 fps at most.
    pub remote: bool,
    pub link: Option<Link>,
    /// The local clipboard; `None` leaves the clipboard unshared.
    pub clipboard: Option<Box<dyn crate::clipboard::ClipboardBackend>>,
    pub devices: Devices,
}

#[allow(clippy::large_enum_variant)] // a few at a time, never stored
enum Job {
    Line(String),
    Reconnected(ReconnectEnd),
    Dialed(Result<(Session, String, Option<String>), String>),
    Paired(Result<SavedMac, PairError>),
    ClipboardLook(Option<Clip>),
    Files(FilesView),
    /// The dialog's choice.
    Chosen(Vec<std::path::PathBuf>),
    Recorded(Result<Vec<std::path::PathBuf>, String>),
    Test(TestView),
}

struct Rc {
    row_tx: watch::Sender<Option<Vec<(String, u16)>>>,
    fg_tx: watch::Sender<bool>,
    tap_tx: mpsc::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

struct Hub {
    ui: UiSink,
    clock: Instant,
    remote: bool,
    decode: Sender<DecodeMsg>,
    stats: Arc<Mutex<StatsCollector>>,
    handle: Option<SessionHandle>,
    mac_fp: Option<Fingerprint>,
    ctl: Controller,
    viewport: ViewportSender,
    recovery: KeyframeRecovery,
    feed: PointerFeed,
    last_panel: Option<(Panel, Option<f64>)>,
    active: bool,
    streaming: bool,
    got_frames: bool,
    conn: ConnState,
    pairing: PairingView,
    link: Option<Link>,
    rows: RowTable,
    current: Option<String>,
    label: String,
    rc: Option<Rc>,
    jobs: UnboundedSender<Job>,
    clip: Option<crate::clipboard::ClipboardWorker>,
    last_look: f64,
    files: FilesWorker,
    files_view: FilesView,
    files_host: Host,
    /// gilrs's controllers and the slots they have.
    pads: std::collections::HashMap<usize, u8>,
    sets: Option<ParameterSets>,
    /// The recording, since when, and when a keyframe was last asked for it.
    recording: Option<(Recording, f64, f64)>,
    /// The window is out of sight. The Mac may then stop its picture, but not while that is recorded.
    hidden: bool,
    /// A line of the hub's own, until a time.
    notice: Option<(String, f64)>,
    sound: SoundWorker,
    sound_trouble: Option<String>,
    sharing: Sharing,
    camera_second: (f64, Option<(i64, i64, i64)>),
    test: Option<Tester>,
    test_view: TestView,
    dirty: bool,
}

/// Seconds since 1970 as "2026-12-26 09:30 UTC".
fn utc(at: f64) -> String {
    let s = at.max(0.0) as i64;
    let (days, s) = (s / 86_400, s % 86_400);
    // The Gregorian calendar in eras of 400 years, each year begun in March.
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + z.div_euclid(146_097) * 400 + (m <= 2) as i64;
    format!("{y}-{m:02}-{d:02} {:02}:{:02} UTC", s / 3600, s % 3600 / 60)
}

pub fn options(link: &Link, pin: PinMode, prefs: &Prefs) -> ConnectOptions {
    let o = crate::client::connect_options(link.identity.clone(), &link.device, pin, link.session_config.clone());
    ConnectOptions { desktop_start: prefs.start_on_virtual, ..o }
}

fn row_addrs(r: &Row) -> Vec<(String, u16)> {
    r.addrs.iter().map(|a| (a.to_string(), r.port)).collect()
}

pub async fn run(mut c: Control) {
    let (jobs_tx, mut jobs) = unbounded_channel::<Job>();
    let (browser_tx, mut browser_rx) = unbounded_channel::<BrowserEvent>();
    if let Some(b) = c.link.as_ref().and_then(|l| l.browser.clone()) {
        tokio::spawn(sill_discovery::run_browser(b, browser_tx.clone(), |d| Box::pin(tokio::time::sleep(d))));
    }
    let current = c.link.as_mut().and_then(|l| l.current.take());
    let prefs = c.link.as_ref().and_then(|l| l.prefs.as_deref()).map(Prefs::load).unwrap_or_default();
    let folder = c.link.as_ref().map_or_else(crate::files::default_folder, |l| l.files.clone());
    let sync_folder = c.link.as_ref().map(|l| l.sync_folder.clone());
    let files_tx = jobs_tx.clone();
    let files = FilesWorker::spawn(folder, sync_folder, move |v| {
        let _ = files_tx.send(Job::Files(v));
    });
    let mut hub = Hub {
        ui: c.ui.clone(),
        clock: c.clock,
        remote: c.remote,
        decode: c.decode.clone(),
        stats: c.stats.clone(),
        handle: None,
        mac_fp: None,
        ctl: Controller::with_prefs(prefs),
        viewport: ViewportSender::new(),
        recovery: KeyframeRecovery::new(),
        feed: PointerFeed::new(),
        last_panel: None,
        active: true,
        streaming: false,
        got_frames: false,
        conn: ConnState::Idle,
        pairing: PairingView::default(),
        link: c.link.take(),
        rows: RowTable::default(),
        current,
        label: String::new(),
        rc: None,
        jobs: jobs_tx.clone(),
        clip: c.clipboard.take().map(|b| {
            let tx = jobs_tx;
            crate::clipboard::ClipboardWorker::spawn(b, move |t| {
                let _ = tx.send(Job::ClipboardLook(t));
            })
        }),
        last_look: 0.0,
        files,
        files_view: FilesView::default(),
        files_host: Host::default(),
        pads: Default::default(),
        sets: None,
        recording: None,
        hidden: false,
        sound: SoundWorker::spawn(c.devices.sound.clone()),
        sound_trouble: None,
        sharing: Sharing::new(c.devices),
        camera_second: (0.0, None),
        test: None,
        test_view: TestView::default(),
        notice: None,
        dirty: true,
    };
    hub.sound.mute(hub.ctl.prefs.mute_sound);
    hub.test_view.report = hub.test_file().and_then(|p| std::fs::read(p).ok()).and_then(|b| sill_proto::decode_json(&b));
    let mut session = c.session.take();
    if let Some(s) = &session {
        hub.install(s, "Mac".into());
    }
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    hub.publish();
    loop {
        let ev = async {
            match session.as_mut() {
                Some(s) => s.events.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            ev = ev => {
                match ev {
                    Some(ev) => { if hub.on_event(ev) { session = None; } }
                    None => { session = None; hub.handle = None; }
                }
            }
            cmd = c.cmds.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    AppCommand::Quit => {
                        if let Some(h) = &hub.handle { h.close(); }
                        break;
                    }
                    other => hub.on_cmd(other),
                }
            }
            note = c.notes.recv() => {
                let now = hub.now();
                match note {
                    Some(DecodeNote::Interrupted(why)) => { if std::env::var_os("SILL_DEBUG").is_some() { eprintln!("interrupted: {why}"); } hub.recovery.interrupted(now) }
                    Some(DecodeNote::PictureBack) => hub.recovery.picture_back(now, hub.active),
                    None => {}
                }
            }
            job = jobs.recv() => {
                if let Some(job) = job {
                    if let Some(s) = hub.on_job(job) { session = Some(s); }
                }
            }
            b = browser_rx.recv() => {
                if let Some(b) = b { hub.on_browser(b); }
            }
            _ = tick.tick() => hub.on_tick(),
        }
        if hub.dirty {
            hub.publish();
        }
    }
    if let Some(h) = &hub.handle {
        h.close();
    }
    if let Some(rc) = hub.rc.take() {
        rc.task.abort();
    }
}

impl Hub {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn send(&self, cmd: Command) -> bool {
        self.handle.as_ref().is_some_and(|h| h.send(cmd))
    }

    /// A session is up: forget the last one's state and start this one's.
    fn install(&mut self, s: &Session, label: String) {
        let now = self.now();
        self.handle = Some(s.handle.clone());
        self.mac_fp = Some(s.mac_fingerprint);
        self.ctl.session_started(s.handle.proven());
        self.ctl.clip.set_away(self.remote);
        self.files.send(FileMsg::Session(Some(s.handle.clone())));
        self.files_host = Host::default();
        self.sets = None;
        self.sound.session();
        self.sharing.stop();
        self.test = None;
        self.viewport = ViewportSender::new();
        if let Some((p, hz)) = self.last_panel {
            self.viewport.set(now, p, hz, self.remote, None);
        }
        self.recovery = KeyframeRecovery::new();
        self.feed = PointerFeed::new();
        self.streaming = false;
        self.got_frames = false;
        self.label = label;
        self.conn = ConnState::Connected;
        if let Some(rc) = self.rc.take() {
            rc.task.abort();
        }
        if let (Some(link), Some(id)) = (self.link.as_mut(), self.current.clone()) {
            if let Some(m) = link.saved.get_mut(&id) {
                m.last_connected_at = Some(wall());
                let _ = link.saved.save();
            }
        }
        self.dirty = true;
    }

    /// One session event; `true` when the session is over.
    fn on_event(&mut self, ev: Event) -> bool {
        let now = self.now();
        match ev {
            Event::WindowList(l) => {
                self.streaming = l.active != StreamSource::None || self.got_frames;
                self.ctl.set_worst_rtt(self.stats.lock().unwrap().snapshot(now).rtt_ms.map(|(_, max)| max as f64 / 1000.0));
                let effects = self.ctl.on_window_list(now, &l);
                self.apply(effects);
                self.tell_files();
                (self.ui)(UiEvent::WindowList(l));
                self.dirty = true;
            }
            Event::HostSettings(s) => {
                let effects = self.ctl.on_settings(now, &s);
                self.apply(effects);
                self.dirty = true;
            }
            Event::Thumbnail { window_id, jpeg } => {
                self.ctl.on_thumbnail(window_id, &jpeg);
                self.dirty = true;
            }
            Event::AppIcon { bundle_id, png } => {
                self.ctl.on_icon(&bundle_id, &png);
                self.dirty = true;
            }
            Event::AppList(apps) => {
                self.ctl.on_apps(apps);
                self.dirty = true;
            }
            Event::MacInfo(check) => {
                if let (Some(link), Some(id), Some(fp)) = (self.link.as_mut(), self.current.clone(), self.mac_fp) {
                    if let Some(m) = link.saved.get_mut(&id) {
                        if m.apply_mac_info(&check, &fp) {
                            let _ = link.saved.save();
                        }
                    }
                }
            }
            Event::ParameterSets(ps) => {
                if let Some((r, ..)) = &self.recording {
                    r.params(&ps);
                }
                self.sets = Some(ps.clone());
                let _ = self.decode.send(DecodeMsg::Params(ps));
            }
            Event::Frame { timestamp, is_keyframe, payload } => {
                self.got_frames = true;
                self.streaming = true;
                self.sound.frame(timestamp);
                self.ctl.on_frame(is_keyframe);
                if let Some((r, ..)) = &mut self.recording {
                    r.frame(&payload, timestamp, is_keyframe);
                }
                let _ = self.decode.send(DecodeMsg::Frame { payload, timestamp, keyframe: is_keyframe });
            }
            Event::CursorShape(s) => (self.ui)(UiEvent::Cursor(decode_cursor(&s))),
            Event::MacPointer(p) => {
                // A report built before the host read this device's latest input is stale.
                if let Some(pos) = self.feed.accept(&p) {
                    (self.ui)(UiEvent::Pointer(pos));
                }
            }
            Event::Clipboard(c) => {
                let effects = self.ctl.on_clipboard(&c);
                self.apply(effects);
            }
            Event::MacMenu(m) => {
                if self.ctl.on_menu(&m) {
                    self.dirty = true;
                }
            }
            Event::MacStats(s) => {
                self.ctl.on_mac_stats(s);
                self.dirty = true;
            }
            Event::AppDates(d) => {
                self.ctl.on_app_dates(d);
                self.dirty = true;
            }
            Event::PadStatus(s) => {
                self.ctl.on_pad_status(s);
                self.dirty = true;
            }
            Event::FileTransfer(t) => self.files.send(FileMsg::Transfer(t)),
            Event::FileChunk(c) => self.files.send(FileMsg::Chunk(c)),
            Event::Audio { message, stamp, came } => self.sound.audio(message, stamp, came),
            Event::CameraDemand(d) => {
                self.ctl.on_camera_demand(d);
                self.sharing.demand(d);
                self.share();
            }
            Event::Pong(rtt) => self.stats.lock().unwrap().record_rtt(now, rtt * 1000.0),
            Event::Goodbye(g) => {
                if let (Some(link), Some(id)) = (self.link.as_mut(), self.current.clone()) {
                    if let Some(m) = link.saved.get_mut(&id) {
                        if m.apply_goodbye(&g).is_some() {
                            let _ = link.saved.save();
                        }
                    }
                }
                self.dirty = true;
            }
            Event::Closed(reason) => {
                self.on_closed(reason);
                return true;
            }
            Event::Unknown(_) => {}
        }
        false
    }

    fn on_closed(&mut self, reason: CloseReason) {
        let now = self.now();
        let words = close_text(&reason, &self.label);
        (self.ui)(UiEvent::Closed(words.clone()));
        self.handle = None;
        self.ctl.session_ended();
        self.files.send(FileMsg::Session(None));
        self.sound.session();
        self.sharing.stop();
        self.test = None;
        self.recording = None; // its thread closes the file and says so
        let mut again = false;
        let mac = self.current.clone().and_then(|id| self.link.as_ref().and_then(|l| l.saved.get(&id).cloned()));
        match mac {
            Some(m) if reason.reconnects() && m.can_connect() => {
                again = true;
                let mut sup = Supervisor::new(&m.name);
                sup.session_ended(now, &reason);
                self.conn = ConnState::Reconnecting(sup.line().unwrap_or_else(|| format!("Reconnecting to {}\u{2026}", m.name)));
                self.start_reconnect(sup, m);
            }
            _ if reason == CloseReason::Local => {
                self.conn = ConnState::Idle;
                self.current = None;
            }
            _ => self.conn = ConnState::Ended(words),
        }
        if !again {
            self.ctl.sharing_off();
        }
        self.dirty = true;
    }

    fn start_reconnect(&mut self, sup: Supervisor, mac: SavedMac) {
        let Some(link) = self.link.as_ref() else { return };
        let (row_tx, row) = watch::channel(self.row_for(&mac));
        let (fg_tx, foreground) = watch::channel(self.active);
        let (tap_tx, taps) = mpsc::channel(4);
        let (lines_tx, mut lines) = unbounded_channel::<String>();
        let jobs = self.jobs.clone();
        let jobs2 = self.jobs.clone();
        tokio::spawn(async move {
            while let Some(l) = lines.recv().await {
                if jobs2.send(Job::Line(l)).is_err() {
                    return;
                }
            }
        });
        let (identity, device, cfg, scfg) = (link.identity.clone(), link.device.clone(), link.dial.clone(), link.session_config.clone());
        let start = self.ctl.prefs.start_on_virtual;
        let task = tokio::spawn(async move {
            let inp = ReconnectInputs { row, foreground, taps, lines: lines_tx };
            let end = reconnect(sup, inp, move |addrs| {
                let (mac, cfg) = (mac.clone(), cfg.clone());
                let opts = crate::client::connect_options(identity.clone(), &device, PinMode::TrustOnFirstUse, scfg.clone());
                let opts = ConnectOptions { desktop_start: start, ..opts };
                async move { connect_saved(&mac, &addrs, opts, &cfg).await }
            })
            .await;
            let _ = jobs.send(Job::Reconnected(end));
        });
        self.rc = Some(Rc { row_tx, fg_tx, tap_tx, task });
    }

    /// The listed row of `mac`, as the ladder wants it: its dialable addresses, `None` while not listed.
    fn row_for(&self, mac: &SavedMac) -> Option<Vec<(String, u16)>> {
        let link = self.link.as_ref()?;
        self.rows.rows().iter().find(|r| reconnect_matches(mac, r, &link.saved.macs)).map(|r| dial_hosts_for(r, mac))
    }

    fn refresh_row(&mut self) {
        let Some(id) = self.current.clone() else { return };
        let Some(mac) = self.link.as_ref().and_then(|l| l.saved.get(&id).cloned()) else { return };
        let row = self.row_for(&mac);
        if let Some(rc) = &self.rc {
            rc.row_tx.send_if_modified(|cur| {
                if *cur != row {
                    *cur = row.clone();
                    true
                } else {
                    false
                }
            });
        }
    }

    fn on_browser(&mut self, e: BrowserEvent) {
        self.rows.apply(&e);
        self.refresh_row();
        self.dirty = true;
    }

    fn on_tick(&mut self) {
        let now = self.now();
        if self.notice.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.notice = None;
            self.dirty = true;
        }
        if self.handle.is_none() {
            return;
        }
        let s = self.stats.lock().unwrap().snapshot(now);
        self.ctl.set_worst_rtt(s.rtt_ms.map(|(_, max)| max as f64 / 1000.0));
        let before = self.ctl.next_deadline();
        let effects = self.ctl.tick(now);
        self.apply(effects);
        if before.is_some_and(|t| t <= now) {
            self.dirty = true;
        }
        if self.ctl.clip.looking() && now - self.last_look >= sill_ui_state::clipboard::LOOK_INTERVAL {
            self.last_look = now;
            if let Some(w) = &self.clip {
                w.look(self.ctl.clip.image_cap());
            }
        }
        if let Some(v) = self.viewport.poll(now) {
            self.send(Command::Viewport(v));
        }
        if let Some(h) = &self.handle {
            let screen_hz = self.last_panel.and_then(|(_, hz)| hz).map(|h| h.round() as i64);
            let sound = self.sound.status();
            let camera = self.camera_second.1;
            h.set_stats_extra(StatsExtra {
                recording: self.recording.is_some(),
                shown: Some(s.presented_fps),
                screen_hz,
                overtaken: Some(s.dropped_per_s),
                audio_behind_ms: sound.second.map(|s| s.0),
                audio_late: sound.second.map(|s| s.1),
                camera_fps: camera.map(|c| c.0),
                camera_kbps: camera.map(|c| c.1),
                camera_dropped: camera.map(|c| c.2),
            });
            let hz = self.last_panel.and_then(|(_, hz)| hz).unwrap_or(60.0);
            self.sound.link(s.rtt_ms.map_or(0.0, |(m, _)| m as f64 / 1000.0), self.remote, hz, s.presented_fps as f64);
            self.dirty |= sound.trouble != self.sound_trouble;
            self.sound_trouble = sound.trouble;
        }
        self.share_tick(now);
        self.recording_tick(now);
        let worst = s.rtt_ms.map(|(_, max)| max);
        if self.recovery.consider(now, self.active, self.streaming, recovery::answer_wait(worst)) == Decision::AskNow {
            self.send(Command::RequestKeyframe);
        }
    }

    /// Capture what the controller says is wanted now.
    fn share(&mut self) {
        let Some(h) = self.handle.clone() else { return };
        self.sharing.microphone(self.ctl.microphone_records(), &h);
        self.sharing.camera(self.ctl.camera_captures(), self.ctl.prefs.mirror_camera, self.remote, &h);
    }

    fn share_tick(&mut self, now: f64) {
        let (mic, cam) = self.sharing.trouble();
        let effects = self.ctl.sharing_trouble(mic, cam);
        if !effects.is_empty() {
            self.apply(effects);
        }
        if now - self.camera_second.0 >= 1.0 {
            self.camera_second = (now, self.sharing.take_second());
        }
        self.share();
    }

    /// A recording begins on a keyframe: ask until one comes. Its clock shows by the second.
    fn recording_tick(&mut self, now: f64) {
        let Some((r, since, asked)) = &mut self.recording else { return };
        let ask = r.waiting && now - *asked > 2.1;
        if ask {
            *asked = now;
        }
        self.dirty |= ((now - *since) as u64) != ((now - 0.02 - *since).max(0.0) as u64);
        if ask {
            self.send(Command::RequestKeyframe);
        }
    }

    fn say(&mut self, text: String) {
        self.notice = Some((text, self.now() + sill_ui_state::controller::NOTICE_SECS));
        self.dirty = true;
    }

    fn mac_name(&self) -> String {
        let name = self.ctl.switcher.mac_name.clone();
        if name.is_empty() { self.label.clone() } else { name }
    }

    /// What the files thread needs of the window list and the switches, when it changed.
    fn tell_files(&mut self) {
        let list = self.ctl.switcher.list.as_ref();
        let h = Host {
            mac: self.mac_name(),
            files: list.and_then(|l| l.files),
            locked: self.ctl.switcher.locked.is_some(),
            away: self.remote,
            ask_before: self.ctl.prefs.ask_before_files,
            sync_on: self.ctl.prefs.sync_folder,
            sync: list.and_then(|l| l.sync),
            paired: self.ctl.ledger.host().and_then(|h| h.session_paired),
        };
        if h != self.files_host {
            self.files_host = h.clone();
            self.files.send(FileMsg::Host(h));
        }
    }

    fn on_pad(&mut self, p: PadInput) {
        match p {
            PadInput::Attached { id, name } => {
                if !self.pads.contains_key(&id) {
                    if let Some(slot) = self.ctl.pads.attach(&name) {
                        self.pads.insert(id, slot);
                    }
                }
                self.dirty = true;
            }
            PadInput::Detached { id } => {
                if let Some(slot) = self.pads.remove(&id) {
                    self.ctl.pads.detach(slot);
                }
                self.dirty = true;
            }
            PadInput::State { id, state } => {
                if let Some(slot) = self.pads.get(&id) {
                    self.ctl.pads.read(PadState { slot: *slot, ..state });
                }
            }
        }
        let effects = self.ctl.poll_pads(self.now());
        self.send_all(effects);
    }

    /// Effects that change nothing the window shows.
    fn send_all(&self, effects: Vec<Effect>) {
        for e in effects {
            if let Effect::Send(cmd) = e {
                self.send(cmd);
            }
        }
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Send(cmd) => {
                    self.send(cmd);
                }
                Effect::Hub(i) => self.hub_intent(i),
                Effect::SavePrefs => {
                    self.sound.mute(self.ctl.prefs.mute_sound);
                    if let Some(Err(e)) = self.link.as_ref().and_then(|l| l.prefs.as_ref()).map(|p| self.ctl.prefs.save(p)) {
                        eprintln!("sill: preferences: {e}");
                    }
                    self.tell_files();
                }
                Effect::WriteClipboard(t) => {
                    if let Some(w) = &self.clip {
                        w.write(t);
                    }
                }
            }
        }
        self.dirty = true;
    }

    fn on_cmd(&mut self, cmd: AppCommand) {
        let now = self.now();
        match cmd {
            AppCommand::Panel { panel: p, refresh_hz } => {
                self.last_panel = Some((p, refresh_hz));
                self.viewport.set(now, p, refresh_hz, self.remote, None);
            }
            AppCommand::Active(a) => {
                if self.active && !a {
                    self.recovery.left_foreground();
                }
                self.active = a;
                if let Some(rc) = &self.rc {
                    let _ = rc.fg_tx.send(a);
                }
                let effects = self.ctl.set_active(now, a);
                self.send_all(effects);
            }
            AppCommand::Session(cmd) => {
                let is_input = matches!(cmd, Command::Input(_));
                if self.send(cmd) && is_input {
                    self.feed.input_sent();
                    self.files.input_sent();
                }
            }
            AppCommand::Intent(i) => {
                if let UiIntent::Hidden(h) = i {
                    self.hidden = h;
                    self.tell_hidden();
                    return;
                }
                if matches!(i, UiIntent::ShareMicrophone(true) | UiIntent::ShareCamera(true)) {
                    self.sharing.retry();
                }
                let effects = self.ctl.intent(now, i);
                self.apply(effects);
            }
            AppCommand::Pad(p) => self.on_pad(p),
            AppCommand::Quit => {}
        }
    }

    fn model(&self) -> Model {
        let mut m = self.ctl.model();
        m.conn = self.conn.clone();
        if self.handle.is_none() {
            m.mac_name = self.label.clone();
        }
        m.macs = self.mac_rows();
        m.pairing = self.pairing.clone();
        m.files = self.files_view.clone();
        m.sync = self.files_view.sync.clone();
        m.test = self.test_view.clone();
        m.away = self.remote;
        m.sound_trouble = self.sound_trouble.clone();
        m.recording = self.recording.as_ref().map(|(_, since, _)| self.now() - since);
        if let Some((line, _)) = &self.notice {
            m.notice = Some(line.clone());
        }
        m
    }

    fn publish(&mut self) {
        self.dirty = false;
        (self.ui)(UiEvent::Model(Box::new(self.model())));
    }

    fn mac_rows(&self) -> Vec<MacRow> {
        let Some(link) = &self.link else { return vec![] };
        let saved = &link.saved.macs;
        let mut out: Vec<MacRow> = vec![];
        let mut shown: Vec<String> = vec![];
        for row in self.rows.rows() {
            let class = classify(&row, saved);
            let address = row.addrs.first().map(|a| format!("{a}:{}", row.port));
            let (key, is_saved) = match &class {
                RowClass::Paired { mac_id, .. } => (mac_id.clone(), true),
                RowClass::NotPaired { was_saved: Some(id), .. } => (id.clone(), false),
                _ => (row.name.clone(), false),
            };
            shown.push(key.clone());
            out.push(MacRow {
                key,
                address,
                open_door: class == RowClass::OpenDoor,
                name: row.name.clone(),
                word: class.word().into(),
                saved: is_saved,
                listed: true,
                dialable: class.dialable(),
                needs_pairing: matches!(class, RowClass::NotPaired { .. }),
                version: row.version.clone(),
            });
        }
        for m in saved {
            if shown.contains(&m.mac_id) {
                continue;
            }
            let (word, needs_pairing) = match m.standing {
                sill_net::Standing::Paired => ("Paired", false),
                sill_net::Standing::Revoked => ("Removed this computer. Pair it again.", true),
                sill_net::Standing::NeedsPairing => ("Asks to pair. Pair it again.", true),
            };
            out.push(MacRow {
                key: m.mac_id.clone(),
                address: m.dial_order(None).first().map(|a| format!("{}:{}", a.host, a.port)),
                open_door: false,
                name: m.name.clone(),
                word: word.into(),
                saved: true,
                listed: false,
                dialable: !needs_pairing,
                needs_pairing,
                version: None,
            });
        }
        out
    }

    // ------------------------------------------------------------------ connecting and pairing

    fn hub_intent(&mut self, i: UiIntent) {
        match i {
            UiIntent::Retry => {
                if let Some(rc) = &self.rc {
                    let _ = rc.tap_tx.try_send(());
                }
            }
            UiIntent::Disconnect => {
                if let Some(h) = &self.handle {
                    h.close();
                } else if let Some(rc) = self.rc.take() {
                    rc.task.abort();
                    self.conn = ConnState::Idle;
                    self.current = None;
                }
            }
            UiIntent::DismissPairing => self.pairing = PairingView::default(),
            UiIntent::ForgetMac(id) => {
                if let Some(link) = self.link.as_mut() {
                    link.saved.remove(&id);
                    let _ = link.saved.save();
                }
            }
            UiIntent::ConnectMac(key) => self.connect_mac(&key),
            UiIntent::ConnectAddress(text) => self.connect_address(&text),
            UiIntent::PairLink(text) => self.pair_link(&text),
            UiIntent::PairCode { address, code } => self.pair_code(&address, &code),
            UiIntent::SendFiles(paths) => self.files.send(FileMsg::Send(paths)),
            UiIntent::ChooseFiles => {
                let (jobs, title) = (self.jobs.clone(), format!("Send Files to {}", self.mac_name()));
                tokio::spawn(async move {
                    let chosen = rfd::AsyncFileDialog::new().set_title(title).pick_files().await.unwrap_or_default();
                    let _ = jobs.send(Job::Chosen(chosen.iter().map(|f| f.path().to_path_buf()).collect()));
                });
            }
            UiIntent::GetFiles => self.files.send(FileMsg::Get),
            UiIntent::AnswerFiles(yes) => self.files.send(FileMsg::Answer(yes)),
            UiIntent::CancelFiles => self.files.send(FileMsg::Cancel),
            UiIntent::Record(false) => {
                self.recording = None;
                self.tell_hidden();
            }
            UiIntent::Record(true) => self.record(),
            UiIntent::ConnectionTest(false) => self.test = None,
            UiIntent::ConnectionTest(true) => self.connection_test(),
            UiIntent::CopyTest => {
                if let (Some(w), Some(r)) = (&self.clip, &self.test_view.report) {
                    w.write(Clip::Text(copy_text(r, &utc(r.at))));
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    /// Where the last test is kept.
    fn test_file(&self) -> Option<std::path::PathBuf> {
        Some(self.link.as_ref()?.prefs.as_ref()?.with_file_name("connection-test.json"))
    }

    fn connection_test(&mut self) {
        let Some(handle) = self.handle.clone().filter(|_| self.test_view.live.is_none()) else { return };
        let shown = self.stats.lock().unwrap().snapshot(self.now()).total_presented > 0;
        let jobs = self.jobs.clone();
        let setup = Setup {
            handle,
            away: self.remote,
            takes: self.ctl.switcher.list.as_ref().and_then(|l| l.connection_test).unwrap_or(0) >= 1,
            stream: self.ctl.ledger.host().and_then(|h| h.stream.clone()),
            stats: self.stats.clone(),
            clock: self.clock,
            shows: shown && !self.hidden,
        };
        self.test = Some(Tester::start(setup, move |v| {
            let _ = jobs.send(Job::Test(v));
        }));
    }

    fn tell_hidden(&mut self) {
        let hidden = self.hidden && self.recording.is_none();
        let effects = self.ctl.intent(self.now(), UiIntent::Hidden(hidden));
        self.apply(effects);
    }

    fn record(&mut self) {
        if self.handle.is_none() || self.recording.is_some() {
            return;
        }
        let folder = self.link.as_ref().map_or_else(crate::record::default_folder, |l| l.recordings.clone());
        let jobs = self.jobs.clone();
        let r = Recording::start(folder, &self.mac_name(), self.sets.clone(), move |files| {
            let _ = jobs.send(Job::Recorded(files));
        });
        let now = self.now();
        self.recording = Some((r, now, now));
        self.tell_hidden();
        self.send(Command::RequestKeyframe);
    }

    fn spawn_dial<F>(&mut self, label: String, mac_id: Option<String>, f: F)
    where
        F: std::future::Future<Output = ConnectOutcome> + Send + 'static,
    {
        self.conn = ConnState::Connecting(format!("Connecting to {label}\u{2026}"));
        let jobs = self.jobs.clone();
        tokio::spawn(async move {
            let r = match f.await {
                ConnectOutcome::Connected { session, .. } => Ok((session, label, mac_id)),
                other => Err(other.words(&label).unwrap_or_else(|| format!("{other:?}"))),
            };
            let _ = jobs.send(Job::Dialed(r));
        });
    }

    fn connect_mac(&mut self, key: &str) {
        if self.handle.is_some() {
            return;
        }
        let Some(link) = self.link.as_ref() else { return };
        if let Some(mac) = link.saved.get(key).cloned() {
            let discovered = self.rows.rows().iter().find(|r| reconnect_matches(&mac, r, &link.saved.macs)).map(|r| dial_hosts_for(r, &mac)).unwrap_or_default();
            let (opts, cfg) = (options(link, PinMode::TrustOnFirstUse, &self.ctl.prefs), link.dial.clone());
            let (name, id) = (mac.name.clone(), mac.mac_id.clone());
            self.spawn_dial(name, Some(id), async move { connect_saved(&mac, &discovered, opts, &cfg).await });
            return;
        }
        // A listed open door that is not saved: any key will do.
        if let Some(row) = self.rows.get(key).cloned() {
            if let (RowClass::OpenDoor, Some(addr)) = (classify(&row, &link.saved.macs), row_addrs(&row).first().cloned()) {
                self.dial_address(&row.name, addr.0, addr.1);
            }
        }
    }

    fn connect_address(&mut self, text: &str) {
        if self.handle.is_some() {
            return;
        }
        match sill_net::addr::parse(text) {
            Ok(a) => {
                let port = a.port.unwrap_or(DEFAULT_PORT);
                self.dial_address(&a.host.clone(), a.host, port);
            }
            Err(_) => self.conn = ConnState::Ended("That doesn\u{2019}t look like an address. Try 100.101.102.103 or mac.example.net.".into()),
        }
    }

    /// Dial `host:port`: a saved Mac with that address pinned, anything else trust-on-first-use (which an
    /// open door admits and a door that asks devices to pair refuses).
    fn dial_address(&mut self, label: &str, host: String, port: u16) {
        let Some(link) = self.link.as_ref() else { return };
        let saved = link.saved.macs.iter().find(|m| m.addresses.iter().any(|a| a.host == host && a.port == port)).cloned();
        let (opts, cfg) = (options(link, PinMode::TrustOnFirstUse, &self.ctl.prefs), link.dial.clone());
        match saved {
            Some(mac) => {
                let (name, id) = (mac.name.clone(), mac.mac_id.clone());
                self.spawn_dial(name, Some(id), async move { connect_saved(&mac, &[], opts, &cfg).await });
            }
            None => self.spawn_dial(label.to_string(), None, async move { connect_by_address(&host, port, PinMode::TrustOnFirstUse, opts, &cfg).await }),
        }
    }

    fn pair_options(&self) -> Option<PairOptions> {
        let link = self.link.as_ref()?;
        let mut o = PairOptions::new(link.identity.clone(), &link.device);
        if let Some(r) = link.pair_rounds {
            o.rounds = r;
        }
        Some(o)
    }

    fn pair_link(&mut self, text: &str) {
        let Some(opts) = self.pair_options() else { return };
        let link = match PairLink::parse(text) {
            Ok(l) => l,
            Err(f) => {
                self.pairing = PairingView { busy: false, error: Some(f.text().into()), done: None };
                return;
            }
        };
        self.pairing = PairingView { busy: true, error: None, done: None };
        let jobs = self.jobs.clone();
        tokio::spawn(async move {
            let _ = jobs.send(Job::Paired(pair_with_link(&link, &opts).await));
        });
    }

    fn pair_code(&mut self, address: &str, code: &str) {
        let Some(opts) = self.pair_options() else { return };
        let a = match sill_net::addr::parse(address) {
            Ok(a) => a,
            Err(_) => {
                self.pairing = PairingView { busy: false, error: Some(PairError::NoAddress.text("the Mac")), done: None };
                return;
            }
        };
        self.pairing = PairingView { busy: true, error: None, done: None };
        let (code, jobs) = (code.to_string(), self.jobs.clone());
        let port = a.port.unwrap_or(DEFAULT_PORT);
        tokio::spawn(async move {
            let _ = jobs.send(Job::Paired(pair_with_code(&code, &a.host, port, None, &opts).await));
        });
    }

    fn on_job(&mut self, job: Job) -> Option<Session> {
        match job {
            Job::Files(v) => {
                self.files_view = v;
                self.dirty = true;
                None
            }
            Job::Chosen(paths) => {
                if !paths.is_empty() {
                    self.files.send(FileMsg::Send(paths));
                }
                None
            }
            Job::Recorded(r) => {
                // A new one may have begun since; this one ended by itself only if it failed.
                if r.is_err() {
                    self.recording = None;
                }
                self.tell_hidden();
                self.say(match r {
                    Ok(files) => match files.as_slice() {
                        [] => "Nothing was recorded: no picture came.".into(),
                        [one] => format!("Saved the recording: {}", one.display()),
                        [first, ..] => format!("Saved the recording in {} files, the first {}", files.len(), first.display()),
                    },
                    Err(e) => format!("The recording couldn\u{2019}t be saved: {e}"),
                });
                None
            }
            Job::ClipboardLook(t) => {
                if self.handle.is_some() {
                    let now = self.now();
                    let effects = self.ctl.on_local_clipboard(now, t);
                    self.apply(effects);
                }
                None
            }
            Job::Line(l) => {
                if matches!(self.conn, ConnState::Reconnecting(_)) {
                    self.conn = ConnState::Reconnecting(l);
                }
                self.dirty = true;
                None
            }
            Job::Reconnected(end) => {
                self.dirty = true;
                match end {
                    ReconnectEnd::Connected { session, .. } => {
                        let label = self.link.as_ref().zip(self.current.as_ref()).and_then(|(l, id)| l.saved.get(id)).map_or("Mac".into(), |m| m.name.clone());
                        self.rc = None;
                        self.install(&session, label);
                        Some(session)
                    }
                    ReconnectEnd::NewKey => {
                        let name = self.label.clone();
                        self.rc = None;
                        self.conn = ConnState::Ended(format!("{name} has a new key since this computer paired. Pair it again."));
                        None
                    }
                    ReconnectEnd::NotAllowed => {
                        let name = self.label.clone();
                        self.rc = None;
                        self.conn = ConnState::Ended(format!("{name} no longer takes this computer. Pair it again."));
                        None
                    }
                    ReconnectEnd::Cancelled => None,
                }
            }
            Job::Test(v) => {
                self.dirty = true;
                if let Some(r) = v.report {
                    if let Some(Err(e)) = self.test_file().map(|p| std::fs::write(p, sill_proto::encode_json(&r))) {
                        eprintln!("sill: the connection test: {e}");
                    }
                    self.test_view.report = Some(r);
                }
                self.test_view.live = v.live;
                None
            }
            Job::Dialed(r) => {
                self.dirty = true;
                match r {
                    Ok((session, label, mac_id)) => {
                        self.ctl.sharing_off();
                        self.current = mac_id;
                        self.install(&session, label);
                        Some(session)
                    }
                    Err(words) => {
                        self.conn = ConnState::Ended(words);
                        None
                    }
                }
            }
            Job::Paired(r) => {
                self.dirty = true;
                match r {
                    Ok(mac) => {
                        let (name, id) = (mac.name.clone(), mac.mac_id.clone());
                        if let Some(link) = self.link.as_mut() {
                            link.saved.upsert(mac);
                            if let Err(e) = link.saved.save() {
                                eprintln!("sill: {e}");
                            }
                        }
                        self.pairing = PairingView { busy: false, error: None, done: Some(format!("Paired with {name}.")) };
                        // Pairing done: connect, as the iOS client does.
                        self.connect_mac(&id);
                    }
                    Err(e) => self.pairing = PairingView { busy: false, error: Some(e.text("the Mac")), done: None },
                }
                None
            }
        }
    }
}

fn wall() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

pub fn close_text(r: &CloseReason, mac: &str) -> String {
    let mac = if mac.is_empty() { "The Mac" } else { mac };
    match r {
        CloseReason::Goodbye(g) => sill_net::policy::goodbye_text(g, mac, "computer"),
        CloseReason::Silent => format!("{mac} stopped answering."),
        CloseReason::Eof => format!("{mac} closed the connection."),
        CloseReason::ReadError(e) => format!("Connection lost: {e}"),
        CloseReason::Protocol(e) => format!("{mac} sent something this client cannot read: {e}"),
        CloseReason::Local => "Disconnected.".into(),
    }
}
