//! Which of the Mac's sound packets are decoded, which are played, and where each goes on the output's timeline, so
//! that the sound is never ahead of the picture and trails it by as little as its own path allows.
//!
//! Port of `Sources/SillAudio/AudioPlayout.swift` (the source of truth; its header explains the rules, numbered here as
//! there). Pure: seconds of any steady clock come in, stamps are the Mac's wall clock, and the offset between the two is
//! never needed, since every comparison goes through the floor. Samples count the output's timeline at 48 kHz.

use std::collections::{HashSet, VecDeque};

pub const RATE: f64 = 48_000.0;
const FLOOR_SECONDS: i64 = 10;
const COVER_START_HOME: f64 = 0.040;
const COVER_START_AWAY: f64 = 0.150;
const COVER_GRACE: f64 = 2.0;
const COVER_HOME: (f64, f64) = (0.020, 0.150);
const COVER_AWAY: (f64, f64) = (0.060, 0.600);
pub const MARGIN: f64 = 0.002;
const PICTURE_SECONDS: f64 = 2.0;
const PICTURE_REFRESHES: f64 = 1.5;
const PICTURE_EXTRA: f64 = 0.004;
const CORRECT_FROM: f64 = 0.001;
const CORRECT_TO: f64 = 0.000_25;
const JUMP_OVER: f64 = 0.040;
const STEP_ABOVE: f64 = 0.050;
const STEP_BELOW: f64 = 0.020;
const STEP_PACKETS: usize = 50;
/// A fade: 5 ms.
pub const FADE_FRAMES: usize = 240;
const WAKE_MOST: f64 = 0.300;
const WAKE_BACK: f64 = 0.0015;
const WAKE_SPARE: f64 = 0.005;
const DEDUPE: usize = 256;
const WAITING: usize = 100;

/// A part of a packet to put on the timeline: its body at once, its last 5 ms once the next packet says whether it
/// follows (rule 10).
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub id: u64,
    /// Which of the packet's kept frames, before `change`.
    pub offset: usize,
    pub count: usize,
    /// The timeline's sample its first frame goes to.
    pub start: i64,
    /// One frame added or dropped in it (rule 11).
    pub change: i32,
    pub fade_in: bool,
    pub fade_out: bool,
    /// The last of its packet: its samples are not needed after.
    pub last: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub schedules: Vec<Schedule>,
    /// Kept packets never to be played.
    pub discards: Vec<u64>,
}

impl Output {
    fn add(&mut self, o: Output) {
        self.schedules.extend(o.schedules);
        self.discards.extend(o.discards);
    }
}

/// What to do with one packet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub decode: bool,
    /// Reset the decoder before it.
    pub reset_first: bool,
    /// Frames dropped from its start once decoded.
    pub drop_front: usize,
    /// What its kept frames go by; `None` when none are kept.
    pub id: Option<u64>,
    pub output: Output,
}

/// One second of what happened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Second {
    /// How far the sound trailed the picture, in ms; `None` for a second with none.
    pub behind_ms: Option<i64>,
    pub placed: u32,
    pub late: u32,
    pub jumps: u32,
}

#[derive(Clone, Copy)]
struct Bucket {
    second: i64,
    min: f64,
    max: Option<f64>,
}

#[derive(Clone, Copy)]
struct Admitted {
    id: u64,
    epoch: u16,
    seq: u32,
    stamp: f64,
    frames: usize,
    fade_in: bool,
    segment_start: bool,
}

/// A packet placed, its tail not yet handed over.
#[derive(Clone, Copy)]
struct Planned {
    packet: Admitted,
    start: i64,
    change: i32,
    fade_in: bool,
}

