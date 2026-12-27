use serde::{Deserialize, Serialize};

/// The settings the Mac's menu shows (kinds 16 and 17; HostSettings.swift).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamSettings {
    #[serde(rename = "maxFPS")]
    pub max_fps: i64,
    /// Bits per second per 60 fps.
    pub bitrate: i64,
    #[serde(rename = "captureScale")]
    pub capture_scale: f64,
    #[serde(rename = "prioritizeSpeed")]
    pub prioritize_speed: bool,
    #[serde(rename = "virtualDisplay")]
    pub virtual_display: bool,
    #[serde(rename = "directWireless", default, skip_serializing_if = "Option::is_none")]
    pub direct_wireless: Option<bool>,
    #[serde(rename = "sendAudio", default, skip_serializing_if = "Option::is_none")]
    pub send_audio: Option<bool>,
    #[serde(rename = "virtualDesktop", default, skip_serializing_if = "Option::is_none")]
    pub virtual_desktop: Option<bool>,
    #[serde(rename = "virtualDesktopApps", default, skip_serializing_if = "Option::is_none")]
    pub virtual_desktop_apps: Option<bool>,
    #[serde(rename = "fillPicture", default, skip_serializing_if = "Option::is_none")]
    pub fill_picture: Option<bool>,
    /// "off", "pq".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunningStream {
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub mbps: i64,
    #[serde(rename = "onVirtualDisplay")]
    pub on_virtual_display: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AwayQuality {
    #[serde(rename = "homeBitrate")]
    pub home_bitrate: i64,
    #[serde(rename = "homeCaptureScale")]
    pub home_capture_scale: f64,
    #[serde(rename = "awayBitrate")]
    pub away_bitrate: i64,
    #[serde(rename = "awayCaptureScale")]
    pub away_capture_scale: f64,
    #[serde(rename = "thisConnectionAway")]
    pub this_connection_away: bool,
    #[serde(rename = "awayRunning")]
    pub away_running: bool,
}

/// `state` is a string ("behind", "stalled"); one this build does not know reads as keeping up.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkReport {
    pub state: String,
    #[serde(rename = "withheldPerSecond")]
    pub withheld_per_second: i64,
    pub bitrate: i64,
    #[serde(rename = "carriedKbps", default, skip_serializing_if = "Option::is_none")]
    pub carried_kbps: Option<i64>,
    #[serde(rename = "suggestedBitrate", default, skip_serializing_if = "Option::is_none")]
    pub suggested_bitrate: Option<i64>,
    #[serde(rename = "suggestedCaptureScale", default, skip_serializing_if = "Option::is_none")]
    pub suggested_capture_scale: Option<f64>,
}

/// Kind 16, host → device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostSettingsState {
    pub settings: StreamSettings,
    pub persistent: bool,
    #[serde(rename = "virtualDisplayAvailable")]
    pub virtual_display_available: bool,
    #[serde(rename = "virtualDisplayNote", default, skip_serializing_if = "Option::is_none")]
    pub virtual_display_note: Option<String>,
    #[serde(rename = "softwareEncoder")]
    pub software_encoder: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<RunningStream>,
    /// Set in the reply to one change: that change's token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answering: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<AwayQuality>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<LinkReport>,
    #[serde(rename = "audioNote", default, skip_serializing_if = "Option::is_none")]
    pub audio_note: Option<String>,
    /// False for an unpaired session at an open door (Direct Wireless is then refused).
    #[serde(rename = "sessionPaired", default, skip_serializing_if = "Option::is_none")]
    pub session_paired: Option<bool>,
    #[serde(rename = "virtualDesktopState", default, skip_serializing_if = "Option::is_none")]
    pub virtual_desktop_state: Option<VirtualDesktopState>,
    /// The frame rates this Mac takes; none from a Mac that takes 60 and 120.
    #[serde(rename = "frameRates", default, skip_serializing_if = "Option::is_none")]
    pub frame_rates: Option<Vec<i64>>,
    /// How the picture reaches this device: "cable", "ethernet", "wifi", "direct".
    #[serde(rename = "cameInOn", default, skip_serializing_if = "Option::is_none")]
    pub came_in_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<crate::MicrophoneState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<crate::CameraState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<HdrState>,
}

/// `HostSettingsState.hdr`: whether the picture is HDR now, and why not.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HdrState {
    /// "pq" while HDR streams; none while it is an SDR picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running: Option<String>,
    /// HDR is chosen, and this connected device cannot show it, so every device gets SDR: its name, "" for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without: Option<String>,
    /// About how many frames a second the encoder does in HDR, when that is under the stream's rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keeps_up_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
}

/// Kind 17, device → host: only the fields one control changed, absolute values, a token that
/// increases per device process.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostSettingsChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<i64>,
    #[serde(rename = "maxFPS", default, skip_serializing_if = "Option::is_none")]
    pub max_fps: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    #[serde(rename = "captureScale", default, skip_serializing_if = "Option::is_none")]
    pub capture_scale: Option<f64>,
    #[serde(rename = "prioritizeSpeed", default, skip_serializing_if = "Option::is_none")]
    pub prioritize_speed: Option<bool>,
    #[serde(rename = "virtualDisplay", default, skip_serializing_if = "Option::is_none")]
    pub virtual_display: Option<bool>,
    #[serde(rename = "directWireless", default, skip_serializing_if = "Option::is_none")]
    pub direct_wireless: Option<bool>,
    #[serde(rename = "sendAudio", default, skip_serializing_if = "Option::is_none")]
    pub send_audio: Option<bool>,
    #[serde(rename = "virtualDesktop", default, skip_serializing_if = "Option::is_none")]
    pub virtual_desktop: Option<bool>,
    #[serde(rename = "virtualDesktopApps", default, skip_serializing_if = "Option::is_none")]
    pub virtual_desktop_apps: Option<bool>,
    #[serde(rename = "fillPicture", default, skip_serializing_if = "Option::is_none")]
    pub fill_picture: Option<bool>,
    /// "off", "pq".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<String>,
}

/// The quality presets, bits per second per 60 fps (`QualityPreset`).
pub const QUALITY_PRESETS: [(&str, i64); 7] = [
    ("Low", 4_000_000),
    ("Efficient", 8_000_000),
    ("Balanced", 15_000_000),
    ("High", 25_000_000),
    ("Pro", 40_000_000),
    ("Ultra", 80_000_000),
    ("Extreme", 150_000_000),
];

/// `HostSettingsState.virtualDesktopState`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDesktopState {
    pub available: bool,
    /// Why it is not, in the Mac's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub shown: bool,
    /// "1218x800@2".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hz: Option<i64>,
}

impl VirtualDesktopState {
    /// The size in points, from "WxH@S"; `None` for any other form.
    pub fn points(&self) -> Option<(i64, i64)> {
        let (w, rest) = self.size.as_deref()?.split_once('x')?;
        let h = rest.split_once('@').map_or(rest, |p| p.0);
        let (w, h) = (w.parse().ok()?, h.parse().ok()?);
        ((1..=32768).contains(&w) && (1..=32768).contains(&h)).then_some((w, h))
    }
}
