use serde::{Deserialize, Serialize};

/// What the host streams (kind 6; `WindowList.active`). Swift's synthesized Codable writes
/// `{"none":{}}`, `{"desktop":{}}` and `{"window":{"_0":ID}}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "SourceRepr", into = "SourceRepr")]
pub enum StreamSource {
    #[default]
    None,
    Window(u32),
    Desktop,
}

#[derive(Serialize, Deserialize)]
struct Empty {}

#[derive(Serialize, Deserialize)]
struct WindowArg {
    #[serde(rename = "_0")]
    id: u32,
}

#[derive(Serialize, Deserialize, Default)]
struct SourceRepr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    none: Option<Empty>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<WindowArg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desktop: Option<Empty>,
}

impl From<StreamSource> for SourceRepr {
    fn from(s: StreamSource) -> SourceRepr {
        let mut r = SourceRepr::default();
        match s {
            StreamSource::None => r.none = Some(Empty {}),
            StreamSource::Window(id) => r.window = Some(WindowArg { id }),
            StreamSource::Desktop => r.desktop = Some(Empty {}),
        }
        r
    }
}

impl TryFrom<SourceRepr> for StreamSource {
    type Error = &'static str;
    fn try_from(r: SourceRepr) -> Result<StreamSource, &'static str> {
        match (r.none, r.window, r.desktop) {
            (Some(_), None, None) => Ok(StreamSource::None),
            (None, Some(w), None) => Ok(StreamSource::Window(w.id)),
            (None, None, Some(_)) => Ok(StreamSource::Desktop),
            _ => Err("a StreamSource has exactly one case"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    #[serde(rename = "appName")]
    pub app_name: String,
    #[serde(rename = "bundleID")]
    pub bundle_id: String,
    /// Points.
    pub width: i64,
    pub height: i64,
    /// In full screen, in a Space of its own.
    #[serde(rename = "fullScreen", skip_serializing_if = "Option::is_none")]
    pub full_screen: Option<bool>,
    /// In the Dock.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimized: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    #[serde(rename = "bundleID")]
    pub bundle_id: String,
}

/// Kind 2. Every field after `active` is optional: nil from a host that predates it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowList {
    #[serde(rename = "macName")]
    pub mac_name: String,
    pub windows: Vec<WindowInfo>,
    pub active: StreamSource,
    #[serde(rename = "launchID", default, skip_serializing_if = "Option::is_none")]
    pub launch_id: Option<String>,
    #[serde(rename = "hostVersion", default, skip_serializing_if = "Option::is_none")]
    pub host_version: Option<String>,
    #[serde(rename = "protocol", default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<i64>,
    /// Trackpad gestures (kind 28): 1 or more means the host takes them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gestures: Option<i64>,
    /// Clipboard (kind 32): 1 is text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<i64>,
    /// 1 or more: the host repeats a key held between its down and its up.
    #[serde(rename = "keyRepeat", default, skip_serializing_if = "Option::is_none")]
    pub key_repeat: Option<i64>,
    /// The Mac is locked, or another user has its console: no windows are listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    #[serde(rename = "offConsole", default, skip_serializing_if = "Option::is_none")]
    pub off_console: Option<bool>,
    /// `magnify` and `rotate` (kind 8): 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinch: Option<i64>,
    /// `specialKey` (kind 8): 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub special_keys: Option<i64>,
    /// The Mac's own figures (kind 58): 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<i64>,
    /// The Connection Test (kind 62): 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_test: Option<i64>,
    /// How many devices record the stream now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recordings: Option<i64>,
    /// The Desktop's stops, 2 or more, and the one it shows, from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_displays: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_display: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_display_names: Option<Vec<String>>,
    /// Which stop is the Virtual Desktop, from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_virtual: Option<i64>,
    /// The Desktop shows a full-screen app's Space: the next step (kind 47) goes back from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_returns: Option<bool>,
    /// Off console, but this session's own desktop is in the picture, to look at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub off_console_view: Option<bool>,
    /// The lock screen streams from Sill's own display: its password field may not show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_on_sills: Option<bool>,
    /// Files: 1 takes them from a paired device, 2 gives them too. 0: its switch is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<i64>,
    /// Kind 54: 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_pick: Option<i64>,
    /// The Mac starts a device that asks for it on the Virtual Desktop: 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_start: Option<i64>,
    /// Kind 63: 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_dates: Option<i64>,
    /// Kind 65: 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_takes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_battery: Option<MacBattery>,
    /// Kind 55: 1. 0: its switch is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamepads: Option<i64>,
    /// Kind 48: 1. 0: its switch is off, or Sill Microphone is not set up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microphone: Option<i64>,
    /// Kind 46, as `microphone`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<i64>,
    /// The Sill Folder: 1, its top level; 2, folders in it too. 0: off there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<i64>,
    /// Kind 57. 0: not now; 1: for a device that asks; 2: fingers may come.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_touch: Option<i64>,
}

impl WindowList {
    /// Whether this host repeats held keys, so a hardware keyboard's characters go as keys.
    pub fn host_repeats_keys(&self) -> bool {
        self.key_repeat.unwrap_or(0) >= 1
    }
}

/// Kind 7.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchApp {
    #[serde(rename = "bundleID")]
    pub bundle_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowAction {
    #[serde(rename = "close")]
    Close,
    #[serde(rename = "minimize")]
    Minimize,
    #[serde(rename = "fullScreen")]
    FullScreen,
}

/// Kind 15: a window's traffic lights.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowCommand {
    pub id: u32,
    pub action: WindowAction,
}

/// The Mac's battery (`WindowList.macBattery`): no percent is a Mac without one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacBattery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<i64>,
    /// On power, charging or full.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charging: Option<bool>,
    #[serde(rename = "lowPower", skip_serializing_if = "Option::is_none")]
    pub low_power: Option<bool>,
}

/// Kind 54: bring a window, or an app's window, to the Desktop this device shows. Exactly one of the two.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BringToDesktop {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<u32>,
    /// A bundle ID, at most 255 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Fill the display's usable area.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<bool>,
}

impl BringToDesktop {
    pub fn is_valid(&self) -> bool {
        match (&self.window, &self.app) {
            (Some(_), None) => true,
            (None, Some(a)) => !a.is_empty() && a.chars().count() <= 255,
            _ => false,
        }
    }
}

/// Kind 63, device → host: one of the two dates of every app in the list ([`AppDates::USED`], [`AppDates::UPDATED`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppDatesAsk {
    pub of: String,
}

/// Kind 63, host → device: bundle ID to seconds since 1970; an app the Mac has no date for is not in it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppDates {
    pub of: String,
    pub dates: std::collections::HashMap<String, f64>,
    /// Of `updated`: the apps that are part of macOS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<Vec<String>>,
}

impl AppDates {
    pub const USED: &'static str = "used";
    pub const UPDATED: &'static str = "updated";

    /// An answer to count with: a date that is no time at all is left out; `None` for a word nobody asked for.
    pub fn read(payload: &[u8]) -> Option<AppDates> {
        let mut a: AppDates = crate::decode_json(payload)?;
        if a.of != Self::USED && a.of != Self::UPDATED {
            return None;
        }
        a.dates.retain(|_, d| d.is_finite() && *d > 0.0 && *d < 1e11);
        Some(a)
    }
}

/// Kind 65, device → host: `false` for what this device takes none of now; `{}` is everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTakes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<bool>,
}

impl DeviceTakes {
    pub fn picture(on: bool) -> DeviceTakes {
        DeviceTakes { picture: (!on).then_some(false), sound: None }
    }
}
