//! Kind 55, both ways (Gamepad.swift): game controllers as numbers. The first byte is the type: 1 states and
//! 2 the list go to the host, 4 its status comes back (3, rumble, is reserved). Big endian.

use serde::{Deserialize, Serialize};

/// Buttons by position: `SOUTH` is an Xbox controller's A, a PlayStation's Cross.
pub mod pad {
    pub const SOUTH: u32 = 1;
    pub const EAST: u32 = 1 << 1;
    pub const WEST: u32 = 1 << 2;
    pub const NORTH: u32 = 1 << 3;
    pub const LEFT_SHOULDER: u32 = 1 << 4;
    pub const RIGHT_SHOULDER: u32 = 1 << 5;
    pub const LEFT_STICK: u32 = 1 << 6;
    pub const RIGHT_STICK: u32 = 1 << 7;
    pub const MENU: u32 = 1 << 8;
    pub const VIEW: u32 = 1 << 9;
    pub const HOME: u32 = 1 << 10;
    pub const UP: u32 = 1 << 12;
    pub const DOWN: u32 = 1 << 13;
    pub const LEFT: u32 = 1 << 14;
    pub const RIGHT: u32 = 1 << 15;
    pub const KNOWN: u32 = (1 << 22) - 1;
}

/// Controllers a device has at most, and players a Mac.
pub const MAX_PADS: usize = 4;
/// A trigger past 5 % and a stick past 10 % count as held.
const HELD: i32 = 3277;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadState {
    /// 0 to 3.
    pub slot: u8,
    pub held: u32,
    /// Pressed and let go since the last message.
    pub tapped: u32,
    /// Sticks: x right, y up, -32767 to 32767.
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    /// Triggers, 0 to 65535.
    pub lt: u16,
    pub rt: u16,
}

impl PadState {
    pub fn neutral(slot: u8) -> PadState {
        PadState { slot, ..Default::default() }
    }
    /// Whether anything is pressed or moved enough to count.
    pub fn holds_anything(&self) -> bool {
        self.held & pad::KNOWN != 0
            || self.lt.max(self.rt) as i32 > HELD
            || [self.lx, self.ly, self.rx, self.ry].iter().any(|v| (*v as i32).abs() > HELD)
    }
    /// A stick's axis from -1 to 1; a reading that is no number is centred.
    pub fn axis(v: f64) -> i16 {
        if v.is_finite() { (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 } else { 0 }
    }
    /// A trigger from 0 to 1.
    pub fn trigger(v: f64) -> u16 {
        if v.is_finite() { (v.clamp(0.0, 1.0) * 65535.0).round() as u16 } else { 0 }
    }
}

/// Type 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PadStates {
    pub seq: u16,
    pub pads: Vec<PadState>,
}

impl PadStates {
    const HEAD: usize = 4;
    const PAD: usize = 21;

    fn valid(pads: &[PadState]) -> bool {
        (1..=MAX_PADS).contains(&pads.len())
            && pads.iter().enumerate().all(|(i, p)| (p.slot as usize) < MAX_PADS && !pads[..i].iter().any(|q| q.slot == p.slot))
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        if !Self::valid(&self.pads) {
            return None;
        }
        let mut d = vec![1u8];
        d.extend_from_slice(&self.seq.to_be_bytes());
        d.push(self.pads.len() as u8);
        for p in &self.pads {
            d.push(p.slot);
            d.extend_from_slice(&(p.held & pad::KNOWN).to_be_bytes());
            d.extend_from_slice(&(p.tapped & pad::KNOWN).to_be_bytes());
            for v in [p.lx, p.ly, p.rx, p.ry] {
                d.extend_from_slice(&v.to_be_bytes());
            }
            d.extend_from_slice(&p.lt.to_be_bytes());
            d.extend_from_slice(&p.rt.to_be_bytes());
        }
        Some(d)
    }

    pub fn decode(d: &[u8]) -> Option<PadStates> {
        if d.len() < Self::HEAD || d[0] != 1 {
            return None;
        }
        let n = d[3] as usize;
        if !(1..=MAX_PADS).contains(&n) || d.len() != Self::HEAD + n * Self::PAD {
            return None;
        }
        let pads: Vec<PadState> = d[Self::HEAD..]
            .as_chunks::<{ Self::PAD }>()
            .0
            .iter()
            .map(|c| {
                let u32_at = |i: usize| u32::from_be_bytes(c[i..i + 4].try_into().unwrap()) & pad::KNOWN;
                let u16_at = |i: usize| u16::from_be_bytes(c[i..i + 2].try_into().unwrap());
                let axis = |i: usize| (u16_at(i) as i16).max(-32767);
                PadState { slot: c[0], held: u32_at(1), tapped: u32_at(5), lx: axis(9), ly: axis(11), rx: axis(13), ry: axis(15), lt: u16_at(17), rt: u16_at(19) }
            })
            .collect();
        Self::valid(&pads).then(|| PadStates { seq: u16::from_be_bytes([d[1], d[2]]), pads })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<i64>,
    /// "xbox", "dualsense", "dualshock", "switch" or "other".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Type 2: the controllers attached now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadList {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pads: Option<Vec<PadEntry>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadPlayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<i64>,
    /// 1 to 4.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<i64>,
}

/// Type 4: "on", "off", "notReady", "unpaired", "full", "locked" or "offConsole"; any other word reads as off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub players: Option<Vec<PadPlayer>>,
}

const MAX_JSON: usize = 4096;

fn typed<T: Serialize>(kind: u8, v: &T) -> Vec<u8> {
    let mut d = vec![kind];
    d.extend(crate::encode_json(v));
    d
}

fn untyped<T: serde::de::DeserializeOwned>(kind: u8, d: &[u8]) -> Option<T> {
    (d.len() <= MAX_JSON && d.first() == Some(&kind)).then(|| crate::decode_json(&d[1..])).flatten()
}

impl PadList {
    pub fn encode(&self) -> Vec<u8> {
        typed(2, self)
    }
    pub fn decode(d: &[u8]) -> Option<PadList> {
        untyped(2, d)
    }
}

impl PadStatus {
    pub fn encode(&self) -> Vec<u8> {
        typed(4, self)
    }
    pub fn decode(d: &[u8]) -> Option<PadStatus> {
        untyped(4, d)
    }
}
