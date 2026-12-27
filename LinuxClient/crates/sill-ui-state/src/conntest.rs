//! What a Connection Test's figures mean and the words for them (ConnectionTest.swift, ConnectionTestWords.swift): the
//! verdict of each part, the weak spot, what to do, every figure, and the text Copy Results gives. The app's `conntest`
//! module measures.

use sill_proto::{tenth, Picture, Side, TestReport, Trips, QUALITY_PRESETS};

/// How long and how much (`ConnectionTest.Limits`).
pub mod limits {
    pub const TRIPS: usize = 50;
    pub const TRIP_GAP: f64 = 0.1;
    pub const ROUTER_PINGS: usize = 20;
    pub const ROUTER_GAP: f64 = 0.05;
    pub const BURST: f64 = 2.0;
    /// The picture's first seconds, told apart and never judged, and the fewest after them that say what lasts.
    pub const SETTLE: f64 = 3.0;
    pub const STEADY: usize = 2;
    pub const TOTAL: f64 = 20.0;
    pub const TOTAL_OLDER: f64 = 6.0;
    pub fn up_bytes(away: bool) -> u64 {
        if away { 5_000_000 } else { 100_000_000 }
    }
    /// The most a whole test sends either way.
    pub fn most(away: bool) -> u64 {
        if away { 8_000_000 + 5_000_000 + 12_000_000 } else { 100_000_000 + 100_000_000 + 300_000_000 }
    }
    /// How much padding may wait in the connection: 50 ms of what goes through.
    pub fn waiting(bytes_per_second: f64) -> u64 {
        ((bytes_per_second * 0.05) as u64).max(4 * sill_proto::TEST_PIECE as u64).min(1 << 20)
    }
}

/// The steps as they run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Running {
    #[default]
    Links,
    Trips,
    Down,
    Up,
    Picture,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestLive {
    pub step: Running,
    pub steps: Vec<Running>,
    pub said: Vec<(Running, String)>,
    pub left: f64,
    /// Mb/s as the running burst goes.
    pub curve: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestView {
    pub live: Option<TestLive>,
    pub report: Option<TestReport>,
}

/// Worse is later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Good,
    Fair,
    Poor,
}
use Verdict::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Device,
    Mac,
    Between,
    Picture,
    Internet,
}
pub const PARTS: [Part; 5] = [Part::Device, Part::Mac, Part::Between, Part::Picture, Part::Internet];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Link,
    Router,
    Signal,
    Quality,
    Heat,
    Firewall,
    Trips,
    Speed,
    Frames,
    Online,
}

/// Where the frames a picture lacks went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Mac,
    Way,
    Device,
}

/// The share of what a link carries that a stream may need.
const FITS: f64 = 0.7;

fn judge(v: f64, good: f64, fair: f64) -> Verdict {
    if v <= good { Good } else if v <= fair { Fair } else { Poor }
}

/// The last one sent may still be under way at the end.
fn judge_lost(t: &Trips) -> Verdict {
    if t.lost < 2 { Good } else { judge(t.lost_share(), 0.02, 0.1) }
}

fn judge_trips(t: &Trips, away: bool) -> Verdict {
    let (m, n) = if away { (judge(t.middle, 40.0, 90.0), judge(t.most, 90.0, 180.0)) } else { (judge(t.middle, 10.0, 30.0), judge(t.most, 25.0, 60.0)) };
    m.max(n).max(judge_lost(t))
}

fn judge_router(t: &Trips) -> Verdict {
    judge(t.middle, 10.0, 30.0).max(judge(t.most, 25.0, 60.0)).max(judge(t.lost_share(), 0.05, 0.15))
}

/// The picture's own finding; the others lean on it, so it stands alone.
fn frames_verdict(r: &TestReport) -> Option<Verdict> {
    let (sent, shown) = (r.picture.sent.filter(|s| *s > 0.0)?, r.picture.shown?);
    let share = shown / sent;
    Some(if share >= 0.97 { Good } else if share >= 0.9 { Fair } else { Poor })
}

/// What limits a picture that is not good: whichever loses the most frames.
pub fn limit(r: &TestReport) -> Option<Limit> {
    let p = &r.picture;
    if frames_verdict(r)? == Good {
        return None;
    }
    let (sent, encoded, arrived, shown) = (p.sent?, p.encoded?, p.arrived?, p.shown?);
    let mut worst = (Limit::Mac, sent - encoded);
    for l in [(Limit::Way, encoded.min(sent) - arrived), (Limit::Device, arrived - shown)] {
        if l.1 > worst.1 {
            worst = l;
        }
    }
    Some(worst.0)
}

/// What the stream needs of what got through to this computer.
pub fn need(r: &TestReport) -> Option<f64> {
    let down = r.between.down.filter(|d| *d > 0.0)?;
    Some(r.picture.mbps? as f64 / down)
}

/// The round trips as they are judged: how long by the still ones; how even, and how many came back, by those while the
/// picture moved.
fn trips_judged(r: &TestReport) -> Option<Trips> {
    let mut t = r.between.trips.clone()?;
    if let (Some(_), Some(b)) = (frames_verdict(r), &r.between.busy) {
        (t.most, t.worst, t.sent, t.lost) = (b.most, b.worst.max(t.middle), b.sent, b.lost);
    }
    Some(t)
}

/// What the Quality needs of what gets through, by what it cost.
fn speed_judged(r: &TestReport) -> Option<Verdict> {
    let share = need(r)?;
    if frames_verdict(r).is_none() {
        return Some(judge(share, FITS, 1.0));
    }
    Some(if limit(r) != Some(Limit::Way) || share < 0.5 { Good } else if share <= FITS { Fair } else { Poor })
}

