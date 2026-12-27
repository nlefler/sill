//! What the window draws: a snapshot the session side publishes after every change, and the intents
//! the window sends back. Both are plain data (no egui, no wgpu).

use crate::locked::Shade;
use crate::prefs::{PrefPick, Prefs};
use crate::switcher::Image;
use sill_proto::{StreamSettings, StreamSource};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum ConnState {
    /// Nothing is connected (the Mac list shows).
    Idle,
    Connecting(String),
    Connected,
    /// The ladder's line: "Reconnecting to Mac...", "Mac isn't answering...", "Stopped trying...".
    Reconnecting(String),
    /// The session ended for good; the text says why.
    Ended(String),
}

#[derive(Clone, Debug)]
pub struct WindowEntry {
    pub id: u32,
    pub title: String,
    pub app: String,
    pub bundle_id: String,
    pub width: i64,
    pub height: i64,
    pub thumb: Option<Arc<Image>>,
    pub icon: Option<Arc<Image>>,
    pub full_screen: bool,
    pub minimized: bool,
}

#[derive(Clone, Debug)]
pub struct AppEntry {
    pub name: String,
    pub bundle_id: String,
    pub icon: Option<Arc<Image>>,
    pub favorite: bool,
    /// How many of its windows are open, and how many of those are minimized.
    pub windows: usize,
    pub minimized: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cover {
    pub title: String,
    pub detail: Option<String>,
    pub shade: Shade,
}

/// The Settings panel: what is shown (the Mac's word with this device's pending picks over it).
#[derive(Clone, Debug)]
pub struct SettingsView {
    pub shown: StreamSettings,
    pub pending: Vec<crate::ledger::Field>,
    pub persistent: bool,
    pub virtual_display_available: bool,
    pub virtual_display_note: Option<String>,
    pub software_encoder: bool,
    /// "1512 x 982, 60 fps, 15 Mbps" while something runs.
    pub running: Option<String>,
    /// The frame rates this Mac takes.
    pub frame_rates: Vec<i64>,
    pub virtual_desktop: Option<sill_proto::VirtualDesktopState>,
    /// The Mac says this device is not paired: what only a paired one may change is dimmed.
    pub unpaired: bool,
    /// How the picture gets here, as the Mac sees it.
    pub link: Option<String>,
    /// Why the Mac sends no sound although it is on, in its words.
    pub audio_note: Option<String>,
    /// Why every device gets the standard picture although HDR is chosen: the one that can't show it.
    pub hdr_without: Option<String>,
    /// The Mac has HDR to offer.
    pub hdr_offered: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MacRow {
    /// A stable key: the saved Mac ID, else the Bonjour name.
    pub key: String,
    /// "host:port" of its first address while listed (prefills the pairing dialog).
    pub address: Option<String>,
    /// An open door (`p=0`) that is not saved: a click connects with any key.
    pub open_door: bool,
    pub name: String,
    /// "Paired", "Not paired" or "Update Sill on the Mac" (discovery's [`RowClass::word`]).
    pub word: String,
    pub saved: bool,
    pub listed: bool,
    pub dialable: bool,
    pub needs_pairing: bool,
    /// The Mac's version of Sill, from its listing.
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PairingView {
    pub busy: bool,
    pub error: Option<String>,
    /// For a pairing done: "Paired with X."
    pub done: Option<String>,
}

/// One snapshot for the window.
#[derive(Clone, Debug)]
pub struct Model {
    pub conn: ConnState,
    pub mac_name: String,
    pub active: StreamSource,
    pub windows: Vec<WindowEntry>,
    pub apps: Vec<AppEntry>,
    /// "Mac - window title" for the OS window.
    pub title: String,
    pub cover: Option<Cover>,
    /// The switcher's line where the windows would be (locked Mac).
    pub locked_line: Option<String>,
    /// `None` when the host sent no kind 16 (an older Mac): the panel says "Update Sill on <Mac>".
    pub settings: Option<SettingsView>,
    /// A transient line: a refused or unanswered setting.
    pub notice: Option<String>,
    pub macs: Vec<MacRow>,
    pub pairing: PairingView,
    /// Settings > This computer: the clipboard switch, shown while the Mac takes the clipboard.
    pub clipboard: ClipboardView,
    /// The Mac's menus, once a top level has arrived.
    pub menus: Option<crate::menus::MenuView>,
    /// The Mac takes trackpad gestures (kind 28).
    pub gestures: bool,
    /// The Desktop button.
    pub desktop: crate::desktop::DesktopButton,
    /// "57 % \u{b7} Charging".
    pub battery: Option<String>,
    /// A line over the picture: what it shows is not the Mac's screen, or a password field may be missing.
    pub picture_line: Option<&'static str>,
    /// This computer's own switches.
    pub prefs: Prefs,
    /// What the Mac at the other end takes, for the switches that need it.
    pub offers: Offers,
    /// The Mac's side of the stats, while they are asked for.
    pub mac_stats: Option<sill_proto::MacStats>,
    pub files: crate::files::FilesView,
    pub pads_note: String,
    /// A recording runs, since this many seconds.
    pub recording: Option<f64>,
    /// Why the Mac's sound does not play here although it comes.
    pub sound_trouble: Option<String>,
    /// Share Microphone and Share Camera; none while the Mac is locked or not here.
    pub microphone: Option<crate::ShareRow>,
    pub camera: Option<crate::ShareRow>,
    /// Fingers go as fingers now.
    pub native_touch: bool,
    pub sync: crate::sync::SyncView,
    pub test: crate::conntest::TestView,
    /// The clipboard, files and controllers need the pairing this session lacks.
    /// Away from home: a VPN or the internet.
    pub away: bool,
    pub proven: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub desktop_pick: bool,
    pub desktop_start: bool,
    pub app_dates: bool,
    pub stats: bool,
    pub special_keys: bool,
    pub native_touch: bool,
    pub sync: bool,
    pub connection_test: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipboardView {
    pub offered: bool,
    pub offers_images: bool,
    pub images: bool,
    pub on: bool,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            conn: ConnState::Idle,
            mac_name: String::new(),
            active: StreamSource::None,
            windows: vec![],
            apps: vec![],
            title: "Sill".into(),
            cover: None,
            locked_line: None,
            settings: None,
            notice: None,
            macs: vec![],
            pairing: PairingView::default(),
            clipboard: ClipboardView::default(),
            menus: None,
            gestures: false,
            desktop: Default::default(),
            battery: None,
            picture_line: None,
            prefs: Prefs::default(),
            offers: Offers::default(),
            mac_stats: None,
            files: Default::default(),
            pads_note: String::new(),
            recording: None,
            sound_trouble: None,
            microphone: None,
            camera: None,
            native_touch: false,
            sync: Default::default(),
            test: Default::default(),
            away: false,
            proven: false,
        }
    }
}

impl Model {
    /// The one status line for the bar: the ladder's words, why it ended, or the Mac's name.
    pub fn status_line(&self) -> String {
        match &self.conn {
            ConnState::Idle => "Not connected".into(),
            ConnState::Connecting(l) | ConnState::Reconnecting(l) | ConnState::Ended(l) => l.clone(),
            ConnState::Connected => match &self.notice {
                Some(n) => n.clone(),
                None => format!("Connected to {}", if self.mac_name.is_empty() { "the Mac" } else { &self.mac_name }),
            },
        }
    }
}

/// A setting the panel changed. Absolute values; the ledger decides whether anything is sent.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingPick {
    Quality(i64),
    FrameRate(i64),
    /// 2 is Retina, 1 is Standard.
    Scale(f64),
    PrioritizeSpeed(bool),
    VirtualDisplay(bool),
    VirtualDesktop(bool),
    FillPicture(bool),
    SendAudio(bool),
    Hdr(bool),
}

/// What the window asks for. Connection intents are the hub's; the rest the controller's.
#[derive(Clone, Debug, PartialEq)]
pub enum UiIntent {
    Pick(StreamSource),
    Launch(String),
    WindowButton { id: u32, action: sill_proto::WindowAction },
    Setting(SettingPick),
    /// Connect to a listed or saved Mac by its row key.
    ConnectMac(String),
    /// A typed address, `host` or `host:port`.
    ConnectAddress(String),
    /// A pasted `sill://pair` link.
    PairLink(String),
    /// 12 digits and the Mac's address.
    PairCode { address: String, code: String },
    ForgetMac(String),
    /// Try the reconnect now.
    Retry,
    /// Leave the session and show the Mac list.
    Disconnect,
    DismissPairing,
    /// One of this computer's own switches.
    Pref(PrefPick),
    /// The Desktop button: the next display, or the Desktop.
    Desktop,
    /// The Apps list opened or closed (dates are asked for only while it is open).
    AppsOpen(bool),
    /// The stats panel opened or closed.
    ShowStats(bool),
    /// The window is hidden: the Mac need not send its picture.
    Hidden(bool),
    /// One press of a function row key ([`sill_proto::special_keys`]).
    SpecialKey(&'static str),
    /// Files to the Mac.
    SendFiles(Vec<std::path::PathBuf>),
    /// Choose files here, with the desktop's own dialog, and send them.
    ChooseFiles,
    /// Choose files on the Mac.
    GetFiles,
    /// Take the files the Mac offers, or not.
    AnswerFiles(bool),
    CancelFiles,
    ShareMicrophone(bool),
    ShareCamera(bool),
    /// Start a Connection Test, or stop the one that runs.
    ConnectionTest(bool),
    /// The last test's figures as text, on the clipboard.
    CopyTest,
    /// Start or stop recording the stream to a file.
    Record(bool),
    /// A Mac menu opened: fetch its items (id and the title shown).
    OpenMenu { id: String, title: String },
    /// A Mac menu leaf chosen.
    PressMenu { id: String, title: String },
    /// A three- or four-finger gesture by name.
    Gesture { name: String, fingers: i64 },
}