impl Planned {
    fn tail_count(&self) -> usize {
        self.packet.frames.min(FADE_FRAMES)
    }
    fn body_count(&self) -> usize {
        self.packet.frames - self.tail_count()
    }
    fn tail_start(&self) -> i64 {
        self.start + self.body_count() as i64 + self.change as i64
    }
    fn end(&self) -> i64 {
        self.tail_start() + self.tail_count() as i64
    }
    /// Whether `next` can follow it: the next packet of its segment, on the decoder's running state.
    fn takes(&self, next: &Admitted) -> bool {
        next.epoch == self.packet.epoch && next.seq == self.packet.seq.wrapping_add(1) && !next.segment_start && !next.fade_in
    }
    fn body(&self) -> Option<Schedule> {
        (self.body_count() > 0).then(|| Schedule {
            id: self.packet.id,
            offset: 0,
            count: self.body_count(),
            start: self.start,
            change: self.change,
            fade_in: self.fade_in,
            fade_out: false,
            last: false,
        })
    }
    fn tail(&self, fade_out: bool) -> Schedule {
        Schedule {
            id: self.packet.id,
            offset: self.body_count(),
            count: self.tail_count(),
            start: self.tail_start(),
            change: 0,
            fade_in: self.body_count() == 0 && self.fade_in,
            fade_out,
            last: true,
        }
    }
}

#[derive(Default)]
pub struct Playout {
    // The format.
    epoch: Option<u16>,
    frames_per_packet: usize,
    priming: usize,
    cookie: Vec<u8>,
    // The output and the link.
    output_latency: f64,
    io: f64,
    refresh: f64,
    stream_fps: f64,
    rtt: f64,
    away: bool,
    muted: bool,
    // Rules 1, 2 and 13.
    buckets: Vec<Bucket>,
    floor_kept: Option<f64>,
    session_start: Option<f64>,
    cover_seen: Option<f64>,
    cover_carried: Option<(f64, f64)>,
    /// Since when, how many, the smallest and the largest of a run above the floor by the step's threshold.
    above: Option<(f64, usize, f64, f64)>,
    // Rule 3: the frames of the last 2 s, (arrival, arrival - stamp).
    frames: VecDeque<(f64, f64)>,
    last_picture: Option<f64>,
    // Rule 7.
    recent: VecDeque<u64>,
    recent_set: HashSet<u64>,
    // Rules 8 and 9.
    expected: Option<u32>,
    priming_left: usize,
    fade_next: bool,
    // Placement.
    /// A sample of the timeline and when it goes out.
    mapping: Option<(f64, f64)>,
    hand: Option<Planned>,
    chain_end: Option<i64>,
    waiting: VecDeque<Admitted>,
    next_id: u64,
    jump_owed: bool,
    correcting: i32,
    wakes: bool,
    hold: Option<(f64, f64)>,
    second: Second,
    behind: Vec<f64>,
    /// A packet was placed this session.
    pub placed_this_session: bool,
}

pub fn median(v: &[f64]) -> Option<f64> {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let mid = s.len() / 2;
    match s.len() {
        0 => None,
        n if n % 2 == 1 => Some(s[mid]),
        _ => Some((s[mid - 1] + s[mid]) / 2.0),
    }
}

impl Playout {
    pub fn new() -> Playout {
        Playout { frames_per_packet: 480, priming: 240, io: 0.005, refresh: 1.0 / 60.0, stream_fps: 60.0, fade_next: true, next_id: 1, ..Default::default() }
    }

    /// A format message. True for a new epoch, which wants a new decoder; false for the one playing, sent again.
    pub fn format(&mut self, epoch: u16, frames_per_packet: usize, priming: usize, cookie: &[u8]) -> bool {
        if self.epoch == Some(epoch) && self.cookie == cookie && self.frames_per_packet == frames_per_packet && self.priming == priming {
            return false;
        }
        self.epoch = Some(epoch);
        self.frames_per_packet = frames_per_packet.max(1);
        self.priming = priming;
        self.cookie = cookie.to_vec();
        self.afresh();
        true
    }

    /// The next packet meets a decoder with no past.
    fn afresh(&mut self) {
        self.expected = None;
        self.priming_left = 0;
        self.fade_next = true;
    }