fn way_costs(r: &TestReport) -> bool {
    trips_judged(r).is_some_and(|t| judge_trips(&t, r.away()) > Good) || speed_judged(r).is_some_and(|v| v > Good) || limit(r) == Some(Limit::Way)
}

fn link_costs(p: Part, r: &TestReport) -> bool {
    let slow = |s: Option<&Side>| s.and_then(|s| s.router.as_ref()).is_some_and(|t| judge_router(t) > Good);
    let (own, other) = if p == Part::Mac { (r.mac.as_ref(), Some(&r.device)) } else { (Some(&r.device), r.mac.as_ref()) };
    way_costs(r) && (slow(own) || !slow(other))
}

fn heat_costs(p: Part, r: &TestReport) -> bool {
    match frames_verdict(r) {
        None => true,
        Some(Good) => false,
        Some(_) => match limit(r) {
            Some(Limit::Mac) => p == Part::Mac,
            Some(_) => p == Part::Device,
            None => true,
        },
    }
}

fn is(v: &Option<String>, w: &str) -> bool {
    v.as_deref() == Some(w)
}

/// A machine's own findings, none that the figures contradict.
fn side(s: &Side, p: Part, r: &TestReport) -> Vec<(Cause, Verdict)> {
    let mut out = vec![];
    let unmeasured = r.between.trips.is_none() && need(r).is_none();
    if s.link.as_deref().is_some_and(|l| ["wifi", "ethernet", "cable", "cellular", "direct"].contains(&l)) {
        out.push((Cause::Link, Good));
    }
    if let Some(t) = s.router.as_ref().filter(|_| unmeasured || way_costs(r)) {
        out.push((Cause::Router, judge_router(t)));
    }
    let costs = link_costs(p, r);
    if let Some(signal) = s.signal.filter(|_| is(&s.link, "wifi") && (unmeasured || costs)) {
        out.push((Cause::Signal, judge(-signal as f64, 67.0, 75.0)));
    }
    match s.quality.as_deref().filter(|_| costs) {
        Some("good") => out.push((Cause::Quality, Good)),
        Some("moderate") => out.push((Cause::Quality, Fair)),
        Some("minimal") => out.push((Cause::Quality, Poor)),
        _ => {}
    }
    match s.heat.as_deref().filter(|_| heat_costs(p, r)) {
        Some("serious") => out.push((Cause::Heat, Fair)),
        Some("critical") => out.push((Cause::Heat, Poor)),
        _ => {}
    }
    if is(&s.firewall, "blocks") {
        out.push((Cause::Firewall, Poor));
    }
    out
}

/// Everything a part's figures say, each judged; empty: nothing was measured.
fn findings(p: Part, r: &TestReport) -> Vec<(Cause, Verdict)> {
    match p {
        Part::Device => side(&r.device, p, r),
        Part::Mac => r.mac.as_ref().map(|m| side(m, p, r)).unwrap_or_default(),
        Part::Between => {
            let t = trips_judged(r).map(|t| (Cause::Trips, judge_trips(&t, r.away())));
            t.into_iter().chain(speed_judged(r).map(|v| (Cause::Speed, v))).collect()
        }
        Part::Picture => frames_verdict(r).map(|v| (Cause::Frames, v)).into_iter().collect(),
        Part::Internet => {
            let said: Vec<bool> = [r.device.online, r.mac.as_ref().and_then(|m| m.online)].into_iter().flatten().collect();
            if said.is_empty() { vec![] } else { vec![(Cause::Online, if said.iter().all(|s| *s) { Good } else { Poor })] }
        }
    }
}

pub fn verdict(p: Part, r: &TestReport) -> Option<Verdict> {
    findings(p, r).into_iter().map(|f| f.1).max()
}

/// What made a part as bad as it is, the first of the worst.
fn cause(p: Part, r: &TestReport) -> Option<Cause> {
    let v = verdict(p, r).filter(|v| *v > Good)?;
    findings(p, r).into_iter().find(|f| f.1 == v).map(|f| f.0)
}

/// The whole test's verdict, the part to blame for one that is not good, and whether something was not tested.
pub fn overall(r: &TestReport) -> Option<(Verdict, Option<Part>, bool)> {
    // At home the picture never touches the internet.
    let judged: Vec<(Part, Verdict)> = PARTS.into_iter().filter(|p| *p != Part::Internet || r.away()).filter_map(|p| Some((p, verdict(p, r)?))).collect();
    let worst = judged.iter().map(|j| j.1).max()?;
    let partly = r.speed_skip.is_some() || r.picture_skip.is_some() || r.mac.is_none();
    if worst == Good {
        return Some((worst, None, partly));
    }
    let bad: Vec<Part> = judged.iter().filter(|j| j.1 == worst).map(|j| j.0).collect();
    let mut weak = bad[0];
    if bad.contains(&Part::Device) && bad.contains(&Part::Mac) {
        let most = |s: Option<&Side>| s.and_then(|s| s.router.as_ref()).map_or(0.0, |t| t.most);
        weak = if most(r.mac.as_ref()) >= most(Some(&r.device)) { Part::Mac } else { Part::Device };
    } else if ![Part::Device, Part::Mac].contains(&weak) && r.away() && bad.contains(&Part::Internet) {
        weak = Part::Internet;
    }
    Some((worst, Some(weak), partly))
}

/// The best quality below the running one that fits what got through.
fn fits(r: &TestReport) -> Option<&'static str> {
    let (bitrate, fps, down) = (r.picture.bitrate?, r.picture.fps?, r.between.down?);
    let ok = |b: i64| b < bitrate && b as f64 * fps.max(1) as f64 / 60.0 <= down * 1e6 * FITS;
    QUALITY_PRESETS.iter().filter(|q| ok(q.1)).max_by_key(|q| q.1).map(|q| q.0)
}

