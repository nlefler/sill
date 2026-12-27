//! Kind 32, the clipboard, both ways (Clipboard.swift). `{}` subscribes to text, `{"accepts":2}` to text and
//! images, `{"stop":true}` ends it; `text` or `image` becomes the receiver's clipboard. An image is a PNG or
//! JPEG of at most 8 MiB, as the base64 string Swift's `Data` encodes to.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clipboard {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Standard base64, padded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<bool>,
    /// On a subscription: the generation this device takes (2: images too). Never on a paste.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts: Option<i64>,
}

impl Clipboard {
    /// Text at most 256 KB of UTF-8.
    pub const MAX_TEXT_BYTES: usize = 256 * 1024;
    /// An image at most 8 MiB, and 2 MiB away from home (the picture waits while one crosses).
    pub const MAX_IMAGE_BYTES: usize = 8 << 20;
    pub const AWAY_IMAGE_BYTES: usize = 2 << 20;
    /// `WindowList.clipboard` from which a host takes text, and images.
    pub const TEXT_GENERATION: i64 = 1;
    pub const IMAGE_GENERATION: i64 = 2;

    /// Plain text; `None` for an empty string or one over the cap (`ClipboardPolicy.payload`).
    pub fn text(text: &str) -> Option<Clipboard> {
        if text.is_empty() || text.len() > Self::MAX_TEXT_BYTES {
            return None;
        }
        Some(Clipboard { text: Some(text.to_string()), ..Default::default() })
    }
    /// `ClipboardPolicy.subscription(images:)`.
    pub fn subscription(images: bool) -> Clipboard {
        Clipboard { accepts: images.then_some(Self::IMAGE_GENERATION), ..Default::default() }
    }
    /// `ClipboardPolicy.stopping`: `{"stop":true}`.
    pub fn stopping() -> Clipboard {
        Clipboard { stop: Some(true), ..Default::default() }
    }
    /// Whether these are a PNG's or a JPEG's first bytes: what either side takes.
    pub fn is_image(data: &[u8]) -> bool {
        data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) || data.starts_with(&[0xFF, 0xD8, 0xFF])
    }
    /// Whether an image's bytes may go either way: a PNG or JPEG within `max`.
    pub fn takes_image(data: &[u8], max: usize) -> bool {
        data.len() <= max.min(Self::MAX_IMAGE_BYTES) && Self::is_image(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_json, encode_json};

    #[test]
    fn wire_shapes() {
        assert_eq!(encode_json(&Clipboard::subscription(false)), b"{}");
        assert_eq!(encode_json(&Clipboard::subscription(true)), br#"{"accepts":2}"#);
        assert_eq!(encode_json(&Clipboard::stopping()), br#"{"stop":true}"#);
        assert_eq!(encode_json(&Clipboard::text("hi").unwrap()), br#"{"text":"hi"}"#);
        let c: Clipboard = decode_json(br#"{"text":"a","image":"AAAA","future":1}"#).unwrap();
        assert_eq!(c.text.as_deref(), Some("a"));
    }

    #[test]
    fn the_cap_and_empty() {
        assert!(Clipboard::text("").is_none());
        assert!(Clipboard::text(&"x".repeat(Clipboard::MAX_TEXT_BYTES)).is_some());
        assert!(Clipboard::text(&"x".repeat(Clipboard::MAX_TEXT_BYTES + 1)).is_none());
        // Bytes, not characters.
        assert!(Clipboard::text(&"\u{e9}".repeat(Clipboard::MAX_TEXT_BYTES / 2 + 1)).is_none());
    }

    #[test]
    fn images_are_told_by_their_first_bytes_and_held_to_the_cap() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.resize(100, 0);
        assert!(Clipboard::takes_image(&png, 100) && !Clipboard::takes_image(&png, 99));
        assert!(Clipboard::takes_image(&[0xFF, 0xD8, 0xFF, 0xE0], 100));
        assert!(!Clipboard::takes_image(b"GIF89a", 100) && !Clipboard::takes_image(b"", 100));
        png.resize(Clipboard::MAX_IMAGE_BYTES + 1, 0);
        assert!(!Clipboard::takes_image(&png, usize::MAX));
    }
}
