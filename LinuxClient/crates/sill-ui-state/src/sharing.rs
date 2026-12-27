//! This computer's microphone and camera on the Mac (MicrophonePolicy.swift, CameraPolicy.swift): when each is offered,
//! when it runs, and the words under its switch. Both start off at every launch, and nothing is captured but while an app on
//! the Mac uses it.

use sill_proto::{CameraDemand, CameraFormat, CameraMessage, CameraState, MicrophoneFormat, MicrophoneMessage, MicrophoneState};

/// What the Mac said, as far as these two care.
#[derive(Clone, Debug, Default)]
pub struct Host {
    pub mac: String,
    /// The window list came.
    pub listed: bool,
    pub locked: bool,
    /// This computer paired with it.
    pub proven: bool,
    pub microphone: Option<i64>,
    pub camera: Option<i64>,
    pub microphone_state: Option<MicrophoneState>,
    pub camera_state: Option<CameraState>,
}

/// One switch's row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShareRow {
    pub on: bool,
    pub enabled: bool,
    pub note: String,
    /// It captures now.
    pub live: bool,
}

/// Why a device gives nothing now, from the thread that reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trouble {
    #[default]
    None,
    Busy,
    Missing,
}

impl Trouble {
    fn pause(self) -> Option<&'static str> {
        match self {
            Trouble::None => None,
            Trouble::Busy => Some("busy"),
            Trouble::Missing => Some("unavailable"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Microphone {
    on: bool,
    claim: bool,
    offered: bool,
    pause_sent: Option<&'static str>,
    ended_in_use: bool,
    pub trouble: Trouble,
}

impl Microphone {
    pub fn set(&mut self, on: bool) {
        self.claim = on && !self.on;
        self.on = on;
        self.trouble = Trouble::None;
    }

    /// Another connection: nothing was offered on it.
    pub fn session(&mut self) {
        (self.offered, self.pause_sent, self.ended_in_use) = (false, None, false);
    }

    fn mac_takes(h: &Host) -> bool {
        h.proven && h.listed && !h.locked && h.microphone.unwrap_or(0) >= 1
    }

    fn offers(&self, h: &Host) -> bool {
        self.on && Self::mac_takes(h) && h.microphone_state.as_ref().is_none_or(|s| s.takes_offers())
    }

    /// Whether it is recorded and sent now.
    pub fn records(&self, h: &Host) -> bool {
        self.offers(h) && self.offered && h.microphone_state.as_ref().is_some_and(|s| s.wanted() && s.takes_eld())
    }

    /// What this connection owes the Mac.
    pub fn step(&mut self, h: &Host) -> Option<MicrophoneMessage> {
        if !Self::mac_takes(h) {
            self.session();
            return None;
        }
        let wanted = h.microphone_state.as_ref().is_some_and(|s| s.wanted());
        if self.offers(h) {
            self.ended_in_use = false;
            let pause = self.trouble.pause();
            if self.offered && pause == self.pause_sent && !self.claim {
                return None;
            }
            (self.offered, self.pause_sent) = (true, pause);
            return Some(MicrophoneMessage::Format(MicrophoneFormat::offer(std::mem::take(&mut self.claim), pause)));
        }
        let ends = if self.offered && !self.on { true } else { wanted && !self.ended_in_use };
        self.ended_in_use = wanted && (ends || self.ended_in_use);
        (self.offered, self.pause_sent) = (false, None);
        ends.then_some(MicrophoneMessage::End)
    }

    pub fn row(&self, h: &Host) -> Option<ShareRow> {
        if !h.listed || h.locked {
            return None;
        }
        let mac = &h.mac;
        let state = h.microphone_state.as_ref();
        let word = state.map_or("", |s| s.state.as_str());
        let mac_off = format!("Turn on Use iPhone and iPad microphones in Sill\u{2019}s settings on {mac} to use this.");
        let not_ready = format!("Set up Sill Microphone in Sill\u{2019}s settings on {mac} to use this.");
        let unpaired = format!("Pair this computer with {mac} to use its microphone there.");
        let (enabled, note) = match h.microphone {
            _ if !h.proven || word == "unpaired" => (false, unpaired),
            None => (false, format!("Update Sill on {mac} to use this.")),
            Some(..1) if word == "notReady" => (false, not_ready),
            Some(..1) => (false, mac_off),
            _ => match word {
                "off" => (false, mac_off),
                "notReady" => (false, not_ready),
                "refused" => (true, format!("{mac} stopped taking this computer\u{2019}s microphone because it kept starting over. It tries again within a minute. To try now, disconnect and connect again.")),
                "another" if !self.on => match state.and_then(|s| s.device.as_deref()).filter(|d| !d.is_empty()) {
                    Some(o) => (true, format!("{mac} is using {}\u{2019}s microphone. Turn this on to use this computer\u{2019}s instead.", clean(o))),
                    None => (true, ready(mac)),
                },
                _ if !self.on => (true, ready(mac)),
                _ if self.trouble == Trouble::Missing => (true, "This computer has no microphone to use right now.".into()),
                _ if self.trouble == Trouble::Busy => (true, "The microphone can\u{2019}t be used right now. It comes back by itself.".into()),
                "another" => {
                    let other = state.and_then(|s| s.device.as_deref()).filter(|d| !d.is_empty()).map_or("another device".into(), clean);
                    (true, format!("{mac} is using {other}\u{2019}s microphone. Turn this off and on again to use this one instead."))
                }
                "inUse" => (true, format!("{mac} hears this computer\u{2019}s microphone as Sill Microphone.")),
                _ => (true, format!("Ready: {mac} hears this microphone once an app there uses Sill Microphone.")),
            },
        };
        Some(ShareRow { on: self.on, enabled: enabled || self.on, note, live: self.records(h) && self.trouble == Trouble::None })
    }
}

fn clean(name: &str) -> String {
    sill_net::safetext::label(name, 60)
}

fn ready(mac: &str) -> String {
    format!("Turn this on to use this computer\u{2019}s microphone on {mac}: choose Sill Microphone there, in a call, a recording or dictation. It turns off when Sill closes or connects to another Mac.")
}

#[derive(Clone, Debug, Default)]
pub struct Camera {
    on: bool,
    claim: bool,
    offered: Option<Option<&'static str>>,
    pub trouble: Trouble,
    pub demand: Option<CameraDemand>,
}

impl Camera {
    pub fn set(&mut self, on: bool) {
        self.claim = on && !self.on;
        self.on = on;
        self.trouble = Trouble::None;
        if self.claim {
            // Said anew, so the Mac takes this one.
            self.offered = None;
        }
    }

    pub fn session(&mut self) {
        (self.offered, self.demand) = (None, None);
    }

    fn mac_takes(h: &Host) -> bool {
        h.proven && h.listed && !h.locked && h.camera.unwrap_or(0) >= 1
    }

    fn wanted(h: &Host) -> bool {
        h.camera_state.as_ref().is_some_and(|s| s.wanted())
    }

    fn offering(&self, h: &Host) -> bool {
        self.on && Self::mac_takes(h) && !h.camera_state.as_ref().is_some_and(|s| s.refuses())
    }

    /// What to capture for, while an app on the Mac uses this camera.
    pub fn captures(&self, h: &Host) -> Option<CameraDemand> {
        (self.offering(h) && self.offered.is_some() && Self::wanted(h)).then(|| self.demand.unwrap_or_default())
    }

    pub fn step(&mut self, h: &Host) -> Option<CameraMessage> {
        if self.offering(h) {
            let pause = self.trouble.pause().or((!Self::wanted(h)).then_some("waiting"));
            if self.offered == Some(pause) {
                return None;
            }
            self.offered = Some(pause);
            return Some(CameraMessage::Format(CameraFormat::offer(std::mem::take(&mut self.claim), pause)));
        }
        self.offered.take()?;
        (!self.on && Self::mac_takes(h)).then(|| CameraMessage::Format(CameraFormat::stopped()))
    }

    pub fn row(&self, h: &Host) -> Option<ShareRow> {
        if !h.listed || h.locked {
            return None;
        }
        let mac = &h.mac;
        let state = h.camera_state.as_ref();
        let word = state.map_or("", |s| s.state.as_str());
        let (enabled, note) = match h.camera {
            _ if !h.proven || word == "unpaired" => (false, format!("Pair this computer with {mac} to share its camera.")),
            None => (false, format!("Update Sill on {mac} to share this computer\u{2019}s camera with it.")),
            _ if word == "notReady" => (false, format!("Sill Camera isn\u{2019}t ready on {mac}. In Sill\u{2019}s Settings there, Streaming shows what it needs.")),
            Some(n) if n < 1 || word == "off" => (false, format!("Turn on Use iPhone and iPad cameras in Sill\u{2019}s Settings on {mac} to share this computer\u{2019}s camera with it.")),
            _ if !self.on => (true, format!("Lets apps on {mac}, such as FaceTime or Zoom, use this computer\u{2019}s camera as \u{201c}Sill Camera\u{201d}. The camera turns on only while one of them uses it.")),
            _ if self.trouble == Trouble::Missing => (true, "This computer has no camera Sill can use.".into()),
            _ if self.trouble == Trouble::Busy => (true, "Another app is using the camera. Sill\u{2019}s comes back when it\u{2019}s done.".into()),
            _ if word == "another" => {
                let holder = state.and_then(|s| s.holder.as_deref()).filter(|d| !d.is_empty()).map_or("Another device".into(), clean);
                (true, format!("{holder} is {mac}\u{2019}s camera now. Turn Share Camera off and on to use this computer instead."))
            }
            _ if word == "inUse" => {
                let app = state.and_then(|s| s.app.as_deref()).filter(|d| !d.is_empty()).map_or("An app".into(), clean);
                (true, format!("{app} on {mac} is using this computer\u{2019}s camera."))
            }
            _ => (true, format!("Apps on {mac} can choose \u{201c}Sill Camera\u{201d}. The camera turns on only while one of them uses it.")),
        };
        Some(ShareRow { on: self.on, enabled: enabled || self.on, note, live: self.captures(h).is_some() && self.trouble == Trouble::None })
    }
}

/// The size, rate and bitrate to send for what the Mac asked (`CameraPolicy.format`, `bitrate`).
pub fn camera_format(d: &CameraDemand, away: bool, supports: impl Fn(u32, u32) -> bool) -> (u32, u32, u32, i64) {
    let side = |v: Option<i64>, or: i64| v.unwrap_or(or).clamp(16, 4096) as u32;
    let (mut w, mut h) = (side(d.width, 1280), side(d.height, 720));
    if w < h {
        (w, h) = (h, w);
    }
    if !supports(w, h) || (away && w * h > 1280 * 720) {
        (w, h) = (1280, 720);
    }
    let fps = d.fps.unwrap_or(30).clamp(1, 30) as u32;
    let pixels = (w * h) as f64 * fps as f64 / 30.0;
    let (small, large) = ((1280 * 720) as f64, (1920 * 1080) as f64);
    let mut rate = if pixels <= small { 2.5e6 * pixels / small } else { 2.5e6 + 1.5e6 * ((pixels - small) / (large - small)).min(1.0) };
    if away {
        rate = rate.min(1.2e6);
    }
    if let Some(m) = d.max_bitrate.filter(|m| *m > 0) {
        rate = rate.min(m as f64);
    }
    (w, h, fps, (rate.round() as i64).max(300_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(mic: &str, cam: &str) -> Host {
        Host {
            mac: "Studio".into(),
            listed: true,
            proven: true,
            microphone: Some(1),
            camera: Some(1),
            microphone_state: Some(MicrophoneState { state: mic.into(), ..Default::default() }),
            camera_state: Some(CameraState { state: cam.into(), ..Default::default() }),
            ..Default::default()
        }
    }
    fn offer(claim: bool, pause: Option<&str>) -> Option<MicrophoneMessage> {
        Some(MicrophoneMessage::Format(MicrophoneFormat::offer(claim, pause)))
    }

    #[test]
    fn the_microphone_is_offered_once_and_recorded_only_while_an_app_listens() {
        let mut m = Microphone::default();
        assert_eq!(m.step(&host("idle", "")), None);
        m.set(true);
        assert_eq!(m.step(&host("idle", "")), offer(true, None));
        assert_eq!(m.step(&host("idle", "")), None);
        assert!(!m.records(&host("idle", "")) && m.records(&host("inUse", "")));
        m.trouble = Trouble::Missing;
        assert_eq!(m.step(&host("inUse", "")), offer(false, Some("unavailable")));
        // A reconnect offers again, without a claim.
        m.session();
        assert!(!m.records(&host("inUse", "")), "nothing goes before the offer");
        assert_eq!(m.step(&host("inUse", "")), offer(false, Some("unavailable")));
        m.set(false);
        assert_eq!(m.step(&host("inUse", "")), Some(MicrophoneMessage::End));
        assert_eq!(m.step(&host("inUse", "")), None);
        assert_eq!(m.step(&host("idle", "")), None);
        // Wanted for a connection that offers none: said once.
        assert_eq!(m.step(&host("inUse", "")), Some(MicrophoneMessage::End));
    }

    #[test]
    fn nothing_goes_to_a_mac_that_does_not_take_it() {
        let (mut m, mut c) = (Microphone::default(), Camera::default());
        m.set(true);
        c.set(true);
        for h in [
            Host { proven: false, ..host("inUse", "inUse") },
            Host { locked: true, ..host("inUse", "inUse") },
            Host { microphone: Some(0), camera: Some(0), ..host("inUse", "inUse") },
            Host { microphone: None, camera: None, ..host("inUse", "inUse") },
        ] {
            assert_eq!((m.step(&h), c.step(&h)), (None, None));
            assert!(!m.records(&h) && c.captures(&h).is_none());
        }
    }

    #[test]
    fn the_camera_waits_until_an_app_uses_it() {
        let mut c = Camera::default();
        c.set(true);
        let say = |claim, pause| Some(CameraMessage::Format(CameraFormat::offer(claim, pause)));
        assert_eq!(c.step(&host("", "idle")), say(true, Some("waiting")));
        assert_eq!(c.captures(&host("", "idle")), None);
        assert_eq!(c.step(&host("", "inUse")), say(false, None));
        assert_eq!(c.captures(&host("", "inUse")), Some(CameraDemand::default()));
        // The Mac's own switch off ends the offer without a word; back on, it is offered again.
        assert_eq!(c.step(&host("", "off")), None);
        assert_eq!(c.step(&host("", "idle")), say(false, Some("waiting")));
        c.set(false);
        assert_eq!(c.step(&host("", "idle")), Some(CameraMessage::Format(CameraFormat::stopped())));
        assert_eq!(c.step(&host("", "idle")), None);
    }

    #[test]
    fn rows_say_what_is_missing() {
        let m = Microphone::default();
        assert!(m.row(&Host::default()).is_none());
        let older = Host { microphone: None, camera: None, ..host("", "") };
        assert!(!m.row(&older).unwrap().enabled && !Camera::default().row(&older).unwrap().enabled);
        let r = m.row(&host("idle", "")).unwrap();
        assert!(r.enabled && r.note.contains("choose Sill Microphone"));
        let r = Camera::default().row(&host("", "notReady")).unwrap();
        assert!(!r.enabled && r.note.contains("isn\u{2019}t ready on Studio"));
    }

    #[test]
    fn the_format_follows_the_demand_the_camera_and_the_way() {
        let d = CameraDemand { width: Some(1920), height: Some(1080), fps: Some(60), ..Default::default() };
        assert_eq!(camera_format(&d, false, |_, _| true), (1920, 1080, 30, 4_000_000));
        assert_eq!(camera_format(&d, true, |_, _| true), (1280, 720, 30, 1_200_000));
        assert_eq!(camera_format(&d, false, |w, _| w <= 1280), (1280, 720, 30, 2_500_000));
        let capped = CameraDemand { max_bitrate: Some(1_000_000), ..Default::default() };
        assert_eq!(camera_format(&capped, false, |_, _| true).3, 1_000_000);
    }
}
