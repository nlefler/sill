//! Files between a device and the Mac (Files.swift): kind 34 carries a part of a file, kind 49 everything
//! else as one JSON shape whose `op` says which message it is. Both go only between a paired device and its
//! Mac, each side having said that it takes them.

use serde::{Deserialize, Serialize};

/// Kind 34: id (u32), the name's length (u16) and the name, the whole size and this part's offset (u64 each),
/// then the bytes; big endian. The name is sent empty (the offer named the file) and ignored when read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChunk {
    pub id: u32,
    pub total: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

impl FileChunk {
    /// The most a receiver takes in one part.
    pub const MAX_BYTES: usize = 512 * 1024;

    pub fn encode(&self) -> Vec<u8> {
        let mut d = Vec::with_capacity(22 + self.bytes.len());
        d.extend_from_slice(&self.id.to_be_bytes());
        d.extend_from_slice(&0u16.to_be_bytes());
        d.extend_from_slice(&self.total.to_be_bytes());
        d.extend_from_slice(&self.offset.to_be_bytes());
        d.extend_from_slice(&self.bytes);
        d
    }

    pub fn decode(d: &[u8]) -> Option<FileChunk> {
        let id = u32::from_be_bytes(d.get(..4)?.try_into().ok()?);
        let n = u16::from_be_bytes(d.get(4..6)?.try_into().ok()?) as usize;
        std::str::from_utf8(d.get(6..6 + n)?).ok()?;
        let total = u64::from_be_bytes(d.get(6 + n..14 + n)?.try_into().ok()?);
        let offset = u64::from_be_bytes(d.get(14 + n..22 + n)?.try_into().ok()?);
        Some(FileChunk { id, total, offset, bytes: d[22 + n..].to_vec() })
    }
}

/// One file of an offer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedFile {
    /// Random, unique on the connection.
    pub id: u32,
    /// As the sender has it: the receiver cleans it.
    pub name: String,
    pub size: u64,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Where a device let go of what it dragged, as fractions of the picture.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DropPoint {
    pub x: f64,
    pub y: f64,
}

/// Kind 49. A word (`op`, `reason`) this build does not know is never an error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTransfer {
    pub op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<OfferedFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop: Option<DropPoint>,
    /// Mac to device: these answer the device's own pick.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_picture: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// base64url, unpadded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped_into: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_refused: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// An offer of Sill Folder files, which this client does not take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<bool>,
}

impl FileTransfer {
    pub const MAX_PAYLOAD: usize = 512 * 1024;

    fn op(op: &str, transfer: u32) -> FileTransfer {
        FileTransfer { op: op.into(), transfer: Some(transfer), ..Default::default() }
    }
    pub fn offer(transfer: u32, files: Vec<OfferedFile>, drop: Option<DropPoint>) -> FileTransfer {
        FileTransfer { files: Some(files), drop, ..Self::op("offer", transfer) }
    }
    pub fn accepted(transfer: u32) -> FileTransfer {
        FileTransfer { accept: Some(true), ..Self::op("answer", transfer) }
    }
    pub fn refused(transfer: u32, reason: &str) -> FileTransfer {
        FileTransfer { accept: Some(false), reason: Some(reason.into()), ..Self::op("answer", transfer) }
    }
    pub fn ack(transfer: u32, file: u32, offset: u64) -> FileTransfer {
        FileTransfer { file: Some(file), offset: Some(offset), ..Self::op("ack", transfer) }
    }
    pub fn end(transfer: u32, file: u32, sha256: String) -> FileTransfer {
        FileTransfer { file: Some(file), sha256: Some(sha256), ..Self::op("end", transfer) }
    }
    pub fn done(transfer: u32, kept: Vec<String>, place: &str) -> FileTransfer {
        FileTransfer { kept: Some(kept), place: Some(place.into()), ..Self::op("done", transfer) }
    }
    pub fn cancel(transfer: u32, reason: &str) -> FileTransfer {
        FileTransfer { reason: Some(reason.into()), ..Self::op("cancel", transfer) }
    }
    /// Ask for the Mac's Open panel.
    pub fn pick(transfer: u32) -> FileTransfer {
        Self::op("pick", transfer)
    }

    /// Its JSON; `None` when it would be over the cap (never sent).
    pub fn payload(&self) -> Option<Vec<u8>> {
        let d = crate::encode_json(self);
        (!d.is_empty() && d.len() <= Self::MAX_PAYLOAD).then_some(d)
    }
    pub fn read(payload: &[u8]) -> Option<FileTransfer> {
        (payload.len() <= Self::MAX_PAYLOAD).then(|| crate::decode_json(payload)).flatten()
    }
}
