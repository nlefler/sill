//! This computer's camera as Sill Camera on the Mac (kind 46, Camera.swift). Type 1, this device's offer or format; type 2,
//! one HEVC picture; type 3, what the Mac wants of it.

use crate::{base64_encode, decode_json, encode_json, Kind, Message, ParameterSets};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraFormat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<bool>,
    /// "front" or "back".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    /// The person just turned the switch on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<bool>,
    /// Why no picture comes while the offer stands: "waiting", "busy", "unavailable"…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<i64>,
    /// `ParameterSets::encode`, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_sets: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
}

impl CameraFormat {
    pub fn offer(claim: bool, pause: Option<&str>) -> CameraFormat {
        CameraFormat {
            position: Some("front".into()),
            claim: claim.then_some(true),
            pause: pause.map(str::to_owned),
            ..Default::default()
        }
    }
    pub fn stopped() -> CameraFormat {
        CameraFormat { stop: Some(true), ..Default::default() }
    }
    pub fn epoch(epoch: u16, (width, height): (u32, u32), fps: u32, bitrate: i64, sets: &ParameterSets) -> CameraFormat {
        CameraFormat {
            position: Some("front".into()),
            codec: Some("hevc".into()),
            width: Some(width as i64),
            height: Some(height as i64),
            fps: Some(fps as i64),
            epoch: Some(epoch as i64),
            parameter_sets: Some(base64_encode(&sets.encode())),
            bitrate: Some(bitrate),
            ..Default::default()
        }
    }
}

/// Kind 46 type 3, host to device: the size and rate an app asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraDemand {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<i64>,
    /// A keyframe next, please.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyframe: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bitrate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraMessage {
    Format(CameraFormat),
    /// 4-byte length-prefixed NAL units; the header has the capture time and whether it is a keyframe.
    Picture { epoch: u16, seq: u32, data: Vec<u8> },
    Demand(CameraDemand),
}

impl CameraMessage {
    pub const MAX_PICTURE: usize = 256 * 1024;
    const MAX_JSON: usize = 4096;

    pub fn message(&self, captured: f64, keyframe: bool) -> Option<Message> {
        let d = match self {
            CameraMessage::Format(f) => [&[1u8][..], &encode_json(f)].concat(),
            CameraMessage::Demand(f) => [&[3u8][..], &encode_json(f)].concat(),
            CameraMessage::Picture { epoch, seq, data } => {
                if data.is_empty() || data.len() > Self::MAX_PICTURE {
                    return None;
                }
                [&[2u8][..], &epoch.to_be_bytes(), &seq.to_be_bytes(), data].concat()
            }
        };
        (d[0] == 2 || d.len() <= Self::MAX_JSON + 1).then(|| Message::new(Kind::Camera, captured, keyframe, d))
    }
    pub fn decode(d: &[u8]) -> Option<CameraMessage> {
        match d.first()? {
            1 if d.len() <= Self::MAX_JSON + 1 => decode_json(&d[1..]).map(CameraMessage::Format),
            2 if (8..=Self::MAX_PICTURE + 7).contains(&d.len()) => Some(CameraMessage::Picture {
                epoch: u16::from_be_bytes([d[1], d[2]]),
                seq: u32::from_be_bytes([d[3], d[4], d[5], d[6]]),
                data: d[7..].to_vec(),
            }),
            3 if d.len() <= Self::MAX_JSON + 1 => decode_json(&d[1..]).map(CameraMessage::Demand),
            _ => None,
        }
    }
}

/// `HostSettingsState.camera`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraState {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

impl CameraState {
    pub fn wanted(&self) -> bool {
        self.state == "inUse"
    }
    /// The Mac refuses this device's camera: its switch off, Sill Camera not ready, not paired.
    pub fn refuses(&self) -> bool {
        ["off", "notReady", "unpaired"].contains(&self.state.as_str())
    }
}
