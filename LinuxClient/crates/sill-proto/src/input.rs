use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerAction {
    #[serde(rename = "move")]
    Move,
    #[serde(rename = "leftDown")]
    LeftDown,
    #[serde(rename = "leftUp")]
    LeftUp,
    #[serde(rename = "rightDown")]
    RightDown,
    #[serde(rename = "rightUp")]
    RightUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollPhase {
    #[serde(rename = "began")]
    Began,
    #[serde(rename = "ended")]
    Ended,
    #[serde(rename = "momentumBegan")]
    MomentumBegan,
    #[serde(rename = "momentumEnded")]
    MomentumEnded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PinchPhase {
    Began,
    Changed,
    Ended,
}

/// The keys of an Apple keyboard's function row (SpecialKey.swift), by the names the wire has.
pub mod special_keys {
    pub const BRIGHTNESS_DOWN: &str = "brightnessDown";
    pub const BRIGHTNESS_UP: &str = "brightnessUp";
    pub const MISSION_CONTROL: &str = "missionControl";
    pub const SPOTLIGHT: &str = "spotlight";
    pub const REWIND: &str = "rewind";
    pub const PLAY_PAUSE: &str = "playPause";
    pub const FAST_FORWARD: &str = "fastForward";
    pub const MUTE: &str = "mute";
    pub const VOLUME_DOWN: &str = "volumeDown";
    pub const VOLUME_UP: &str = "volumeUp";
}

/// Modifier bits as CGEventFlags / UIKeyModifierFlags have them.
pub mod modifiers {
    pub const SHIFT: u64 = 0x2_0000;
    pub const CONTROL: u64 = 0x4_0000;
    pub const OPTION: u64 = 0x8_0000;
    pub const COMMAND: u64 = 0x10_0000;
}

/// Client → host input (kind 8). Positions are fractions 0…1 of the streamed frame. Swift's
/// synthesized Codable writes a case's unlabeled first value as `_0` and its labeled ones by name:
/// `{"pointer":{"_0":"move","x":0.5,"y":0.5}}`, `{"scroll":{"x":..,"y":..,"dx":..,"dy":..}}`,
/// `{"text":{"_0":"abc"}}`, `{"scrollGesture":{"_0":"began","x":..,"y":..}}`,
/// `{"key":{"hidUsage":4,"down":true,"modifiers":0}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "InputRepr", into = "InputRepr")]
pub enum InputEvent {
    Pointer { action: PointerAction, x: f64, y: f64 },
    /// Natural-scrolling sign: positive `dy` moves the content down. Fractions of the frame.
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
    /// Text typed (an input method's commit). "\n", "\t" and "\u{8}" arrive as keys on the host.
    Text(String),
    /// `reversed` on a begin whose deltas this device turned around (Reverse Scrolling).
    ScrollGesture { phase: ScrollPhase, x: f64, y: f64, reversed: Option<bool> },
    /// A key by USB HID usage with [`modifiers`] bits.
    Key { hid_usage: u16, down: bool, modifiers: u64 },
    /// A pinch: `amount` is the change of the scale since the last event. Only to a host that says `pinch`.
    Magnify { phase: PinchPhase, x: f64, y: f64, amount: f64 },
    /// One press of a function row's icon key ([`special_keys`]). Only to a host that says `specialKeys`.
    SpecialKey { name: String, modifiers: u64 },
}

#[derive(Serialize, Deserialize)]
struct PointerArgs {
    #[serde(rename = "_0")]
    action: PointerAction,
    x: f64,
    y: f64,
}

#[derive(Serialize, Deserialize)]
struct ScrollArgs {
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
}

#[derive(Serialize, Deserialize)]
struct TextArgs {
    #[serde(rename = "_0")]
    text: String,
}

#[derive(Serialize, Deserialize)]
struct GestureArgs {
    #[serde(rename = "_0")]
    phase: ScrollPhase,
    x: f64,
    y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reversed: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct MagnifyArgs {
    #[serde(rename = "_0")]
    phase: PinchPhase,
    x: f64,
    y: f64,
    amount: f64,
}

#[derive(Serialize, Deserialize)]
struct SpecialKeyArgs {
    name: String,
    modifiers: u64,
}

#[derive(Serialize, Deserialize)]
struct KeyArgs {
    #[serde(rename = "hidUsage")]
    hid_usage: u16,
    down: bool,
    modifiers: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct InputRepr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pointer: Option<PointerArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scroll: Option<ScrollArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<TextArgs>,
    #[serde(rename = "scrollGesture", default, skip_serializing_if = "Option::is_none")]
    scroll_gesture: Option<GestureArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<KeyArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    magnify: Option<MagnifyArgs>,
    #[serde(rename = "specialKey", default, skip_serializing_if = "Option::is_none")]
    special_key: Option<SpecialKeyArgs>,
}

impl From<InputEvent> for InputRepr {
    fn from(e: InputEvent) -> InputRepr {
        let mut r = InputRepr::default();
        match e {
            InputEvent::Pointer { action, x, y } => r.pointer = Some(PointerArgs { action, x, y }),
            InputEvent::Scroll { x, y, dx, dy } => r.scroll = Some(ScrollArgs { x, y, dx, dy }),
            InputEvent::Text(text) => r.text = Some(TextArgs { text }),
            InputEvent::ScrollGesture { phase, x, y, reversed } => r.scroll_gesture = Some(GestureArgs { phase, x, y, reversed }),
            InputEvent::Magnify { phase, x, y, amount } => r.magnify = Some(MagnifyArgs { phase, x, y, amount }),
            InputEvent::SpecialKey { name, modifiers } => r.special_key = Some(SpecialKeyArgs { name, modifiers }),
            InputEvent::Key { hid_usage, down, modifiers } => {
                r.key = Some(KeyArgs { hid_usage, down, modifiers })
            }
        }
        r
    }
}

impl TryFrom<InputRepr> for InputEvent {
    type Error = &'static str;
    fn try_from(r: InputRepr) -> Result<InputEvent, &'static str> {
        let mut found = vec![];
        if let Some(p) = r.pointer {
            found.push(InputEvent::Pointer { action: p.action, x: p.x, y: p.y });
        }
        if let Some(s) = r.scroll {
            found.push(InputEvent::Scroll { x: s.x, y: s.y, dx: s.dx, dy: s.dy });
        }
        if let Some(t) = r.text {
            found.push(InputEvent::Text(t.text));
        }
        if let Some(g) = r.scroll_gesture {
            found.push(InputEvent::ScrollGesture { phase: g.phase, x: g.x, y: g.y, reversed: g.reversed });
        }
        if let Some(k) = r.key {
            found.push(InputEvent::Key { hid_usage: k.hid_usage, down: k.down, modifiers: k.modifiers });
        }
        if let Some(m) = r.magnify {
            found.push(InputEvent::Magnify { phase: m.phase, x: m.x, y: m.y, amount: m.amount });
        }
        if let Some(s) = r.special_key {
            found.push(InputEvent::SpecialKey { name: s.name, modifiers: s.modifiers });
        }
        match found.pop() {
            Some(e) if found.is_empty() => Ok(e),
            _ => Err("an InputEvent has exactly one case"),
        }
    }
}
