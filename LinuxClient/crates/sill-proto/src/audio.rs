//! The Mac's sound (kind 43, AudioFormat.swift) and this computer's microphone (kind 48, Microphone.swift). The first
//! byte of each says its type: 1, a format as JSON; 2, packets; 3 (kind 48 alone), the switch went off.

use crate::{decode_json, encode_json, Kind, Message};
use serde::{Deserialize, Serialize};

/// The one codec of generation 1.
pub const AAC_ELD: &str = "aac-eld";
/// Every stream's sample rate.
pub const AUDIO_RATE: u32 = 48_000;

const MAX_FORMAT: usize = 4096;
const MAX_PACKETS: usize = 16_384;

/// Kind 43 type 1: what the packets of an epoch are.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFormat {
    pub codec: String,
    pub sample_rate: i64,
    pub channels: i64,
    pub frames_per_packet: i64,
    pub priming_frames: i64,
    pub bitrate: i64,
    pub epoch: i64,
    /// The codec's own setup bytes (an AudioSpecificConfig), base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    /// "app", "desktop", "test".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

impl AudioFormat {
    /// Whether this client can decode it: AAC-ELD at 48 kHz, one or two channels, 480 or 512 frames a packet.
    pub fn playable(&self) -> bool {
        self.codec == AAC_ELD
            && self.sample_rate == AUDIO_RATE as i64
            && (1..=2).contains(&self.channels)
            && [480, 512].contains(&self.frames_per_packet)
            && (0..=2048).contains(&self.priming_frames)
            && (0..=0xFFFF).contains(&self.epoch)
    }
    /// The setup bytes; `None` for none, or for what is not base64.
    pub fn cookie_bytes(&self) -> Option<Vec<u8>> {
        base64_decode(self.cookie.as_deref()?).filter(|c| (1..=256).contains(&c.len()))
    }
}

/// Type 2 of both kinds: packets in a row, the first `seq`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioPackets {
    pub epoch: u16,
    pub seq: u32,
    /// The encoder started clean at the first packet: the decoder does too.
    pub segment_start: bool,
    pub packets: Vec<Vec<u8>>,
}

impl AudioPackets {
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.packets.is_empty() || self.packets.len() > 255 {
            return None;
        }
        let mut d = vec![2];
        d.extend_from_slice(&self.epoch.to_be_bytes());
        d.extend_from_slice(&self.seq.to_be_bytes());
        d.push(self.segment_start as u8);
        d.push(self.packets.len() as u8);
        for p in &self.packets {
            d.extend_from_slice(&u16::try_from(p.len()).ok().filter(|n| *n > 0)?.to_be_bytes());
            d.extend_from_slice(p);
        }
        (d.len() <= MAX_PACKETS).then_some(d)
    }

    fn decode(d: &[u8]) -> Option<AudioPackets> {
        if d.len() > MAX_PACKETS || d.first() != Some(&2) {
            return None;
        }
        let epoch = u16::from_be_bytes(d.get(1..3)?.try_into().ok()?);
        let seq = u32::from_be_bytes(d.get(3..7)?.try_into().ok()?);
        let (flags, count) = (*d.get(7)?, *d.get(8)?);
        let mut at = 9;
        let mut packets = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let n = u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?) as usize;
            if n == 0 {
                return None;
            }
            packets.push(d.get(at + 2..at + 2 + n)?.to_vec());
            at += 2 + n;
        }
        (at == d.len() && !packets.is_empty()).then_some(AudioPackets { epoch, seq, segment_start: flags & 1 == 1, packets })
    }
}

/// One kind 43.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioMessage {
    Format(AudioFormat),
    Packets(AudioPackets),
}

