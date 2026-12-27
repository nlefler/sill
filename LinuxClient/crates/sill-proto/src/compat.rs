use serde::{Deserialize, Serialize};

/// `SillProtocol.current`.
pub const PROTOCOL: i64 = 1;

/// Kind 23: the first message of every session connection, never on a pairing connection. Every
/// field optional. A generation is said only for
/// what this client does: `audio`, `camera`, `sync`, `textFocus` and `hdr` have no field here, so no host sends
/// their kinds or a 10-bit picture.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    #[serde(rename = "appVersion", default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(rename = "protocol", default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Kind 58 (the Mac's figures): 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<i64>,
    /// This client shows a Mac's off-console view: 1.
    #[serde(rename = "offConsoleView", skip_serializing_if = "Option::is_none")]
    pub off_console_view: Option<i64>,
    /// Files from the Mac (kinds 34 and 49): 1. Only to a proven Mac.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<i64>,
    /// This computer's own name, only to a proven Mac.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Kind 54: 1. A host then takes this device's launches as plain picks.
    #[serde(rename = "desktopPick", skip_serializing_if = "Option::is_none")]
    pub desktop_pick: Option<i64>,
    /// Start on the Virtual Desktop is on: 1.
    #[serde(rename = "desktopStart", skip_serializing_if = "Option::is_none")]
    pub desktop_start: Option<i64>,
    /// Kind 55: 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamepads: Option<i64>,
    /// Kind 62: 1.
    #[serde(rename = "connectionTest", skip_serializing_if = "Option::is_none")]
    pub connection_test: Option<i64>,
}
