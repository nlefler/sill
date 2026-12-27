//! The pure controller: window intents and the host's messages in, session commands out. It owns the
//! settings ledger, the switcher model, the Desktop auto-ask and the locked-Mac cover, with time
//! injected as seconds, and publishes a [`Model`] for the window.
//!
//! Connection intents (pairing, dialing, forgetting) are the hub's: they come back as
//! [`Effect::Hub`].

use crate::auto_desktop::AutoDesktop;
use crate::clipboard::{Clip, ClipboardSync};
use crate::desktop;
use crate::gestures::GestureGate;
use crate::menus::MenuState;
use crate::ledger::{self, Ledger};
use crate::locked::{LockedMac, Shade};
use crate::model::*;
use crate::pads::{PadSend, Pads};
use crate::prefs::{AppOrder, PrefPick, Prefs};
use crate::sharing::{self, Trouble};
use crate::switcher::Switcher;
use sill_net::Command;
use sill_proto::{QUALITY_PRESETS, AppDates, AppDatesAsk, AppInfo, BringToDesktop, CameraDemand, DeviceTakes, InputEvent, MacStats, PadStatus, HostSettingsChange, HostSettingsState, StreamSource, TouchFrame, WindowCommand, WindowList};

#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // a few at a time, never stored
pub enum Effect {
    Send(Command),
    Hub(UiIntent),
    /// Put this on the local clipboard (the Mac's copy).
    WriteClipboard(Clip),
    /// This computer's switches changed: keep them.
    SavePrefs,
}

/// How long a notice ("kept its setting") stays up.
pub const NOTICE_SECS: f64 = 6.0;

/// `SettingsChoices` (HostSettings.swift): what a device may pick besides the bitrate presets.
pub const MAX_FPS_CHOICES: [i64; 3] = [30, 60, 120];
/// What a Mac that names no rates takes.
pub const FPS_BEFORE_RATES: [i64; 2] = [60, 120];
pub const CAPTURE_SCALE_CHOICES: [f64; 2] = [2.0, 1.0];

#[derive(Debug)]
pub struct Controller {
    pub switcher: Switcher,
    pub ledger: Ledger,
    auto: AutoDesktop,
    shade: Option<Shade>,
    unlocking_since: Option<f64>,
    pending_pick: Option<StreamSource>,
    notice: Option<(String, f64)>,
    paired: Option<bool>,
    worst_rtt: Option<f64>,
    pub clip: ClipboardSync,
    pub menus: MenuState,
    pub gestures: GestureGate,
    pub prefs: Prefs,
    pub pads: Pads,
    /// The session is pinned to a Mac this computer paired with.
    proven: bool,
    /// This window has the keyboard.
    active: bool,
    hidden: bool,
    /// What the Mac was last told: the window hidden, the sound muted.
    told_takes: (bool, bool),
    told_touch: bool,
    microphone: sharing::Microphone,
    camera: sharing::Camera,
    /// HDR's notice was up on this connection.
    hdr_said: bool,
    apps_open: bool,
    stats_open: bool,
    /// The Mac was asked for its stats on this connection.
    stats_asked: bool,
    mac_stats: Option<MacStats>,
    used: std::collections::HashMap<String, f64>,
    updated: std::collections::HashMap<String, f64>,
}

impl Default for Controller {
    fn default() -> Self {
        Controller {
            switcher: Switcher::default(),
            ledger: Ledger::default(),
            auto: AutoDesktop::default(),
            shade: None,
            unlocking_since: None,
            pending_pick: None,
            notice: None,
            paired: None,
            worst_rtt: None,
            clip: ClipboardSync::new(true),
            menus: MenuState::new(),
            gestures: GestureGate::default(),
            prefs: Prefs::default(),
            pads: Pads::default(),
            proven: true,
            active: true,
            hidden: false,
            told_takes: (false, false),
            told_touch: false,
            microphone: Default::default(),
            camera: Default::default(),
            hdr_said: false,
            apps_open: false,
            stats_open: false,
            stats_asked: false,
            mac_stats: None,
            used: Default::default(),
            updated: Default::default(),
        }
    }
}

impl Controller {
    pub fn new() -> Controller {
        Controller::default()
    }

    pub fn with_prefs(prefs: Prefs) -> Controller {
        let mut c = Controller { prefs, ..Controller::default() };
        c.forget_session(true);
        c
    }

    /// Everything of the last session goes (the ledger is never persisted); the person's switches, what is open in
    /// the window and the attached controllers stay.
    fn forget_session(&mut self, proven: bool) {
        let old = std::mem::take(self);
        let mut clip = ClipboardSync::new(old.prefs.share_clipboard);
        clip.set_images(0.0, old.prefs.clipboard_images);
        let mut pads = old.pads;
        pads.session_started();
        let (mut microphone, mut camera) = (old.microphone, old.camera);
        microphone.session();
        camera.session();
        *self = Controller {
            clip,
            pads,
            prefs: old.prefs,
            proven,
            active: old.active,
            hidden: old.hidden,
            apps_open: old.apps_open,
            stats_open: old.stats_open,
            microphone,
            camera,
            ..Controller::default()
        };
    }

    /// A new session. `proven`: pinned to a saved Mac's key.
    pub fn session_started(&mut self, proven: bool) {
        self.forget_session(proven);
    }

    pub fn session_ended(&mut self) {
        self.forget_session(true);
    }

    fn host(&self) -> Option<&WindowList> {
        self.switcher.list.as_ref()
    }

    fn host_takes(&self, f: impl Fn(&WindowList) -> Option<i64>) -> bool {
        self.host().and_then(f).unwrap_or(0) >= 1
    }

    /// Whether a picked window or app comes to the Desktop (kind 54).
    fn brings(&self) -> bool {
        self.prefs.bring_to_desktop && self.host_takes(|l| l.desktop_pick)
    }

    /// What the Mac is owed besides picks: whether to send the picture, its stats, the apps' dates.
    fn owed(&mut self) -> Vec<Effect> {
        let mut out = vec![];
        let takes = (self.hidden, self.prefs.mute_sound);
        if takes != self.told_takes && self.host_takes(|l| l.device_takes) {
            self.told_takes = takes;
            let sound = takes.1.then_some(false);
            out.push(Effect::Send(Command::Takes(DeviceTakes { sound, ..DeviceTakes::picture(!takes.0) })));
        }
        // The Mac makes its touchscreen for a device that asks, and only a Mac that has one is asked.
        let touch = self.prefs.native_touch && self.active && !self.hidden;
        if touch != self.told_touch && self.host().is_some_and(|l| l.native_touch.is_some()) {
            self.told_touch = touch;
            out.push(Effect::Send(Command::Touches(TouchFrame::on(touch))));
        }
        out.extend(self.share());
        if self.stats_open != self.stats_asked && self.host_takes(|l| l.stats) {
            self.stats_asked = self.stats_open;
            if !self.stats_open {
                self.mac_stats = None;
            }
            out.push(Effect::Send(Command::MacStats(self.stats_open)));
        }
        out
    }

