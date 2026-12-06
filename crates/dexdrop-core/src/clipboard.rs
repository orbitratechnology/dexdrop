//! Universal Clipboard (docs/ARCHITECTURE.md ADR-024): copy on one trusted
//! device, paste on another. This is the part every device shares and that
//! decides: what a clipboard item is, how it goes on the wire, and the
//! rules that keep the devices' clipboards agreeing (newest wins, never an
//! older item over a newer copy, no echo back to where it came from, no
//! loops, nothing stale). Reading and writing the system clipboard is each
//! platform's; carrying items between devices is the engine's.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::identity::PeerId;

/// The most an item can hold, whatever Settings allow: an item travels in
/// memory, whole.
pub const HARD_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// What an item a device applied stays recognized for, so that seeing it
/// on its own clipboard (the platform tells that the clipboard changed)
/// does not send it back out.
pub const SUPPRESS_MS: u64 = 15_000;

/// Two copies made within this of each other, as each device measures
/// them, are a tie: the device with the larger id wins on both sides, so
/// they agree.
pub const TIE_MS: u64 = 250;

/// What was copied.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipContent {
    /// Text, a link among it (see [`ClipContent::is_link`]).
    Text(String),
    /// Formatted text, and the same as plain text.
    Html { text: String, html: String },
    /// An image: its type ("image/png") and bytes.
    Image { mime: String, bytes: Vec<u8> },
}

impl std::fmt::Debug for ClipContent {
    /// Never the content: what it is and how big.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ClipContent({}, {} bytes)",
            self.kind_name(),
            self.size()
        )
    }
}

impl ClipContent {
    /// Its size in bytes, all of its forms.
    pub fn size(&self) -> u64 {
        match self {
            ClipContent::Text(t) => t.len() as u64,
            ClipContent::Html { text, html } => (text.len() + html.len()) as u64,
            ClipContent::Image { bytes, mime } => (bytes.len() + mime.len()) as u64,
        }
    }

    /// Whether it holds nothing worth sending.
    pub fn is_empty(&self) -> bool {
        match self {
            ClipContent::Text(t) => t.trim().is_empty(),
            ClipContent::Html { text, html } => text.trim().is_empty() && html.trim().is_empty(),
            ClipContent::Image { bytes, .. } => bytes.is_empty(),
        }
    }

    /// Whether it is one link (http, https, mailto…), for what the app says.
    pub fn is_link(&self) -> bool {
        let ClipContent::Text(t) = self else {
            return false;
        };
        let t = t.trim();
        !t.contains(char::is_whitespace)
            && ["http://", "https://", "mailto:", "tel:", "ftp://"]
                .iter()
                .any(|p| t.len() > p.len() && t[..p.len()].eq_ignore_ascii_case(p))
    }

    /// Whether it is an image.
    pub fn is_image(&self) -> bool {
        matches!(self, ClipContent::Image { .. })
    }

    /// A word for what it is, for logs and the app: never the content.
    /// An image as a `data:` URI (what a platform's clipboard takes);
    /// `None` for text.
    pub fn image_data_uri(&self) -> Option<String> {
        match self {
            ClipContent::Image { mime, bytes } => Some(format!(
                "data:{mime};base64,{}",
                data_encoding::BASE64.encode(bytes)
            )),
            _ => None,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            ClipContent::Text(_) if self.is_link() => "link",
            ClipContent::Text(_) => "text",
            ClipContent::Html { .. } => "formatted text",
            ClipContent::Image { .. } => "image",
        }
    }

    /// Its hash: what tells two items apart (and the same one seen again).
    /// Text and formatted text with the same plain text are the same copy
    /// (a platform reads back the plain text of what was written as both).
    pub fn hash(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new_derive_key("dexdrop 2026 clipboard v1");
        match self {
            ClipContent::Text(t) | ClipContent::Html { text: t, .. } => {
                h.update(b"text");
                h.update(t.as_bytes());
            }
            ClipContent::Image { bytes, .. } => {
                h.update(b"image");
                h.update(bytes);
            }
        }
        *h.finalize().as_bytes()
    }

    /// Its header's kind and the bytes that follow it on the wire.
    pub fn encode(&self) -> (ClipKind, Vec<u8>) {
        match self {
            ClipContent::Text(t) => (ClipKind::Text, t.as_bytes().to_vec()),
            ClipContent::Html { text, html } => {
                let mut bytes = Vec::with_capacity(text.len() + html.len());
                bytes.extend_from_slice(text.as_bytes());
                bytes.extend_from_slice(html.as_bytes());
                (
                    ClipKind::Html {
                        text_len: text.len() as u32,
                    },
                    bytes,
                )
            }
            ClipContent::Image { mime, bytes } => {
                (ClipKind::Image { mime: mime.clone() }, bytes.clone())
            }
        }
    }