    /// A video frame, as it came: the picture's lag (rule 3).
    pub fn frame(&mut self, stamp: f64, arrival: f64) {
        let raw = arrival - stamp;
        if raw.is_finite() {
            self.frames.push_back((arrival, raw));
            self.expire_frames(arrival);
        }
    }

    /// `output`: from a sample going out to its being heard. `io`: how far ahead of that a sample must be there.
    pub fn latency(&mut self, output: f64, io: f64) {
        self.output_latency = output.max(0.0);
        self.io = io.max(0.0);
    }
    pub fn picture(&mut self, refresh: f64, stream_fps: f64) {
        self.refresh = refresh.max(0.0);
        self.stream_fps = if stream_fps > 0.0 && stream_fps.is_finite() { stream_fps } else { 60.0 };
    }
    pub fn rtt(&mut self, seconds: f64) {
        self.rtt = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
    }
    pub fn away(&mut self, away: bool) {
        self.away = away;
    }
    /// Muted: each packet still counts for the floor and the cover, and none is decoded.
    pub fn mute(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// `sample` goes out at `at`. The first reading after a start places what waited for it.
    pub fn played(&mut self, sample: f64, at: f64, now: f64) -> Output {
        let first = self.mapping.is_none();
        self.mapping = Some((sample, at));
        let mut out = Output::default();
        if first {
            for a in std::mem::take(&mut self.waiting) {
                out.add(self.place(a, now));
            }
        }
        out
    }

    /// One packet with its own stamp, taken `now`; `came`: when it arrived, if it waited for the output to start.
    pub fn packet(&mut self, epoch: u16, seq: u32, stamp: f64, segment_start: bool, came: f64, now: f64) -> Plan {
        if self.epoch != Some(epoch) || !stamp.is_finite() {
            return Plan::default();
        }
        // Rule 7: before anything counts.
        let key = (epoch as u64) << 32 | seq as u64;
        if !self.recent_set.insert(key) {
            return Plan::default();
        }
        self.recent.push_back(key);
        if self.recent.len() > DEDUPE {
            let old = self.recent.pop_front().unwrap();
            self.recent_set.remove(&old);
        }
        self.record(came - stamp, came);
        if self.muted {
            self.expected = None;
            return Plan::default();
        }
        let mut plan = Plan { decode: true, ..Default::default() };
        let continuous = !segment_start && self.expected == Some(seq);
        self.expected = Some(seq.wrapping_add(1));
        if segment_start {
            // Rule 9: a clean start.
            plan.reset_first = true;
            self.priming_left = self.priming;
            self.fade_next = true;
        } else if !continuous {
            // Rules 8 and 9: decoded for the decoder's state and dropped whole; the next fades in.
            plan.reset_first = true;
            plan.drop_front = self.frames_per_packet;
            self.priming_left = 0;
            self.fade_next = true;
            plan.output = self.hand_over(true);
            return plan;
        }
        let drop = self.priming_left.min(self.frames_per_packet);
        self.priming_left -= drop;
        plan.drop_front = drop;
        let kept = self.frames_per_packet - drop;
        if kept == 0 {
            return plan;
        }
        let a = Admitted { id: self.next_id, epoch, seq, stamp: stamp + drop as f64 / RATE, frames: kept, fade_in: self.fade_next, segment_start };
        self.next_id += 1;
        self.fade_next = false;
        plan.id = Some(a.id);
        if self.mapping.is_none() {
            self.waiting.push_back(a);
            if self.waiting.len() > WAITING {
                plan.output.discards.push(self.waiting.pop_front().unwrap().id);
                if let Some(first) = self.waiting.front_mut() {
                    first.fade_in = true;
                }
            }
            return plan;
        }
        plan.output.add(self.place(a, now));
        plan
    }

    /// Rule 15: the output was off for a silence the Mac did not send, and starts for the packet that comes next.
    pub fn wake(&mut self) {
        self.wakes = true;
    }

    fn held(&self, now: f64) -> f64 {
        self.hold.map_or(0.0, |(by, since)| (by - (now - since).max(0.0) * WAKE_BACK).max(0.0))
    }

    /// The decoder failed on a packet the plan kept: silence plays in its place, and it starts afresh.
    pub fn decode_failed(&mut self) {
        self.afresh();
    }

    /// The tail in hand goes out, faded, once its deadline has passed (rule 10).
    pub fn tick(&mut self, now: f64) -> Output {
        if self.deadline().is_some_and(|d| now >= d) { self.hand_over(true) } else { Output::default() }
    }

    /// When `tick` next has something to do.
    pub fn deadline(&self) -> Option<f64> {
        self.hand.as_ref().map(|h| self.time_of(h.tail_start()) - self.io - MARGIN)
    }

    /// The output starts, stops or was muted: the timeline goes, never the floor, the cover or the dedupe.
    pub fn reset(&mut self) -> Output {
        let mut out = Output::default();
        out.discards.extend(self.hand.take().map(|h| h.packet.id));
        out.discards.extend(self.waiting.drain(..).map(|a| a.id));
        self.chain_end = None;
        self.mapping = None;
        self.jump_owed = false;
        self.correcting = 0;
        self.wakes = false;
        self.hold = None;
        self.afresh();
        out
    }

    pub fn take_second(&mut self) -> Second {
        let mut s = std::mem::take(&mut self.second);
        s.behind_ms = median(&std::mem::take(&mut self.behind)).map(|b| (b * 1000.0).round() as i64);
        s
    }

    // ---------------------------------------------------------------- the numbers

    /// Rule 1.
    pub fn floor(&self) -> Option<f64> {
        self.buckets.iter().map(|b| b.min).min_by(f64::total_cmp).or(self.floor_kept)
    }

    /// Rule 2's jitter cover.
    pub fn cover(&self, now: f64) -> f64 {
        let start = if self.away { COVER_START_AWAY } else { COVER_START_HOME };
        let top = self.buckets.iter().filter_map(|b| b.max).max_by(f64::total_cmp);
        match (self.session_start, self.floor(), top) {
            (Some(begun), Some(floor), Some(top)) if now - begun >= COVER_GRACE => {
                let (lo, hi) = if self.away { COVER_AWAY } else { COVER_HOME };
                (top - floor).max(self.carried(now)).clamp(lo, hi)
            }
            _ => start,
        }
    }

    fn carried(&self, now: f64) -> f64 {
        self.cover_carried.filter(|c| now < c.1).map_or(0.0, |c| c.0)
    }

    /// Rule 2.
    pub fn need(&self, now: f64) -> f64 {
        self.cover(now) + self.frames_per_packet as f64 / RATE + self.io + self.output_latency + MARGIN
    }

    /// Rule 3: `None` before any frame came.
    fn picture_lag(&self, now: f64) -> Option<f64> {
        let floor = self.floor()?;
        let raws: Vec<f64> = self.frames.iter().filter(|f| f.0 >= now - PICTURE_SECONDS).map(|f| f.1).collect();
        let raw = median(&raws).or(self.last_picture)?;
        Some(raw - floor + PICTURE_REFRESHES * self.refresh + PICTURE_EXTRA)
    }

    // ---------------------------------------------------------------- placement

    fn place(&mut self, a: Admitted, now: f64) -> Output {
        let mut out = self.tick(now);
        let Some(floor) = self.floor() else { return out };
        self.expire_frames(now);
        let lag = self.picture_lag(now);
        // Rule 4.
        let delay = lag.map_or(f64::NEG_INFINITY, |l| l + 1.0 / self.stream_fps).max(self.need(now));
        let mut due = a.stamp + floor + delay + self.held(now);
        if std::mem::take(&mut self.wakes) {
            let lacks = now + self.io + MARGIN + WAKE_SPARE - (due - self.output_latency);
            if lacks > 0.0 {
                self.hold = Some((lacks.min(WAKE_MOST), now));
                due += lacks.min(WAKE_MOST);
            }
        }
        let picture = lag.map_or(f64::NEG_INFINITY, |l| a.stamp + floor + l);
        let mut placed = None;
        if let Some(h) = self.hand.filter(|h| !self.jump_owed && h.takes(&a)) {
            // Rule 5: it follows the packet in hand.
            let start = h.end();
            let ear = self.time_of(start) + self.output_latency;
            let error = due - ear;
            if ear >= picture && error.abs() <= JUMP_OVER {
                let change = if a.frames - a.frames.min(FADE_FRAMES) >= 4 { self.correction(error) } else { 0 };
                placed = Some((Planned { packet: a, start, change, fade_in: false }, ear, true));
            } else {
                self.owe();
            }
        }
        let (p, ear, follows) = match placed {
            Some(p) => p,
            None => {
                // Rule 5: by time.
                let mut start = self.sample_at(due - self.output_latency);
                if let Some(chain) = self.hand.map(|h| h.end()).or(self.chain_end).filter(|c| start < *c) {
                    if self.jump_owed && chain - start > self.frames_per_packet as i64 / 2 {
                        // Behind: dropped, until one is due within half a packet of what is scheduled.
                        out.add(self.hand_over(true));
                        out.discards.push(a.id);
                        return out;
                    }
                    start = chain;
                }
                if self.time_of(start) - now < self.io + MARGIN {
                    // Rule 6.
                    self.second.late += 1;
                    out.add(self.hand_over(true));
                    out.discards.push(a.id);
                    return out;
                }
                self.jump_owed = false;
                self.correcting = 0;
                (Planned { packet: a, start, change: 0, fade_in: true }, self.time_of(start) + self.output_latency, false)
            }
        };
        if let Some(h) = self.hand.take() {
            out.schedules.push(h.tail(!follows));
        }
        out.schedules.extend(p.body());
        self.hand = Some(p);
        self.chain_end = None;
        self.second.placed += 1;
        self.placed_this_session = true;
        if picture.is_finite() {
            self.behind.push(ear - picture);
        }
        out
    }

    fn hand_over(&mut self, fade_out: bool) -> Output {
        let Some(h) = self.hand.take() else { return Output::default() };
        self.chain_end = Some(h.end());
        Output { schedules: vec![h.tail(fade_out)], discards: vec![] }
    }

    /// The next packet is placed by time (rules 12 and 13).
    fn owe(&mut self) {
        if !self.jump_owed {
            self.jump_owed = true;
            if self.hand.is_some() || self.chain_end.is_some() {
                self.second.jumps += 1;
            }
        }
    }

    /// Rule 11, with a band so a steady stream does not flutter.
    fn correction(&mut self, error: f64) -> i32 {
        if self.correcting != 0 && error.abs() < CORRECT_TO {
            self.correcting = 0;
        } else if error > CORRECT_FROM {
            self.correcting = 1;
        } else if error < -CORRECT_FROM {
            self.correcting = -1;
        } else if self.correcting != 0 && (error > 0.0) != (self.correcting > 0) {
            self.correcting = 0;
        }
        self.correcting
    }

    fn time_of(&self, sample: i64) -> f64 {
        self.mapping.map_or(f64::NEG_INFINITY, |(s, t)| t + (sample as f64 - s) / RATE)
    }
    fn sample_at(&self, time: f64) -> i64 {
        self.mapping.map_or(0, |(s, t)| (s + (time - t) * RATE).round() as i64)
    }

    // ---------------------------------------------------------------- the windows

    /// Rules 1, 2 and 13: one packet's (arrival - stamp).
    fn record(&mut self, raw: f64, arrival: f64) {
        let begun = *self.session_start.get_or_insert(arrival);
        let counts = arrival - begun >= COVER_GRACE;
        let now = arrival.floor() as i64;
        let had = !self.buckets.is_empty();
        self.buckets.retain(|b| b.second > now - FLOOR_SECONDS);
        if had && self.buckets.is_empty() {
            self.cover_carried = self.cover_seen.take().map(|c| (c, arrival + FLOOR_SECONDS as f64));
        }
        if let Some(floor) = self.floor() {
            if raw < floor - STEP_BELOW {
                return self.restart(Bucket { second: now, min: raw, max: counts.then_some(raw) });
            }
            if raw - floor > STEP_ABOVE.max(2.0 * self.rtt) {
                let (since, n, lo, hi) = self.above.unwrap_or((arrival, 0, raw, raw));
                let run = (since, n + 1, lo.min(raw), hi.max(raw));
                self.above = Some(run);
                if arrival - since >= 1.0 && run.1 >= STEP_PACKETS {
                    return self.restart(Bucket { second: now, min: run.2, max: counts.then_some(run.3) });
                }
            } else {
                self.above = None;
            }
        }
        if self.buckets.last().is_none_or(|b| b.second != now) {
            self.buckets.push(Bucket { second: now, min: raw, max: None });
        }
        let b = self.buckets.last_mut().unwrap();
        b.min = b.min.min(raw);
        if counts {
            b.max = Some(b.max.map_or(raw, |m| m.max(raw)));
        }
        self.floor_kept = self.floor();
        if let (Some(floor), Some(top)) = (self.floor_kept, self.buckets.iter().filter_map(|b| b.max).max_by(f64::total_cmp)) {
            self.cover_seen = Some((top - floor).max(self.carried(arrival)));
        }
    }

    /// Rule 13: the windows start again, the picture's too, and the difference is closed by a jump.
    fn restart(&mut self, b: Bucket) {
        self.floor_kept = Some(b.min);
        self.buckets = vec![b];
        self.above = None;
        self.frames.clear();
        self.last_picture = None;
        self.owe();
    }

    fn expire_frames(&mut self, now: f64) {
        while let Some(f) = self.frames.front().filter(|f| f.0 < now - PICTURE_SECONDS) {
            self.last_picture = Some(f.1);
            self.frames.pop_front();
        }
    }
}

/// A raised-cosine fade over the first or last 5 ms.
pub fn fade(x: &mut [[f32; 2]], fade_in: bool) {
    let n = FADE_FRAMES.min(x.len());
    let len = x.len();
    for i in 0..n {
        let g = (0.5 - 0.5 * (std::f64::consts::PI * (i + 1) as f64 / (n + 1) as f64).cos()) as f32;
        let f = &mut x[if fade_in { i } else { len - 1 - i }];
        *f = [f[0] * g, f[1] * g];
    }
}

/// One frame of interleaved stereo added or dropped at the quietest place of the middle half, blended into its
/// neighbours (rule 11).
pub fn change(x: &mut Vec<[f32; 2]>, by: i32) {
    let n = x.len();
    if by == 0 || n < 4 {
        return;
    }
    let loud = |i: usize| x[i][0].abs() + x[i][1].abs() + x[i + 1][0].abs() + x[i + 1][1].abs();
    let q = (n / 4..(3 * n / 4).min(n - 1)).min_by(|a, b| loud(*a).total_cmp(&loud(*b))).unwrap_or(n / 4);
    let mean = [(x[q][0] + x[q + 1][0]) / 2.0, (x[q][1] + x[q + 1][1]) / 2.0];
    if by > 0 {
        x.insert(q + 1, mean);
    } else {
        x[q] = mean;
        x.remove(q + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: usize = 480;

    /// A device whose clock is `OFFSET` off the Mac's, a link of `path` seconds, and an output 20 ms from the ear.
    struct Sim {
        p: Playout,
        now: f64,
        /// (start, end, fade_in, fade_out) of what was put on the timeline.
        laid: Vec<Schedule>,
        discards: usize,
    }
    const OFFSET: f64 = 1000.0;

    impl Sim {
        fn new() -> Sim {
            let mut p = Playout::new();
            p.format(1, F, 240, &[1]);
            p.latency(0.020, 0.005);
            Sim { p, now: 0.0, laid: vec![], discards: 0 }
        }
        fn took(&mut self, o: Output) {
            self.laid.extend(o.schedules);
            self.discards += o.discards.len();
        }
        /// The packet `n` (10 ms each) arrives `path` after its stamp.
        fn packet(&mut self, n: u32, path: f64, start: bool) -> Plan {
            let stamp = n as f64 * 0.01;
            self.now = self.now.max(stamp + path);
            let o = self.p.tick(self.now);
            self.took(o);
            let o = self.p.played(self.now * RATE, self.now, self.now);
            self.took(o);
            let p = self.p.packet(1, n, stamp - OFFSET, start, self.now, self.now);
            self.took(p.output.clone());
            p
        }
        /// When the first frame of a schedule is heard, less its stamp and the path's floor.
        fn heard(&self, s: &Schedule) -> f64 {
            s.start as f64 / RATE + 0.020
        }
    }

    #[test]
    fn a_steady_stream_is_one_unbroken_run_at_the_need() {
        let mut s = Sim::new();
        for n in 0..1000 {
            s.packet(n, 0.010, n == 0);
        }
        let o = s.p.hand_over(true);
        s.took(o);
        for w in s.laid.windows(2) {
            assert_eq!(w[0].start + w[0].count as i64 + w[0].change as i64, w[1].start, "no hole, no overlap");
            assert!(!w[0].fade_out && !w[1].fade_in);
        }
        assert!(s.laid[0].fade_in && s.laid.last().unwrap().fade_out);
        assert_eq!(s.discards, 0);
        // At first the cover's start, 40 ms: (40 + 10 + 5 + 20 + 2) after it came, the priming dropped.
        assert!((s.heard(&s.laid[0]) - (0.010 + 0.005 + 0.077)).abs() < 0.001, "{}", s.heard(&s.laid[0]));
        // A steady link needs the least: the sound closes on it by single frames, at about 2 ms a second.
        assert!((s.p.need(s.now) - 0.057).abs() < 1e-6);
        assert!(s.laid.iter().any(|l| l.change == -1) && s.laid.iter().all(|l| l.change <= 0));
    }

    #[test]
    fn duplicates_and_other_epochs_count_nowhere() {
        let mut s = Sim::new();
        assert!(s.packet(0, 0.01, true).decode);
        assert!(!s.packet(0, 0.01, true).decode);
        assert!(!s.p.packet(9, 1, 0.0, false, 0.0, 0.0).decode);
        assert!(!s.p.format(1, F, 240, &[1]), "the same format again is no new epoch");
        assert!(s.p.format(2, F, 240, &[1]));
    }

    #[test]
    fn a_gap_resets_the_decoder_and_fades() {
        let mut s = Sim::new();
        for n in 0..50 {
            s.packet(n, 0.01, n == 0);
        }
        let p = s.packet(52, 0.01, false);
        assert!(p.decode && p.reset_first && p.drop_front == F && p.id.is_none());
        assert!(s.laid.last().unwrap().fade_out);
        let p = s.packet(53, 0.01, false);
        assert!(!p.reset_first && p.id.is_some());
        assert!(s.laid.last().unwrap().fade_in, "placed by time, faded in");
    }

    #[test]
    fn late_packets_are_not_played_and_the_cover_rises() {
        let mut s = Sim::new();
        for n in 0..300 {
            s.packet(n, 0.01, n == 0);
        }
        let before = s.p.need(s.now);
        for n in 300..312 {
            s.packet(n, 0.250 - (n - 300) as f64 * 0.01, false);
        }
        assert!(s.p.take_second().late > 0);
        assert!(s.p.need(s.now) > before + 0.08, "{} {}", s.p.need(s.now), before);
    }

    #[test]
    fn the_sound_is_never_ahead_of_the_picture() {
        let mut s = Sim::new();
        for n in 0..400u32 {
            let stamp = n as f64 * 0.01;
            // The picture takes 120 ms to come.
            s.p.frame(stamp - 0.12 - OFFSET, stamp + 0.01);
            s.packet(n, 0.01, n == 0);
        }
        // Floor 10 ms, the picture's lag 120 + 25 + 4 (its stamps' path is 130), and a frame.
        let last = s.laid.iter().rev().find(|l| l.offset == 0).unwrap();
        let stamp = (400 - 1) as f64 * 0.01;
        let picture = stamp + 0.130 + 0.025 + 0.004;
        assert!(s.heard(last) >= picture - 1e-9, "{} {picture}", s.heard(last));
        assert!(s.heard(last) < picture + 0.03);
        assert!(s.p.take_second().behind_ms.unwrap() >= 0);
    }

    #[test]
    fn a_clock_that_steps_back_is_a_jump() {
        let mut s = Sim::new();
        for n in 0..300 {
            s.packet(n, 0.01, n == 0);
        }
        // The Mac's clock goes a second ahead: every packet now looks a second quicker.
        for n in 300..400u32 {
            let at = n as f64 * 0.01 + 0.01;
            s.now = at;
            let o = s.p.played(at * RATE, at, at);
            s.took(o);
            let p = s.p.packet(1, n, n as f64 * 0.01 + 1.0 - OFFSET, false, at, at);
            s.took(p.output);
        }
        assert!((s.p.floor().unwrap() - (OFFSET + 0.01 - 1.0)).abs() < 1e-6);
        let sec = s.p.take_second();
        assert!(sec.jumps == 1 && sec.placed > 390, "{sec:?}");
    }

    #[test]
    fn a_sound_that_wakes_the_output_plays_whole() {
        let mut s = Sim::new();
        for n in 0..300 {
            s.packet(n, 0.01, n == 0);
        }
        // Silence, the output off; the next sound finds it starting, 150 ms late.
        let o = s.p.reset();
        s.took(o);
        s.laid.clear();
        s.p.wake();
        let stamp = 9.0 - OFFSET;
        for i in 0..5u32 {
            let came = 9.01 + i as f64 * 0.01;
            let p = s.p.packet(1, 300 + i, stamp + i as f64 * 0.01, i == 0, came, came);
            assert!(p.id.is_some() && p.output == Output::default(), "kept until the timeline is known");
        }
        let o = s.p.played(0.0, 9.16, 9.16);
        assert_eq!(o.discards, Vec::<u64>::new(), "nothing is late");
        assert!(o.schedules[0].fade_in && o.schedules[0].start > 0);
        assert!(s.p.held(9.2) > 0.05 && s.p.held(9.2) < 0.3);
    }

    #[test]
    fn muted_packets_count_and_none_is_decoded() {
        let mut s = Sim::new();
        s.p.mute(true);
        assert!(!s.packet(0, 0.01, true).decode);
        assert!(s.p.floor().is_some());
        s.p.mute(false);
        let p = s.packet(1, 0.01, false);
        assert!(p.reset_first && p.id.is_none(), "a join");
    }

    #[test]
    fn samples_fade_and_change() {
        let mut x = vec![[1.0f32; 2]; 480];
        fade(&mut x, true);
        assert!(x[0][0] < 0.01 && x[239][1] > 0.99 && x[240] == [1.0; 2]);
        fade(&mut x, false);
        assert!(x[479][0] < 0.01);
        let mut y: Vec<[f32; 2]> = (0..100).map(|i| if i == 50 || i == 51 { [0.0; 2] } else { [1.0; 2] }).collect();
        change(&mut y, 1);
        assert_eq!((y.len(), y[51]), (101, [0.0; 2]));
        change(&mut y, -1);
        assert_eq!(y.len(), 100);
    }
}
