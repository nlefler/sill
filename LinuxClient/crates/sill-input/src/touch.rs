//! A touchscreen's fingers on the picture: as fingers, for a Mac with a touchscreen of its own (NativeTouchStroke.swift),
//! or as the pointer (Direct Touch): a tap clicks, a drag scrolls, a finger held still drags, or right-clicks when it
//! leaves without moving.

use crate::{Button, Phase};
use sill_proto::{Finger, TOUCH_FINGERS, TOUCH_REPEATS};
use std::collections::BTreeMap;

/// The fingers of one stroke, numbered 1 to 10 for the Mac.
#[derive(Clone, Debug, Default)]
pub struct Fingers {
    down: BTreeMap<u64, Finger>,
    last: i64,
    sent_at: f64,
}

impl Fingers {
    pub fn is_empty(&self) -> bool {
        self.down.is_empty()
    }

    fn all(&mut self, now: f64) -> Vec<Finger> {
        self.sent_at = now;
        let mut f: Vec<Finger> = self.down.values().cloned().collect();
        f.sort_by_key(|f| f.id);
        f
    }

    /// A finger came down at `place` on the picture (`None`: beside it, and never one of these). Each gives what to send.
    pub fn landed(&mut self, now: f64, touch: u64, place: Option<(f64, f64)>) -> Option<Vec<Finger>> {
        let (x, y) = place.filter(|_| !self.down.contains_key(&touch))?;
        let n = TOUCH_FINGERS as i64;
        let id = (1..=n).map(|k| (self.last + k - 1) % n + 1).find(|id| self.down.values().all(|f| f.id != *id))?;
        self.last = id;
        self.down.insert(touch, Finger::new(id, x, y));
        Some(self.all(now))
    }

    pub fn moved(&mut self, now: f64, touch: u64, (x, y): (f64, f64)) -> Option<Vec<Finger>> {
        let f = self.down.get_mut(&touch)?;
        let to = Finger::new(f.id, x, y);
        if *f == to {
            return None;
        }
        *f = to;
        Some(self.all(now))
    }

    pub fn left(&mut self, now: f64, touch: u64, cancelled: bool) -> Option<Vec<Finger>> {
        let mut gone = self.down.remove(&touch)?;
        gone.end = Some(if cancelled { "cancel" } else { "up" }.into());
        let mut f = self.all(now);
        f.push(gone);
        f.sort_by_key(|f| f.id);
        Some(f)
    }

    /// Every finger is taken back.
    pub fn cancel(&mut self) -> Option<Vec<Finger>> {
        let gone = std::mem::take(&mut self.down);
        (!gone.is_empty()).then(|| gone.into_values().map(|f| Finger { end: Some("cancel".into()), ..f }).collect())
    }

    /// Fingers that rest go again: the Mac takes back what it hears nothing of.
    pub fn poll(&mut self, now: f64) -> Option<Vec<Finger>> {
        self.next_deadline().filter(|t| now >= *t)?;
        Some(self.all(now))
    }

    pub fn next_deadline(&self) -> Option<f64> {
        (!self.is_empty()).then_some(self.sent_at + TOUCH_REPEATS)
    }
}

