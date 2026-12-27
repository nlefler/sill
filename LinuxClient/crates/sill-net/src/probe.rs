//! What a running Connection Test hears on the session's reader, timed as it arrives; there only while one runs.

use sill_proto::{Burst, TestAnswer, TestMessage, Trips};
use std::collections::VecDeque;

#[derive(Debug, Default)]
pub struct TestProbe {
    pub test: i64,
    answers: VecDeque<TestAnswer>,
    /// The Mac ended the test.
    pub over: bool,
    pub burst: Burst,
    /// This test's own pings, by when they went, with the milliseconds each took.
    pings: Vec<(f64, Option<f64>)>,
}

impl TestProbe {
    pub fn new(test: i64) -> TestProbe {
        TestProbe { test, ..Default::default() }
    }

    pub(crate) fn came(&mut self, m: TestMessage, at: f64) {
        match m {
            TestMessage::Padding(n) => self.burst.came(n, at),
            TestMessage::Answer(a) if a.test == Some(self.test) => {
                self.over |= a.to.as_deref() == Some("end");
                self.answers.push_back(a);
            }
            _ => {}
        }
    }

    pub(crate) fn pinged(&mut self, sent: f64) {
        self.pings.push((sent, None));
    }

    /// Whether the pong was this test's own.
    pub(crate) fn ponged(&mut self, sent: f64, at: f64) {
        if let Some(p) = self.pings.iter_mut().find(|p| p.0 == sent) {
            p.1 = Some((at - sent) * 1000.0);
        }
    }

    /// The oldest answer to `step`, taken; the Mac's end of the test answers every step.
    pub fn answer(&mut self, step: &str) -> Option<TestAnswer> {
        if let Some(i) = self.answers.iter().position(|a| a.to.as_deref() == Some(step)) {
            return self.answers.remove(i);
        }
        self.answers.iter().find(|a| a.to.as_deref() == Some("end")).cloned()
    }

    pub fn take_trips(&mut self) -> Option<Trips> {
        let p = std::mem::take(&mut self.pings);
        Trips::of(&p.iter().filter_map(|p| p.1).collect::<Vec<_>>(), p.len())
    }
}