    fn sharing_host(&self) -> sharing::Host {
        let (l, s) = (self.host(), self.ledger.host());
        sharing::Host {
            mac: self.mac().to_string(),
            listed: l.is_some(),
            locked: self.switcher.locked.is_some(),
            proven: self.proven,
            microphone: l.and_then(|l| l.microphone),
            camera: l.and_then(|l| l.camera),
            microphone_state: s.and_then(|s| s.microphone.clone()),
            camera_state: s.and_then(|s| s.camera.clone()),
        }
    }

    /// What the microphone and the camera owe the Mac.
    fn share(&mut self) -> Vec<Effect> {
        let h = self.sharing_host();
        let m = self.microphone.step(&h).map(|m| Effect::Send(Command::Microphone(m, 0.0)));
        let c = self.camera.step(&h).map(|c| Effect::Send(Command::Camera(c, 0.0, false)));
        m.into_iter().chain(c).collect()
    }

    /// Whether the microphone is recorded for the Mac now, and what the camera is captured for.
    pub fn microphone_records(&self) -> bool {
        self.microphone.records(&self.sharing_host())
    }
    pub fn camera_captures(&self) -> Option<CameraDemand> {
        self.camera.captures(&self.sharing_host())
    }

    pub fn on_camera_demand(&mut self, d: CameraDemand) {
        self.camera.demand = Some(d);
    }

    /// What the threads that read the two say of them.
    pub fn sharing_trouble(&mut self, microphone: Trouble, camera: Trouble) -> Vec<Effect> {
        if (self.microphone.trouble, self.camera.trouble) == (microphone, camera) {
            return vec![];
        }
        (self.microphone.trouble, self.camera.trouble) = (microphone, camera);
        self.share()
    }

    /// Another Mac, or none: neither is ever shared with one the person did not turn it on for.
    pub fn sharing_off(&mut self) {
        self.microphone.set(false);
        self.camera.set(false);
    }

    fn ask_dates(&self) -> Vec<Effect> {
        let of = match self.prefs.app_order {
            AppOrder::Name => return vec![],
            AppOrder::Used => AppDates::USED,
            AppOrder::Updated => AppDates::UPDATED,
        };
        if !self.apps_open || !self.host_takes(|l| l.app_dates) {
            return vec![];
        }
        vec![Effect::Send(Command::AppDates(AppDatesAsk { of: of.into() }))]
    }

    pub fn on_app_dates(&mut self, d: AppDates) {
        if d.of == AppDates::USED {
            self.used = d.dates;
        } else {
            self.updated = d.dates;
        }
    }

    pub fn on_mac_stats(&mut self, s: MacStats) {
        if self.stats_open {
            self.mac_stats = Some(s);
        }
    }

    pub fn on_pad_status(&mut self, s: PadStatus) {
        self.pads.status = Some(s);
    }

    /// This window has the keyboard, or lost it: controllers play only while it does.
    pub fn set_active(&mut self, now: f64, active: bool) -> Vec<Effect> {
        self.active = active;
        let mut out = self.owed();
        out.extend(self.poll_pads(now));
        out
    }

    /// What the controllers owe the Mac: call after each reading, so nothing waits for a tick.
    pub fn poll_pads(&mut self, now: f64) -> Vec<Effect> {
        let Some(host) = self.host().map(|l| l.gamepads) else { return vec![] };
        let playing = self.active && !self.hidden && self.shade.is_none();
        let on = self.prefs.game_controllers;
        let send = |p| Effect::Send(match p {
            PadSend::List(l) => Command::PadList(l),
            PadSend::States(s) => Command::PadStates(s),
        });
        self.pads.poll(now, on, playing, host).into_iter().map(send).collect()
    }

    pub fn set_worst_rtt(&mut self, rtt_s: Option<f64>) {
        self.worst_rtt = rtt_s;
    }

    fn mac(&self) -> &str {
        if self.switcher.mac_name.is_empty() { "The Mac" } else { &self.switcher.mac_name }
    }

    fn say(&mut self, now: f64, text: String) {
        self.notice = Some((text, now + NOTICE_SECS));
    }

    pub fn on_window_list(&mut self, now: f64, l: &WindowList) -> Vec<Effect> {
        self.switcher.on_list(l);
        self.pending_pick = None;
        let was = self.shade;
        // The view from behind another user's screen shows without a cover.
        let why = LockedMac::why(l).filter(|_| !LockedMac::views(l));
        self.shade = LockedMac::shade_after_list(self.shade, why);
        if self.shade == Some(Shade::Unlocking) && was != Some(Shade::Unlocking) {
            self.unlocking_since = Some(now);
        }
        if self.shade.is_none() {
            self.unlocking_since = None;
        }
        let mut out = vec![];
        // The clipboard is shared with a Mac this computer paired with, and no other.
        if let Some(c) = self.clip.on_host_list(now, l.clipboard.filter(|_| self.proven)) {
            out.push(Effect::Send(Command::Clipboard(c)));
        }
        self.gestures.on_host_list(l.gestures);
        if let Some(f) = self.menus.subscribe() {
            out.push(Effect::Send(Command::FetchMenu(f)));
        }
        // A locked Mac lists no windows but streams its lock screen (or a placeholder) for a Desktop pick, as iOS
        // asks for it: without the ask a locked Mac shows no frames.
        if self.auto.on_list(now, l, self.worst_rtt) {
            out.push(Effect::Send(Command::SelectSource(StreamSource::Desktop)));
        }
        out.extend(self.owed());
        out.extend(self.poll_pads(now));
        out
    }

    pub fn on_settings(&mut self, now: f64, s: &HostSettingsState) -> Vec<Effect> {
        self.paired = s.session_paired;
        let refused = self.ledger.receive(s);
        if !refused.is_empty() {
            let m = format!("{} kept its setting.", self.mac());
            self.say(now, m);
        }
        // HDR falling behind is said once a connection.
        if let (Some(about), false) = (s.hdr.as_ref().and_then(|h| h.keeps_up_at), self.hdr_said) {
            self.hdr_said = true;
            let fps = s.stream.as_ref().map_or(s.settings.max_fps, |s| s.fps);
            let m = format!("HDR can\u{2019}t keep up at {fps} fps. {} can encode about {about} a second in HDR at this size.", self.mac());
            self.say(now, m);
        }
        let mut out = self.share();
        // Bring Windows to the Desktop starts as the Mac's own switch for its Virtual Desktop had it, once.
        match s.settings.virtual_desktop_apps {
            Some(on) if !self.prefs.bring_seeded => {
                self.prefs.apply(&PrefPick::BringToDesktop(on));
                out.push(Effect::SavePrefs);
            }
            _ => {}
        }
        out
    }

