//! Game controllers on their way to the Mac (`iOSClient/GamepadPolicy.swift`): every change goes at once, a held
//! state again four times a second (the Mac lets go of a controller it no longer hears), a press shorter than a
//! message as a tap, and everything let go when this window stops playing. The connection is ordered and queues
//! nothing here, so there is no message to wait for. Pure, time injected.

use sill_proto::{PadEntry, PadList, PadState, PadStates, PadStatus, MAX_PADS};
use std::collections::BTreeMap;

/// Nothing goes sooner than this after the last.
pub const SPACING: f64 = 0.001;
pub const HEARTBEAT: f64 = 0.25;
const HEARTBEAT_SLACK: f64 = 0.02;

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    newest: PadState,
    tapped: u32,
    pressed_since_send: u32,
    dirty: bool,
}

/// The states not sent yet.
#[derive(Clone, Debug)]
pub struct Coalescer {
    slots: BTreeMap<u8, Slot>,
    last_sent: f64,
    seq: u16,
}

impl Default for Coalescer {
    fn default() -> Self {
        Coalescer { slots: BTreeMap::new(), last_sent: f64::NEG_INFINITY, seq: 0 }
    }
}

impl Coalescer {
    pub fn read(&mut self, state: PadState) {
        let s = self.slots.entry(state.slot).or_default();
        let was = s.newest.held;
        // A button let go before its press went out would be lost without its tap.
        s.tapped |= was & !state.held & s.pressed_since_send;
        s.pressed_since_send |= state.held & !was;
        s.newest = PadState { tapped: 0, ..state };
        s.dirty = true;
    }

    pub fn detach(&mut self, slot: u8) {
        self.slots.remove(&slot);
    }

    fn message(&mut self, now: f64, pads: Vec<PadState>) -> Option<PadStates> {
        if pads.is_empty() {
            return None;
        }
        self.seq = self.seq.wrapping_add(1);
        self.last_sent = now;
        Some(PadStates { seq: self.seq, pads })
    }

    /// What is owed now.
    pub fn next(&mut self, now: f64) -> Option<PadStates> {
        if now - self.last_sent < SPACING {
            return None;
        }
        let beat = now - self.last_sent >= HEARTBEAT - HEARTBEAT_SLACK;
        let mut pads = vec![];
        for s in self.slots.values_mut().filter(|s| s.dirty || (beat && s.newest.holds_anything())).take(MAX_PADS) {
            pads.push(PadState { tapped: s.tapped, ..s.newest });
            (s.dirty, s.tapped, s.pressed_since_send) = (false, 0, 0);
        }
        self.message(now, pads)
    }

    /// This window stopped playing: everything let go, once.
    pub fn leave(&mut self, now: f64) -> Option<PadStates> {
        let mut pads = vec![];
        for (slot, s) in self.slots.iter_mut() {
            *s = Slot { newest: PadState::neutral(*slot), ..Default::default() };
            pads.push(s.newest);
        }
        self.message(now, pads)
    }
}

/// Everything about controllers: who is attached, the Mac's word, what to send.
#[derive(Clone, Debug, Default)]
pub struct Pads {
    names: BTreeMap<u8, PadEntry>,
    told: Option<PadList>,
    states: Coalescer,
    playing: bool,
    pub status: Option<PadStatus>,
}

/// What goes to the Mac.
#[derive(Clone, Debug, PartialEq)]
pub enum PadSend {
    List(PadList),
    States(PadStates),
}

pub fn host_takes(host_gamepads: Option<i64>) -> bool {
    host_gamepads.unwrap_or(0) >= 1
}

/// `GamepadPolicy.kind(category:)`, by the name the controller gives itself.
pub fn kind(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("xbox") || n.contains("x-box") {
        "xbox"
    } else if n.contains("dualsense") {
        "dualsense"
    } else if n.contains("dualshock") || n.contains("wireless controller") {
        "dualshock"
    } else if n.contains("switch") || n.contains("joy-con") {
        "switch"
    } else {
        "other"
    }
}

impl Pads {
    /// A new connection knows nothing of what the last was told.
    pub fn session_started(&mut self) {
        (self.told, self.status, self.playing) = (None, None, false);
    }

    /// A controller attached: its slot, the lowest free one, or `None` past four.
    pub fn attach(&mut self, name: &str) -> Option<u8> {
        let slot = (0..MAX_PADS as u8).find(|s| !self.names.contains_key(s))?;
        let name = sill_net::safetext::label(name, 64);
        self.names.insert(slot, PadEntry { slot: Some(slot as i64), kind: Some(kind(&name).into()), name: Some(name) });
        Some(slot)
    }

    pub fn detach(&mut self, slot: u8) {
        self.names.remove(&slot);
        self.states.detach(slot);
    }

    pub fn read(&mut self, s: PadState) {
        if self.names.contains_key(&s.slot) {
            self.states.read(s);
        }
    }

    /// What to send now. `on`: the switch; `playing`: this window has the keyboard and shows the picture.
    pub fn poll(&mut self, now: f64, on: bool, playing: bool, host: Option<i64>) -> Vec<PadSend> {
        let mut out = vec![];
        if !host_takes(host) {
            return out;
        }
        let plays = on && playing;
        if self.playing && !plays {
            out.extend(self.states.leave(now).map(PadSend::States));
        }
        self.playing = plays;
        let list = PadList { pads: Some(if on { self.names.values().cloned().collect() } else { vec![] }) };
        let owed = match &self.told {
            Some(t) => *t != list,
            None => on,
        };
        if owed {
            self.told = Some(list.clone());
            out.push(PadSend::List(list));
        }
        if plays {
            out.extend(self.states.next(now).map(PadSend::States));
        }
        out
    }

