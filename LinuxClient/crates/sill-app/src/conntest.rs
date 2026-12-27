//! A Connection Test as this computer runs it (ConnectionTester.swift): the links and the round trips, the speed both
//! ways, and a moving picture of the Mac's, a step at a time; `sill_ui_state::conntest` says what the figures mean.

use crate::netlook;
use sill_media::StatsCollector;
use sill_net::{Command, SessionHandle, TestProbe};
use sill_proto::{tenth, Burst, Kind, Message, RunningStream, TestAnswer, TestAsk, TestReport, HEADER_LENGTH, TEST_PIECE};
use sill_ui_state::conntest::{self, limits, Running, TestLive, TestView};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the test needs to know of the session.
pub struct Setup {
    pub handle: SessionHandle,
    pub away: bool,
    /// The Mac takes part; one from before the test does not.
    pub takes: bool,
    pub stream: Option<RunningStream>,
    pub stats: Arc<Mutex<StatsCollector>>,
    /// Of `stats`.
    pub clock: Instant,
    /// Whether the window shows pictures, so what it showed can be counted.
    pub shows: bool,
}

pub struct Tester {
    stop: Arc<AtomicBool>,
}

impl Drop for Tester {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Run<S: Fn(TestView)> {
    s: Setup,
    test: i64,
    show: S,
    live: TestLive,
    began: Instant,
    stop: Arc<AtomicBool>,
}

/// The test stopped, or the session went.
struct Stopped;

async fn sleep(s: f64) {
    tokio::time::sleep(Duration::from_secs_f64(s)).await;
}

impl Tester {
    /// `show` gets the view as it changes: `live` while it runs, then, for a test that came to its end, `report`.
    pub fn start(s: Setup, show: impl Fn(TestView) + Send + Sync + 'static) -> Tester {
        let stop = Arc::new(AtomicBool::new(false));
        let test = (ring::rand::generate::<[u8; 4]>(&ring::rand::SystemRandom::new()).map_or(1, |b| u32::from_be_bytes(b.expose())) % 1_000_000 + 1) as i64;
        let steps = if s.takes { vec![Running::Links, Running::Trips, Running::Down, Running::Up, Running::Picture] } else { vec![Running::Links, Running::Trips] };
        let live = TestLive { steps, ..Default::default() };
        let mut run = Run { s, test, show, live, began: Instant::now(), stop: stop.clone() };
        tokio::spawn(async move {
            run.s.handle.set_probe(Some(TestProbe::new(test)));
            run.tell();
            let done = run.run().await.ok();
            if run.s.takes {
                if let Some(r) = &done {
                    run.ask_with("result", Some(r.clone()));
                }
                run.ask("end");
            }
            run.s.handle.set_probe(None);
            (run.show)(TestView { live: None, report: done });
        });
        Tester { stop }
    }
}

impl<S: Fn(TestView)> Run<S> {
    fn tell(&mut self) {
        let total = if self.s.takes { limits::TOTAL } else { limits::TOTAL_OLDER };
        self.live.left = (total - self.began.elapsed().as_secs_f64()).max(1.0);
        (self.show)(TestView { live: Some(self.live.clone()), report: None });
    }

    fn next(&mut self, step: Running) {
        (self.live.step, self.live.curve) = (step, vec![]);
        self.tell();
    }

    fn said(&mut self, step: Running, words: Option<String>) {
        self.live.said.extend(words.map(|w| (step, w)));
        self.tell();
    }

    fn ask_with(&self, step: &str, report: Option<TestReport>) {
        self.s.handle.send(Command::TestAsk(TestAsk { test: Some(self.test), step: Some(step.into()), away: Some(self.s.away), report }));
    }
    fn ask(&self, step: &str) {
        self.ask_with(step, None);
    }

    fn check(&self) -> Result<(), Stopped> {
        // The probe goes with the session's own: another session has none of this test.
        let there = self.s.handle.probe(|p| p.test == self.test) == Some(true) && self.s.handle.is_open();
        if there && !self.stop.load(Ordering::Relaxed) { Ok(()) } else { Err(Stopped) }
    }

    async fn answer(&mut self, to: &str, within: f64) -> Result<Option<TestAnswer>, Stopped> {
        let until = Instant::now() + Duration::from_secs_f64(within);
        while Instant::now() < until {
            self.check()?;
            if let Some(a) = self.s.handle.probe(|p| p.answer(to)).flatten() {
                return Ok(Some(a));
            }
            sleep(0.05).await;
            if self.live.step == Running::Down {
                let at = self.s.handle.clock();
                let now = self.s.handle.probe(|p| p.burst.now(at)).flatten();
                self.live.curve.extend(now.map(|v| v as f32));
            }
            self.tell();
        }
        Ok(None)
    }

