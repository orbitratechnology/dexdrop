//! QR/link invitations and short pairing codes (FR-020 – FR-023).
//!
//! A receiver can show an [`Invitation`]: its peer ID, the addresses it
//! listens on, a random single-use token and an expiry. Encoded as text it is
//! a QR code and a copyable link; the sender pins the peer ID from it, so a
//! device on the network cannot impersonate the receiver.
//!
//! A short code (`K7P2-QX9M`) is for typing: the receiver advertises that it
//! has an open code, the sender connects to such devices and presents the code
//! inside the encrypted session. Both sides then compare the 6-digit
//! verification number. Codes expire, are single-use, and five wrong attempts
//! close them all.

use std::net::SocketAddr;

use data_encoding::BASE32_NOPAD;
use serde::{Deserialize, Serialize};

use crate::PeerId;
#[cfg(not(target_arch = "wasm32"))]
use crate::protocol::Pairing;
#[cfg(not(target_arch = "wasm32"))]
use crate::{random_bytes, unix_now};

/// How long a new invitation or code stays valid, in seconds.
pub const DEFAULT_TTL_SECS: u64 = 10 * 60;
/// Wrong code attempts before every open code closes.
pub const MAX_CODE_FAILURES: u32 = 5;

/// Wrong code attempts in all, from every sender, before the code closes:
/// each sender has [`MAX_CODE_FAILURES`], so two people pairing in one room
/// do not use up each other's, and new identities cannot guess on and on.
pub const MAX_CODE_FAILURES_IN_ALL: u32 = 20;
/// The text prefix of encoded invitations (QR alphanumeric-friendly).
pub const PREFIX: &str = "DEXDROP1:";

/// DexDrop's web page (ADR-012), where a link to an invitation opens:
/// `DEXDROP_WEB_URL` at build time, else the project's site.
pub const WEB_PAGE: &str = match option_env!("DEXDROP_WEB_URL") {
    Some(url) => url,
    None => "https://dexdrop.vercel.app/",
};

/// A link to `text` (an encoded invitation) on DexDrop's web page: a
/// browser that opens it has the invitation filled in; the apps read it as
/// the invitation itself. The invitation stays after `#`, which browsers
/// never send to the site.
pub fn link(text: &str) -> String {
    format!("{WEB_PAGE}#{text}")
}

/// Whether `text` is an invitation, as text or as a link to one.
pub fn is_invitation(text: &str) -> bool {
    invitation_text(text)
        .to_ascii_uppercase()
        .starts_with(PREFIX)
}

/// The invitation in `text`: after the `#` of a link, else all of it.
fn invitation_text(text: &str) -> &str {
    let text = text.trim();
    text.rsplit_once('#')
        .map_or(text, |(_, after)| after.trim())
}

/// Crockford base32 alphabet: no I, L, O or U.
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Characters in a short code.
pub const CODE_LEN: usize = 8;

/// An invitation a receiver shows as a QR code or link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    pub peer_id: PeerId,
    pub name: String,
    pub addrs: Vec<SocketAddr>,
    pub token: [u8; 16],
    /// Unix seconds.
    pub expires: u64,
    /// How to reach the device over the internet, when it can be.
    pub remote: Option<RemoteHint>,
    /// A network the device hosts for this transfer, for a device with no
    /// network in common to join (docs/CONNECTIVITY.md 4.3). Last, so an
    /// older version reads the rest and ignores it.
    pub direct: Option<DirectHint>,
    /// The device sends to whoever opens it in a browser, rather than
    /// receiving (ADR-012): a browser cannot be dialed, so it dials the
    /// device and is sent the files the device chose. Last, as `direct`.
    pub for_browser: bool,
}

/// Invitations as versions before the browser's flag wrote them.
#[derive(Deserialize)]
struct InvitationV2 {
    peer_id: PeerId,
    name: String,
    addrs: Vec<SocketAddr>,
    token: [u8; 16],
    expires: u64,
    remote: Option<RemoteHint>,
    direct: Option<DirectHint>,
}

impl From<InvitationV2> for Invitation {
    fn from(v2: InvitationV2) -> Self {
        Invitation {
            peer_id: v2.peer_id,
            name: v2.name,
            addrs: v2.addrs,
            token: v2.token,
            expires: v2.expires,
            remote: v2.remote,
            direct: v2.direct,
            for_browser: false,
        }
    }
}