    /// The content of a header's kind and its bytes; `None` when they do
    /// not make one (text that is not UTF-8, an image type that is none).
    pub fn decode(kind: &ClipKind, bytes: Vec<u8>) -> Option<ClipContent> {
        match kind {
            ClipKind::Text => String::from_utf8(bytes).ok().map(ClipContent::Text),
            ClipKind::Html { text_len } => {
                let at = *text_len as usize;
                if at > bytes.len() {
                    return None;
                }
                let text = std::str::from_utf8(&bytes[..at]).ok()?.to_owned();
                let html = std::str::from_utf8(&bytes[at..]).ok()?.to_owned();
                Some(ClipContent::Html { text, html })
            }
            ClipKind::Image { mime } => {
                let ok = mime.len() <= 64
                    && mime.starts_with("image/")
                    && mime[6..]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
                (ok && !bytes.is_empty()).then(|| ClipContent::Image {
                    mime: mime.clone(),
                    bytes,
                })
            }
        }
    }
}

/// What an item's bytes are, on the wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipKind {
    /// UTF-8 text.
    Text,
    /// UTF-8 text, then HTML: the first `text_len` bytes are the text.
    Html { text_len: u32 },
    /// An image of `mime`'s type.
    Image { mime: String },
}

/// The header of a clipboard item on the wire (`Message::Clip`), followed
/// by `len` bytes of its content: an item can be larger than a frame (an
/// image), as a file's chunk is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipHeader {
    /// The item, the same on every device it reaches.
    pub item_id: [u8; 16],
    /// How long ago it was copied, as the sender measured it as it sent:
    /// devices' clocks need not agree, a duration needs no clock in
    /// common.
    pub age_ms: u64,
    /// What follows.
    pub kind: ClipKind,
    /// How many bytes follow.
    pub len: u32,
    /// The hash of what the sender's clipboard held when this was copied:
    /// a receiver holding that item knows this one came after it, however
    /// quick (no race to settle).
    pub after: Option<[u8; 32]>,
}

/// What became of an item, the receiver's answer (`Message::ClipAck`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipOutcome {
    /// It is on the receiver's clipboard now.
    Applied,
    /// The receiver has it already, or something newer.
    Ignored,
    /// The receiver does not take it (Universal Clipboard off there, this
    /// device not trusted or turned off for it, a kind or size it does not
    /// take, too old).
    Refused,
}

/// The settings of Universal Clipboard (`Settings::clipboard`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardSettings {
    /// On: copies go to trusted devices, theirs come here. Off by default:
    /// what is copied can be private, so the user turns it on.
    pub enabled: bool,
    /// Images too, not only text.
    pub images: bool,
    /// The largest item sent or taken, in bytes.
    pub max_bytes: u64,
    /// How long an item can wait for a device to be reached, in seconds;
    /// older, it is not sent or taken (a copy is for now, not for later).
    pub expire_secs: u64,
}

impl Default for ClipboardSettings {
    fn default() -> Self {
        ClipboardSettings {
            enabled: false,
            images: true,
            max_bytes: 16 * 1024 * 1024,
            expire_secs: 120,
        }
    }
}

impl ClipboardSettings {
    /// Whether `content` may go out or come in under these settings.
    pub fn allows(&self, content: &ClipContent) -> bool {
        self.enabled
            && !content.is_empty()
            && (self.images || !content.is_image())
            && content.size() <= self.max_bytes.min(HARD_MAX_BYTES)
    }
}

/// What the clipboard holds now, as far as DexDrop knows: when it was
/// copied (this device's clock), where, and its hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Current {
    copied_ms: u64,
    origin: PeerId,
    hash: [u8; 32],
}

/// What to do with an item that came in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// Put it on the clipboard.
    Apply,
    /// The clipboard holds it already.
    Duplicate,
    /// The clipboard holds something copied after it.
    Stale,
}

/// The clipboard's state on one device: the rules that keep the devices
/// agreeing. Times are this device's milliseconds (any monotonic clock).
#[derive(Debug)]
pub struct ClipState {
    me: PeerId,
    current: Option<Current>,
    /// Items applied lately, by hash, and until when their sight on this
    /// device's own clipboard is no new copy.
    suppress: VecDeque<([u8; 32], u64)>,
}