/// The Mac's own Wi-Fi carried the test, which Direct Wireless takes off its channel for moments, and something says so.
fn direct_wireless_costs(r: &TestReport) -> bool {
    let Some(m) = r.mac.as_ref().filter(|m| m.direct_wireless == Some(true) && is(&m.link, "wifi")) else { return false };
    let own = side(m, Part::Mac, r).iter().any(|f| f.1 > Good) && !matches!(cause(Part::Mac, r), Some(Cause::Heat | Cause::Firewall));
    own || trips_judged(r).is_some_and(|t| judge_trips(&t, r.away()) > Good) || limit(r) == Some(Limit::Way)
}

/// One second of the test's picture: when it closed since the picture began, and its frames.
pub type Second = (f64, f64);

/// The frames of some seconds: the middle one's, and the slowest's.
fn pace(s: &[Second]) -> Option<(f64, f64)> {
    let mut v: Vec<f64> = s.iter().map(|s| s.1).collect();
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    Some((tenth(if v.len() % 2 == 1 { *v.get(mid)? } else { (v.get(mid.checked_sub(1)?)? + v[mid]) / 2.0 }), tenth(v[0])))
}

/// This computer's seconds into the picture the Mac described, and why it says nothing, if it does not. The steady ones
/// are judged; a picture too short to be steady counts if it came whole.
pub fn frames(arrived: &[Second], shown: &[Second], length: f64, p: &mut Picture) -> Option<&'static str> {
    let whole = |s: &[Second]| s.iter().copied().filter(|s| s.0 >= 1.0 && s.0 <= length + 0.1).collect::<Vec<_>>();
    let steady = |s: &[Second]| {
        let late: Vec<Second> = s.iter().copied().filter(|s| s.0 - 1.0 >= limits::SETTLE).collect();
        pace(&late).filter(|_| late.len() >= limits::STEADY)
    };
    let (arrived, shown) = (whole(arrived), whole(shown));
    // A second a hair longer than one counts no more than was sent.
    let sent = p.sent;
    let held = |v: f64| sent.map_or(v, |s| v.min(s));
    if let Some((frames, slowest)) = steady(&shown) {
        p.arrived = steady(&arrived).map(|a| held(a.0));
        (p.shown, p.slowest) = (Some(held(frames)), Some(held(slowest)));
        p.first = shown.first().map(|s| held(tenth(s.1)));
        return None;
    }
    match (pace(&shown), sent) {
        (Some((first, _)), Some(s)) if s > 0.0 && first / s >= 0.97 => {
            p.shown = Some(held(first));
            None
        }
        _ => {
            (p.sent, p.shown) = (None, None);
            Some("short")
        }
    }
}

/// The first second where it is worth a word.
fn slow_start(p: &Picture) -> Option<f64> {
    p.first.filter(|f| p.shown.is_some_and(|s| *f < 0.9 * s))
}

// ---- the words

/// Who reads, and what the two machines are called.
#[derive(Clone, Debug)]
pub struct Viewer {
    pub device: String,
    pub mac: String,
    device_in: String,
    mac_in: String,
    here: bool,
}

impl Viewer {
    pub fn here(mac: &str) -> Viewer {
        Viewer { device: "This computer".into(), mac: mac.into(), device_in: "this computer".into(), mac_in: mac.into(), here: true }
    }
    /// The copied text's: no name of either.
    fn nobody() -> Viewer {
        Viewer { device: "Linux PC".into(), mac: "Mac".into(), device_in: "the Linux PC".into(), mac_in: "the Mac".into(), here: false }
    }
    pub fn part(&self, p: Part) -> &str {
        match p {
            Part::Device => &self.device,
            Part::Mac => &self.mac,
            Part::Between => "Between Them",
            Part::Picture => "The Picture",
            Part::Internet => "Internet",
        }
    }
    pub fn step(&self, s: Running) -> String {
        match s {
            Running::Links => "The two links".into(),
            Running::Trips => "Round trips".into(),
            Running::Down => format!("Speed to {}", self.device_in),
            Running::Up => format!("Speed to {}", self.mac_in),
            Running::Picture => "A moving picture".into(),
        }
    }
}

pub const COPY_NOTE: &str = "Copies every figure as text for a bug report, without names or addresses.";

pub fn start_note(away: bool, older: bool, mac: &str) -> String {
    let mb = limits::most(away) / 1_000_000;
    if older {
        format!("Takes about 5 seconds. {mac} has an older Sill, so only this side is tested.")
    } else if away {
        format!("Takes about 20 seconds; the picture pauses meanwhile. Away from home it uses up to {mb} MB of data.")
    } else {
        format!("Takes about 20 seconds; the picture pauses meanwhile. It sends up to {mb} MB over your own network, nothing over the internet.")
    }
}

pub fn running_note(mac: &str) -> String {
    format!("The picture is paused and comes back when the test ends. Nothing on {mac}\u{2019}s own screen changes.")
}

pub fn seconds_left(left: f64) -> String {
    match left.ceil().max(1.0) as i64 {
        1 => "1 second left".into(),
        n => format!("{n} seconds left"),
    }
}

pub fn word(v: Option<Verdict>) -> &'static str {
    match v {
        Some(Good) => "Good",
        Some(Fair) => "Fair",
        Some(Poor) => "Poor",
        None => "Skipped",
    }
}