    /// The Mac's kind 32.
    pub fn on_clipboard(&mut self, clip: &sill_proto::Clipboard) -> Vec<Effect> {
        self.clip.on_host_clip(clip).map(Effect::WriteClipboard).into_iter().collect()
    }

    /// A look at the local clipboard (the app polls while [`ClipboardSync::looking`]).
    pub fn on_local_clipboard(&mut self, now: f64, clip: Option<Clip>) -> Vec<Effect> {
        self.clip.on_local_clip(now, clip).map(|c| Effect::Send(Command::Clipboard(c))).into_iter().collect()
    }

    /// The Mac's kind 24. `true` when the window should redraw.
    pub fn on_menu(&mut self, m: &sill_proto::MacMenu) -> bool {
        self.menus.on_menu(m)
    }

    pub fn on_thumbnail(&mut self, window: u32, jpeg: &[u8]) {
        self.switcher.on_thumbnail(window, jpeg);
    }

    pub fn on_icon(&mut self, bundle: &str, png: &[u8]) {
        self.switcher.on_icon(bundle, png);
    }

    pub fn on_apps(&mut self, apps: Vec<AppInfo>) {
        self.switcher.on_apps(apps);
    }

    /// A video frame arrived (a keyframe ends "Unlocking...").
    pub fn on_frame(&mut self, keyframe: bool) {
        if self.shade == Some(Shade::Unlocking) {
            self.shade = LockedMac::shade_after_frame(self.shade, keyframe);
            if self.shade.is_none() {
                self.unlocking_since = None;
            }
        }
    }

    /// Time passes: pending picks expire, the Desktop is asked for, "Unlocking..." gives up.
    pub fn tick(&mut self, now: f64) -> Vec<Effect> {
        let mut out = vec![];
        let timeout = ledger::pick_timeout(self.worst_rtt);
        if !self.ledger.expire(now, timeout).is_empty() {
            let m = format!("{} didn\u{2019}t answer. Try again.", self.mac());
            self.say(now, m);
        }
        if let Some((_, until)) = &self.notice {
            if now >= *until {
                self.notice = None;
            }
        }
        if self.unlocking_since.is_some_and(|t| now - t >= LockedMac::UNLOCKING_TIMEOUT) {
            self.shade = None;
            self.unlocking_since = None;
        }
        if self.auto.poll(now) {
            out.push(Effect::Send(Command::SelectSource(StreamSource::Desktop)));
        }
        out.extend(self.poll_pads(now));
        out
    }

