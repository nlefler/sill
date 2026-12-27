//! Kind 58, both ways (MacStats.swift): `{}` subscribes, `{"stop":true}` ends it, and the host answers with
//! its side of the stream once a second. A figure the Mac does not know is left out, never sent as 0.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsAsk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MacStats {
    #[serde(rename = "macOS", skip_serializing_if = "Option::is_none")]
    pub mac_os: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// "hardware" or "software".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoded: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encode_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encode_max_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked: Option<i64>,
    /// What holds the rate under `asked`: "limit", "display" or "software".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_hz: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_max_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<i64>,
    /// "cable", "ethernet", "wifi" or "direct".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_mbps: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_mbps: Option<i64>,
}

impl MacStats {
    pub const MAX_PAYLOAD: usize = 4096;

    /// `None` for one past the cap or not JSON.
    pub fn read(payload: &[u8]) -> Option<MacStats> {
        (payload.len() <= Self::MAX_PAYLOAD).then(|| crate::decode_json(payload)).flatten()
    }
}