impl AudioMessage {
    /// `None` for what is none, or a later generation's: skipped.
    pub fn decode(d: &[u8]) -> Option<AudioMessage> {
        match d.first()? {
            1 if d.len() <= MAX_FORMAT + 1 => decode_json(&d[1..]).map(AudioMessage::Format),
            2 => AudioPackets::decode(d).map(AudioMessage::Packets),
            _ => None,
        }
    }
    pub fn encode(&self) -> Option<Vec<u8>> {
        match self {
            AudioMessage::Format(f) => Some([&[1u8][..], &encode_json(f)].concat()).filter(|d| d.len() <= MAX_FORMAT + 1),
            AudioMessage::Packets(p) => p.encode(),
        }
    }
}

/// Kind 48 type 1: an offer (no `codec`), or the format of an epoch's packets. Device to host alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicrophoneFormat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_per_packet: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priming_frames: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    /// The person just turned the switch on: this device's microphone, whichever the Mac has now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<bool>,
    /// Why no sound comes while the offer stands: "background", "busy", "unavailable".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<String>,
}

impl MicrophoneFormat {
    pub const BITRATE: i64 = 64_000;
    pub const FRAMES: usize = 480;

    pub fn offer(claim: bool, pause: Option<&str>) -> MicrophoneFormat {
        MicrophoneFormat { claim: claim.then_some(true), pause: pause.map(str::to_owned), ..Default::default() }
    }
    pub fn epoch(epoch: u16, priming: i64, cookie: &[u8]) -> MicrophoneFormat {
        MicrophoneFormat {
            codec: Some(AAC_ELD.into()),
            sample_rate: Some(AUDIO_RATE as i64),
            channels: Some(1),
            frames_per_packet: Some(Self::FRAMES as i64),
            priming_frames: Some(priming),
            bitrate: Some(Self::BITRATE),
            epoch: Some(epoch as i64),
            cookie: Some(base64_encode(cookie)),
            ..Default::default()
        }
    }
}

/// One kind 48.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicrophoneMessage {
    Format(MicrophoneFormat),
    /// With the capture time of the first packet's first sample, on the wall clock.
    Packets(AudioPackets),
    End,
}

impl MicrophoneMessage {
    pub fn message(&self, captured: f64) -> Option<Message> {
        let d = match self {
            MicrophoneMessage::Format(f) => [&[1u8][..], &encode_json(f)].concat(),
            MicrophoneMessage::Packets(p) => p.encode()?,
            MicrophoneMessage::End => vec![3],
        };
        Some(Message::new(Kind::Microphone, captured, false, d))
    }
    pub fn decode(d: &[u8]) -> Option<MicrophoneMessage> {
        match d.first()? {
            1 if d.len() <= MAX_FORMAT + 1 => decode_json(&d[1..]).map(MicrophoneMessage::Format),
            2 => AudioPackets::decode(d).map(MicrophoneMessage::Packets),
            3 if d.len() == 1 => Some(MicrophoneMessage::End),
            _ => None,
        }
    }
}

/// `HostSettingsState.microphone`: what the Mac does with this device's microphone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrophoneState {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codecs: Option<Vec<String>>,
    /// Whose microphone it is, when another's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

impl MicrophoneState {
    pub fn takes_offers(&self) -> bool {
        ["idle", "another", "inUse"].contains(&self.state.as_str())
    }
    /// An app on the Mac listens to this device now: the only time packets go.
    pub fn wanted(&self) -> bool {
        self.state == "inUse"
    }
    /// The Mac takes the codec this client makes. A Mac that names none takes generation 1's.
    pub fn takes_eld(&self) -> bool {
        self.codecs.as_ref().is_none_or(|c| c.iter().any(|c| c == AAC_ELD))
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding, as Swift's JSONEncoder writes `Data`.
pub fn base64_encode(d: &[u8]) -> String {
    let mut s = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { B64[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    let groups = b.len() / 4;
    for (g, c) in b.chunks(4).enumerate() {
        let pad = c.iter().rev().take_while(|x| **x == b'=').count();
        if pad > 2 || (pad > 0 && g + 1 != groups) {
            return None;
        }
        let mut n = 0u32;
        for x in &c[..4 - pad] {
            n = n << 6 | B64.iter().position(|y| y == x)? as u32;
        }
        n <<= 6 * pad;
        out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
    }
    Some(out)
}