    /// When [`tick`](Self::tick) next has something to do.
    pub fn next_deadline(&self) -> Option<f64> {
        let timeout = ledger::pick_timeout(self.worst_rtt);
        [
            self.ledger.next_expiry(timeout),
            self.auto.next_due(),
            self.notice.as_ref().map(|(_, t)| *t),
            self.unlocking_since.map(|t| t + LockedMac::UNLOCKING_TIMEOUT),
        ]
        .into_iter()
        .flatten()
        .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.min(t))))
    }

    pub fn intent(&mut self, now: f64, i: UiIntent) -> Vec<Effect> {
        match i {
            UiIntent::Pick(src) => {
                // No duplicate pick: the source already streaming, or one already asked for.
                if let (StreamSource::Window(id), true) = (src, self.brings()) {
                    self.auto.chose();
                    return vec![Effect::Send(Command::BringToDesktop(BringToDesktop { window: Some(id), app: None, fill: Some(self.prefs.bring_fill) }))];
                }
                if self.switcher.active == Some(src) || self.pending_pick == Some(src) {
                    return vec![];
                }
                self.pending_pick = Some(src);
                self.auto.chose();
                vec![Effect::Send(Command::SelectSource(src))]
            }
            UiIntent::Launch(bundle) => {
                self.auto.chose();
                if self.brings() {
                    return vec![Effect::Send(Command::BringToDesktop(BringToDesktop { window: None, app: Some(bundle), fill: Some(self.prefs.bring_fill) }))];
                }
                vec![Effect::Send(Command::LaunchApp(bundle))]
            }
            UiIntent::WindowButton { id, action } => {
                if !self.switcher.windows.iter().any(|w| w.id == id) {
                    return vec![];
                }
                vec![Effect::Send(Command::WindowCommand(WindowCommand { id, action }))]
            }
            UiIntent::Setting(p) => self.setting(now, p),
            UiIntent::Desktop => {
                if self.host().is_some_and(|l| desktop::button(l, false).steps) {
                    self.auto.chose();
                    return vec![Effect::Send(Command::NextDisplay)];
                }
                self.intent(now, UiIntent::Pick(StreamSource::Desktop))
            }
            UiIntent::Pref(p) => {
                self.prefs.apply(&p);
                let mut out = vec![Effect::SavePrefs];
                let clip = match p {
                    PrefPick::ShareClipboard(on) => self.clip.set_switch(now, on),
                    PrefPick::ClipboardImages(on) => self.clip.set_images(now, on),
                    _ => None,
                };
                out.extend(clip.map(|c| Effect::Send(Command::Clipboard(c))));
                match p {
                    PrefPick::GameControllers(_) => out.extend(self.poll_pads(now)),
                    PrefPick::MuteSound(_) | PrefPick::NativeTouch(_) => out.extend(self.owed()),
                    PrefPick::AppOrder(_) => out.extend(self.ask_dates()),
                    _ => {}
                }
                out
            }
            UiIntent::ShareMicrophone(on) => {
                self.microphone.set(on);
                self.share()
            }
            UiIntent::ShareCamera(on) => {
                self.camera.set(on);
                self.share()
            }
            UiIntent::AppsOpen(open) => {
                self.apps_open = open;
                self.ask_dates()
            }
            UiIntent::ShowStats(open) => {
                self.stats_open = open;
                self.owed()
            }
            UiIntent::Hidden(hidden) => {
                self.hidden = hidden;
                let mut out = self.owed();
                out.extend(self.poll_pads(now));
                out
            }
            UiIntent::SpecialKey(name) if self.host_takes(|l| l.special_keys) => {
                vec![Effect::Send(Command::Input(InputEvent::SpecialKey { name: name.into(), modifiers: 0 }))]
            }
            UiIntent::SpecialKey(_) => vec![],
            UiIntent::OpenMenu { id, title } => self.menus.open(now, &id, &title).map(|f| Effect::Send(Command::FetchMenu(f))).into_iter().collect(),
            UiIntent::PressMenu { id, title } => self.menus.press(now, &id, &title).map(|p| Effect::Send(Command::PressMenu(p))).into_iter().collect(),
            UiIntent::Gesture { name, fingers } => self.gestures.send(now, &name, fingers).map(|g| Effect::Send(Command::Gesture(g))).into_iter().collect(),
            other => vec![Effect::Hub(other)],
        }
    }

    /// The rates to offer: those of ours the Mac names, or what every Mac took before it named any.
    fn frame_rates(&self) -> Vec<i64> {
        match self.ledger.host().and_then(|h| h.frame_rates.as_ref()) {
            Some(r) => MAX_FPS_CHOICES.into_iter().filter(|f| r.contains(f)).collect(),
            None => FPS_BEFORE_RATES.to_vec(),
        }
    }

    /// The Apps list: the favorites first, then by the order picked (an app without a date last), by name within it.
    fn app_entries(&self) -> Vec<AppEntry> {
        let sw = &self.switcher;
        let dates = match self.prefs.app_order {
            AppOrder::Name => None,
            AppOrder::Used => Some(&self.used),
            AppOrder::Updated => Some(&self.updated),
        };
        let mut apps: Vec<AppEntry> = sw
            .apps
            .iter()
            .map(|a| {
                let own = sw.windows.iter().filter(|w| w.bundle_id == a.bundle_id);
                AppEntry {
                    name: a.name.clone(),
                    bundle_id: a.bundle_id.clone(),
                    icon: sw.icon(&a.bundle_id),
                    favorite: self.prefs.favorites.contains(&a.bundle_id),
                    windows: own.clone().count(),
                    minimized: own.filter(|w| w.minimized == Some(true)).count(),
                }
            })
            .collect();
        // The sort is stable, and the switcher's order is by name.
        let date = |a: &AppEntry| dates.and_then(|d| d.get(&a.bundle_id).copied()).unwrap_or(0.0);
        apps.sort_by(|a, b| b.favorite.cmp(&a.favorite).then(date(b).total_cmp(&date(a))));
        apps
    }

    fn setting(&mut self, now: f64, p: SettingPick) -> Vec<Effect> {
        let mut c = HostSettingsChange::default();
        match p {
            SettingPick::Quality(b) if QUALITY_PRESETS.iter().any(|p| p.1 == b) => c.bitrate = Some(b),
            SettingPick::FrameRate(f) if self.frame_rates().contains(&f) => c.max_fps = Some(f),
            SettingPick::Scale(s) if CAPTURE_SCALE_CHOICES.contains(&s) => c.capture_scale = Some(s),
            SettingPick::PrioritizeSpeed(v) => c.prioritize_speed = Some(v),
            SettingPick::VirtualDisplay(v) => {
                // The panel disables the switch when the Mac cannot make one; turning it off is always allowed.
                if v && !self.ledger.host().is_some_and(|h| h.virtual_display_available) {
                    return vec![];
                }
                c.virtual_display = Some(v)
            }
            SettingPick::VirtualDesktop(v) => {
                let can = self.ledger.host().and_then(|h| h.virtual_desktop_state.as_ref()).is_some_and(|s| s.available);
                if v && !can {
                    return vec![];
                }
                c.virtual_desktop = Some(v)
            }
            SettingPick::FillPicture(v) => c.fill_picture = Some(v),
            SettingPick::SendAudio(v) => c.send_audio = Some(v),
            SettingPick::Hdr(v) => c.hdr = Some(if v { "pq" } else { "off" }.into()),
            _ => return vec![],
        }
        let token = ledger::next_token();
        match self.ledger.pick(&c, token, now) {
            Some(out) => vec![Effect::Send(Command::ChangeSettings(out))],
            None => vec![],
        }
    }

    pub fn model(&self) -> Model {
        let sw = &self.switcher;
        let windows = sw
            .windows
            .iter()
            .map(|w| WindowEntry {
                id: w.id,
                title: Switcher::label(w).to_string(),
                app: w.app_name.clone(),
                bundle_id: w.bundle_id.clone(),
                width: w.width,
                height: w.height,
                thumb: sw.thumbs.get(w.id),
                icon: sw.icon(&w.bundle_id),
                full_screen: w.full_screen == Some(true),
                minimized: w.minimized == Some(true),
            })
            .collect();
        let apps = self.app_entries();
        let mac = sw.mac_name.clone();
        let title = match (sw.active_window(), mac.is_empty()) {
            (Some(w), false) => format!("{} - {}", Switcher::label(w), mac),
            (Some(w), true) => Switcher::label(w).to_string(),
            (None, false) => format!("Sill - {mac}"),
            (None, true) => "Sill".into(),
        };
        let cover = self.shade.map(|s| Cover { title: LockedMac::title(&mac, s), detail: LockedMac::detail(s, self.paired), shade: s });
        let list = self.host();
        let views = list.is_some_and(LockedMac::views);
        let locked_line = if views { Some(LockedMac::VIEW_LINE.to_string()) } else { sw.locked.map(|w| LockedMac::line(&mac, w)) };
        let settings = self.ledger.host().map(|h| SettingsView {
            shown: self.ledger.displayed().unwrap_or_else(|| h.settings.clone()),
            pending: self.ledger.pending_fields(),
            persistent: h.persistent,
            virtual_display_available: h.virtual_display_available,
            virtual_display_note: h.virtual_display_note.clone(),
            software_encoder: h.software_encoder,
            running: h.stream.as_ref().map(|s| format!("{} x {}, {} fps, {} Mbps", s.width, s.height, s.fps, s.mbps)),
            frame_rates: self.frame_rates(),
            virtual_desktop: h.virtual_desktop_state.clone().filter(|_| h.settings.virtual_desktop.is_some()),
            unpaired: h.session_paired == Some(false),
            link: h.came_in_on.clone(),
            audio_note: h.audio_note.as_ref().map(|n| sill_net::safetext::label(n, 300)),
            hdr_without: h.hdr.as_ref().and_then(|x| x.without.clone()).map(|d| sill_net::safetext::label(&d, 60)),
            hdr_offered: h.settings.hdr.is_some() && h.hdr.as_ref().and_then(|x| x.choices.as_ref()).is_none_or(|c| c.iter().any(|c| c == "pq")),
        });
        Model {
            conn: ConnState::Connected,
            mac_name: mac,
            active: sw.active.unwrap_or(StreamSource::None),
            windows,
            apps,
            title,
            cover,
            locked_line,
            settings,
            notice: self.notice.as_ref().map(|(t, _)| t.clone()),
            macs: vec![],
            pairing: PairingView::default(),
            clipboard: ClipboardView { offered: self.clip.offered(), offers_images: self.clip.offers_images(), images: self.clip.images_on(), on: self.clip.switch_on() },
            menus: self.menus.view().cloned(),
            gestures: self.gestures.available(),
            desktop: list.map(|l| desktop::button(l, self.prefs.start_on_virtual)).unwrap_or_default(),
            battery: list.and_then(|l| l.mac_battery.as_ref()).and_then(battery_words),
            picture_line: list.and_then(|l| LockedMac::picture_line(l, self.paired)),
            prefs: self.prefs.clone(),
            offers: Offers {
                desktop_pick: self.host_takes(|l| l.desktop_pick),
                desktop_start: self.host_takes(|l| l.desktop_start),
                app_dates: self.host_takes(|l| l.app_dates),
                stats: self.host_takes(|l| l.stats),
                special_keys: self.host_takes(|l| l.special_keys),
                native_touch: list.is_some_and(|l| l.native_touch.is_some()),
                sync: list.is_some_and(|l| l.sync.is_some()),
                connection_test: self.host_takes(|l| l.connection_test),
            },
            mac_stats: self.mac_stats.clone(),
            files: Default::default(),
            pads_note: self.pads.footnote(self.prefs.game_controllers, self.mac(), list.and_then(|l| l.gamepads)),
            recording: None,
            sound_trouble: None,
            microphone: self.microphone.row(&self.sharing_host()),
            camera: self.camera.row(&self.sharing_host()),
            native_touch: self.prefs.native_touch && list.is_some_and(|l| l.native_touch == Some(2)),
            sync: Default::default(),
            test: Default::default(),
            away: false,
            proven: self.proven,
        }
    }
}

