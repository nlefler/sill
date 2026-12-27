//! Game controllers of this computer (gilrs, which reads evdev): a thread that waits for their events and hands
//! each controller's whole state to the hub. What goes to the Mac and when is `sill_ui_state::pads`.

use crate::seam::AppCommand;
use gilrs::{Axis, Button, EventType, Gamepad, Gilrs};
use sill_proto::{pad, PadState};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Debug, PartialEq)]
pub enum PadInput {
    Attached { id: usize, name: String },
    Detached { id: usize },
    /// Its slot is the hub's to set.
    State { id: usize, state: PadState },
}

const BUTTONS: [(Button, u32); 15] = [
    (Button::South, pad::SOUTH),
    (Button::East, pad::EAST),
    (Button::West, pad::WEST),
    (Button::North, pad::NORTH),
    (Button::LeftTrigger, pad::LEFT_SHOULDER),
    (Button::RightTrigger, pad::RIGHT_SHOULDER),
    (Button::LeftThumb, pad::LEFT_STICK),
    (Button::RightThumb, pad::RIGHT_STICK),
    (Button::Start, pad::MENU),
    (Button::Select, pad::VIEW),
    (Button::Mode, pad::HOME),
    (Button::DPadUp, pad::UP),
    (Button::DPadDown, pad::DOWN),
    (Button::DPadLeft, pad::LEFT),
    (Button::DPadRight, pad::RIGHT),
];

/// A state from what is held, how far each trigger is and where each stick is (gilrs has y up, as the wire has).
fn state(held: impl Fn(Button) -> bool, amount: impl Fn(Button) -> f32, axis: impl Fn(Axis) -> f32) -> PadState {
    let trigger = |b| {
        let v = amount(b);
        // A trigger that is only a button has no amount.
        PadState::trigger(if held(b) && v == 0.0 { 1.0 } else { v } as f64)
    };
    PadState {
        held: BUTTONS.iter().filter(|(b, _)| held(*b)).fold(0, |a, (_, bit)| a | bit),
        lx: PadState::axis(axis(Axis::LeftStickX) as f64),
        ly: PadState::axis(axis(Axis::LeftStickY) as f64),
        rx: PadState::axis(axis(Axis::RightStickX) as f64),
        ry: PadState::axis(axis(Axis::RightStickY) as f64),
        lt: trigger(Button::LeftTrigger2),
        rt: trigger(Button::RightTrigger2),
        ..PadState::neutral(0)
    }
}

fn read(g: &Gamepad) -> PadState {
    state(|b| g.is_pressed(b), |b| g.button_data(b).map_or(0.0, |d| d.value()), |a| g.value(a))
}

/// Read controllers until the app is gone. A computer whose controllers cannot be read just has none.
pub fn spawn(cmds: UnboundedSender<AppCommand>) {
    let run = move || {
        let mut g = match Gilrs::new() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("sill: game controllers are not read: {e}");
                return;
            }
        };
        let send = |p| cmds.send(AppCommand::Pad(p)).is_ok();
        for (id, p) in g.gamepads() {
            send(PadInput::Attached { id: id.into(), name: p.name().to_string() });
        }
        loop {
            let Some(e) = g.next_event_blocking(Some(Duration::from_secs(1))) else {
                if cmds.is_closed() {
                    return;
                }
                continue;
            };
            let id = e.id.into();
            let there = match e.event {
                EventType::Connected => send(PadInput::Attached { id, name: g.gamepad(e.id).name().to_string() }),
                EventType::Disconnected => send(PadInput::Detached { id }),
                EventType::Dropped => true,
                _ => send(PadInput::State { id, state: read(&g.gamepad(e.id)) }),
            };
            if !there {
                return;
            }
        }
    };
    let _ = std::thread::Builder::new().name("sill-pads".into()).spawn(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controllers_state_as_the_wire_has_it() {
        let s = state(|b| matches!(b, Button::South | Button::DPadUp), |b| if b == Button::RightTrigger2 { 0.5 } else { 0.0 }, |a| if a == Axis::LeftStickY { 1.0 } else { 0.0 });
        assert_eq!((s.held, s.ly, s.lx, s.lt, s.rt), (pad::SOUTH | pad::UP, 32767, 0, 0, 32768));
        // A trigger that is only a button is all the way down when pressed.
        assert_eq!(state(|b| b == Button::LeftTrigger2, |_| 0.0, |_| 0.0).lt, 65535);
    }
}