/// Invitations as versions before the direct link wrote them.
#[derive(Deserialize)]
struct InvitationV1 {
    peer_id: PeerId,
    name: String,
    addrs: Vec<SocketAddr>,
    token: [u8; 16],
    expires: u64,
    remote: Option<RemoteHint>,
}

impl From<InvitationV1> for Invitation {
    fn from(v1: InvitationV1) -> Self {
        Invitation {
            peer_id: v1.peer_id,
            name: v1.name,
            addrs: v1.addrs,
            token: v1.token,
            expires: v1.expires,
            remote: v1.remote,
            direct: None,
            for_browser: false,
        }
    }
}

/// A Wi-Fi network one device hosts for one transfer (a Wi-Fi Direct
/// group, or an access point), with the credentials to join it. It travels
/// only in an invitation, which the receiver shows to the sender; the
/// device that joins still proves who it is with TLS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectHint {
    pub ssid: String,
    pub passphrase: String,
    pub band: Band,
    /// The host's address on that network, where it listens.
    pub host: SocketAddr,
}

impl DirectHint {
    /// A name a Wi-Fi network can have (1 to 32 bytes) and a WPA2
    /// passphrase (8 to 63 printable ASCII characters).
    pub fn is_valid(&self) -> bool {
        (1..=32).contains(&self.ssid.len())
            && (8..=63).contains(&self.passphrase.len())
            && self.passphrase.bytes().all(|b| (0x20..0x7f).contains(&b))
    }
}

/// The band a hosted network uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Band {
    /// 5 GHz: faster, shorter range.
    Ghz5,
    /// 2.4 GHz, when 5 GHz is not allowed.
    Ghz2_4,
    /// The system chose.
    Auto,
    /// Wi-Fi Aware (Neighbor Awareness Networking): no access point and no
    /// system prompt; `ssid` is the service the host publishes, and the
    /// host's address is found when the data path comes up. Offered only
    /// to a device that said it can join one (a Bluetooth handover), never
    /// in a QR code, which versions before it could not read.
    Aware,
}

/// The internet address of an invited device: its raw Ed25519 public key
/// (checked against `peer_id`) and its home relay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHint {
    pub key: [u8; 32],
    pub relay: Option<String>,
}

/// Why an invitation or code was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InviteError {
    #[error("This is not a DexDrop invitation.")]
    Malformed,
    #[error("This invitation has expired. Ask for a new one.")]
    Expired,
    #[error("This invitation is not valid or was already used.")]
    Unknown,
    #[error("Too many wrong codes. Show a new code to try again.")]
    TooManyAttempts,
    #[error("No QR code was found in this picture.")]
    NoQrCode,
}

impl Invitation {
    /// Encodes the invitation as text for a QR code or link.
    pub fn encode(&self) -> String {
        let bytes = postcard::to_stdvec(self).expect("invitations serialize");
        format!("{PREFIX}{}", BASE32_NOPAD.encode(&bytes))
    }

    /// Decodes invitation text, case- and whitespace-insensitively, and
    /// checks that it has not expired.
    pub fn decode(text: &str, now: u64) -> Result<Self, InviteError> {
        let cleaned: String = invitation_text(text)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_uppercase();
        let body = cleaned
            .strip_prefix(PREFIX)
            .or_else(|| cleaned.strip_prefix("DEXDROP://1/"))
            .ok_or(InviteError::Malformed)?;
        if body.len() > 2048 {
            return Err(InviteError::Malformed);
        }
        let bytes = BASE32_NOPAD
            .decode(body.as_bytes())
            .map_err(|_| InviteError::Malformed)?;
        let invitation: Invitation = match postcard::from_bytes(&bytes) {
            Ok(invitation) => invitation,
            Err(_) => match postcard::from_bytes::<InvitationV2>(&bytes) {
                Ok(v2) => v2.into(),
                Err(_) => postcard::from_bytes::<InvitationV1>(&bytes)
                    .map_err(|_| InviteError::Malformed)?
                    .into(),
            },
        };
        if invitation.addrs.len() > 16
            || (invitation.addrs.is_empty()
                && invitation.remote.is_none()
                && invitation.direct.is_none())
            || invitation.direct.as_ref().is_some_and(|d| !d.is_valid())
        {
            return Err(InviteError::Malformed);
        }
        if let Some(remote) = &invitation.remote
            && (PeerId::from_ed25519_key(&remote.key) != invitation.peer_id
                || remote.relay.as_ref().is_some_and(|r| r.len() > 200))
        {
            return Err(InviteError::Malformed);
        }
        if invitation.expires <= now {
            return Err(InviteError::Expired);
        }
        Ok(invitation)
    }
}