/// The Mac's battery in a few words; nothing for a Mac without one.
fn battery_words(b: &sill_proto::MacBattery) -> Option<String> {
    let p = b.percent.filter(|p| (0..=100).contains(p))?;
    let more = if b.charging == Some(true) { ", charging" } else if b.low_power == Some(true) { ", Low Power Mode" } else { "" };
    Some(format!("{p}%{more}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::state;
    use sill_proto::{WindowAction, WindowInfo};

    fn list(active: StreamSource, ids: &[u32]) -> WindowList {
        WindowList {
            mac_name: "Mini".into(),
            windows: ids.iter().map(|&id| WindowInfo { id, title: format!("Doc {id}"), app_name: "Notes".into(), bundle_id: "com.apple.Notes".into(), width: 800, height: 600, ..Default::default() }).collect(),
            active,
            ..Default::default()
        }
    }

    fn sent(e: Vec<Effect>) -> Vec<Command> {
        e.into_iter().filter_map(|e| if let Effect::Send(c) = e { Some(c) } else { None }).filter(|c| !matches!(c, Command::FetchMenu(_))).collect()
    }

    #[test]
    fn the_first_list_asks_for_the_desktop_once() {
        let mut c = Controller::new();
        let e = sent(c.on_window_list(0.0, &list(StreamSource::None, &[1])));
        assert!(matches!(e.as_slice(), [Command::SelectSource(StreamSource::Desktop)]));
        assert!(sent(c.on_window_list(0.2, &list(StreamSource::None, &[1]))).is_empty(), "inside the spacing");
        assert_eq!(c.next_deadline(), Some(10.0));
        assert!(sent(c.tick(9.9)).is_empty());
        assert!(matches!(sent(c.tick(10.0)).as_slice(), [Command::SelectSource(StreamSource::Desktop)]));
    }

    #[test]
    fn a_pick_sends_kind_6_once_and_the_active_source_is_not_picked_again() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(StreamSource::Desktop, &[1, 2]));
        let e = sent(c.intent(1.0, UiIntent::Pick(StreamSource::Window(2))));
        assert!(matches!(e.as_slice(), [Command::SelectSource(StreamSource::Window(2))]));
        assert!(sent(c.intent(1.1, UiIntent::Pick(StreamSource::Window(2)))).is_empty(), "already asked for");
        assert!(sent(c.intent(1.1, UiIntent::Pick(StreamSource::Desktop))).is_empty(), "the Desktop is the active source");
        c.on_window_list(1.5, &list(StreamSource::Window(2), &[1, 2]));
        assert!(sent(c.intent(2.0, UiIntent::Pick(StreamSource::Window(2)))).is_empty());
        assert_eq!(sent(c.intent(2.0, UiIntent::Pick(StreamSource::Desktop))).len(), 1);
    }

    #[test]
    fn launch_and_window_buttons_map_to_kinds_7_and_15() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(StreamSource::Desktop, &[1]));
        assert!(matches!(sent(c.intent(0.0, UiIntent::Launch("com.apple.Notes".into()))).as_slice(), [Command::LaunchApp(b)] if b == "com.apple.Notes"));
        let e = sent(c.intent(0.0, UiIntent::WindowButton { id: 1, action: WindowAction::Minimize }));
        assert!(matches!(e.as_slice(), [Command::WindowCommand(w)] if w.id == 1 && w.action == WindowAction::Minimize));
        assert!(sent(c.intent(0.0, UiIntent::WindowButton { id: 99, action: WindowAction::Close })).is_empty(), "not a listed window");
    }

    #[test]
    fn settings_picks_carry_increasing_tokens_and_show_at_once() {
        let mut c = Controller::new();
        assert!(sent(c.intent(0.0, UiIntent::Setting(SettingPick::FrameRate(120)))).is_empty(), "no kind 16, nothing sent");
        c.on_settings(0.0, &state(60, 15_000_000));
        let t = |e: Vec<Effect>| match sent(e).pop() {
            Some(Command::ChangeSettings(ch)) => ch,
            other => panic!("{other:?}"),
        };
        let a = t(c.intent(1.0, UiIntent::Setting(SettingPick::FrameRate(120))));
        let b = t(c.intent(1.1, UiIntent::Setting(SettingPick::Quality(40_000_000))));
        assert!(b.token.unwrap() > a.token.unwrap());
        assert_eq!((a.max_fps, a.bitrate, b.bitrate, b.max_fps), (Some(120), None, Some(40_000_000), None));
        let m = c.model();
        assert_eq!(m.settings.as_ref().unwrap().shown.max_fps, 120);
        assert_eq!(m.settings.as_ref().unwrap().pending.len(), 2);
        // Values outside the choices are ignored.
        assert!(sent(c.intent(1.2, UiIntent::Setting(SettingPick::FrameRate(90)))).is_empty());
        assert!(sent(c.intent(1.2, UiIntent::Setting(SettingPick::Scale(3.0)))).is_empty());
    }

    #[test]
    fn a_refused_setting_goes_back_with_words() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(StreamSource::Desktop, &[]));
        c.on_settings(0.0, &state(60, 1));
        let Some(Command::ChangeSettings(ch)) = sent(c.intent(1.0, UiIntent::Setting(SettingPick::FrameRate(120)))).pop() else { panic!() };
        let mut a = state(60, 1);
        a.answering = ch.token;
        c.on_settings(1.1, &a);
        let m = c.model();
        assert_eq!(m.settings.unwrap().shown.max_fps, 60);
        assert_eq!(m.notice.as_deref(), Some("Mini kept its setting."));
        c.tick(1.1 + NOTICE_SECS);
        assert!(c.model().notice.is_none());
    }

    #[test]
    fn an_unanswered_setting_goes_back_after_four_seconds() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(StreamSource::Desktop, &[]));
        c.on_settings(0.0, &state(60, 1));
        c.intent(10.0, UiIntent::Setting(SettingPick::PrioritizeSpeed(true)));
        assert_eq!(c.next_deadline(), Some(14.0));
        c.tick(13.9);
        assert!(c.model().settings.unwrap().shown.prioritize_speed);
        c.tick(14.1);
        let m = c.model();
        assert!(!m.settings.unwrap().shown.prioritize_speed);
        assert_eq!(m.notice.as_deref(), Some("Mini didn\u{2019}t answer. Try again."));
        // A slow link waits longer: 4 x the worst round trip.
        let mut c = Controller::new();
        c.on_settings(0.0, &state(60, 1));
        c.set_worst_rtt(Some(2.0));
        c.intent(0.0, UiIntent::Setting(SettingPick::PrioritizeSpeed(true)));
        c.tick(7.0);
        assert!(c.model().settings.unwrap().shown.prioritize_speed);
        c.tick(8.1);
        assert!(!c.model().settings.unwrap().shown.prioritize_speed);
    }

    #[test]
    fn virtual_display_is_not_sent_when_the_mac_cannot_make_one() {
        let mut c = Controller::new();
        let mut s = state(60, 1);
        s.virtual_display_available = false;
        s.virtual_display_note = Some("Needs Screen Recording".into());
        c.on_settings(0.0, &s);
        assert!(sent(c.intent(0.0, UiIntent::Setting(SettingPick::VirtualDisplay(true)))).is_empty());
        assert_eq!(c.model().settings.unwrap().virtual_display_note.as_deref(), Some("Needs Screen Recording"));
    }

    #[test]
    fn a_session_end_forgets_the_ledger_but_not_the_token_order() {
        let mut c = Controller::new();
        c.on_settings(0.0, &state(60, 1));
        let Some(Command::ChangeSettings(a)) = sent(c.intent(0.0, UiIntent::Setting(SettingPick::FrameRate(120)))).pop() else { panic!() };
        c.session_ended();
        assert!(c.model().settings.is_none());
        c.on_settings(0.0, &state(60, 1));
        let Some(Command::ChangeSettings(b)) = sent(c.intent(0.0, UiIntent::Setting(SettingPick::FrameRate(120)))).pop() else { panic!() };
        assert!(b.token > a.token);
    }

    #[test]
    fn other_users_cover_and_the_unlocking_wait() {
        let mut c = Controller::new();
        let mut l = list(StreamSource::None, &[]);
        l.locked = Some(true);
        l.off_console = Some(true);
        assert!(sent(c.on_window_list(0.0, &l)).iter().any(|m| matches!(m, Command::SelectSource(StreamSource::Desktop))), "a locked Mac is asked for the Desktop: it streams the lock screen or a placeholder");
        let m = c.model();
        let cover = m.cover.unwrap();
        assert_eq!(cover.title, "Another user started controlling this Mac.");
        assert!(m.locked_line.unwrap().starts_with("Another user"));
        // Unlock: "Unlocking..." until a keyframe.
        c.on_window_list(5.0, &list(StreamSource::Desktop, &[]));
        assert_eq!(c.model().cover.unwrap().title, "Unlocking\u{2026}");
        c.on_frame(false);
        assert!(c.model().cover.is_some());
        c.on_frame(true);
        assert!(c.model().cover.is_none());
        // Or the wait gives up.
        c.on_window_list(6.0, &l);
        c.on_window_list(7.0, &list(StreamSource::Desktop, &[]));
        assert!(c.model().cover.is_some());
        c.tick(10.9);
        assert!(c.model().cover.is_some());
        c.tick(11.1);
        assert!(c.model().cover.is_none());
    }

    #[test]
    fn a_screen_lock_shows_the_line_but_no_cover() {
        let mut c = Controller::new();
        let mut l = list(StreamSource::Desktop, &[]);
        l.locked = Some(true);
        c.on_window_list(0.0, &l);
        let m = c.model();
        assert!(m.cover.is_none());
        assert_eq!(m.locked_line.as_deref(), Some("Mini is locked. Unlock it to see its windows."));
    }

    #[test]
    fn the_title_follows_the_streamed_window() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(StreamSource::Window(2), &[1, 2]));
        assert_eq!(c.model().title, "Doc 2 - Mini");
        c.on_window_list(1.0, &list(StreamSource::Desktop, &[1, 2]));
        assert_eq!(c.model().title, "Sill - Mini");
    }

    #[test]
    fn an_older_mac_with_no_kind_16_has_no_settings_and_sends_none() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(StreamSource::Desktop, &[1]));
        assert!(c.model().settings.is_none());
        assert!(sent(c.intent(0.0, UiIntent::Setting(SettingPick::Quality(40_000_000)))).is_empty());
    }

    #[test]
    fn connection_intents_go_to_the_hub() {
        let mut c = Controller::new();
        assert!(matches!(c.intent(0.0, UiIntent::PairLink("x".into())).as_slice(), [Effect::Hub(UiIntent::PairLink(_))]));
    }
}

