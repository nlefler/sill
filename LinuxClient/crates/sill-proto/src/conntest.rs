//! The Connection Test's messages (kind 62, ConnectionTestWire.swift) and what one test measured
//! (ConnectionTest.swift). Type 1, a step this device asks for; type 2, the Mac's answer; type 3, padding both ways.

use crate::{decode_json, encode_json, Kind, Message, HEADER_LENGTH};
use serde::{Deserialize, Serialize};

const MAX_JSON: usize = 16 * 1024;
/// One message of padding, its header in it.
pub const TEST_PIECE: usize = 64 * 1024;

fn real(v: Option<f64>) -> Option<f64> {
    v.filter(|v| v.is_finite() && (0.0..10_000_000.0).contains(v))
}
fn whole(v: Option<i64>, lo: i64, hi: i64) -> Option<i64> {
    v.filter(|v| (lo..=hi).contains(v))
}
fn word(v: &mut Option<String>, known: &[&str]) {
    if v.as_deref().is_some_and(|v| !known.contains(&v)) {
        *v = None;
    }
}

/// Round trips, in milliseconds to a tenth.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trips {
    pub middle: f64,
    /// The one nine in ten are under.
    pub most: f64,
    pub worst: f64,
    pub jitter: f64,
    pub sent: i64,
    pub lost: i64,
}

impl Trips {
    /// From the milliseconds each took, in the order they were sent; `None` when none came back.
    pub fn of(ms: &[f64], sent: usize) -> Option<Trips> {
        let good: Vec<f64> = ms.iter().copied().filter(|v| v.is_finite() && *v >= 0.0).collect();
        if good.is_empty() {
            return None;
        }
        let mut s = good.clone();
        s.sort_by(f64::total_cmp);
        let mid = s.len() / 2;
        let steps: f64 = good.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        Some(Trips {
            middle: tenth(if s.len() % 2 == 1 { s[mid] } else { (s[mid - 1] + s[mid]) / 2.0 }),
            most: tenth(s[((s.len() as f64 * 0.9).ceil() as usize).max(1) - 1]),
            worst: tenth(s[s.len() - 1]),
            jitter: tenth(if good.len() > 1 { steps / (good.len() - 1) as f64 } else { 0.0 }),
            sent: sent.max(good.len()) as i64,
            lost: sent.saturating_sub(good.len()) as i64,
        })
    }
    pub fn lost_share(&self) -> f64 {
        if self.sent > 0 { self.lost as f64 / self.sent as f64 } else { 0.0 }
    }
    fn cleaned(self) -> Option<Trips> {
        let ok = [self.middle, self.most, self.worst, self.jitter].iter().all(|v| real(Some(*v)).is_some())
            && (1..=100_000).contains(&self.sent)
            && (0..=self.sent).contains(&self.lost);
        ok.then_some(self)
    }
}

pub fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

macro_rules! figures {
    ($(#[$m:meta])* $name:ident { $($(#[$f:meta])* $field:ident: $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        pub struct $name { $($(#[$f])* #[serde(skip_serializing_if = "Option::is_none")] pub $field: Option<$t>),* }
    };
}

figures! {
    /// One machine: its link, its way to the router, and itself. What is not known is left out, never guessed.
    Side {
        /// "wifi", "ethernet", "cable", "cellular", "direct".
        link: String,
        /// Wi-Fi's generation, band in GHz, channel, width in MHz, rate in Mb/s, signal and noise in dBm.
        wifi: i64, band: String, channel: i64, width: i64, rate: i64, signal: i64, noise: i64,
        /// A cable's or a port's speed in Mb/s.
        speed: i64,
        quality: String, cellular: String,
        router: Trips, router_silent: bool,
        low_power: bool, heat: String, vpn: bool, online: bool, low_data: bool,
        direct_wireless: bool, wifi_on: bool, firewall: String,
        model: String, system: String, app: String,
    }
}

/// A version as a report may carry it: one to three numbers of up to three digits, a build in brackets.
pub fn clean_version(s: &str) -> bool {
    let (v, build) = match s.split_once(" (") {
        Some((v, b)) => (v, b.strip_suffix(')')),
        None => (s, Some("0")),
    };
    let parts: Vec<&str> = v.split('.').collect();
    s.len() <= 24
        && parts.len() <= 3
        && parts.iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_digit()))
        && build.is_some_and(|b| (1..=8).contains(&b.len()) && b.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
}

fn clean_model(s: &str) -> bool {
    let Some((a, b)) = s.split_once(',') else { return false };
    let letters = a.bytes().take_while(u8::is_ascii_alphabetic).count();
    s.len() <= 24
        && letters > 0
        && letters < a.len()
        && a.bytes().skip(letters).all(|c| c.is_ascii_digit())
        && !b.is_empty()
        && b.bytes().all(|c| c.is_ascii_digit())
}

impl Side {
    /// What came from the other machine, held to its form.
    pub fn cleaned(mut self) -> Side {
        self.model = self.model.filter(|m| clean_model(m));
        self.system = self.system.filter(|v| clean_version(v));
        self.app = self.app.filter(|v| clean_version(v));
        word(&mut self.band, &["2.4", "5", "6"]);
        word(&mut self.cellular, &["5G", "LTE", "3G"]);
        self.wifi = whole(self.wifi, 1, 9);
        self.channel = whole(self.channel, 1, 999);
        self.width = whole(self.width, 1, 999);
        self.rate = whole(self.rate, 1, 1_000_000);
        self.speed = whole(self.speed, 1, 1_000_000);
        self.signal = whole(self.signal, -200, -1);
        self.noise = whole(self.noise, -200, -1);
        self.router = self.router.and_then(Trips::cleaned);
        self
    }
}