    fn over(&self) -> bool {
        self.s.handle.probe(|p| p.over).unwrap_or(true)
    }

    fn trips(&self) -> Option<sill_proto::Trips> {
        self.s.handle.probe(|p| p.take_trips()).flatten()
    }

    async fn run(&mut self) -> Result<TestReport, Stopped> {
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let mut r = TestReport { at: wall, ..Default::default() };
        r.between.away = Some(self.s.away);
        // The two links, and the round trips meanwhile.
        if self.s.takes {
            self.ask("start");
        }
        let local = self.s.handle.local_ip();
        let mine = tokio::task::spawn_blocking(move || {
            let (mut side, router) = netlook::link(local);
            if let Some((trips, silent)) = router.and_then(|a| netlook::ping_router(a, limits::ROUTER_PINGS, limits::ROUTER_GAP)) {
                (side.router, side.router_silent) = (trips, silent.then_some(true));
            }
            side
        });
        let mut mac: Option<TestAnswer> = None;
        let mut seconds: Vec<(i64, i64)> = vec![];
        for i in 0..limits::TRIPS {
            self.check()?;
            self.s.handle.test_ping();
            sleep(limits::TRIP_GAP).await;
            if mac.is_none() {
                mac = self.s.handle.probe(|p| p.answer("start")).flatten();
            }
            if self.live.step == Running::Links && if self.s.takes { mac.is_some() } else { i == 15 } {
                self.next(Running::Trips);
            }
            if i % 10 == 9 {
                seconds.push(self.pictures());
                self.tell();
            }
        }
        sleep(0.3).await;
        r.device = mine.await.unwrap_or_default();
        r.between.trips = self.trips();
        if self.s.takes && mac.is_none() {
            mac = self.answer("start", 5.0).await?;
        }
        self.check()?;
        r.mac = mac.as_ref().and_then(|m| m.mac.clone());
        r.between.away = Some(self.s.away || mac.as_ref().is_some_and(|m| m.away == Some(true)));
        if let Some(p) = mac.as_ref().and_then(|m| m.picture.clone()) {
            r.picture = p;
        }
        let links: Vec<String> = [conntest::short_link(&r.device), r.mac.as_ref().and_then(conntest::short_link)].into_iter().flatten().collect();
        self.said(Running::Links, Some(links.join(", ")));
        self.said(Running::Trips, r.between.trips.as_ref().map(|t| conntest::time(t.middle)));
        if !self.s.takes {
            r.speed_skip = Some("older".into());
            self.older_picture(&mut r, &seconds);
            return Ok(r);
        }
        let stopped = || Some("stopped".to_string());
        let Some(mac) = mac else {
            (r.speed_skip, r.picture_skip) = (stopped(), stopped());
            return Ok(r);
        };
        (r.speed_skip, r.picture_skip) = (mac.speed_skip, mac.picture_skip);
        // The speeds.
        let skipped = || "Skipped".to_string();
        if r.speed_skip.is_none() {
            self.next(Running::Down);
            self.ask("down");
            let a = self.answer("down", 12.0).await?;
            r.between.down = self.s.handle.probe(|p| std::mem::take(&mut p.burst).mbps()).flatten();
            r.between.resent = a.as_ref().and_then(|a| a.resent);
            r.speed_skip = match a {
                None => stopped(),
                Some(a) => a.speed_skip,
            };
            self.said(Running::Down, Some(r.between.down.map_or_else(skipped, conntest::rate)));
        }
        if r.speed_skip.is_none() {
            self.next(Running::Up);
            self.ask("up");
            if self.answer("up", 3.0).await?.is_some_and(|a| a.speed_skip.is_none()) && !self.over() {
                self.upload(r.away()).await?;
                self.ask("upEnd");
                r.between.up = self.answer("upEnd", 12.0).await?.and_then(|a| a.mbps);
            }
            self.said(Running::Up, Some(r.between.up.map_or_else(skipped, conntest::rate)));
        }
        if r.picture_skip.is_none() && !self.over() {
            self.next(Running::Picture);
            self.picture(&mut r).await?;
        } else if r.picture_skip.is_none() {
            r.picture_skip = stopped();
        }
        Ok(r)
    }

