//! Native touch (kind 57, NativeTouch.swift): the fingers on the picture, as fingers, for the Mac's own touchscreen.

use serde::{Deserialize, Serialize};

/// The most fingers at once.
pub const TOUCH_FINGERS: usize = 10;
/// How often the fingers that are down go again, still or not; a Mac that hears nothing for 0.7 s takes them back.
pub const TOUCH_REPEATS: f64 = 0.1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finger {
    /// 1 to 10, while it is down.
    pub id: i64,
    pub x: f64,
    pub y: f64,
    /// `None` while it is down; else "up" or "cancel", at its last place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
}

impl Finger {
    pub fn new(id: i64, x: f64, y: f64) -> Finger {
        let r = |v: f64| (v * 100_000.0).round() / 100_000.0;
        Finger { id, x: r(x), y: r(y), end: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TouchFrame {
    /// This device's Touch Mode is Native Touch now, or no longer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    /// Every finger there is. Empty: none is left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touches: Option<Vec<Finger>>,
}

impl TouchFrame {
    pub fn on(on: bool) -> TouchFrame {
        TouchFrame { on: Some(on), touches: None }
    }
    pub fn touches(touches: Vec<Finger>) -> TouchFrame {
        TouchFrame { on: None, touches: Some(touches) }
    }
}