#[cfg(test)]
mod m8_tests {
    use super::*;
    use sill_proto::{Clipboard, MacMenu, MacMenuItem, WindowInfo};

    fn list(clipboard: Option<i64>, gestures: Option<i64>) -> WindowList {
        WindowList {
            mac_name: "Mini".into(),
            windows: vec![WindowInfo { id: 1, title: "Doc".into(), app_name: "Notes".into(), bundle_id: "n".into(), width: 8, height: 6, ..Default::default() }],
            active: StreamSource::Desktop,
            gestures, clipboard, ..Default::default()
        }
    }
    fn sent(e: Vec<Effect>) -> Vec<Command> {
        e.into_iter().filter_map(|e| if let Effect::Send(c) = e { Some(c) } else { None }).collect()
    }

    #[test]
    fn the_first_list_subscribes_to_the_clipboard_and_the_menus() {
        let mut c = Controller::new();
        let e = sent(c.on_window_list(0.0, &list(Some(1), Some(1))));
        assert!(e.iter().any(|c| matches!(c, Command::Clipboard(x) if *x == Clipboard::subscription(false))));
        assert!(e.iter().any(|c| matches!(c, Command::FetchMenu(f) if f.id.is_none())));
        let again = sent(c.on_window_list(1.0, &list(Some(1), Some(1))));
        assert!(!again.iter().any(|c| matches!(c, Command::Clipboard(_) | Command::FetchMenu(_))), "once");
        let m = c.model();
        assert!(m.clipboard.offered && m.clipboard.on && m.gestures && m.menus.is_none());
    }

    #[test]
    fn an_older_mac_gets_no_clipboard_and_no_gestures() {
        let mut c = Controller::new();
        let e = sent(c.on_window_list(0.0, &list(None, None)));
        assert!(!e.iter().any(|c| matches!(c, Command::Clipboard(_))));
        assert!(sent(c.intent(0.0, UiIntent::Gesture { name: "swipeUp".into(), fingers: 3 })).is_empty());
        assert!(!c.model().clipboard.offered && !c.model().gestures);
    }