    /// Padding for two seconds, no more of it waiting than goes through in 50 ms.
    async fn upload(&mut self, away: bool) -> Result<(), Stopped> {
        let mut body = vec![0u8; TEST_PIECE - HEADER_LENGTH];
        body[0] = 3;
        let piece = Message::client(Kind::ConnectionTest, body).serialize();
        let (began, first) = (Instant::now(), self.s.handle.taken());
        let (mut handed, mut burst, mut seen, mut told) = (0u64, Burst::default(), first, 0.0);
        loop {
            self.check()?;
            let ran = began.elapsed().as_secs_f64();
            if ran >= limits::BURST || handed >= limits::up_bytes(away) {
                return Ok(());
            }
            let taken = self.s.handle.taken();
            if taken > seen {
                burst.came((taken - seen) as usize, ran);
                seen = taken;
            }
            let room = limits::waiting((taken - first) as f64 / ran.max(0.05));
            while self.s.handle.unsent() < room && handed + piece.len() as u64 <= limits::up_bytes(away) {
                self.s.handle.test_padding(&piece);
                handed += piece.len() as u64;
            }
            if handed + piece.len() as u64 > limits::up_bytes(away) && self.s.handle.unsent() == 0 {
                return Ok(());
            }
            if ran - told > 0.05 {
                told = ran;
                self.live.curve.extend(burst.now(ran).map(|v| v as f32));
                self.tell();
            }
            sleep(0.002).await;
        }
    }

    /// Decoded and shown in the last second.
    fn pictures(&self) -> (i64, i64) {
        let s = self.s.stats.lock().unwrap().snapshot(self.s.clock.elapsed().as_secs_f64());
        (s.decoded_fps, s.presented_fps)
    }

    async fn picture(&mut self, r: &mut TestReport) -> Result<(), Stopped> {
        self.ask("picture");
        let go = self.answer("picture", 4.0).await?;
        let why = |a: &Option<TestAnswer>| Some(a.as_ref().and_then(|a| a.picture_skip.clone()).unwrap_or("stopped".into()));
        let Some(length) = go.as_ref().filter(|a| a.picture_skip.is_none()).and_then(|a| a.seconds) else {
            r.picture_skip = why(&go);
            return Ok(());
        };
        let began = Instant::now();
        self.trips();
        let (mut arrived, mut shown, mut second) = (vec![], vec![], 1.0);
        while began.elapsed().as_secs_f64() < length && !self.over() {
            self.check()?;
            self.s.handle.test_ping();
            // On the second, so each counts a second of its own.
            let now = began.elapsed().as_secs_f64();
            sleep((second - now).clamp(0.001, 0.2)).await;
            let now = began.elapsed().as_secs_f64();
            if now >= second {
                let (a, s) = self.pictures();
                arrived.push((now, a as f64));
                shown.push((now, s as f64));
                second += 1.0;
                self.tell();
            }
        }
        let length = began.elapsed().as_secs_f64();
        let end = self.answer("picture", 4.0).await?;
        r.between.busy = self.trips();
        let Some(p) = end.as_ref().filter(|a| a.picture_skip.is_none()).and_then(|a| a.picture.clone()) else {
            r.picture_skip = why(&end);
            return Ok(());
        };
        r.picture = p;
        r.picture.arrived_only = (!self.s.shows).then_some(true);
        let what = if self.s.shows { &shown } else { &arrived };
        r.picture_skip = conntest::frames(&arrived, what, length, &mut r.picture).map(String::from);
        Ok(())
    }

    /// With a Mac from before the test: what came of the stream as it is.
    fn older_picture(&self, r: &mut TestReport, seconds: &[(i64, i64)]) {
        let Some(s) = &self.s.stream else {
            r.picture_skip = Some("still".into());
            return;
        };
        let p = &mut r.picture;
        (p.fps, p.mbps, p.width, p.height) = (Some(s.fps), Some(s.mbps), Some(s.width), Some(s.height));
        let count = |f: &(i64, i64)| if self.s.shows { f.1 } else { f.0 } as f64;
        let mean = tenth(seconds.iter().map(count).sum::<f64>() / seconds.len().max(1) as f64);
        // A still window sends no frames: nothing to say of it.
        if mean < s.fps as f64 / 2.0 {
            r.picture_skip = Some("still".into());
            return;
        }
        (p.shown, p.sent, p.arrived_only) = (Some(mean), Some(s.fps as f64), (!self.s.shows).then_some(true));
    }
}