/// Normalizes a typed code: upper case, separators removed, look-alike
/// letters mapped (`O`→`0`, `I`/`L`→`1`).
pub fn normalize_code(input: &str) -> Option<String> {
    let code: String = input
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '_'))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (code.len() == CODE_LEN
        && code.bytes().all(|b| CODE_ALPHABET.contains(&b))
        && !code.starts_with(INVITATION_START))
    .then_some(code)
}

/// What an invitation's `DEXDROP1:` reads as once normalized like a code:
/// no code starts with it, so an invitation typed by hand is never taken
/// for a code at its eighth character.
const INVITATION_START: &str = "DEXDR0P";

/// A code shown with a separator: `K7P2-QX9M`.
pub fn display_code(code: &str) -> String {
    if code.len() == CODE_LEN {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn new_code() -> String {
    loop {
        let code: String = random_bytes::<CODE_LEN>()
            .iter()
            .map(|b| CODE_ALPHABET[(b & 31) as usize] as char)
            .collect();
        // Never one an invitation's start would read as (one in 2^35).
        if !code.starts_with(INVITATION_START) {
            return code;
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
struct Open {
    token: [u8; 16],
    code: Option<String>,
    expires: u64,
    purpose: Purpose,
    /// The device that first presented this token: it alone may present it
    /// again (a retry after a dropped connection) until it expires.
    used_by: Option<PeerId>,
}

/// What an open invitation is for, so that each closes with what opened
/// it: one shown (Receive's QR code and code, the one NFC shares) closes
/// when Receive does; one handed over Bluetooth or written to a device
/// that asked to be hosted for stays until used or expired, whatever page
/// shows (ADR-020).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Shown,
    Handover,
}

/// The receiver's open invitations and codes.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub struct InvitationBook {
    open: Vec<Open>,
    /// Wrong attempts at the open code, in all.
    code_failures: u32,
    /// Wrong attempts at the open code, by sender.
    code_failures_by: std::collections::HashMap<PeerId, u32>,
}

#[cfg(not(target_arch = "wasm32"))]
impl InvitationBook {
    /// Opens a QR/link invitation, one shown, for `ttl` seconds.
    pub fn create(
        &mut self,
        peer_id: PeerId,
        name: &str,
        addrs: Vec<SocketAddr>,
        remote: Option<RemoteHint>,
        ttl: u64,
    ) -> Invitation {
        self.create_for(Purpose::Shown, peer_id, name, addrs, remote, ttl)
    }

    /// Opens an invitation for `purpose`, for `ttl` seconds.
    pub fn create_for(
        &mut self,
        purpose: Purpose,
        peer_id: PeerId,
        name: &str,
        addrs: Vec<SocketAddr>,
        remote: Option<RemoteHint>,
        ttl: u64,
    ) -> Invitation {
        self.prune(unix_now());
        let invitation = Invitation {
            peer_id,
            name: name.to_owned(),
            addrs,
            token: random_bytes::<16>(),
            expires: unix_now() + ttl,
            remote,
            direct: None,
            for_browser: false,
        };
        self.open.push(Open {
            token: invitation.token,
            code: None,
            expires: invitation.expires,
            purpose,
            used_by: None,
        });
        invitation
    }

    /// Opens a short code for `ttl` seconds, closing any earlier one;
    /// returns it and its expiry. One code at a time: code pairing (a PAKE)
    /// needs to know which code to run with.
    pub fn create_code(&mut self, ttl: u64) -> (String, u64) {
        self.prune(unix_now());
        self.open.retain(|o| o.code.is_none());
        self.code_failures = 0;
        self.code_failures_by.clear();
        let code = new_code();
        let expires = unix_now() + ttl;
        self.open.push(Open {
            token: random_bytes::<16>(),
            code: Some(code.clone()),
            expires,
            purpose: Purpose::Shown,
            used_by: None,
        });
        (code, expires)
    }

    /// Starts `sender`'s attempt to prove the open code, if any. Every
    /// attempt counts from the start, so a device that disconnects instead
    /// of answering, or many connections at once, get at most
    /// [`MAX_CODE_FAILURES`] guesses each, and all senders together
    /// [`MAX_CODE_FAILURES_IN_ALL`].
    pub fn begin_code_attempt(&mut self, sender: PeerId, now: u64) -> Option<String> {
        self.prune(now);
        let theirs = self.code_failures_by.get(&sender).copied().unwrap_or(0);
        if self.code_failures >= MAX_CODE_FAILURES_IN_ALL || theirs >= MAX_CODE_FAILURES {
            return None;
        }
        let code = self.open.iter().rev().find_map(|o| o.code.clone())?;
        self.code_failures += 1;
        *self.code_failures_by.entry(sender).or_default() += 1;
        Some(code)
    }

    /// Ends `sender`'s attempt: a proven code is used up (and the attempt
    /// not counted); after the last failure allowed in all the code closes.
    pub fn end_code_attempt(&mut self, code: &str, _sender: PeerId, proven: bool) {
        if proven {
            self.open.retain(|o| o.code.as_deref() != Some(code));
            self.code_failures = 0;
            self.code_failures_by.clear();
        } else if self.code_failures >= MAX_CODE_FAILURES_IN_ALL {
            self.open.retain(|o| o.code.is_none());
        }
    }

    /// Whether a short code is open (advertised to nearby devices).
    pub fn has_open_code(&self, now: u64) -> bool {
        self.open
            .iter()
            .any(|o| o.code.is_some() && o.expires > now)
    }

    /// Closes every invitation and code.
    pub fn clear(&mut self) {
        self.open.clear();
    }

    /// Closes the invitations and the code that were shown (Receive
    /// closed); those handed over stay until used or expired.
    pub fn close_shown(&mut self) {
        self.open.retain(|o| o.purpose != Purpose::Shown);
    }

    /// Spends a token for good: the user answered the offer it came with
    /// (accepted or declined), so not even its first presenter may use it
    /// again. A resumed transfer carries no token.
    pub fn spend(&mut self, token: &[u8; 16]) {
        self.open
            .retain(|o| o.code.is_some() || !ct_eq(&o.token, token));
    }

    /// Checks a presented token or code and uses it up. A token is bound to
    /// the device that first presents it (`by`, whose certificate the TLS
    /// handshake proved): that device may present it again until the user
    /// answers ([`spend`](Self::spend)) or it expires, as a sender retrying
    /// after a connection dropped before the answer does; another device
    /// is refused. `Ok(true)` the first time.
    pub fn redeem(&mut self, pairing: &Pairing, by: PeerId, now: u64) -> Result<bool, InviteError> {
        self.prune(now);
        match pairing {
            Pairing::Token(token) => {
                let open = self
                    .open
                    .iter_mut()
                    .find(|o| o.code.is_none() && ct_eq(&o.token, token))
                    .ok_or(InviteError::Unknown)?;
                match open.used_by {
                    None => {
                        open.used_by = Some(by);
                        Ok(true)
                    }
                    Some(first) if first == by => Ok(false),
                    Some(_) => Err(InviteError::Unknown),
                }
            }
            // Codes are proven with a PAKE (`current_code`, `use_code`,
            // `code_failed`), never redeemed from a message.
            Pairing::Pake(_) | Pairing::PakeReply { .. } => Err(InviteError::Unknown),
            Pairing::Code(typed) => {
                if self.code_failures >= MAX_CODE_FAILURES {
                    return Err(InviteError::TooManyAttempts);
                }
                let typed = normalize_code(typed).unwrap_or_default();
                let found = self.open.iter().position(|o| {
                    o.code
                        .as_deref()
                        .is_some_and(|c| ct_eq(c.as_bytes(), typed.as_bytes()))
                });
                match found {
                    Some(at) => {
                        self.open.remove(at);
                        Ok(true)
                    }
                    None => {
                        self.code_failures += 1;
                        if self.code_failures >= MAX_CODE_FAILURES {
                            self.open.retain(|o| o.code.is_none());
                            Err(InviteError::TooManyAttempts)
                        } else {
                            Err(InviteError::Unknown)
                        }
                    }
                }
            }
        }
    }

    fn prune(&mut self, now: u64) {
        self.open.retain(|o| o.expires > now);
    }
}

/// The QR code of `text`: its width and dark modules, row by row.
pub fn qr_matrix(text: &str) -> Option<(usize, Vec<bool>)> {
    let code =
        qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let modules = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Some((width, modules))
}

/// Finds a DexDrop invitation in a picture of a QR code: a screenshot or a
/// photo (FR-025). Returns the invitation text, not yet decoded or checked.
pub fn read_qr_image(bytes: &[u8]) -> Result<String, InviteError> {
    let image = image::load_from_memory(bytes).map_err(|_| InviteError::NoQrCode)?;
    // Large photos are scaled down: QR modules stay several pixels wide and
    // detection is much faster.
    let image = if image.width().max(image.height()) > 1600 {
        image.resize(1600, 1600, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let gray = image.to_luma8();
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    read_qr_luma(w, h, gray.as_raw())
}

/// The invitation in a camera frame's QR code: `luma` is its brightness,
/// one byte a pixel, `width` × `height` row by row (the Y plane of a
/// phone camera's YUV frame). Another QR code is [`InviteError::Malformed`],
/// none [`InviteError::NoQrCode`].
pub fn read_qr_luma(width: usize, height: usize, luma: &[u8]) -> Result<String, InviteError> {
    if width == 0 || height == 0 || luma.len() < width * height {
        return Err(InviteError::NoQrCode);
    }
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * width + x]);
    let mut found_other = false;
    for grid in prepared.detect_grids() {
        if let Ok((_, text)) = grid.decode() {
            if is_invitation(&text) {
                return Ok(text.trim().to_owned());
            }
            found_other = true;
        }
    }
    Err(if found_other {
        InviteError::Malformed
    } else {
        InviteError::NoQrCode
    })
}

#[cfg(test)]
mod luma_tests {
    use super::*;

    /// `text` as a camera would see it: a QR code on a light page, dark
    /// modules `scale` pixels wide, in a frame of `w` × `h`.
    fn frame(text: &str, w: usize, h: usize, scale: usize) -> Vec<u8> {
        let (side, modules) = qr_matrix(text).unwrap();
        let mut luma = vec![230u8; w * h];
        let (x0, y0) = (w / 2 - side * scale / 2, h / 2 - side * scale / 2);
        for y in 0..side * scale {
            for x in 0..side * scale {
                if modules[(y / scale) * side + x / scale] {
                    luma[(y0 + y) * w + x0 + x] = 25;
                }
            }
        }
        luma
    }

    #[test]
    fn a_camera_frame_gives_its_invitation() {
        let text = "DEXDROP1:ABCDEFGHIJKLMNOP";
        assert_eq!(
            read_qr_luma(640, 480, &frame(text, 640, 480, 4)).unwrap(),
            text
        );
        // The web page's link to an invitation reads as the invitation.
        let link = link(text);
        assert_eq!(
            read_qr_luma(640, 480, &frame(&link, 640, 480, 3)).unwrap(),
            link
        );
    }

    #[test]
    fn other_codes_and_empty_frames_say_so() {
        let other = frame("https://example.com/menu", 640, 480, 4);
        assert!(matches!(
            read_qr_luma(640, 480, &other),
            Err(InviteError::Malformed)
        ));
        assert!(matches!(
            read_qr_luma(640, 480, &vec![128u8; 640 * 480]),
            Err(InviteError::NoQrCode)
        ));
        assert!(matches!(
            read_qr_luma(640, 480, &[0u8; 10]),
            Err(InviteError::NoQrCode)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(expires: u64) -> Invitation {
        Invitation {
            peer_id: PeerId([3; 32]),
            name: "Studio Mac".into(),
            addrs: vec!["192.168.1.20:47820".parse().unwrap()],
            token: [5; 16],
            expires,
            remote: None,
            direct: None,
            for_browser: false,
        }
    }

    fn hint() -> DirectHint {
        DirectHint {
            ssid: "DIRECT-k7-DexDrop".into(),
            passphrase: "QX9MK7P2RT4V".into(),
            band: Band::Ghz5,
            host: "192.168.49.1:47820".parse().unwrap(),
        }
    }

    /// Receive closing closes what it showed (the QR code's token, the
    /// code), not a token handed over Bluetooth, which a sender may be
    /// presenting right then.
    #[test]
    fn closing_what_was_shown_keeps_what_was_handed_over() {
        let mut book = InvitationBook::default();
        let shown = book.create(PeerId([1; 32]), "Phone", Vec::new(), None, 600);
        let handed = book.create_for(
            Purpose::Handover,
            PeerId([1; 32]),
            "Phone",
            Vec::new(),
            None,
            600,
        );
        book.create_code(600);
        book.close_shown();
        let now = unix_now();
        assert!(!book.has_open_code(now), "the code stayed open");
        assert_eq!(
            book.redeem(&Pairing::Token(shown.token), PeerId([2; 32]), now),
            Err(InviteError::Unknown),
            "the shown invitation stayed open"
        );
        assert_eq!(
            book.redeem(&Pairing::Token(handed.token), PeerId([2; 32]), now),
            Ok(true)
        );
    }

    /// A direct link's network travels in the invitation, alone if the
    /// device has no other address.
    #[test]
    fn a_direct_link_travels_in_the_invitation() {
        let mut inv = sample(u64::MAX / 2);
        inv.addrs.clear();
        inv.direct = Some(hint());
        let back = Invitation::decode(&inv.encode(), 0).unwrap();
        assert_eq!(back.direct, Some(hint()));
    }

    /// Credentials no Wi-Fi network can have make the invitation invalid.
    #[test]
    fn a_direct_link_must_be_joinable() {
        for broken in [
            DirectHint {
                ssid: String::new(),
                ..hint()
            },
            DirectHint {
                ssid: "x".repeat(33),
                ..hint()
            },
            DirectHint {
                passphrase: "short".into(),
                ..hint()
            },
            DirectHint {
                passphrase: "tab\there!".into(),
                ..hint()
            },
        ] {
            let mut inv = sample(u64::MAX / 2);
            inv.direct = Some(broken);
            assert_eq!(
                Invitation::decode(&inv.encode(), 0),
                Err(InviteError::Malformed)
            );
        }
    }

    /// An invitation from a version before the direct link still reads,
    /// and one with a direct link reads in such a version, the link left
    /// out.
    #[test]
    fn invitations_read_across_versions() {
        #[derive(Serialize)]
        struct Old<'a> {
            peer_id: PeerId,
            name: &'a str,
            addrs: Vec<SocketAddr>,
            token: [u8; 16],
            expires: u64,
            remote: Option<RemoteHint>,
        }
        let new = sample(u64::MAX / 2);
        let old = Old {
            peer_id: new.peer_id,
            name: &new.name,
            addrs: new.addrs.clone(),
            token: new.token,
            expires: new.expires,
            remote: None,
        };
        let text = format!(
            "{PREFIX}{}",
            BASE32_NOPAD.encode(&postcard::to_stdvec(&old).unwrap())
        );
        assert_eq!(Invitation::decode(&text, 0).unwrap(), new);

        let mut with_link = sample(u64::MAX / 2);
        with_link.direct = Some(hint());
        let bytes = postcard::to_stdvec(&with_link).unwrap();
        let read: InvitationV1 = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(Invitation::from(read), sample(u64::MAX / 2));

        // One written before the browser's flag reads with it off; one
        // with it reads, flag ignored, where the flag is not known.
        #[derive(Serialize)]
        struct V2<'a> {
            peer_id: crate::PeerId,
            name: &'a str,
            addrs: Vec<SocketAddr>,
            token: [u8; 16],
            expires: u64,
            remote: Option<RemoteHint>,
            direct: Option<DirectHint>,
        }
        let v2 = V2 {
            peer_id: with_link.peer_id,
            name: &with_link.name,
            addrs: with_link.addrs.clone(),
            token: with_link.token,
            expires: with_link.expires,
            remote: None,
            direct: with_link.direct.clone(),
        };
        let text = format!(
            "{PREFIX}{}",
            BASE32_NOPAD.encode(&postcard::to_stdvec(&v2).unwrap())
        );
        assert_eq!(Invitation::decode(&text, 0).unwrap(), with_link);
        let mut for_browser = with_link.clone();
        for_browser.for_browser = true;
        assert!(
            Invitation::decode(&for_browser.encode(), 0)
                .unwrap()
                .for_browser
        );
        let bytes = postcard::to_stdvec(&for_browser).unwrap();
        let read: InvitationV2 = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(Invitation::from(read), with_link);
    }

    /// A link to the web page carries the invitation after `#`: the apps
    /// read it as the invitation, and say what is one.
    #[test]
    fn a_link_reads_as_its_invitation() {
        let inv = sample(u64::MAX / 2);
        let text = inv.encode();
        let link = link(&text);
        assert!(link.starts_with(WEB_PAGE) && link.ends_with(&text));
        assert_eq!(Invitation::decode(&link, 0).unwrap(), inv);
        assert!(is_invitation(&link));
        assert!(is_invitation(&text));
        assert!(is_invitation(&text.to_ascii_lowercase()));
        assert!(!is_invitation("https://dexdrop.vercel.app/#about"));
        assert!(!is_invitation("K7P2-QX9M"));
    }

    #[test]
    fn a_remote_hint_must_name_the_invited_device() {
        let id = crate::Identity::generate().unwrap();
        let key = id.ed25519_key().unwrap();
        let mut inv = sample(u64::MAX / 2);
        inv.peer_id = id.peer_id();
        inv.addrs.clear();
        inv.remote = Some(RemoteHint {
            key,
            relay: Some("https://relay.example/".into()),
        });
        let back = Invitation::decode(&inv.encode(), 0).unwrap();
        assert_eq!(back.remote, inv.remote);
        // Another device's key is refused.
        inv.remote.as_mut().unwrap().key = [9; 32];
        assert_eq!(
            Invitation::decode(&inv.encode(), 0),
            Err(InviteError::Malformed)
        );
    }

    #[test]
    fn invitations_round_trip_and_expire() {
        let inv = sample(1_000);
        let text = inv.encode();
        assert!(text.starts_with(PREFIX));
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':')
        );
        assert_eq!(Invitation::decode(&text, 999).unwrap(), inv);
        assert_eq!(Invitation::decode(&text.to_lowercase(), 999).unwrap(), inv);
        assert_eq!(Invitation::decode(&text, 1_000), Err(InviteError::Expired));
        assert_eq!(Invitation::decode("hello", 0), Err(InviteError::Malformed));
        assert_eq!(
            Invitation::decode("DEXDROP1:AAAA", 0),
            Err(InviteError::Malformed)
        );
        assert!(qr_matrix(&text).is_some());
    }

    #[test]
    fn tokens_are_single_use() {
        let mut book = InvitationBook::default();
        let inv = book.create(
            PeerId([1; 32]),
            "x",
            vec!["10.0.0.1:1".parse().unwrap()],
            None,
            60,
        );
        let now = unix_now();
        let (first, other) = (PeerId([2; 32]), PeerId([3; 32]));
        assert_eq!(
            book.redeem(&Pairing::Token([0; 16]), first, now),
            Err(InviteError::Unknown)
        );
        assert_eq!(
            book.redeem(&Pairing::Token(inv.token), first, now),
            Ok(true)
        );
        // Another device cannot use it; the first may again (a retry).
        assert_eq!(
            book.redeem(&Pairing::Token(inv.token), other, now),
            Err(InviteError::Unknown)
        );
        assert_eq!(
            book.redeem(&Pairing::Token(inv.token), first, now),
            Ok(false)
        );
        // Once the user answered, it is spent for everyone.
        book.spend(&inv.token);
        assert_eq!(
            book.redeem(&Pairing::Token(inv.token), first, now),
            Err(InviteError::Unknown)
        );
    }

    /// Each sender has its own wrong attempts at a code: one that used up
    /// its own leaves the code open for another, until all of them made
    /// [`MAX_CODE_FAILURES_IN_ALL`].
    #[test]
    fn code_attempts_count_by_sender_and_in_all() {
        let mut book = InvitationBook::default();
        let (code, _) = book.create_code(60);
        let now = unix_now();
        let guesser = PeerId([7; 32]);
        for _ in 0..MAX_CODE_FAILURES {
            let c = book.begin_code_attempt(guesser, now).unwrap();
            book.end_code_attempt(&c, guesser, false);
        }
        assert_eq!(book.begin_code_attempt(guesser, now), None);
        let friend = PeerId([8; 32]);
        assert_eq!(
            book.begin_code_attempt(friend, now).as_deref(),
            Some(code.as_str())
        );
        book.end_code_attempt(&code, friend, true);
        assert!(!book.has_open_code(now), "a proven code is used up");

        // New identities cannot guess on and on.
        book.create_code(60);
        for i in 0..MAX_CODE_FAILURES_IN_ALL {
            let sender = PeerId([i as u8 + 10; 32]);
            let c = book.begin_code_attempt(sender, now).unwrap();
            book.end_code_attempt(&c, sender, false);
        }
        assert!(!book.has_open_code(now), "the code stayed open");
        assert_eq!(book.begin_code_attempt(PeerId([99; 32]), now), None);
    }

    #[test]
    fn tokens_expire() {
        let mut book = InvitationBook::default();
        let inv = book.create(
            PeerId([1; 32]),
            "x",
            vec!["10.0.0.1:1".parse().unwrap()],
            None,
            60,
        );
        assert_eq!(
            book.redeem(&Pairing::Token(inv.token), PeerId([2; 32]), unix_now() + 61),
            Err(InviteError::Unknown)
        );
    }

    #[test]
    fn codes_normalize_and_lock_after_failures() {
        let mut book = InvitationBook::default();
        let (code, _) = book.create_code(60);
        assert!(book.has_open_code(unix_now()));
        let typed = display_code(&code).to_lowercase();
        assert_eq!(normalize_code(&typed).as_deref(), Some(code.as_str()));
        let now = unix_now();
        for _ in 0..MAX_CODE_FAILURES - 1 {
            assert_eq!(
                book.redeem(&Pairing::Code("00000000".into()), PeerId([2; 32]), now),
                Err(InviteError::Unknown)
            );
        }
        assert_eq!(
            book.redeem(&Pairing::Code("00000000".into()), PeerId([2; 32]), now),
            Err(InviteError::TooManyAttempts)
        );
        assert_eq!(
            book.redeem(&Pairing::Code(code), PeerId([2; 32]), now),
            Err(InviteError::TooManyAttempts)
        );
        assert!(!book.has_open_code(now));
    }

    #[test]
    fn correct_codes_open_once() {
        let mut book = InvitationBook::default();
        let (code, _) = book.create_code(60);
        let now = unix_now();
        assert_eq!(
            book.redeem(&Pairing::Code(display_code(&code)), PeerId([2; 32]), now),
            Ok(true)
        );
        assert_eq!(
            book.redeem(&Pairing::Code(code), PeerId([2; 32]), now),
            Err(InviteError::Unknown)
        );
    }

    /// Renders `text` as a QR code picture, as a screenshot would show it.
    fn qr_png(text: &str, scale: u32) -> Vec<u8> {
        let (width, modules) = qr_matrix(text).unwrap();
        let side = (width as u32 + 8) * scale;
        let img = image::GrayImage::from_fn(side, side, |x, y| {
            let (mx, my) = ((x / scale) as i64 - 4, (y / scale) as i64 - 4);
            let dark = mx >= 0
                && my >= 0
                && (mx as usize) < width
                && (my as usize) < width
                && modules[my as usize * width + mx as usize];
            image::Luma([if dark { 20 } else { 235 }])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn reads_invitations_from_pictures() {
        let text = sample(u64::MAX).encode();
        assert_eq!(read_qr_image(&qr_png(&text, 6)).unwrap(), text);
        assert_eq!(
            Invitation::decode(&read_qr_image(&qr_png(&text, 3)).unwrap(), 0).unwrap(),
            sample(u64::MAX)
        );
        // A QR code of something else, and a picture without one.
        assert_eq!(
            read_qr_image(&qr_png("https://example.com", 6)),
            Err(InviteError::Malformed)
        );
        let blank = {
            let mut out = std::io::Cursor::new(Vec::new());
            image::GrayImage::from_pixel(64, 64, image::Luma([255]))
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        assert_eq!(read_qr_image(&blank), Err(InviteError::NoQrCode));
        assert_eq!(read_qr_image(b"not an image"), Err(InviteError::NoQrCode));
    }

    #[test]
    fn normalizes_look_alikes() {
        assert_eq!(normalize_code("abcd-efgo").as_deref(), Some("ABCDEFG0"));
        assert_eq!(normalize_code("il11-2345").as_deref(), Some("11112345"));
        assert_eq!(normalize_code("short"), None);
        assert_eq!(normalize_code("ABCDEFGU"), None);
        // An invitation typed by hand, at its eighth character: not a code.
        assert_eq!(normalize_code("DEXDROP1"), None);
        assert_eq!(normalize_code("dexdrop1"), None);
        assert_eq!(normalize_code("DEXD-ROP1"), None);
    }
}