    /// The panel's lines: each controller with its player, then why the Mac does not take them.
    pub fn footnote(&self, on: bool, mac: &str, host: Option<i64>) -> String {
        if !on {
            return format!("Play games on {mac} with a controller connected to this computer by Bluetooth or a cable.");
        }
        let player = |slot: u8| {
            let p = self.status.as_ref()?.players.as_ref()?.iter().find(|p| p.slot == Some(slot as i64))?.player?;
            (1..=MAX_PADS as i64).contains(&p).then_some(p)
        };
        let mut lines: Vec<String> = self
            .names
            .iter()
            .map(|(slot, e)| {
                let name = e.name.as_deref().unwrap_or("Controller");
                player(*slot).map_or_else(|| name.to_string(), |p| format!("{name} \u{b7} Player {p}"))
            })
            .collect();
        if lines.is_empty() {
            lines.push("No controller found. Pair one by Bluetooth, or plug one in.".into());
        }
        lines.extend(self.waiting(mac, host));
        lines.join("\n")
    }

    fn waiting(&self, mac: &str, host: Option<i64>) -> Option<String> {
        let state = self.status.as_ref().map(|s| s.state.as_deref().unwrap_or("off"));
        Some(match state {
            None if host.is_none() => format!("Update Sill on {mac} to use it there."),
            None if host_takes(host) => return None,
            Some("on") => return None,
            Some("notReady") => format!("This version of Sill on {mac} can\u{2019}t make game controllers yet."),
            Some("unpaired") => format!("Pair this computer with {mac} to use it."),
            Some("full") => format!("{mac} has four controllers already."),
            Some("locked" | "offConsole") => format!("It waits while {mac} is locked."),
            _ => format!("Turn on Use iPhone and iPad controllers in Sill\u{2019}s Settings on {mac}."),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sill_proto::pad;

    fn held(b: u32) -> PadState {
        PadState { held: b, ..PadState::neutral(0) }
    }

    #[test]
    fn changes_go_at_once_a_held_button_beats_and_a_quick_tap_is_kept() {
        let mut c = Coalescer::default();
        assert!(c.next(0.0).is_none());
        c.read(held(pad::SOUTH));
        let m = c.next(1.0).unwrap();
        assert_eq!((m.seq, m.pads[0].held, m.pads[0].tapped), (1, pad::SOUTH, 0));
        assert!(c.next(1.1).is_none(), "nothing changed");
        assert_eq!(c.next(1.24).unwrap().pads[0].held, pad::SOUTH, "the heartbeat");
        c.read(held(0));
        assert_eq!(c.next(1.3).unwrap().pads[0].tapped, 0, "its press went out long ago");
        c.read(held(pad::EAST));
        c.read(held(0));
        let m = c.next(1.4).unwrap();
        assert_eq!((m.pads[0].held, m.pads[0].tapped), (0, pad::EAST));
        assert!(c.next(9.0).is_none(), "nothing held, no heartbeat");
    }

    #[test]
    fn the_list_first_then_states_and_all_let_go_on_leaving() {
        let mut p = Pads::default();
        assert_eq!(p.attach("Xbox Wireless Controller"), Some(0));
        assert_eq!(p.attach("Joy-Con (L)"), Some(1));
        p.read(held(pad::SOUTH));
        assert!(p.poll(0.0, true, true, None).is_empty(), "an older Mac hears nothing");
        assert!(p.poll(0.0, false, true, Some(1)).is_empty(), "the switch is off");
        let out = p.poll(1.0, true, true, Some(1));
        let [PadSend::List(l), PadSend::States(s)] = out.as_slice() else { panic!("{out:?}") };
        assert_eq!(l.pads.as_ref().unwrap().iter().map(|e| e.kind.as_deref().unwrap()).collect::<Vec<_>>(), ["xbox", "switch"]);
        assert_eq!(s.pads[0].held, pad::SOUTH);
        let out = p.poll(1.1, true, false, Some(1));
        let [PadSend::States(s)] = out.as_slice() else { panic!("{out:?}") };
        assert!(s.pads.iter().all(|p| !p.holds_anything()));
        assert!(p.poll(1.2, true, false, Some(1)).is_empty());
        p.detach(0);
        assert!(matches!(p.poll(2.0, true, true, Some(1)).as_slice(), [PadSend::List(l)] if l.pads.as_ref().unwrap().len() == 1));
        p.read(PadState { held: pad::EAST, ..PadState::neutral(1) });
        assert!(matches!(p.poll(3.0, false, true, Some(1)).first(), Some(PadSend::States(_))));
        assert_eq!(p.attach("Other"), Some(0), "the lowest free slot");
    }

    #[test]
    fn the_words() {
        let mut p = Pads::default();
        assert!(p.footnote(true, "Mini", Some(1)).starts_with("No controller found."));
        assert!(p.footnote(true, "Mini", None).ends_with("Update Sill on Mini to use it there."));
        p.attach("Pad");
        p.status = Some(PadStatus { state: Some("on".into()), players: Some(vec![sill_proto::PadPlayer { slot: Some(0), player: Some(2) }]) });
        assert_eq!(p.footnote(true, "Mini", Some(1)), "Pad \u{b7} Player 2");
        p.status = Some(PadStatus { state: Some("somethingNew".into()), players: None });
        assert!(p.footnote(true, "Mini", Some(1)).contains("Turn on Use iPhone and iPad controllers"));
    }
}