/// What Direct Touch does with the pointer, in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchAct {
    Move(f64, f64),
    Button(Button, bool),
    Scroll(Phase, f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Doing {
    /// Down, and neither moved nor held yet.
    Resting,
    Held,
    Scrolling,
    Dragging,
}

/// The first finger, as the pointer; the others are ignored.
#[derive(Clone, Debug, Default)]
pub struct DirectTouch {
    /// Which it is, where it landed, where it was last, when it landed, and what it does.
    finger: Option<Tracked>,
}

type Tracked = (u64, (f64, f64), (f64, f64), f64, Doing);

/// A finger held this long is held, and one that moved this far (in points) has moved.
const HOLD: f64 = 0.5;
const SLOP: f64 = 8.0;

impl DirectTouch {
    pub fn is_empty(&self) -> bool {
        self.finger.is_none()
    }

    pub fn landed(&mut self, now: f64, touch: u64, at: (f64, f64)) {
        if self.finger.is_none() {
            self.finger = Some((touch, at, at, now, Doing::Resting));
        }
    }

    pub fn moved(&mut self, now: f64, touch: u64, to: (f64, f64), scale: f64) -> Vec<TouchAct> {
        self.poll(now);
        let Some((_, from, last, _, doing)) = self.finger.as_mut().filter(|f| f.0 == touch) else { return vec![] };
        let far = (to.0 - from.0).hypot(to.1 - from.1) > SLOP * scale;
        let was = std::mem::replace(last, to);
        match doing {
            Doing::Resting | Doing::Held if !far => {
                *last = was;
                vec![]
            }
            Doing::Resting => {
                *doing = Doing::Scrolling;
                vec![TouchAct::Move(from.0, from.1), TouchAct::Scroll(Phase::Started, to.0 - from.0, to.1 - from.1)]
            }
            Doing::Held => {
                *doing = Doing::Dragging;
                vec![TouchAct::Move(from.0, from.1), TouchAct::Button(Button::Left, true), TouchAct::Move(to.0, to.1)]
            }
            Doing::Scrolling => vec![TouchAct::Scroll(Phase::Moved, to.0 - was.0, to.1 - was.1)],
            Doing::Dragging => vec![TouchAct::Move(to.0, to.1)],
        }
    }

    pub fn left(&mut self, now: f64, touch: u64, cancelled: bool) -> Vec<TouchAct> {
        self.poll(now);
        let Some((_, from, _, _, doing)) = self.finger.take_if(|f| f.0 == touch) else { return vec![] };
        let click = |b| vec![TouchAct::Move(from.0, from.1), TouchAct::Button(b, true), TouchAct::Button(b, false)];
        match doing {
            Doing::Scrolling => vec![TouchAct::Scroll(if cancelled { Phase::Cancelled } else { Phase::Ended }, 0.0, 0.0)],
            Doing::Dragging => vec![TouchAct::Button(Button::Left, false)],
            _ if cancelled => vec![],
            Doing::Resting => click(Button::Left),
            Doing::Held => click(Button::Right),
        }
    }

    fn poll(&mut self, now: f64) {
        if let Some((.., at, doing @ Doing::Resting)) = &mut self.finger {
            if now - *at >= HOLD {
                *doing = Doing::Held;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingers_are_numbered_on_and_say_how_they_left() {
        let mut f = Fingers::default();
        assert!(f.landed(0.0, 70, None).is_none(), "beside the picture");
        assert_eq!(f.landed(0.0, 70, Some((0.5, 0.25))).unwrap(), [Finger::new(1, 0.5, 0.25)]);
        assert_eq!(f.landed(0.0, 71, Some((0.1, 0.1))).unwrap().len(), 2);
        assert!(f.moved(0.0, 71, (0.1, 0.1)).is_none(), "still");
        let up = f.left(0.0, 70, false).unwrap();
        assert_eq!((up[0].id, up[0].end.as_deref(), up[1].end.as_deref()), (1, Some("up"), None));
        assert_eq!(f.landed(0.0, 72, Some((0.0, 0.0))).unwrap().last().unwrap().id, 3, "not the number just given up");
        for t in 100..108 {
            assert!(f.landed(0.0, t, Some((0.0, 0.0))).is_some());
        }
        assert!(f.landed(0.0, 200, Some((0.0, 0.0))).is_none(), "ten at most");
        assert!(f.cancel().unwrap().iter().all(|f| f.end.as_deref() == Some("cancel")) && f.is_empty());
    }

    #[test]
    fn resting_fingers_go_again() {
        let mut f = Fingers::default();
        assert_eq!(f.next_deadline(), None);
        f.landed(1.0, 1, Some((0.5, 0.5)));
        assert!(f.poll(1.05).is_none());
        assert_eq!(f.poll(1.11).unwrap().len(), 1);
        assert!(f.poll(1.15).is_none());
    }

    #[test]
    fn direct_touch_taps_scrolls_holds_and_drags() {
        use TouchAct::*;
        let mut d = DirectTouch::default();
        d.landed(0.0, 1, (10.0, 10.0));
        d.landed(0.0, 2, (90.0, 90.0));
        assert_eq!(d.left(0.1, 2, false), []);
        assert_eq!(d.moved(0.1, 1, (14.0, 10.0), 1.0), []);
        assert_eq!(d.left(0.2, 1, false), [Move(10.0, 10.0), Button(crate::Button::Left, true), Button(crate::Button::Left, false)]);
        d.landed(1.0, 1, (10.0, 10.0));
        assert_eq!(d.moved(1.1, 1, (10.0, 30.0), 1.0), [Move(10.0, 10.0), Scroll(Phase::Started, 0.0, 20.0)]);
        assert_eq!(d.moved(1.2, 1, (10.0, 35.0), 1.0), [Scroll(Phase::Moved, 0.0, 5.0)]);
        assert_eq!(d.left(1.3, 1, false), [Scroll(Phase::Ended, 0.0, 0.0)]);
        d.landed(2.0, 1, (10.0, 10.0));
        assert_eq!(d.left(2.6, 1, false)[1], Button(crate::Button::Right, true));
        d.landed(3.0, 1, (10.0, 10.0));
        assert_eq!(d.moved(3.6, 1, (40.0, 10.0), 1.0)[1..], [Button(crate::Button::Left, true), Move(40.0, 10.0)]);
        assert_eq!(d.left(3.7, 1, true), [Button(crate::Button::Left, false)], "never left pressed");
    }
}