    #[test]
    fn copies_travel_both_ways_and_the_switch_stops_them() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(Some(1), None));
        assert!(c.on_local_clipboard(1.0, Some(Clip::Text("first".into()))).is_empty(), "the first look is not sent");
        assert!(matches!(sent(c.on_local_clipboard(1.5, Some(Clip::Text("copied".into())))).as_slice(), [Command::Clipboard(x)] if x.text.as_deref() == Some("copied")));
        let w = c.on_clipboard(&Clipboard::text("from the Mac").unwrap());
        assert!(matches!(w.as_slice(), [Effect::WriteClipboard(Clip::Text(t))] if t == "from the Mac"));
        assert!(c.on_local_clipboard(2.0, Some(Clip::Text("from the Mac".into()))).is_empty(), "no echo");
        let stop = sent(c.intent(3.0, UiIntent::Pref(PrefPick::ShareClipboard(false))));
        assert!(matches!(stop.as_slice(), [Command::Clipboard(x)] if x.stop == Some(true)));
        assert!(c.on_local_clipboard(4.0, Some(Clip::Text("later".into()))).is_empty());
        assert!(c.on_clipboard(&Clipboard::text("x").unwrap()).is_empty());
        assert!(!c.model().clipboard.on);
    }

    #[test]
    fn the_switch_outlives_a_session() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(Some(1), None));
        c.intent(1.0, UiIntent::Pref(PrefPick::ShareClipboard(false)));
        c.session_ended();
        assert!(!c.model().clipboard.on);
        assert!(sent(c.on_window_list(0.0, &list(Some(1), None))).iter().all(|c| !matches!(c, Command::Clipboard(_))), "off: no subscription");
    }

    #[test]
    fn menus_open_and_press_through_the_controller() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(None, None));
        let top = MacMenu { version: Some(1), app: Some("Notes".into()), menus: Some(vec![MacMenuItem { id: Some("1".into()), title: Some("File".into()), submenu: Some(true), ..Default::default() }]), ..Default::default() };
        assert!(c.on_menu(&top));
        assert!(c.model().menus.is_some());
        let f = sent(c.intent(1.0, UiIntent::OpenMenu { id: "1".into(), title: "File".into() }));
        assert!(matches!(f.as_slice(), [Command::FetchMenu(f)] if f.id.as_deref() == Some("1") && f.token == Some(1)));
        let items = MacMenu { answering: Some(1), menu: Some("1".into()), items: Some(vec![MacMenuItem { id: Some("1.0".into()), title: Some("New".into()), ..Default::default() }]), ..Default::default() };
        assert!(c.on_menu(&items));
        let p = sent(c.intent(2.0, UiIntent::PressMenu { id: "1.0".into(), title: "New".into() }));
        assert!(matches!(p.as_slice(), [Command::PressMenu(p)] if p.id.as_deref() == Some("1.0") && p.version == Some(1)));
        c.session_ended();
        assert!(c.model().menus.is_none(), "a new connection subscribes afresh");
    }

    #[test]
    fn gestures_only_when_the_list_says_so() {
        let mut c = Controller::new();
        c.on_window_list(0.0, &list(None, Some(1)));
        let g = sent(c.intent(1.0, UiIntent::Gesture { name: "swipeUp".into(), fingers: 3 }));
        assert!(matches!(g.as_slice(), [Command::Gesture(g)] if g.gesture == "swipeUp" && g.fingers == Some(3)));
        assert!(sent(c.intent(1.0, UiIntent::Gesture { name: "nonsense".into(), fingers: 3 })).is_empty());
    }
}

#[cfg(test)]
mod new_tests {
    use super::*;
    use crate::ledger::state;
    use sill_proto::{pad, MacBattery, PadState, VirtualDesktopState, WindowInfo};

    fn modern() -> WindowList {
        let window = |id, min| WindowInfo { id, title: format!("Doc {id}"), app_name: "Notes".into(), bundle_id: "n".into(), minimized: Some(min), ..Default::default() };
        WindowList {
            mac_name: "Mini".into(),
            windows: vec![window(1, false), window(2, true)],
            active: StreamSource::Desktop,
            clipboard: Some(2),
            desktop_displays: Some(3),
            desktop_display: Some(1),
            desktop_pick: Some(1),
            app_dates: Some(1),
            device_takes: Some(1),
            stats: Some(1),
            special_keys: Some(1),
            gamepads: Some(1),
            mac_battery: Some(MacBattery { percent: Some(57), charging: Some(true), low_power: None }),
            ..Default::default()
        }
    }

    fn sent(e: Vec<Effect>) -> Vec<Command> {
        e.into_iter().filter_map(|e| if let Effect::Send(c) = e { Some(c) } else { None }).collect()
    }

    fn up() -> Controller {
        let mut c = Controller::new();
        c.on_window_list(0.0, &modern());
        c
    }

    #[test]
    fn the_desktop_button_steps_or_picks() {
        let mut c = up();
        assert!(matches!(sent(c.intent(1.0, UiIntent::Desktop)).as_slice(), [Command::NextDisplay]));
        c.on_window_list(2.0, &WindowList { active: StreamSource::Window(1), ..modern() });
        assert!(matches!(sent(c.intent(3.0, UiIntent::Desktop)).as_slice(), [Command::SelectSource(StreamSource::Desktop)]));
        let mut c = Controller::new();
        c.on_window_list(0.0, &WindowList { active: StreamSource::Desktop, ..Default::default() });
        assert!(sent(c.intent(1.0, UiIntent::Desktop)).is_empty(), "one display, streaming already");
    }

    #[test]
    fn a_pick_brings_the_window_to_the_desktop_unless_the_switch_or_the_mac_says_no() {
        let mut c = up();
        assert!(matches!(sent(c.intent(1.0, UiIntent::Pick(StreamSource::Window(1)))).as_slice(),
            [Command::BringToDesktop(b)] if b.window == Some(1) && b.app.is_none() && b.fill == Some(true)));
        assert!(matches!(sent(c.intent(1.0, UiIntent::Launch("n".into()))).as_slice(), [Command::BringToDesktop(b)] if b.app.as_deref() == Some("n")));
        c.intent(1.0, UiIntent::Pref(PrefPick::BringToDesktop(false)));
        assert!(matches!(sent(c.intent(2.0, UiIntent::Pick(StreamSource::Window(1)))).as_slice(), [Command::SelectSource(_)]));
        let mut c = Controller::new();
        c.on_window_list(0.0, &WindowList { desktop_pick: None, ..modern() });
        assert!(matches!(sent(c.intent(1.0, UiIntent::Launch("n".into()))).as_slice(), [Command::LaunchApp(_)]));
    }