figures! {
    /// The way between the two.
    Between {
        trips: Trips,
        /// The same while the test's picture ran.
        busy: Trips,
        /// Mb/s, to this computer and to the Mac.
        down: f64, up: f64,
        /// Percent TCP sent again.
        resent: f64,
        away: bool,
    }
}

figures! {
    /// The test's own moving picture.
    Picture {
        width: i64, height: i64, mbps: i64, bitrate: i64, software: bool,
        /// Frames a second: what the Mac put in, what its encoder made, what arrived, what this screen showed.
        sent: f64, encoded: f64, arrived: f64, shown: f64, arrived_only: bool,
        fps: i64, encode_ms: f64, encode_max_ms: f64,
        to_screen: f64, give: f64, lead: f64, slowest: f64, first: f64, first_ms: f64,
        standard: bool, prioritized: bool,
    }
}

impl Picture {
    pub fn cleaned(mut self) -> Picture {
        self.width = whole(self.width, 1, 100_000);
        self.height = whole(self.height, 1, 100_000);
        self.fps = whole(self.fps, 1, 1000);
        self.mbps = whole(self.mbps, 1, 100_000);
        self.bitrate = whole(self.bitrate, 1, 1_000_000_000);
        for v in [
            &mut self.sent, &mut self.encoded, &mut self.arrived, &mut self.shown, &mut self.encode_ms, &mut self.encode_max_ms,
            &mut self.to_screen, &mut self.give, &mut self.lead, &mut self.slowest, &mut self.first, &mut self.first_ms,
        ] {
            *v = real(*v);
        }
        self
    }
}

/// One test, as both machines keep it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    /// Seconds since 1970.
    pub at: f64,
    pub device: Side,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<Side>,
    pub between: Between,
    pub picture: Picture,
    /// Why the speeds and the picture were not tested; none: they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_skip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_skip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_alone: Option<bool>,
}

impl TestReport {
    pub fn away(&self) -> bool {
        self.between.away == Some(true)
    }
}

/// Type 1, device to host. `step`: "start", "down", "up", "upEnd", "picture", "result", "end".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TestAsk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<TestReport>,
}

/// Type 2, host to device, to a step by its word.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<Side>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_skip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_skip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // a few at a time, never stored
pub enum TestMessage {
    Ask(TestAsk),
    Answer(TestAnswer),
    /// Its bytes, header and all.
    Padding(usize),
}

impl TestMessage {
    pub fn decode(d: &[u8]) -> Option<TestMessage> {
        match d.first()? {
            3 => Some(TestMessage::Padding(d.len() + HEADER_LENGTH)),
            _ if d.len() > MAX_JSON + 1 => None,
            1 => decode_json(&d[1..]).map(TestMessage::Ask),
            2 => decode_json::<TestAnswer>(&d[1..]).map(|mut a| {
                a.mac = a.mac.map(Side::cleaned);
                a.picture = a.picture.map(Picture::cleaned);
                a.mbps = real(a.mbps);
                a.resent = real(a.resent);
                a.seconds = real(a.seconds).map(|s| s.min(8.0));
                TestMessage::Answer(a)
            }),
            _ => None,
        }
    }
    /// `None` for one over the cap, and for padding, whose bytes are the sender's to make.
    pub fn message(&self) -> Option<Message> {
        let d = match self {
            TestMessage::Ask(a) => [&[1u8][..], &encode_json(a)].concat(),
            TestMessage::Answer(a) => [&[2u8][..], &encode_json(a)].concat(),
            TestMessage::Padding(_) => return None,
        };
        (d.len() <= MAX_JSON + 1).then(|| Message::client(Kind::ConnectionTest, d))
    }
}

/// What came of a burst of padding: its speed once it runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Burst {
    began: Option<f64>,
    marks: Vec<(f64, u64)>,
    pub bytes: u64,
}

impl Burst {
    /// `count` bytes were here at `at` (seconds of any steady clock).
    pub fn came(&mut self, count: usize, at: f64) {
        self.began.get_or_insert(at);
        self.bytes += count as u64;
        self.marks.push((at, self.bytes));
    }
    /// Mb/s over the burst but its first half second (a quarter, of a shorter one), since TCP begins slowly.
    pub fn mbps(&self) -> Option<f64> {
        let (began, last) = (self.began?, *self.marks.last()?);
        if last.0 - began < 0.01 {
            return None;
        }
        let from = began + ((last.0 - began) / 4.0).min(0.5);
        let start = *self.marks.iter().rev().find(|m| m.0 <= from)?;
        (last.0 > start.0 && last.1 > start.1).then(|| tenth((last.1 - start.1) as f64 * 8.0 / (last.0 - start.0) / 1e6))
    }
    /// Mb/s of the last quarter second.
    pub fn now(&self, at: f64) -> Option<f64> {
        let last = *self.marks.last()?;
        let start = *self.marks.iter().rev().find(|m| m.0 <= at - 0.25)?;
        (last.0 > start.0).then(|| (last.1 - start.1) as f64 * 8.0 / (last.0 - start.0) / 1e6)
    }
}