fn number(v: f64) -> String {
    if v < 10.0 { tenth(v).to_string() } else { v.round().to_string() }
}
pub fn time(v: f64) -> String {
    if v < 2.0 { format!("{} ms", number(v)) } else { format!("{} ms", v.round()) }
}
pub fn rate(mbps: f64) -> String {
    format!("{} Mbps", number(mbps))
}
fn wire(mbps: i64) -> String {
    if mbps >= 1000 { format!("{} Gb/s", mbps as f64 / 1000.0) } else { format!("{mbps} Mb/s") }
}

fn quality(p: &Picture) -> Option<String> {
    let (bitrate, fps) = (p.bitrate?, p.fps?);
    let name = QUALITY_PRESETS.iter().find(|q| q.1 == bitrate).map_or("Custom", |q| q.0);
    Some(format!("{name} at {fps} fps"))
}

fn link(s: &Side) -> Option<String> {
    let at = |name: &str| s.speed.map_or(name.to_string(), |v| format!("{name}, {}", wire(v)));
    Some(match s.link.as_deref()? {
        "wifi" => match (s.wifi, &s.band) {
            (_, Some(b)) => format!("{b} GHz Wi\u{2011}Fi"),
            (Some(g), None) => format!("Wi\u{2011}Fi {g}"),
            _ => "Wi\u{2011}Fi".into(),
        },
        "ethernet" => at("Ethernet"),
        "cable" => at("USB cable"),
        "cellular" => s.cellular.clone().unwrap_or("Cellular".into()),
        "direct" => "Direct Wireless".into(),
        _ => return None,
    })
}

pub fn short_link(s: &Side) -> Option<String> {
    link(s).map(|l| l.split(',').next().unwrap().to_string())
}

fn machine(s: &Side, p: Part, r: &TestReport) -> String {
    let strength = match (s.signal.filter(|_| is(&s.link, "wifi")), s.quality.as_deref()) {
        (Some(v), _) => Some(if v >= -67 { "good signal" } else if v >= -75 { "fair signal" } else { "weak signal" }),
        (_, Some("good")) => Some("good link"),
        (_, Some("moderate")) if link_costs(p, r) => Some("fair link"),
        (_, Some("minimal")) if link_costs(p, r) => Some("weak link"),
        _ => None,
    };
    let first: Vec<String> = link(s).into_iter().chain(strength.map(String::from)).collect();
    let mut parts = vec![];
    if !first.is_empty() {
        parts.push(first.join(", "));
    }
    if let Some(t) = &s.router {
        let slow = judge_router(t) > Good;
        let worst = if slow { format!(", worst {}", t.worst.round()) } else { String::new() };
        let lost = if slow && t.lost > 0 { format!(", {} of {} lost", t.lost, t.sent) } else { String::new() };
        parts.push(format!("router in {}{worst}{lost}", time(t.middle)));
    } else if s.router_silent == Some(true) {
        parts.push("the router doesn\u{2019}t answer pings".into());
    }
    if matches!(s.heat.as_deref(), Some("serious" | "critical")) {
        parts.push("hot".into());
    }
    if is(&s.firewall, "blocks") {
        parts.push("the firewall keeps devices out".into());
    }
    if parts.is_empty() { "Not known".into() } else { parts.join(" \u{b7} ") }
}

/// Under a part's name.
pub fn line(p: Part, r: &TestReport, v: &Viewer) -> String {
    match p {
        Part::Device => machine(&r.device, p, r),
        Part::Mac => r.mac.as_ref().map_or_else(|| format!("Update Sill on {} to test its side.", v.mac_in), |m| machine(m, p, r)),
        Part::Between => {
            let mut parts = vec![];
            if let Some(t) = trips_judged(r) {
                let slow = judge_trips(&t, r.away()) > Good;
                parts.push(format!("{} round trip{}", time(t.middle), if slow { format!(", worst {}", t.worst.round()) } else { String::new() }));
            }
            if let Some(d) = r.between.down {
                let back = r.between.up.map_or(String::new(), |u| format!(", {} back", number(u)));
                parts.push(if v.here { format!("{} Mbps here{back}", number(d)) } else { format!("{} Mbps to {}{back}", number(d), v.device_in) });
            }
            if r.device.vpn == Some(true) || r.mac.as_ref().is_some_and(|m| m.vpn == Some(true)) {
                parts.push("by VPN".into());
            }
            if parts.is_empty() { "No answer came.".into() } else { parts.join(" \u{b7} ") }
        }
        Part::Picture => {
            let (Some(sent), Some(shown)) = (r.picture.sent, r.picture.shown) else {
                return match r.picture_skip.as_deref().unwrap_or("other") {
                    "streaming" => "The test would interrupt the other device\u{2019}s picture.".into(),
                    "still" => "Nothing is streaming.".into(),
                    "short" => "It ran too briefly to judge.".into(),
                    s => because(s, v),
                };
            };
            let verb = if r.picture.arrived_only == Some(true) { "arrived" } else { "shown" };
            let first = slow_start(&r.picture).map_or(String::new(), |f| format!(" \u{b7} {} fps in the first second", f.round()));
            format!("{} of {} fps {verb}{first}", shown.round(), sent.round())
        }
        Part::Internet => {
            let mut out = match (r.device.online, r.mac.as_ref().and_then(|m| m.online)) {
                (Some(true), Some(true)) => "Both are online.".into(),
                (Some(false), Some(false)) => "Neither is online.".into(),
                (Some(false), _) => format!("{} isn\u{2019}t online.", v.device),
                (_, Some(false)) => format!("{} isn\u{2019}t online, macOS says.", v.mac),
                (Some(true), None) => format!("{} is online.", v.device),
                (None, Some(true)) => format!("{} is online, macOS says.", v.mac),
                (None, None) => return "Not known".into(),
            };
            out += if r.away() { " The speeds above are the internet\u{2019}s, both ways." } else { " At home, Sill doesn\u{2019}t use it." };
            out
        }
    }
}