impl ClipState {
    pub fn new(me: PeerId) -> Self {
        ClipState {
            me,
            current: None,
            suppress: VecDeque::new(),
        }
    }

    fn forget_old(&mut self, now_ms: u64) {
        self.suppress.retain(|(_, until)| *until > now_ms);
    }

    /// The hash of what the clipboard holds now, as far as DexDrop knows (an
    /// item's `after` when this device copies something new).
    pub fn current_hash(&self) -> Option<[u8; 32]> {
        self.current.map(|c| c.hash)
    }

    /// This device's clipboard changed to content of `hash`: whether it is
    /// a new copy to send. Not when it is what the clipboard held already
    /// (a platform that reports a change for the same content), nor an
    /// item this device just applied (its own write seen again).
    pub fn local(&mut self, hash: [u8; 32], now_ms: u64) -> bool {
        self.forget_old(now_ms);
        if self.current.is_some_and(|c| c.hash == hash) {
            return false;
        }
        if self.suppress.iter().any(|(h, _)| *h == hash) {
            return false;
        }
        self.current = Some(Current {
            copied_ms: now_ms,
            origin: self.me,
            hash,
        });
        true
    }

    /// An item of `hash` copied on `origin` `age_ms` ago came in: apply it,
    /// or not. A later one wins; within [`TIE_MS`] the larger device id
    /// does, the same on both devices, so a race is settled once.
    pub fn arrived(&mut self, origin: PeerId, hash: [u8; 32], age_ms: u64, now_ms: u64) -> Arrival {
        self.arrived_after(origin, hash, age_ms, now_ms, None)
    }