    #[test]
    fn the_macs_old_switch_seeds_ours_once() {
        let mut c = up();
        let mut s = state(60, 1);
        assert!(c.on_settings(0.0, &s).is_empty());
        s.settings.virtual_desktop_apps = Some(false);
        assert!(matches!(c.on_settings(0.0, &s).as_slice(), [Effect::SavePrefs]));
        assert!(!c.prefs.bring_to_desktop);
        s.settings.virtual_desktop_apps = Some(true);
        assert!(c.on_settings(0.0, &s).is_empty() && !c.prefs.bring_to_desktop);
    }

    #[test]
    fn frame_rates_and_the_virtual_desktop_follow_the_mac() {
        let mut c = up();
        let mut s = state(60, 1);
        c.on_settings(0.0, &s);
        assert_eq!(c.model().settings.unwrap().frame_rates, [60, 120]);
        assert!(sent(c.intent(0.0, UiIntent::Setting(SettingPick::FrameRate(30)))).is_empty());
        assert!(sent(c.intent(0.0, UiIntent::Setting(SettingPick::VirtualDesktop(true)))).is_empty());
        s.frame_rates = Some(vec![30, 60]);
        s.settings.virtual_desktop = Some(false);
        s.settings.fill_picture = Some(false);
        s.virtual_desktop_state = Some(VirtualDesktopState { available: true, ..Default::default() });
        c.on_settings(1.0, &s);
        assert_eq!(c.model().settings.unwrap().frame_rates, [30, 60]);
        assert!(matches!(sent(c.intent(1.0, UiIntent::Setting(SettingPick::FrameRate(30)))).as_slice(), [Command::ChangeSettings(h)] if h.max_fps == Some(30)));
        assert!(matches!(sent(c.intent(1.0, UiIntent::Setting(SettingPick::VirtualDesktop(true)))).as_slice(), [Command::ChangeSettings(h)] if h.virtual_desktop == Some(true)));
        assert!(matches!(sent(c.intent(1.0, UiIntent::Setting(SettingPick::FillPicture(true)))).as_slice(), [Command::ChangeSettings(h)] if h.fill_picture == Some(true)));
    }

    #[test]
    fn apps_are_ordered_by_date_with_favorites_first() {
        let mut c = up();
        let app = |n: &str| AppInfo { name: n.into(), bundle_id: n.to_lowercase() };
        c.on_apps(vec![app("C"), app("B"), app("A"), app("N")]);
        let names = |c: &Controller| c.model().apps.iter().map(|a| a.name.clone()).collect::<String>();
        assert_eq!(names(&c), "ABCN");
        assert!(sent(c.intent(0.0, UiIntent::Pref(PrefPick::AppOrder(AppOrder::Used)))).is_empty(), "the list is closed");
        assert!(matches!(sent(c.intent(0.0, UiIntent::AppsOpen(true))).as_slice(), [Command::AppDates(a)] if a.of == "used"));
        c.on_app_dates(AppDates { of: "used".into(), dates: [("b".to_string(), 5.0), ("c".to_string(), 9.0)].into(), ..Default::default() });
        assert_eq!(names(&c), "CBAN");
        c.intent(0.0, UiIntent::Pref(PrefPick::Favorite("a".into())));
        assert_eq!(names(&c), "ACBN");
        let n = c.model().apps.into_iter().find(|a| a.name == "N").unwrap();
        assert_eq!((n.windows, n.minimized), (2, 1));
    }

    #[test]
    fn a_hidden_window_stops_the_picture_and_a_new_session_is_told_again() {
        let mut c = up();
        assert!(matches!(sent(c.intent(1.0, UiIntent::Hidden(true))).as_slice(), [Command::Takes(t)] if t.picture == Some(false)));
        assert!(sent(c.intent(1.0, UiIntent::Hidden(true))).is_empty());
        c.session_started(true);
        assert!(sent(c.on_window_list(2.0, &modern())).iter().any(|m| matches!(m, Command::Takes(t) if t.picture == Some(false))));
        assert!(matches!(sent(c.intent(3.0, UiIntent::Hidden(false))).as_slice(), [Command::Takes(t)] if t.picture.is_none()));
        // A Mac that does not take it hears nothing.
        c.session_started(true);
        c.on_window_list(4.0, &WindowList { device_takes: None, ..modern() });
        assert!(sent(c.intent(5.0, UiIntent::Hidden(true))).is_empty());
    }

    #[test]
    fn stats_are_asked_for_while_the_panel_is_open() {
        let mut c = up();
        assert!(matches!(sent(c.intent(1.0, UiIntent::ShowStats(true))).as_slice(), [Command::MacStats(true)]));
        c.on_mac_stats(MacStats { encoded: Some(58), ..Default::default() });
        assert_eq!(c.model().mac_stats.unwrap().encoded, Some(58));
        assert!(matches!(sent(c.intent(2.0, UiIntent::ShowStats(false))).as_slice(), [Command::MacStats(false)]));
        c.on_mac_stats(MacStats::default());
        assert!(c.model().mac_stats.is_none(), "one on its way when it closed");
    }

    #[test]
    fn a_mac_not_paired_with_gets_no_clipboard() {
        let mut c = Controller::new();
        c.session_started(false);
        assert!(!sent(c.on_window_list(0.0, &modern())).iter().any(|m| matches!(m, Command::Clipboard(_))));
        assert!(!c.model().clipboard.offered && !c.model().proven);
    }

    #[test]
    fn another_users_screen_with_a_view_has_a_line_and_no_cover() {
        let mut c = up();
        c.on_window_list(1.0, &WindowList { locked: Some(true), off_console: Some(true), off_console_view: Some(true), ..modern() });
        let m = c.model();
        assert!(m.cover.is_none() && m.picture_line.is_some() && m.locked_line.unwrap().starts_with("Another user is on"));
        assert_eq!(m.battery.as_deref(), Some("57%, charging"));
    }

    #[test]
    fn controllers_play_while_the_window_has_the_keyboard() {
        let mut c = up();
        c.pads.attach("Xbox");
        c.pads.read(PadState { held: pad::SOUTH, ..PadState::neutral(0) });
        assert!(sent(c.poll_pads(1.0)).is_empty(), "off unless turned on");
        assert!(matches!(sent(c.intent(1.0, UiIntent::Pref(PrefPick::GameControllers(true)))).as_slice(), [Command::PadList(_), Command::PadStates(_)]));
        assert!(matches!(sent(c.set_active(2.0, false)).as_slice(), [Command::PadStates(s)] if !s.pads[0].holds_anything()));
        assert!(sent(c.tick(3.0)).is_empty());
    }

    #[test]
    fn function_keys_only_to_a_mac_that_takes_them() {
        let mut c = up();
        assert!(matches!(sent(c.intent(0.0, UiIntent::SpecialKey("mute"))).as_slice(), [Command::Input(InputEvent::SpecialKey { name, .. })] if name == "mute"));
        let mut c = Controller::new();
        c.on_window_list(0.0, &WindowList::default());
        assert!(sent(c.intent(0.0, UiIntent::SpecialKey("mute"))).is_empty());
    }
}