/// One sentence for a reason something was not tested.
fn because(skip: &str, v: &Viewer) -> String {
    match skip {
        "streaming" => format!("Another device is streaming from {} too.", v.mac_in),
        "locked" => format!("{} is locked.", v.mac),
        "recording" => "The stream is being recorded.".into(),
        "busy" => "A file, the camera or the microphone is using the connection.".into(),
        "still" => "Nothing is streaming, so there was no picture to test.".into(),
        "older" => "A newer Sill for Mac tests more here.".into(),
        "short" => "The picture ran too briefly to judge.".into(),
        "stopped" => "The test stopped before it was done.".into(),
        _ => format!("{} couldn\u{2019}t test more now.", v.mac),
    }
}

fn missing(r: &TestReport, v: &Viewer) -> Option<String> {
    let why = r.speed_skip.as_deref().or(r.picture_skip.as_deref()).or(r.mac.is_none().then_some("older"))?;
    let words = because(why, v);
    if ["older", "still", "short", "stopped"].contains(&why) {
        return Some(words);
    }
    let what = match (&r.speed_skip, &r.picture_skip) {
        (Some(_), Some(_)) => "the speed and the picture weren\u{2019}t tested",
        (Some(_), None) => "the speed wasn\u{2019}t tested",
        _ => "the picture wasn\u{2019}t tested",
    };
    Some(format!("{}, so {what}.", words.trim_end_matches('.')))
}

/// "Good", "Good, as Far as Tested", "Poor".
pub fn headline(r: &TestReport) -> String {
    match overall(r) {
        Some((v, _, partly)) => format!("{}{}", word(Some(v)), if partly { ", as Far as Tested" } else { "" }),
        None => "Nothing Tested".into(),
    }
}

/// Under it: what the link carries, or the weak spot.
pub fn answer(r: &TestReport, v: &Viewer) -> String {
    let missing = missing(r, v);
    let Some((_, weak, _)) = overall(r) else { return missing.unwrap_or("No answer came.".into()) };
    let said = match weak {
        Some(w) => weak_spot(w, r, v),
        None => match (quality(&r.picture), need(r), r.between.down, r.picture.mbps) {
            (Some(name), Some(share), Some(down), Some(mbps)) => {
                let down = number(down);
                if r.away() && share <= 1.0 {
                    format!("{name} needs {mbps} Mbps, and {down} get through.")
                } else if share < 0.25 {
                    format!("Carries {name} with plenty to spare.")
                } else if share < 0.5 {
                    format!("Carries {name}.")
                } else if share <= 1.0 {
                    format!("Carries {name}, which uses {mbps} of the {down} Mbps that get through.")
                } else {
                    format!("Every frame came, though {name} can use {mbps} Mbps, and {down} get through.")
                }
            }
            _ => return missing.unwrap_or("Nothing to change.".into()),
        },
    };
    missing.map_or(said.clone(), |m| format!("{said} {m}"))
}

/// A link that carries too little for the Quality.
fn too_little(r: &TestReport) -> Option<String> {
    let (name, mbps, down, share) = (quality(&r.picture)?, r.picture.mbps?, number(r.between.down?), need(r)?);
    Some(if share > 1.0 {
        format!("{name} needs {mbps} Mbps, and {down} get through.")
    } else {
        let end = if limit(r) == Some(Limit::Way) { "and frames are lost on the way." } else { "which leaves little to spare." };
        format!("{name} needs {mbps} Mbps of the {down} that get through, {end}")
    })
}