    /// [`ClipState::arrived`], knowing what the sender's clipboard held when
    /// it was copied (`after`): an item copied after what this clipboard
    /// holds wins, however soon after.
    pub fn arrived_after(
        &mut self,
        origin: PeerId,
        hash: [u8; 32],
        age_ms: u64,
        now_ms: u64,
        after: Option<[u8; 32]>,
    ) -> Arrival {
        self.forget_old(now_ms);
        let copied_ms = now_ms.saturating_sub(age_ms);
        if let Some(c) = self.current {
            if c.hash == hash {
                return Arrival::Duplicate;
            }
            // One device's items come in the order it copied them (one
            // channel each): its later one wins, however quick.
            let newer = if origin == c.origin || after == Some(c.hash) {
                true
            } else if copied_ms.abs_diff(c.copied_ms) <= TIE_MS {
                origin > c.origin
            } else {
                copied_ms > c.copied_ms
            };
            if !newer {
                return Arrival::Stale;
            }
        }
        self.current = Some(Current {
            copied_ms,
            origin,
            hash,
        });
        self.suppress.push_back((hash, now_ms + SUPPRESS_MS));
        while self.suppress.len() > 16 {
            self.suppress.pop_front();
        }
        Arrival::Apply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(n: u8) -> PeerId {
        PeerId([n; 32])
    }

    fn text(s: &str) -> [u8; 32] {
        ClipContent::Text(s.into()).hash()
    }

    /// A copy made right after an item came in (its sender held that item)
    /// wins over it, however soon: no race. Without knowing, it is one.
    #[test]
    fn a_copy_made_after_an_item_came_wins_however_soon() {
        let mut a = ClipState::new(peer(9));
        assert!(a.local(text("from a"), 10_000));
        // peer 1 is the smaller ID: in a race it would lose.
        assert_eq!(
            a.arrived_after(peer(1), text("from b"), 0, 10_050, Some(text("from a"))),
            Arrival::Apply
        );
        let mut a = ClipState::new(peer(9));
        assert!(a.local(text("from a"), 10_000));
        assert_eq!(
            a.arrived_after(peer(1), text("from b"), 0, 10_050, None),
            Arrival::Stale
        );
    }

    /// Two quick copies on one device: the second wins on the other, not
    /// settled as a race.
    #[test]
    fn quick_copies_on_one_device_follow_each_other() {
        let mut b = ClipState::new(peer(1));
        assert_eq!(b.arrived(peer(2), text("a"), 0, 10_000), Arrival::Apply);
        assert_eq!(b.arrived(peer(2), text("b"), 0, 10_050), Arrival::Apply);
        assert_eq!(b.arrived(peer(2), text("b"), 0, 10_060), Arrival::Duplicate);
    }

    #[test]
    fn content_round_trips_on_the_wire() {
        for content in [
            ClipContent::Text("héllo".into()),
            ClipContent::Html {
                text: "Hello world".into(),
                html: "<p>Hello <b>world</b></p>".into(),
            },
            ClipContent::Image {
                mime: "image/png".into(),
                bytes: vec![1, 2, 3],
            },
        ] {
            let (kind, bytes) = content.encode();
            assert_eq!(ClipContent::decode(&kind, bytes), Some(content));
        }
        assert_eq!(ClipContent::decode(&ClipKind::Text, vec![0xff, 0xfe]), None);
        assert_eq!(
            ClipContent::decode(&ClipKind::Html { text_len: 9 }, b"abc".to_vec()),
            None
        );
        assert_eq!(
            ClipContent::decode(
                &ClipKind::Image {
                    mime: "text/html".into()
                },
                vec![1]
            ),
            None
        );
    }

    #[test]
    fn links_and_kinds() {
        assert!(ClipContent::Text("https://dexdrop.dev/x".into()).is_link());
        assert!(!ClipContent::Text("see https://dexdrop.dev".into()).is_link());
        assert_eq!(ClipContent::Text("hi".into()).kind_name(), "text");
        // Formatted text is the same copy as its plain text.
        assert_eq!(
            ClipContent::Html {
                text: "a".into(),
                html: "<b>a</b>".into()
            }
            .hash(),
            text("a")
        );
        // The content never reaches a log.
        assert!(!format!("{:?}", ClipContent::Text("secret".into())).contains("secret"));
    }

    #[test]
    fn settings_say_what_goes() {
        let mut s = ClipboardSettings::default();
        let words = ClipContent::Text("hi".into());
        assert!(!s.allows(&words), "off by default");
        s.enabled = true;
        assert!(s.allows(&words));
        assert!(!s.allows(&ClipContent::Text("  ".into())));
        let image = ClipContent::Image {
            mime: "image/png".into(),
            bytes: vec![0; 10],
        };
        assert!(s.allows(&image));
        s.images = false;
        assert!(!s.allows(&image));
        s.max_bytes = 1;
        assert!(!s.allows(&words));
    }

    /// Device A copies, B applies it; B's clipboard reports the change:
    /// not sent back. Copied again later, it is a new copy.
    #[test]
    fn an_applied_item_is_not_sent_back() {
        let mut b = ClipState::new(peer(2));
        assert_eq!(
            b.arrived(peer(1), text("hello"), 40, 10_000),
            Arrival::Apply
        );
        assert!(!b.local(text("hello"), 10_100), "its own write echoed out");
        // The same arriving again (another path, a retry): nothing to do.
        assert_eq!(
            b.arrived(peer(1), text("hello"), 40, 10_200),
            Arrival::Duplicate
        );
        // Something else copied on B, then the same text again much later.
        assert!(b.local(text("other"), 20_000));
        assert!(
            b.local(text("hello"), 40_000),
            "a real copy, after the window"
        );
    }

    /// The clipboard reports a change for what it holds: no new copy.
    #[test]
    fn the_same_content_is_no_new_copy() {
        let mut a = ClipState::new(peer(1));
        assert!(a.local(text("x"), 1_000));
        assert!(!a.local(text("x"), 2_000));
        assert!(a.local(text("y"), 3_000));
    }

    /// An item copied before this device's latest copy arrives late (it
    /// waited for the device): it does not overwrite the newer one.
    #[test]
    fn a_late_item_never_overwrites_a_newer_copy() {
        let mut a = ClipState::new(peer(1));
        assert!(a.local(text("mine"), 100_000));
        // Copied on B 5 s ago, before A's copy 0 s ago.
        assert_eq!(
            a.arrived(peer(2), text("theirs"), 5_000, 100_000),
            Arrival::Stale
        );
        // Copied on B just now, after A's.
        assert_eq!(
            a.arrived(peer(2), text("newer"), 10, 103_000),
            Arrival::Apply
        );
    }

    /// A and B copy at the same moment: each sees the other's; both settle
    /// on the same one (the larger id), and neither keeps overwriting.
    #[test]
    fn a_race_is_settled_the_same_on_both_devices() {
        let (mut a, mut b) = (ClipState::new(peer(1)), ClipState::new(peer(2)));
        assert!(a.local(text("from a"), 50_000));
        assert!(b.local(text("from b"), 70_000));
        // Each hears of the other 30 ms later; their clocks differ by 20 s,
        // which ages, not clocks, make no matter.
        let at_a = a.arrived(peer(2), text("from b"), 30, 50_030);
        let at_b = b.arrived(peer(1), text("from a"), 30, 70_030);
        assert_eq!((at_a, at_b), (Arrival::Apply, Arrival::Stale));
        // A applied B's: its echo does not go out again.
        assert!(!a.local(text("from b"), 50_050));
    }
}
