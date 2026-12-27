//! Window-independent UI state for the Sill client: ports of the Swift rules that decide what the
//! switcher and the Settings panel show and what goes to the Mac (`HostSettingsLedger`,
//! `DiscoveryPolicy.autoDesktop`, `LockedMac`), the switcher model, and the [`controller::Controller`]
//! that turns UI intents and session events into commands. No window, no I/O, time injected.

pub mod auto_desktop;
pub mod clipboard;
pub mod conntest;
pub mod controller;
pub mod desktop;
pub mod files;
pub mod gestures;
pub mod ledger;
pub mod locked;
pub mod menus;
pub mod model;
pub mod pads;
pub mod prefs;
pub mod sharing;
pub mod sync;
pub mod switcher;

pub use auto_desktop::{AutoDesktop, Watched};
pub use controller::{Controller, Effect};
pub use clipboard::{Clip, ClipboardSync};
pub use gestures::GestureGate;
pub use menus::{MenuState, MenuView};
pub use ledger::{Field, Ledger};
pub use locked::{LockedMac, Shade, Why};
pub use model::*;
pub use pads::{PadSend, Pads};
pub use prefs::{AppOrder, PrefPick, Prefs};
pub use sharing::{ShareRow, Trouble};
pub use switcher::{Switcher, ThumbCache};