fn weak_spot(p: Part, r: &TestReport, v: &Viewer) -> String {
    let c = cause(p, r);
    match p {
        Part::Device | Part::Mac => {
            let (name, s) = if p == Part::Mac { (&v.mac, r.mac.as_ref()) } else { (&v.device, Some(&r.device)) };
            let what = match (c, s.and_then(|s| s.link.as_deref())) {
                (Some(Cause::Heat), _) => return format!("{name} is hot, which slows it down."),
                (Some(Cause::Firewall), _) => return format!("{name}\u{2019}s firewall keeps devices out."),
                (_, Some("wifi")) => "Wi\u{2011}Fi",
                (_, Some("cellular")) => "cellular connection",
                (_, Some("ethernet")) => "way to the router",
                _ => "link",
            };
            format!("{name}\u{2019}s {what} is the weak spot.")
        }
        Part::Between => {
            if let (Some(Cause::Speed), Some(why)) = (c, too_little(r)) {
                return why;
            }
            let Some(t) = trips_judged(r) else { return "The way between the two is the weak spot.".into() };
            let lost = judge_lost(&t) > Good;
            if !lost && t.middle <= if r.away() { 40.0 } else { 10.0 } {
                format!("Round trips jump between {} and {}, so motion may stutter.", time(t.middle), time(t.worst))
            } else if lost && t.middle <= 40.0 {
                format!("{} of {} round trips never came back.", t.lost, t.sent)
            } else {
                format!("A round trip takes {}, so what you do shows late.", time(t.middle))
            }
        }
        Part::Picture => {
            let verb = if r.picture.arrived_only == Some(true) { "arrive" } else { "reach the screen" };
            format!("Only {} of {} frames a second {verb}.", r.picture.shown.unwrap_or(0.0).round(), r.picture.sent.unwrap_or(0.0).round())
        }
        Part::Internet => format!("{} isn\u{2019}t online.", if r.device.online == Some(false) { &v.device } else { &v.mac }),
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// At most three things to do, the one that helps most first; none without a measured cost behind it.
pub fn advice(r: &TestReport, v: &Viewer) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let good = |p| verdict(p, r).unwrap_or(Good) == Good;
    let (mac_in, device_in) = (&v.mac_in, &v.device_in);
    let cable = is(&r.device.link, "cable");
    if let Some(s) = r.mac.as_ref().filter(|_| !good(Part::Mac)) {
        out.push(match cause(Part::Mac, r) {
            Some(Cause::Firewall) => format!("Let Sill through the firewall in System Settings on {mac_in}, under Network."),
            Some(Cause::Heat) => format!("Let {mac_in} cool down."),
            _ if is(&s.link, "wifi") => format!("Plug {mac_in} into the router with a cable, or move it closer."),
            _ => format!("Check {mac_in}\u{2019}s network cable, and restart the router."),
        });
    }
    if direct_wireless_costs(r) {
        out.push(format!("Turn off Direct Wireless Connection. It takes {mac_in} off its Wi\u{2011}Fi for moments."));
    }
    if !good(Part::Device) {
        match cause(Part::Device, r) {
            Some(Cause::Heat) => out.push(format!("Let {device_in} cool down.")),
            Some(Cause::Firewall) => {}
            _ => out.push(match r.device.link.as_deref() {
                Some("cellular") => format!("Move to where {device_in} has a better signal."),
                Some("ethernet") => format!("Check {device_in}\u{2019}s network cable, and restart the router."),
                _ => format!("Move {device_in} closer to the router."),
            }),
        }
    }
    let share = need(r).unwrap_or(0.0);
    let fast = r.picture.fps.unwrap_or(0) > 60;
    if let (true, Some(why)) = (speed_judged(r).is_some_and(|v| v > Good), too_little(r)) {
        out.push(match fits(r) {
            Some(q) if out.is_empty() => format!("Choose {q}: {why}"),
            Some(q) => format!("Until then, choose {q}: {why}"),
            None if fast => format!("Choose 60 fps: {why}"),
            None => format!("{}: {why}", if cable { "Try another USB cable" } else { "Use the USB cable, or a faster network" }),
        });
    } else if trips_judged(r).is_some_and(|t| judge_trips(&t, r.away()) > Good) && good(Part::Mac) && good(Part::Device) {
        out.push(if r.away() {
            "Away from home the way is long. The Low and Efficient qualities keep it as short as it gets.".into()
        } else if cable {
            "Unplug the USB cable and plug it in again.".into()
        } else if is(&r.device.link, "direct") {
            format!("Move {device_in} closer to {mac_in}.")
        } else {
            "Restart the router. If that doesn\u{2019}t help, use a network cable.".into()
        });
    }
    let p = &r.picture;
    if let (Some(l), Some(sent), Some(encoded), Some(arrived), Some(shown)) = (limit(r), p.sent, p.encoded, p.arrived, p.shown) {
        match l {
            Limit::Mac => {
                let keeps = format!("keeps up with {} of {} frames a second.", encoded.round(), sent.round());
                if p.encode_ms.zip(p.fps).is_some_and(|(e, fps)| e > 1000.0 / fps.max(1) as f64) {
                    let ways: Vec<&str> = [(p.standard, "choose Standard resolution"), (p.prioritized, "turn on Prioritize Encoding Speed")].into_iter().filter(|w| w.0 != Some(true)).map(|w| w.1).collect();
                    let how = if !ways.is_empty() { Some(ways.join(", or ")) } else { fast.then(|| "choose 60 fps".into()) };
                    out.extend(how.map(|h| format!("{}: {mac_in} {keeps}", capital(&h))));
                } else {
                    out.push(format!("Test again when {mac_in} is less busy: it {keeps}"));
                }
                if r.mac.as_ref().is_some_and(|m| m.low_power == Some(true)) {
                    out.push(format!("Turn off Low Power Mode on {mac_in}."));
                }
            }
            Limit::Way if share < 0.5 && p.bitrate.is_some_and(|b| QUALITY_PRESETS.iter().any(|q| q.1 < b)) => {
                out.push(format!("Choose a lower Quality: {} of {} frames a second arrive.", arrived.round(), encoded.round()));
            }
            Limit::Way => {}
            Limit::Device if r.device.low_power == Some(true) => out.push(format!("Turn off power saving on {device_in}.")),
            Limit::Device if fast => out.push(format!("Choose 60 fps: {device_in} shows {} of the {} frames a second that arrive.", shown.round(), arrived.round())),
            Limit::Device => {}
        }
    }
    if r.away() && verdict(Part::Internet, r) == Some(Poor) {
        out.push(format!("Restart the router, and look at the internet connection of {}.", if r.device.online == Some(false) { device_in } else { mac_in }));
    }
    let mut seen = vec![];
    out.retain(|s| !seen.contains(s) && { seen.push(s.clone()); true });
    out.truncate(3);
    out
}

/// The parts with every figure known of each.
pub fn figures(r: &TestReport, v: &Viewer) -> Vec<(Part, Vec<(String, String)>)> {
    fn add(rows: &mut Vec<(String, String)>, name: impl Into<String>, value: Option<String>) {
        rows.extend(value.map(|v| (name.into(), v)));
    }
    let on_off = |v: Option<bool>, on: &str, off: &str| v.map(|v| if v { on } else { off }.to_string());
    let named = |v: &Option<String>, of: &[(&str, &str)]| of.iter().find(|o| v.as_deref() == Some(o.0)).map(|o| o.1.to_string());
    let trips = |t: &Trips| format!("{} ms, worst {}, jitter {}{}", t.middle, t.worst, t.jitter, if t.lost == 0 { String::new() } else { format!(", {} of {} lost", t.lost, t.sent) });
    let machine = |s: &Side| {
        let mut o = vec![];
        let wifi = is(&s.link, "wifi");
        let name = match (s.wifi, &s.band) {
            (g, Some(b)) => format!("Wi\u{2011}Fi{}, {b} GHz", g.map_or(String::new(), |g| format!(" {g}"))),
            (Some(g), None) => format!("Wi\u{2011}Fi {g}"),
            _ => "Wi\u{2011}Fi".into(),
        };
        add(&mut o, "Link", if wifi { Some(name) } else { link(s) });
        if wifi {
            add(&mut o, "Channel", s.channel.map(|c| format!("{c}{}", s.width.map_or(String::new(), |w| format!(", {w} MHz wide")))));
            add(&mut o, "Wi\u{2011}Fi\u{2019}s rate", s.rate.map(|r| format!("{r} Mb/s")));
            add(&mut o, "Signal", s.signal.map(|x| format!("{x} dBm{}", s.noise.map_or(String::new(), |n| format!(", noise {n}")))));
        } else {
            add(&mut o, "Wi\u{2011}Fi", on_off(s.wifi_on, "On, not used for this", "Off"));
        }
        add(&mut o, "Link quality", named(&s.quality, &[("good", "Good"), ("moderate", "Moderate"), ("minimal", "Minimal")]));
        let router = s.router.as_ref().map(|t| format!("{} ms, worst {}, {} of {} lost", t.middle, t.worst, t.lost, t.sent));
        add(&mut o, "Router", router.or((s.router_silent == Some(true)).then(|| "Doesn\u{2019}t answer pings".into())));
        add(&mut o, "Direct Wireless", on_off(s.direct_wireless, "On", "Off"));
        add(&mut o, "Firewall", named(&s.firewall, &[("off", "Off"), ("allows", "On, lets Sill in"), ("blocks", "On, keeps devices out")]));
        add(&mut o, "Low Power Mode", on_off(s.low_power, "On", "Off"));
        add(&mut o, "Heat", named(&s.heat, &[("normal", "Normal"), ("fair", "Warm"), ("serious", "Hot"), ("critical", "Very hot")]));
        add(&mut o, "VPN", on_off(s.vpn, "Used for this", "Not used for this"));
        add(&mut o, "System", s.system.as_ref().map(|s| format!("macOS {s}")));
        add(&mut o, "Sill", s.app.clone());
        add(&mut o, "Model", s.model.clone());
        o
    };
    let mut out = vec![(Part::Device, machine(&r.device))];
    out.extend(r.mac.as_ref().map(|m| (Part::Mac, machine(m))));
    let (b, p) = (&r.between, &r.picture);
    let mut o = vec![];
    add(&mut o, "Round trip", b.trips.as_ref().map(trips));
    add(&mut o, "While streaming", b.busy.as_ref().map(trips));
    add(&mut o, format!("To {}", v.device_in), b.down.map(rate));
    add(&mut o, format!("To {}", v.mac_in), b.up.map(rate));
    add(&mut o, "Sent again", b.resent.map(|r| format!("{}%", tenth(r))));
    if let Some(name) = quality(p) {
        add(&mut o, format!("{name} needs"), p.mbps.map(|m| format!("{m} Mbps")));
    }
    add(&mut o, "Speed", r.speed_skip.as_ref().map(|_| "Skipped".into()));
    out.push((Part::Between, o));
    let mut o = vec![];
    let opt = |v: Option<i64>, unit: &str| v.map_or(String::new(), |v| format!(", {v} {unit}"));
    add(&mut o, "Sent", p.width.zip(p.height).map(|(w, h)| format!("{w}\u{d7}{h}{}{}", opt(p.fps, "fps"), opt(p.mbps, "Mbps"))));
    let worst = p.encode_max_ms.map_or(String::new(), |m| format!(", worst {m}"));
    add(&mut o, "Encoder", p.encode_ms.map(|m| format!("{m} ms a frame{worst}{}", if p.software == Some(true) { ", software" } else { "" })));
    add(&mut o, "Encoded", p.encoded.zip(p.sent).map(|(e, s)| format!("{} of {} fps", tenth(e), tenth(s))));
    add(&mut o, if p.arrived_only == Some(true) { "Arrived" } else { "Shown" }, p.shown.zip(p.sent).map(|(x, s)| {
        let slow = p.slowest.filter(|l| *l < 0.9 * x).map_or(String::new(), |l| format!(", slowest second {}", tenth(l)));
        format!("{} of {} fps{slow}", tenth(x), tenth(s))
    }));
    add(&mut o, "First second", slow_start(p).map(|f| format!("{} fps", tenth(f))));
    add(&mut o, "Picture", r.picture_skip.as_ref().map(|_| "Skipped".into()));
    out.push((Part::Picture, o));
    let mut o = vec![];
    add(&mut o, v.device.clone(), on_off(r.device.online, "Online", "Not online"));
    add(&mut o, v.mac.clone(), on_off(r.mac.as_ref().and_then(|m| m.online), "Online, by macOS", "Not online, by macOS"));
    out.push((Part::Internet, o));
    out.retain(|s| !s.1.is_empty());
    out
}

/// Every figure as text, for a bug report: no name of a person, a machine or a network, and no address.
pub fn copy_text(r: &TestReport, when: &str) -> String {
    let v = Viewer::nobody();
    let mut l = vec!["Sill Connection Test".to_string(), when.to_string(), format!("Overall: {}. {}", headline(r), answer(r, &v))];
    for (p, rows) in figures(r, &v) {
        l.extend([String::new(), format!("{}: {}", v.part(p), word(verdict(p, r)))]);
        l.extend(rows.into_iter().map(|(n, x)| format!("{n}: {x}")));
    }
    let todo = advice(r, &v);
    if !todo.is_empty() {
        l.extend([String::new(), "What to do:".into()]);
        l.extend(todo);
    }
    l.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trips(middle: f64, most: f64, worst: f64, sent: i64) -> Option<Trips> {
        Some(Trips { middle, most, worst, jitter: 0.8, sent, lost: 0 })
    }

    /// The Swift side's own example of a good test at home.
    fn good() -> TestReport {
        let mut r = TestReport { at: 1.0, ..Default::default() };
        r.device = Side { link: Some("wifi".into()), wifi: Some(6), quality: Some("good".into()), router: trips(3.1, 5.0, 8.0, 20), online: Some(true), ..Default::default() };
        r.mac = Some(Side { link: Some("ethernet".into()), speed: Some(1000), router: trips(0.8, 1.0, 1.4, 20), direct_wireless: Some(false), firewall: Some("allows".into()), online: Some(true), system: Some("27.3".into()), ..Default::default() });
        r.between.trips = trips(4.2, 6.0, 9.1, 50);
        r.between.busy = trips(5.0, 9.0, 11.7, 40);
        (r.between.away, r.between.down, r.between.up, r.between.resent) = (Some(false), Some(412.0), Some(365.0), Some(0.1));
        r.picture = Picture { width: Some(2804), height: Some(1700), fps: Some(120), mbps: Some(80), bitrate: Some(40_000_000), sent: Some(120.0), encoded: Some(120.0), arrived: Some(120.0), shown: Some(119.9), encode_ms: Some(3.1), encode_max_ms: Some(5.6), ..Default::default() };
        r
    }

    #[test]
    fn a_good_test_has_nothing_to_do() {
        let (r, v) = (good(), Viewer::here("Mac mini"));
        assert_eq!(overall(&r), Some((Good, None, false)));
        assert_eq!((headline(&r).as_str(), advice(&r, &v).len()), ("Good", 0));
        assert!(answer(&r, &v).ends_with("with plenty to spare."), "{}", answer(&r, &v));
        assert_eq!(line(Part::Between, &r, &v), "4 ms round trip \u{b7} 412 Mbps here, 365 back");
        assert_eq!(line(Part::Picture, &r, &v), "120 of 120 fps shown");
        assert_eq!(line(Part::Mac, &r, &v), "Ethernet, 1 Gb/s \u{b7} router in 0.8 ms");
    }

    #[test]
    fn the_macs_weak_wifi_is_the_weak_spot() {
        let mut r = good();
        let m = r.mac.as_mut().unwrap();
        (m.link, m.speed, m.signal, m.router, m.direct_wireless) = (Some("wifi".into()), None, Some(-78), trips(22.0, 90.0, 140.0, 20), Some(true));
        (r.between.trips, r.between.busy) = (trips(26.0, 90.0, 148.0, 50), trips(27.0, 88.0, 148.0, 40));
        (r.between.down, r.picture.arrived, r.picture.shown) = (Some(61.0), Some(91.0), Some(91.0));
        let v = Viewer::here("Mac mini");
        assert_eq!(limit(&r), Some(Limit::Way));
        assert_eq!(overall(&r), Some((Poor, Some(Part::Mac), false)));
        assert_eq!(answer(&r, &v), "Mac mini\u{2019}s Wi\u{2011}Fi is the weak spot.");
        let a = advice(&r, &v);
        assert_eq!(a.len(), 3);
        assert!(a[0].starts_with("Plug Mac mini") && a[1].starts_with("Turn off Direct Wireless") && a[2].starts_with("Until then, choose "), "{a:?}");
    }

    #[test]
    fn a_weak_signal_that_cost_nothing_is_no_trouble() {
        let mut r = good();
        r.device.signal = Some(-80);
        assert_eq!(overall(&r).unwrap().0, Good);
    }

    #[test]
    fn a_busy_mac_and_what_was_not_tested() {
        let mut r = good();
        (r.picture.encoded, r.picture.arrived, r.picture.shown, r.picture.encode_ms) = (Some(70.0), Some(70.0), Some(70.0), Some(14.0));
        let v = Viewer::here("Mac mini");
        assert_eq!(advice(&r, &v), ["Choose Standard resolution, or turn on Prioritize Encoding Speed: Mac mini keeps up with 70 of 120 frames a second."]);
        let mut r = good();
        r.picture = Picture::default();
        (r.speed_skip, r.picture_skip, r.between.down) = (Some("streaming".into()), Some("streaming".into()), None);
        assert_eq!(headline(&r), "Good, as Far as Tested");
        assert_eq!(answer(&r, &v), "Another device is streaming from Mac mini too, so the speed and the picture weren\u{2019}t tested.");
    }

    #[test]
    fn steady_seconds_are_judged_and_the_first_told_apart() {
        let s: Vec<Second> = [(1.0, 60.0), (2.0, 110.0), (3.0, 119.0), (4.0, 120.0), (5.0, 121.0), (6.0, 118.0)].into();
        let mut p = Picture { sent: Some(120.0), ..Default::default() };
        assert_eq!(frames(&s, &s, 6.0, &mut p), None);
        assert_eq!((p.shown, p.slowest, p.first), (Some(120.0), Some(118.0), Some(60.0)));
        assert_eq!(slow_start(&p), Some(60.0));
        assert_eq!(frames(&s[..2], &s[..2], 2.0, &mut p), Some("short"));
        assert_eq!(frames(&[], &[], 0.0, &mut p), Some("short"));
    }

    #[test]
    fn the_copied_text_names_nobody() {
        let t = copy_text(&good(), "2026-12-26");
        assert!(t.contains("Overall: Good.") && t.contains("To the Mac: 365 Mbps") && t.contains("System: macOS 27.3"), "{t}");
        assert!(!t.contains("Mac mini"));
    }
}
