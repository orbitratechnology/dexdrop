//! Bluetooth Low Energy (docs/CONNECTIVITY.md 4.4, ADR-018): finding
//! devices with no network in common, and handing over what connects them.
//!
//! Each device advertises DexDrop's service and serves two GATT
//! characteristics:
//!
//! - the **card**, read by devices that find it: its peer ID, name,
//!   platform and avatar, so it shows in Nearby as a device on the same
//!   Wi-Fi does (what mDNS's TXT records say there; claims, which TLS
//!   checks when connecting);
//! - the **handover**: a device about to send writes a request, and reads
//!   back a single-use invitation (what its QR code would carry), sealed to
//!   the request's fresh key and signed by the device ([`seal_answer`]). When the
//!   sender has no network in common with it and it can host, the
//!   invitation carries a direct link it starts for the transfer (ADR-011).
//!
//! The sender then dials that invitation as it dials a scanned one: the
//! network in common, the direct link, the internet. Bluetooth carries a
//! few hundred bytes, never the files: besides handovers, only a short
//! text copied on a trusted device with no network in common (Universal
//! Clipboard, ADR-024), sealed and signed on the same characteristic.
//!
//! The platform's radio implements [`Radio`]; [`Loopback`] stands in for
//! it in tests, connecting the radios of one process.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    sync::{Arc, Condvar, Mutex, Weak},
    time::Duration,
};

use dexdrop_core::PeerId;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::AndroidRadio;
#[cfg(target_os = "android")]
mod aware;
#[cfg(target_os = "android")]
pub use aware::AwareRadio;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::BlueZRadio;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::WindowsRadio;
#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_vendor = "apple")]
pub use apple::AppleRadio;

/// DexDrop's GATT service.
pub const SERVICE_UUID: &str = "6f1e0a52-4c1b-4d7e-9a35-0d3a5e8b2c01";
/// Its card characteristic (read).
pub const CARD_UUID: &str = "6f1e0a52-4c1b-4d7e-9a35-0d3a5e8b2c02";
/// Its handover characteristic (write a request, read the answer).
pub const HANDOVER_UUID: &str = "6f1e0a52-4c1b-4d7e-9a35-0d3a5e8b2c03";

/// How long a handover may take: hosting a direct link takes seconds, and
/// a receiver whose Wi-Fi is off is first asked to turn it on (Android
/// waits up to a minute for that).
pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(75);

const SEP: char = '\u{1}';

/// What a radio reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RadioEvent {
    /// A device came in range, or its card changed; `handle` is the
    /// radio's way to reach it.
    Seen { handle: String, card: Card },
    /// A device went out of range (no advertisement for a while).
    Lost { handle: String },
    /// A device asks for a handover; answer with [`Radio::respond`].
    Request {
        id: u64,
        from: String,
        request: Vec<u8>,
    },
    /// Bluetooth was turned on or off (where the system says so): the
    /// radio is started again at once, or stopped until it is back.
    Switched { on: bool },
    /// A device whose card was read was heard again: how strongly, or how
    /// far (ADR-019). `at_ms` is the radio's clock in milliseconds (any
    /// origin, only differences count), so readings batched between polls
    /// keep their timing.
    Heard {
        handle: String,
        at_ms: u64,
        sample: Sample,
    },
}

/// One reading of how close a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// Received signal strength, in dBm (Bluetooth).
    Rssi(i16),
    /// A measured distance, in millimetres (Wi-Fi Aware ranging).
    DistanceMm(u32),
}

/// The prefix of a Wi-Fi Aware radio's handles: what tells its devices
/// from Bluetooth's in [`Multi`] and in the device list.
pub const AWARE_PREFIX: &str = "aware:";

/// Whether `handle` reaches its device over Wi-Fi Aware.
pub fn is_aware(handle: &str) -> bool {
    handle.starts_with(AWARE_PREFIX)
}

/// Milliseconds on a monotonic clock shared by the radios of this
/// process (for [`RadioEvent::Heard`]).
pub fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// A platform's Bluetooth: advertising, scanning, and the GATT exchanges.
/// Calls may block (the engine makes them off its thread).
pub trait Radio: Send + Sync + fmt::Debug + 'static {
    /// Advertises and serves `card`, and scans; returns why it cannot
    /// (Bluetooth off, not allowed, absent), in words for the user.
    fn start(&self, card: &Card) -> Result<(), String>;
    /// Stops advertising, serving and scanning.
    fn stop(&self);
    /// What happened since the last call.
    fn poll(&self) -> Vec<RadioEvent>;
    /// Answers request `id`.
    fn respond(&self, id: u64, answer: &[u8]);
    /// Writes `request` to the device `handle` reaches and returns its
    /// answer; blocks until then or [`HANDOVER_TIMEOUT`].
    fn exchange(&self, handle: &str, request: &[u8]) -> Result<Vec<u8>, String>;
    /// The app has files to send and is in front: scan (and advertise) as
    /// often as the platform allows, so a device brought close is heard
    /// within a fraction of a second (ADR-019); otherwise the radio's
    /// usual, gentler pace.
    fn seeking(&self, _on: bool) {}
    /// One line on what runs and what failed, for diagnostics (Settings ›
    /// Export diagnostics); `None` where the radio has nothing to say.
    fn status(&self) -> Option<String> {
        None
    }
}

/// This platform's radio: Android (Bluetooth and Wi-Fi Aware, as one:
/// [`Multi`]), iPhones, Macs, Linux and Windows.
pub fn platform() -> Option<Arc<dyn Radio>> {
    #[cfg(target_os = "android")]
    if crate::jvm::has_context() {
        return Some(Arc::new(Multi::new(vec![
            Arc::new(AndroidRadio),
            Arc::new(AwareRadio),
        ])));
    }
    #[cfg(target_vendor = "apple")]
    return Some(Arc::new(AppleRadio::default()));
    #[cfg(target_os = "linux")]
    return Some(Arc::new(BlueZRadio::default()));
    #[cfg(windows)]
    return Some(Arc::new(WindowsRadio::default()));
    #[allow(unreachable_code)]
    None
}

/// What a device's card says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub avatar: Option<String>,
}

impl Card {
    /// Its bytes: `DXC1`, then the fields, separated by U+0001.
    pub fn encode(&self) -> Vec<u8> {
        let name: String = self.name.chars().take(64).collect();
        format!(
            "DXC1{SEP}{}{SEP}{}{SEP}{}{SEP}{}",
            self.peer_id,
            name.replace(SEP, " "),
            self.platform.replace(SEP, ""),
            self.avatar.as_deref().unwrap_or("").replace(SEP, ""),
        )
        .into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Option<Card> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut fields = text.split(SEP);
        if fields.next()? != "DXC1" {
            return None;
        }
        let peer_id = fields.next()?.parse().ok()?;
        let name = fields.next()?.chars().take(64).collect::<String>();
        let platform = fields.next()?.chars().take(16).collect();
        let avatar = fields
            .next()
            .filter(|a| !a.is_empty() && a.len() <= 64)
            .map(str::to_owned);
        Some(Card {
            peer_id,
            name,
            platform,
            avatar,
        })
    }
}

/// The most a Wi-Fi Aware service's information carries (Android's usual
/// limit): the card that goes there is cut to fit ([`fit_card`]).
pub const AWARE_CARD: usize = 255;

/// `card`'s bytes in at most `max`: without its avatar, then with a shorter
/// name, if need be (the peer ID always whole).
pub fn fit_card(card: &Card, max: usize) -> Vec<u8> {
    let bytes = card.encode();
    if bytes.len() <= max {
        return bytes;
    }
    let mut card = Card {
        avatar: None,
        ..card.clone()
    };
    loop {
        let bytes = card.encode();
        if bytes.len() <= max || card.name.is_empty() {
            return bytes;
        }
        card.name.pop();
    }
}

/// Hex's bytes (the Android bridges' way to carry them).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A reading Android took at `at` (its clock), placed on this process's
/// ([`now_ms`]): `here` is this process's time and `there` Android's at
/// the poll that brought it.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn place(here: u64, there: u64, at: u64) -> u64 {
    here.saturating_sub(there.saturating_sub(at))
}

/// The events of an Android bridge's poll: lines of fields separated by
/// U+0001: `seen␁handle␁card`, `lost␁handle`, `req␁id␁handle␁bytes`, `on`,
/// `off`, and last `now␁at` (Android's clock at the poll); other kinds go
/// to `extra` (the kind, its fields, this process's time, Android's).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn android_lines(
    text: &str,
    extra: impl Fn(&str, &[&str], u64, Option<u64>) -> Option<RadioEvent>,
) -> Vec<RadioEvent> {
    let here = now_ms();
    let there: Option<u64> = text.lines().rev().find_map(|line| {
        line.strip_prefix("now\u{1}")
            .and_then(|at| at.trim().parse().ok())
    });
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(SEP).collect();
            match f.as_slice() {
                ["seen", handle, card] => Some(RadioEvent::Seen {
                    handle: (*handle).to_owned(),
                    card: Card::decode(&unhex(card)?)?,
                }),
                ["lost", handle] => Some(RadioEvent::Lost {
                    handle: (*handle).to_owned(),
                }),
                ["req", id, from, bytes] => Some(RadioEvent::Request {
                    id: id.parse().ok()?,
                    from: (*from).to_owned(),
                    request: unhex(bytes)?,
                }),
                ["on"] => Some(RadioEvent::Switched { on: true }),
                ["off"] => Some(RadioEvent::Switched { on: false }),
                ["now", _] => None,
                [kind, rest @ ..] => extra(kind, rest, here, there),
                _ => None,
            }
        })
        .collect()
}

/// A device in range of a radio: its card, and each radio's way to it
/// (Bluetooth's, Wi-Fi Aware's: [`is_aware`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InRange {
    pub handles: Vec<String>,
    pub card: Card,
}

impl InRange {
    /// Over Bluetooth.
    pub fn bluetooth(&self) -> bool {
        self.handles.iter().any(|h| !is_aware(h))
    }

    /// Over Wi-Fi Aware.
    pub fn aware(&self) -> bool {
        self.handles.iter().any(|h| is_aware(h))
    }

    /// The way to ask it for a handover: Wi-Fi Aware's when this device can
    /// use Aware (its answer then carries an Aware data path), else
    /// Bluetooth's; of each, the one it was seen by last (`handles` keeps
    /// the newest last: an earlier one may be a session since closed).
    pub fn handle(&self, can_aware: bool) -> Option<&str> {
        let aware = self.handles.iter().rfind(|h| is_aware(h));
        let bluetooth = self.handles.iter().rfind(|h| !is_aware(h));
        if can_aware {
            aware.or(bluetooth)
        } else {
            bluetooth.or(aware)
        }
        .map(String::as_str)
    }
}

// ------------------------------------------------------------------ multi

/// Several radios as one (Bluetooth and Wi-Fi Aware): each started with
/// the card and polled in turn, a handover going to the radio whose
/// handle it is. One that cannot start (off, absent) does not stop the
/// others; it is tried again on its own, every [`MULTI_RETRY`] and when
/// it says it is back.
#[derive(Debug)]
pub struct Multi {
    radios: Vec<Arc<dyn Radio>>,
    state: Mutex<MultiState>,
}

#[derive(Debug, Default)]
struct MultiState {
    card: Option<Card>,
    /// Per radio: started, or when it last failed.
    started: Vec<Option<bool>>,
    failed_at: Vec<Option<std::time::Instant>>,
    /// Whether any radio runs, as the engine last heard (`start`'s answer,
    /// then [`RadioEvent::Switched`]); `None` while stopped.
    told: Option<bool>,
}

/// How long a radio of [`Multi`] that could not start waits to be tried
/// again.
pub const MULTI_RETRY: Duration = Duration::from_secs(30);

impl Multi {
    /// `radios`: Bluetooth first, then Wi-Fi Aware (whose handles start
    /// with [`AWARE_PREFIX`]).
    pub fn new(radios: Vec<Arc<dyn Radio>>) -> Self {
        let n = radios.len();
        Multi {
            radios,
            state: Mutex::new(MultiState {
                card: None,
                started: vec![None; n],
                failed_at: vec![None; n],
                told: None,
            }),
        }
    }

    fn radio_for(&self, handle: &str) -> Option<&Arc<dyn Radio>> {
        // Bluetooth's handles never start with the Aware prefix; the last
        // radio is Aware's when there are two.
        if is_aware(handle) {
            self.radios.last()
        } else {
            self.radios.first()
        }
    }

    fn start_one(&self, i: usize, card: &Card) -> Result<(), String> {
        let result = self.radios[i].start(card);
        let mut state = lock(&self.state);
        state.started[i] = Some(result.is_ok());
        state.failed_at[i] = result.is_err().then(std::time::Instant::now);
        result
    }
}

impl Radio for Multi {
    fn start(&self, card: &Card) -> Result<(), String> {
        lock(&self.state).card = Some(card.clone());
        let mut why = Vec::new();
        let mut any = false;
        for i in 0..self.radios.len() {
            match self.start_one(i, card) {
                Ok(()) => any = true,
                Err(e) => why.push(e),
            }
        }
        lock(&self.state).told = Some(any);
        if any || self.radios.is_empty() {
            Ok(())
        } else {
            Err(why.join(" "))
        }
    }

    fn stop(&self) {
        {
            let mut state = lock(&self.state);
            state.card = None;
            state.told = None;
            state.started.iter_mut().for_each(|s| *s = None);
        }
        for radio in &self.radios {
            radio.stop();
        }
    }

    fn poll(&self) -> Vec<RadioEvent> {
        let mut events = Vec::new();
        let card = lock(&self.state).card.clone();
        for (i, radio) in self.radios.iter().enumerate() {
            // One that could not start is tried again on its own.
            let retry = card.is_some() && {
                let state = lock(&self.state);
                state.started[i] != Some(true)
                    && state.failed_at[i].is_none_or(|at| at.elapsed() >= MULTI_RETRY)
            };
            if retry && let Some(card) = &card {
                let _ = self.start_one(i, card);
            }
            for event in radio.poll() {
                match event {
                    // Each radio's own switch: it alone starts again (on),
                    // or waits (off; it said what it lost).
                    RadioEvent::Switched { on } => {
                        if on && let Some(card) = &card {
                            let _ = self.start_one(i, card);
                        } else if !on {
                            let mut state = lock(&self.state);
                            state.started[i] = Some(false);
                            state.failed_at[i] = Some(std::time::Instant::now());
                        }
                    }
                    // Ids are each radio's own: numbered so the answer
                    // goes back to the radio that was asked.
                    RadioEvent::Request { id, from, request } => events.push(RadioEvent::Request {
                        id: id * self.radios.len() as u64 + i as u64,
                        from,
                        request,
                    }),
                    other => events.push(other),
                }
            }
        }
        // Each radio's switch stays here; the engine hears when all are
        // off (the last one turned off: nothing looks any more) and when
        // one runs again. Without it, Settings said "looking" with both
        // off (seen on a phone).
        let mut state = lock(&self.state);
        let any = state.started.contains(&Some(true));
        if let Some(told) = state.told
            && told != any
        {
            state.told = Some(any);
            events.push(RadioEvent::Switched { on: any });
        }
        events
    }

    fn status(&self) -> Option<String> {
        let state = lock(&self.state);
        let lines: Vec<String> = self
            .radios
            .iter()
            .enumerate()
            .filter_map(|(i, radio)| {
                let started = match state.started.get(i).copied().flatten() {
                    Some(true) => "started",
                    Some(false) => "not started",
                    None => "stopped",
                };
                radio.status().map(|line| format!("{line} [{started}]"))
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("; "))
    }

    fn respond(&self, id: u64, answer: &[u8]) {
        let n = self.radios.len().max(1) as u64;
        if let Some(radio) = self.radios.get((id % n) as usize) {
            radio.respond(id / n, answer);
        }
    }

    fn exchange(&self, handle: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        self.radio_for(handle)
            .ok_or("No radio reaches the device.")?
            .exchange(handle, request)
    }

    fn seeking(&self, on: bool) {
        for radio in &self.radios {
            radio.seeking(on);
        }
    }
}

/// A handover request: who asks (a claim; TLS checks it when connecting),
/// whether it can join a network the device hosts for it (and a Wi-Fi
/// Aware one), whether it can host one itself, and a fresh X25519 key the
/// answer is sealed to.
///
/// Bytes: `DXH2`, the peer ID (32), flags (1: a direct link, 2: Wi-Fi
/// Aware, 4: it can host), the key (32).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub from: PeerId,
    pub need_direct: bool,
    pub aware: bool,
    /// The requester can host a network: a device that cannot (an iPhone,
    /// a Mac) answers with [`host_for_me`] rather than an invitation.
    pub hosts: bool,
    /// The requester already hosts a network for the device asked (it
    /// answered that device's own handover): the device joins it and has
    /// the files offered there ([`host_for_me`]) rather than host a second
    /// (ADR-020). Set only then: versions before it refuse the bit.
    pub hosting: bool,
    pub key: [u8; 32],
}

const REQUEST: &[u8; 4] = b"DXH2";
const SEALED: &[u8; 4] = b"DXI2";
const REFUSED: &[u8; 4] = b"DXE1";
const SIGNED: &[u8] = b"dexdrop 2026 ble handover v2";

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(69);
        out.extend_from_slice(REQUEST);
        out.extend_from_slice(&self.from.0);
        out.push(
            u8::from(self.need_direct)
                | (u8::from(self.aware) << 1)
                | (u8::from(self.hosts) << 2)
                | (u8::from(self.hosting) << 3),
        );
        out.extend_from_slice(&self.key);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Request> {
        if bytes.len() != 69 || &bytes[..4] != REQUEST || bytes[36] > 15 {
            return None;
        }
        Some(Request {
            from: PeerId(bytes[4..36].try_into().ok()?),
            need_direct: bytes[36] & 1 == 1,
            aware: bytes[36] & 2 == 2,
            hosts: bytes[36] & 4 == 4,
            hosting: bytes[36] & 8 == 8,
            key: bytes[37..69].try_into().ok()?,
        })
    }
}

/// The handover's secrets travel over Bluetooth, where anyone in range may
/// listen and a device in the middle may answer: the invitation (with a
/// network's passphrase and a single-use token) is sealed to the
/// requester's fresh key, and the device signs both fresh keys with its
/// identity, which the requester checks against the peer ID it dials.
///
/// Answer bytes: `DXI2`, the device's fresh key (32), its identity's
/// Ed25519 key (32), the signature (64), then the invitation sealed with
/// ChaCha20-Poly1305; or `DXE1` and why there is none (no secret in it).
/// At most about 450 bytes: within a GATT value's 512.
pub fn seal_answer(
    identity: &dexdrop_core::Identity,
    request: &Request,
    answer: &Result<String, String>,
) -> Vec<u8> {
    let refuse = refusal;
    let invitation = match answer {
        Ok(invitation) => invitation,
        Err(why) => return refuse(why),
    };
    let sealed = (|| {
        let rng = ring::rand::SystemRandom::new();
        let mine =
            ring::agreement::EphemeralPrivateKey::generate(&ring::agreement::X25519, &rng).ok()?;
        let mine_pub: [u8; 32] = mine.compute_public_key().ok()?.as_ref().try_into().ok()?;
        let key = ring::agreement::agree_ephemeral(
            mine,
            &ring::agreement::UnparsedPublicKey::new(&ring::agreement::X25519, request.key),
            |shared| session_key(shared, &request.key, &mine_pub),
        )
        .ok()?;
        let signer =
            ring::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(identity.key_pkcs8())
                .ok()?;
        let id_key: [u8; 32] = ring::signature::KeyPair::public_key(&signer)
            .as_ref()
            .try_into()
            .ok()?;
        let signature = signer.sign(&transcript(&request.key, &mine_pub));
        let mut body = invitation.as_bytes().to_vec();
        seal(&key, &request.key, &mine_pub, &mut body)?;
        Some(
            [
                SEALED.as_slice(),
                &mine_pub,
                &id_key,
                signature.as_ref(),
                &body,
            ]
            .concat(),
        )
    })();
    sealed.unwrap_or_else(|| refuse("The device could not seal its answer."))
}

/// What a requester whose fresh key is `secret` makes of the answer of the
/// device it expects to be `peer`: the invitation, once the signature
/// proves the device is `peer` and the seal opens; or why not.
pub fn open_answer(
    secret: ring::agreement::EphemeralPrivateKey,
    mine_pub: &[u8; 32],
    peer: Option<PeerId>,
    bytes: &[u8],
) -> Result<String, String> {
    if let Some(why) = bytes.strip_prefix(REFUSED) {
        return Err(String::from_utf8_lossy(why).into_owned());
    }
    let body = bytes
        .strip_prefix(SEALED)
        .filter(|b| b.len() > 128 + 16)
        .ok_or("The device answered something else.")?;
    let theirs: [u8; 32] = body[..32].try_into().map_err(|_| "A short answer.")?;
    let id_key: [u8; 32] = body[32..64].try_into().map_err(|_| "A short answer.")?;
    let signature = &body[64..128];
    if peer.is_some_and(|p| PeerId::from_ed25519_key(&id_key) != p) {
        return Err("Another device answered over Bluetooth.".into());
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, id_key)
        .verify(&transcript(mine_pub, &theirs), signature)
        .map_err(|_| "The Bluetooth answer is not the device's.")?;
    let key = ring::agreement::agree_ephemeral(
        secret,
        &ring::agreement::UnparsedPublicKey::new(&ring::agreement::X25519, theirs),
        |shared| session_key(shared, mine_pub, &theirs),
    )
    .map_err(|_| "The Bluetooth answer's key is not one.")?;
    let mut sealed = body[128..].to_vec();
    let plain =
        open(&key, mine_pub, &theirs, &mut sealed).ok_or("The Bluetooth answer does not open.")?;
    String::from_utf8(plain.to_vec()).map_err(|_| "An unreadable invitation.".into())
}

/// What a device that cannot host answers a requester that can (in place
/// of an invitation, sealed and signed as one): "host a network and send
/// me your invitation, sealed to this key". The requester then hosts, and
/// writes its [`offer`] back over Bluetooth; the device joins and takes
/// what it sends (ADR-011 phase 5).
pub fn host_for_me(key: &[u8; 32]) -> String {
    format!("{HOST_FOR_ME}{}", hex(key))
}

/// The key of a [`host_for_me`] answer.
pub fn wants_host(answer: &str) -> Option<[u8; 32]> {
    let text = answer.strip_prefix(HOST_FOR_ME)?;
    if text.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(key)
}

const HOST_FOR_ME: &str = "dexdrop-host-for-me:";
const OFFER: &[u8; 4] = b"DXO1";
/// What a device answers an offer it took.
pub const TAKEN: &[u8; 4] = b"DXA1";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A sender's invitation for a device that asked it to host
/// ([`host_for_me`]), written to that device: `DXO1`, the first 8 bytes of
/// the sender's peer ID (which pending ask it answers), the length (2,
/// big-endian), then the invitation sealed with [`seal_answer`] to the key
/// the device gave.
pub fn offer(from: &PeerId, sealed: &[u8]) -> Vec<u8> {
    let len = u16::try_from(sealed.len()).unwrap_or(u16::MAX);
    [OFFER.as_slice(), &from.0[..8], &len.to_be_bytes(), sealed].concat()
}

/// An [`offer`]'s sender prefix and sealed invitation, once all of it came.
pub fn read_offer(bytes: &[u8]) -> Option<([u8; 8], &[u8])> {
    let rest = bytes.strip_prefix(OFFER)?;
    let from: [u8; 8] = rest.get(..8)?.try_into().ok()?;
    let len = u16::from_be_bytes(rest.get(8..10)?.try_into().ok()?) as usize;
    let sealed = rest.get(10..)?;
    (sealed.len() == len).then_some((from, sealed))
}

/// Whether what a device wrote so far is a whole message (a request, an
/// offer or a clipboard item with all its bytes): a radio's server hands it
/// to the engine then.
pub fn is_whole(bytes: &[u8]) -> bool {
    Request::decode(bytes).is_some()
        || read_offer(bytes).is_some()
        || read_clip_ask(bytes).is_some()
        || read_clip_item(bytes).is_some()
}

// ------------------------------------------------- Universal Clipboard

// A short text copied on a trusted device in Bluetooth range and on no
// network in common goes over Bluetooth itself (ADR-024): no network to
// bring up for a few hundred bytes. Two exchanges on the handover
// characteristic: the sender asks with a fresh key, and the device answers
// a single-use key sealed to it and signed ([`seal_answer`], as a
// handover's invitation); the sender then writes the item sealed with that
// key and signed with its identity (`clip::seal_ble`).

const CLIP_ASK: &[u8; 4] = b"DXC1";
const CLIP_ITEM: &[u8; 4] = b"DXC2";
const CLIP_TAKEN: &[u8; 4] = b"DXC3";

/// A clipboard item's ask: `DXC1`, the sender's peer ID (32), its fresh
/// key (32).
pub fn clip_ask(from: &PeerId, key: &[u8; 32]) -> Vec<u8> {
    [CLIP_ASK.as_slice(), &from.0, key].concat()
}

/// A [`clip_ask`]'s sender and key.
pub fn read_clip_ask(bytes: &[u8]) -> Option<(PeerId, [u8; 32])> {
    let rest = bytes.strip_prefix(CLIP_ASK).filter(|r| r.len() == 64)?;
    Some((
        PeerId(rest[..32].try_into().ok()?),
        rest[32..].try_into().ok()?,
    ))
}

/// The item itself: `DXC2`, the sender's peer ID (32), the length (2,
/// big-endian), the sealed item.
pub fn clip_item(from: &PeerId, sealed: &[u8]) -> Vec<u8> {
    let len = u16::try_from(sealed.len()).unwrap_or(u16::MAX);
    [CLIP_ITEM.as_slice(), &from.0, &len.to_be_bytes(), sealed].concat()
}

/// A [`clip_item`]'s sender and sealed item, once all of it came.
pub fn read_clip_item(bytes: &[u8]) -> Option<(PeerId, &[u8])> {
    let rest = bytes.strip_prefix(CLIP_ITEM)?;
    let from = PeerId(rest.get(..32)?.try_into().ok()?);
    let len = u16::from_be_bytes(rest.get(32..34)?.try_into().ok()?) as usize;
    let sealed = rest.get(34..)?;
    (sealed.len() == len).then_some((from, sealed))
}

/// What a device answers an item: `DXC3` and what it made of it.
pub fn clip_taken(outcome: dexdrop_core::clipboard::ClipOutcome) -> Vec<u8> {
    use dexdrop_core::clipboard::ClipOutcome;
    let byte = match outcome {
        ClipOutcome::Applied => 0,
        ClipOutcome::Ignored => 1,
        ClipOutcome::Refused => 2,
    };
    [CLIP_TAKEN.as_slice(), &[byte]].concat()
}

/// What a [`clip_taken`] answer says.
pub fn read_clip_taken(bytes: &[u8]) -> Option<dexdrop_core::clipboard::ClipOutcome> {
    use dexdrop_core::clipboard::ClipOutcome;
    match bytes.strip_prefix(CLIP_TAKEN)? {
        [0] => Some(ClipOutcome::Applied),
        [1] => Some(ClipOutcome::Ignored),
        [2] => Some(ClipOutcome::Refused),
        _ => None,
    }
}

/// Why a device refused an offer, from its answer.
pub fn open_answer_refusal(answer: &[u8]) -> String {
    match answer.strip_prefix(REFUSED) {
        Some(why) => String::from_utf8_lossy(why).into_owned(),
        None => "The device answered something else.".into(),
    }
}

/// An invitation's text made to fit, sealed, in a GATT value (512 bytes,
/// as an answer or inside an offer): without the device's name (its card
/// says it), then with fewer addresses, then without its relay hint, until
/// it does.
pub fn fit(mut invitation: dexdrop_core::invitation::Invitation) -> String {
    // The seal's 148 bytes and an offer's 14 around the text.
    const ROOM: usize = 512 - 148 - 14;
    invitation.name.clear();
    loop {
        let text = invitation.encode();
        if text.len() <= ROOM {
            return text;
        }
        if invitation.addrs.pop().is_some() {
            continue;
        }
        match invitation.remote.as_mut() {
            Some(remote) if remote.relay.is_some() => remote.relay = None,
            _ => return text,
        }
    }
}

/// An answer that says why there is none (nothing secret in it).
pub fn refusal(why: &str) -> Vec<u8> {
    [REFUSED.as_slice(), why.as_bytes()].concat()
}

/// A fresh key pair for a request: the secret, and the public key it sends.
pub fn fresh_key() -> Option<(ring::agreement::EphemeralPrivateKey, [u8; 32])> {
    let rng = ring::rand::SystemRandom::new();
    let secret =
        ring::agreement::EphemeralPrivateKey::generate(&ring::agreement::X25519, &rng).ok()?;
    let public = secret.compute_public_key().ok()?.as_ref().try_into().ok()?;
    Some((secret, public))
}

/// What the device signs: both fresh keys, the requester's first.
fn transcript(requester: &[u8; 32], device: &[u8; 32]) -> Vec<u8> {
    [SIGNED, requester.as_slice(), device.as_slice()].concat()
}

fn session_key(shared: &[u8], requester: &[u8; 32], device: &[u8; 32]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key("dexdrop 2026 ble handover v2 key");
    hasher.update(shared);
    hasher.update(requester);
    hasher.update(device);
    *hasher.finalize().as_bytes()
}

/// Seals in place; the key is used once (fresh keys on both sides), so the
/// nonce is fixed. Both fresh keys are its associated data.
fn seal(key: &[u8; 32], requester: &[u8; 32], device: &[u8; 32], body: &mut Vec<u8>) -> Option<()> {
    let key = ring::aead::LessSafeKey::new(
        ring::aead::UnboundKey::new(&ring::aead::CHACHA20_POLY1305, key).ok()?,
    );
    key.seal_in_place_append_tag(
        ring::aead::Nonce::assume_unique_for_key([0; 12]),
        ring::aead::Aad::from([requester.as_slice(), device.as_slice()].concat()),
        body,
    )
    .ok()
}

fn open<'a>(
    key: &[u8; 32],
    requester: &[u8; 32],
    device: &[u8; 32],
    body: &'a mut [u8],
) -> Option<&'a [u8]> {
    let key = ring::aead::LessSafeKey::new(
        ring::aead::UnboundKey::new(&ring::aead::CHACHA20_POLY1305, key).ok()?,
    );
    key.open_in_place(
        ring::aead::Nonce::assume_unique_for_key([0; 12]),
        ring::aead::Aad::from([requester.as_slice(), device.as_slice()].concat()),
        body,
    )
    .ok()
    .map(|plain| &*plain)
}

// ---------------------------------------------------------------- loopback

/// Radios that reach each other within one process, for tests: each
/// started one sees the others' cards, and their exchanges go through
/// their engines as a radio's would.
#[derive(Clone)]
pub struct Loopback(Arc<Shared>);

struct Shared {
    handle: String,
    /// Its signal as the others hear it (`None`: not heard).
    signal: Mutex<Option<Sample>>,
    /// Why it does not start, as a radio that is off or not allowed.
    refusal: Mutex<Option<String>>,
    /// Offers still to be lost on the way (as one written out of range).
    lose_offers: std::sync::atomic::AtomicUsize,
    /// Radios see only those of their room (tests run side by side in one
    /// process).
    room: String,
    state: Mutex<State>,
    answered: Condvar,
}

#[derive(Default)]
struct State {
    card: Option<Card>,
    seen: HashMap<String, Card>,
    requests: VecDeque<RadioEvent>,
    answers: HashMap<u64, Vec<u8>>,
}

static RADIOS: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Default for Loopback {
    fn default() -> Self {
        Loopback::in_room("")
    }
}

impl Loopback {
    /// A radio that sees only the others of `room`.
    pub fn in_room(room: &str) -> Self {
        Loopback::make(room.to_owned(), "")
    }

    /// A Wi-Fi Aware radio that sees only the other Aware radios of
    /// `room` (its handles start with [`AWARE_PREFIX`]).
    pub fn aware(room: &str) -> Self {
        Loopback::make(format!("aware{SEP}{room}"), AWARE_PREFIX)
    }

    /// From now on it does not start, saying `why` (as "Bluetooth is
    /// off."); `None`: it starts again.
    pub fn refuse_to_start(&self, why: Option<&str>) {
        *lock(&self.0.refusal) = why.map(str::to_owned);
    }

    /// The next `n` offers this radio writes do not arrive (as written to
    /// a device that just went out of range).
    pub fn lose_offers(&self, n: usize) {
        self.0
            .lose_offers
            .store(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// The others hear this radio at `rssi` dBm from now on (ADR-019).
    pub fn set_rssi(&self, rssi: i16) {
        *lock(&self.0.signal) = Some(Sample::Rssi(rssi));
    }

    /// The others measure this radio `mm` away from now on.
    pub fn set_distance_mm(&self, mm: u32) {
        *lock(&self.0.signal) = Some(Sample::DistanceMm(mm));
    }

    /// The others no longer hear how strongly (as an advertiser whose
    /// readings stopped).
    pub fn clear_signal(&self) {
        *lock(&self.0.signal) = None;
    }

    fn make(room: String, prefix: &str) -> Self {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let shared = Arc::new(Shared {
            handle: format!("{prefix}loopback-{n}"),
            signal: Mutex::new(None),
            refusal: Mutex::new(None),
            lose_offers: std::sync::atomic::AtomicUsize::new(0),
            room,
            state: Mutex::new(State::default()),
            answered: Condvar::new(),
        });
        lock(&RADIOS).push(Arc::downgrade(&shared));
        Loopback(shared)
    }
}

impl fmt::Debug for Loopback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Loopback({})", self.0.handle)
    }
}

impl Loopback {
    fn others(&self) -> Vec<Arc<Shared>> {
        let mut radios = lock(&RADIOS);
        radios.retain(|w| w.strong_count() > 0);
        radios
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|s| !Arc::ptr_eq(s, &self.0) && s.room == self.0.room)
            .collect()
    }
}

impl Radio for Loopback {
    fn start(&self, card: &Card) -> Result<(), String> {
        if let Some(why) = lock(&self.0.refusal).clone() {
            return Err(why);
        }
        lock(&self.0.state).card = Some(card.clone());
        Ok(())
    }

    fn status(&self) -> Option<String> {
        // Its own state let go before the others' are read.
        let started = lock(&self.0.state).card.is_some();
        Some(format!(
            "loopback={} seen={}",
            if started { "started" } else { "stopped" },
            self.others()
                .iter()
                .filter(|s| lock(&s.state).card.is_some())
                .count()
        ))
    }

    fn stop(&self) {
        lock(&self.0.state).card = None;
    }

    fn poll(&self) -> Vec<RadioEvent> {
        let mut events = Vec::new();
        let others = self.others();
        let now: HashMap<String, Card> = others
            .iter()
            .filter_map(|s| Some((s.handle.clone(), lock(&s.state).card.clone()?)))
            .collect();
        let at_ms = now_ms();
        let heard: Vec<RadioEvent> = others
            .iter()
            .filter(|s| now.contains_key(&s.handle))
            .filter_map(|s| {
                Some(RadioEvent::Heard {
                    handle: s.handle.clone(),
                    at_ms,
                    sample: (*lock(&s.signal))?,
                })
            })
            .collect();
        let mut state = lock(&self.0.state);
        if state.card.is_none() {
            // Off: it neither sees nor is seen.
            state.seen.clear();
            state.requests.clear();
            return events;
        }
        for (handle, card) in &now {
            if state.seen.get(handle) != Some(card) {
                events.push(RadioEvent::Seen {
                    handle: handle.clone(),
                    card: card.clone(),
                });
            }
        }
        for handle in state.seen.keys() {
            if !now.contains_key(handle) {
                events.push(RadioEvent::Lost {
                    handle: handle.clone(),
                });
            }
        }
        state.seen = now;
        events.extend(heard);
        events.extend(state.requests.drain(..));
        events
    }

    fn respond(&self, id: u64, answer: &[u8]) {
        // The answer goes to the radio that asked, which waits for it.
        for radio in self.others().into_iter().chain([self.0.clone()]) {
            let mut state = lock(&radio.state);
            if let Some(slot) = state.answers.get_mut(&id) {
                *slot = answer.to_vec();
                radio.answered.notify_all();
                return;
            }
        }
    }

    fn exchange(&self, handle: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        if request.starts_with(OFFER) && take_one(&self.0.lose_offers) {
            return Err("The device went out of range.".into());
        }
        let target = self
            .others()
            .into_iter()
            .find(|s| s.handle == handle && lock(&s.state).card.is_some())
            .ok_or(if is_aware(handle) {
                "The device is out of Wi-Fi Aware range."
            } else {
                "The device is out of Bluetooth range."
            })?;
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // An empty answer: not yet.
        lock(&self.0.state).answers.insert(id, Vec::new());
        lock(&target.state).requests.push_back(RadioEvent::Request {
            id,
            from: self.0.handle.clone(),
            request: request.to_vec(),
        });
        let state = lock(&self.0.state);
        let (mut state, _) = self
            .0
            .answered
            .wait_timeout_while(state, HANDOVER_TIMEOUT, |s| {
                s.answers.get(&id).is_some_and(Vec::is_empty)
            })
            .unwrap_or_else(|e| e.into_inner());
        match state.answers.remove(&id) {
            Some(answer) if !answer.is_empty() => Ok(answer),
            _ => Err("The device did not answer over Bluetooth.".into()),
        }
    }
}

/// Takes one from `count` if any is left (a compare-and-swap loop, which
/// every toolchain has under the same name).
fn take_one(count: &std::sync::atomic::AtomicUsize) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    let mut now = count.load(SeqCst);
    while now > 0 {
        match count.compare_exchange(now, now - 1, SeqCst, SeqCst) {
            Ok(_) => return true,
            Err(seen) => now = seen,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_reached_by_the_handle_it_was_seen_by_last() {
        let in_range = InRange {
            handles: vec![
                format!("{AWARE_PREFIX}old"),
                "bt".into(),
                format!("{AWARE_PREFIX}new"),
            ],
            card: card(1, "Bob"),
        };
        assert_eq!(in_range.handle(true), Some(&*format!("{AWARE_PREFIX}new")));
        assert_eq!(in_range.handle(false), Some("bt"));
    }

    fn card(n: u8, name: &str) -> Card {
        Card {
            peer_id: PeerId([n; 32]),
            name: name.into(),
            platform: "android".into(),
            avatar: Some("2:🦊".into()),
        }
    }

    #[test]
    fn cards_requests_and_answers_round_trip() {
        let c = card(7, "Pixel 8");
        assert_eq!(Card::decode(&c.encode()), Some(c));
        // A name with the separator in it cannot add fields.
        let odd = card(7, "a\u{1}b");
        assert_eq!(Card::decode(&odd.encode()).unwrap().name, "a b");
        assert_eq!(Card::decode(b"something else"), None);

        let (_, key) = fresh_key().unwrap();
        for (need_direct, aware, hosts, hosting) in [
            (false, false, false, false),
            (true, false, true, false),
            (true, true, false, false),
            (true, true, true, false),
            (true, false, true, true),
        ] {
            let r = Request {
                from: PeerId([3; 32]),
                need_direct,
                aware,
                hosts,
                hosting,
                key,
            };
            assert_eq!(r.encode().len(), 69);
            assert_eq!(Request::decode(&r.encode()), Some(r));
        }
        assert_eq!(Request::decode(b"DXH2"), None);
    }

    /// A device that cannot host asks the requester to; the requester's
    /// offer, with a real invitation (its network and internet address),
    /// fits a GATT value, opens only with the key asked for, and is not
    /// whole before its last byte.
    #[test]
    fn offers_go_back_to_the_device_that_asked_for_one() {
        use dexdrop_core::invitation::{Band, DirectHint, Invitation, RemoteHint};
        let (secret, key) = fresh_key().unwrap();
        let answer = host_for_me(&key);
        assert_eq!(wants_host(&answer), Some(key));
        assert_eq!(wants_host("DEXDROP1:ABC"), None);

        let sender = dexdrop_core::Identity::generate().unwrap();
        let invitation = fit(Invitation {
            peer_id: sender.peer_id(),
            name: "W".repeat(48),
            addrs: (1..=4)
                .map(|i| format!("[2001:db8::{i}]:53318").parse().unwrap())
                .collect(),
            token: [7; 16],
            expires: 1_900_000_000,
            remote: Some(RemoteHint {
                key: sender.ed25519_key().unwrap(),
                relay: Some("https://euw1-1.relay.n0.iroh-canary.iroh.link./".into()),
            }),
            direct: Some(DirectHint {
                ssid: "DIRECT-K7-DexDrop".into(),
                passphrase: "QX9MK7P2RT4VQX9M".into(),
                band: Band::Ghz5,
                host: "192.168.49.1:53318".parse().unwrap(),
            }),
            for_browser: true,
        });
        // The name went first, then addresses; the network and the
        // internet address stay.
        let kept = Invitation::decode(&invitation, 0).unwrap();
        assert_eq!(kept.name, "");
        assert!(kept.direct.is_some() && kept.remote.is_some());
        let request = Request {
            from: PeerId([2; 32]),
            need_direct: false,
            aware: false,
            hosts: false,
            hosting: false,
            key,
        };
        let sealed = seal_answer(&sender, &request, &Ok(invitation.clone()));
        let bytes = offer(&sender.peer_id(), &sealed);
        assert!(bytes.len() <= 512, "{} bytes", bytes.len());
        assert!(is_whole(&bytes));
        assert!(!is_whole(&bytes[..bytes.len() - 1]));
        let (from, inner) = read_offer(&bytes).unwrap();
        assert_eq!(from, sender.peer_id().0[..8]);
        assert_eq!(
            open_answer(secret, &key, Some(sender.peer_id()), inner).unwrap(),
            invitation
        );
        assert_eq!(open_answer_refusal(&refusal("No.")), "No.");
    }

    /// The answer opens for the requester, from the device it expects;
    /// another device's answer, a changed byte or another requester's key
    /// do not; a refusal says why; a full invitation fits a GATT value.
    #[test]
    fn handover_answers_are_sealed_signed_and_small() {
        let device = dexdrop_core::Identity::generate().unwrap();
        let other = dexdrop_core::Identity::generate().unwrap();
        let invitation = format!("DEXDROP1:{}", "A".repeat(300));
        let ask = |identity: &dexdrop_core::Identity| {
            let (secret, key) = fresh_key().unwrap();
            let request = Request {
                from: PeerId([1; 32]),
                need_direct: false,
                aware: false,
                hosts: false,
                hosting: false,
                key,
            };
            let answer = seal_answer(identity, &request, &Ok(invitation.clone()));
            (secret, key, answer)
        };

        let (secret, key, answer) = ask(&device);
        assert!(answer.len() <= 512, "{} bytes", answer.len());
        assert_eq!(
            open_answer(secret, &key, Some(device.peer_id()), &answer).unwrap(),
            invitation
        );
        // Nothing of the invitation shows in what travels.
        assert!(!answer.windows(9).any(|w| w == b"DEXDROP1:"));

        // Another device answering in its place.
        let (secret, key, answer) = ask(&other);
        assert!(open_answer(secret, &key, Some(device.peer_id()), &answer).is_err());

        // A byte changed on the way.
        let (secret, key, mut answer) = ask(&device);
        let last = answer.len() - 1;
        answer[last] ^= 1;
        assert!(open_answer(secret, &key, Some(device.peer_id()), &answer).is_err());

        // Sealed to someone else's key.
        let (_, _, answer) = ask(&device);
        let (secret, key) = fresh_key().unwrap();
        assert!(open_answer(secret, &key, Some(device.peer_id()), &answer).is_err());

        let (secret, key) = fresh_key().unwrap();
        let request = Request {
            from: PeerId([1; 32]),
            need_direct: false,
            aware: false,
            hosts: false,
            hosting: false,
            key,
        };
        let refused = seal_answer(&device, &request, &Err("The device is hidden.".into()));
        assert_eq!(
            open_answer(secret, &key, Some(device.peer_id()), &refused),
            Err("The device is hidden.".into())
        );
    }

    #[test]
    fn loopback_radios_see_each_other_and_exchange() {
        let room = "loopback_radios_see_each_other_and_exchange";
        let (a, b) = (Loopback::in_room(room), Loopback::in_room(room));
        // Another room's radio is never seen.
        let elsewhere = Loopback::in_room("elsewhere");
        elsewhere.start(&card(9, "C")).unwrap();
        a.start(&card(1, "A")).unwrap();
        // B is off: A sees nothing of it.
        assert!(
            a.poll()
                .iter()
                .all(|e| !matches!(e, RadioEvent::Seen { card, .. } if card.name == "B"))
        );
        b.start(&card(2, "B")).unwrap();
        let seen = a.poll();
        assert!(
            seen.iter()
                .all(|e| !matches!(e, RadioEvent::Seen { card, .. } if card.name == "C"))
        );
        let handle = seen
            .iter()
            .find_map(|e| match e {
                RadioEvent::Seen { handle, card } if card.name == "B" => Some(handle.clone()),
                _ => None,
            })
            .expect("A sees B");

        // B answers A's request from another thread, as its engine would.
        let answering = {
            let b = b.clone();
            std::thread::spawn(move || {
                for _ in 0..200 {
                    for event in b.poll() {
                        if let RadioEvent::Request { id, request, .. } = event {
                            assert_eq!(request, b"hello");
                            b.respond(id, b"invitation");
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                panic!("no request reached B");
            })
        };
        assert_eq!(a.exchange(&handle, b"hello").unwrap(), b"invitation");
        answering.join().unwrap();

        b.stop();
        assert!(
            a.poll()
                .iter()
                .any(|e| matches!(e, RadioEvent::Lost { handle: h } if *h == handle))
        );
        assert!(a.exchange(&handle, b"hello").is_err());
    }

    #[test]
    fn android_lines_read_every_kind_and_place_readings_in_time() {
        let card = card(7, "Pixel");
        let text = format!(
            "seen\u{1}AA:BB\u{1}{}\nlost\u{1}CC:DD\nreq\u{1}3\u{1}AA:BB\u{1}0a0b\n\
             rssi\u{1}AA:BB\u{1}-42\u{1}9900\non\nbogus\nnow\u{1}10000\n",
            dexdrop_core::hex(&card.encode())
        );
        let events = android_lines(&text, |kind, f, here, there| match (kind, f) {
            ("rssi", [handle, dbm, at]) => Some(RadioEvent::Heard {
                handle: (*handle).to_owned(),
                at_ms: place(here, there?, at.parse().ok()?),
                sample: Sample::Rssi(dbm.parse().ok()?),
            }),
            _ => None,
        });
        assert_eq!(events.len(), 5, "{events:?}");
        assert_eq!(
            events[0],
            RadioEvent::Seen {
                handle: "AA:BB".into(),
                card
            }
        );
        assert_eq!(
            events[2],
            RadioEvent::Request {
                id: 3,
                from: "AA:BB".into(),
                request: vec![10, 11]
            }
        );
        assert!(matches!(
            events[3],
            RadioEvent::Heard {
                sample: Sample::Rssi(-42),
                ..
            }
        ));
        assert_eq!(events[4], RadioEvent::Switched { on: true });
        // Taken 100 ms before the poll: 100 ms before now here.
        assert_eq!(place(5_000, 10_000, 9_900), 4_900);
    }

    #[test]
    fn cards_fit_wifi_aware_without_losing_the_peer_id() {
        let long = Card {
            peer_id: PeerId([9; 32]),
            name: "Ü".repeat(64),
            platform: "android".into(),
            avatar: Some("2:🦊".into()),
        };
        let bytes = fit_card(&long, AWARE_CARD);
        assert!(bytes.len() <= AWARE_CARD, "{}", bytes.len());
        let read = Card::decode(&bytes).unwrap();
        assert_eq!(read.peer_id, long.peer_id);
        assert!(read.name.starts_with("ÜÜÜ"));
        let short = card(1, "Pixel");
        assert_eq!(fit_card(&short, AWARE_CARD), short.encode());
    }

    /// Bluetooth that cannot start beside Aware that can: the two still
    /// start as one, and the status line says which of them runs.
    #[test]
    fn multi_says_which_radio_runs() {
        let room = "multi_says_which_radio_runs";
        let bluetooth = Loopback::in_room(room);
        bluetooth.refuse_to_start(Some("Bluetooth is off."));
        let multi = Multi::new(vec![
            Arc::new(bluetooth.clone()),
            Arc::new(Loopback::aware(room)),
        ]);
        assert_eq!(
            multi.status(),
            Some("loopback=stopped seen=0 [stopped]; loopback=stopped seen=0 [stopped]".into())
        );
        multi.start(&card(1, "Pixel")).unwrap();
        assert_eq!(
            multi.status(),
            Some("loopback=stopped seen=0 [not started]; loopback=started seen=0 [started]".into())
        );
        assert_eq!(Multi::new(Vec::new()).status(), None);
    }

    /// A radio the test switches on and off, as the user does in the
    /// system's settings.
    #[derive(Debug, Default)]
    struct Switchable {
        off: std::sync::atomic::AtomicBool,
        said: Mutex<Vec<RadioEvent>>,
    }

    impl Switchable {
        fn switch(&self, on: bool) {
            self.off.store(!on, std::sync::atomic::Ordering::SeqCst);
            lock(&self.said).push(RadioEvent::Switched { on });
        }
    }

    impl Radio for Switchable {
        fn start(&self, _: &Card) -> Result<(), String> {
            if self.off.load(std::sync::atomic::Ordering::SeqCst) {
                Err("Off.".into())
            } else {
                Ok(())
            }
        }
        fn stop(&self) {}
        fn poll(&self) -> Vec<RadioEvent> {
            std::mem::take(&mut *lock(&self.said))
        }
        fn respond(&self, _: u64, _: &[u8]) {}
        fn exchange(&self, _: &str, _: &[u8]) -> Result<Vec<u8>, String> {
            Err("Off.".into())
        }
    }

    /// Each radio's own switch stays inside; the engine hears when the
    /// last one turns off and when one is on again (a phone with both
    /// off said "looking").
    #[test]
    fn multi_says_when_all_its_radios_are_off() {
        let bluetooth = Arc::new(Switchable::default());
        let aware = Arc::new(Switchable::default());
        let multi = Multi::new(vec![bluetooth.clone(), aware.clone()]);
        multi.start(&card(1, "Pixel")).unwrap();
        assert_eq!(multi.poll(), Vec::new());

        bluetooth.switch(false);
        assert_eq!(multi.poll(), Vec::new(), "Wi-Fi Aware still looks");
        aware.switch(false);
        assert_eq!(multi.poll(), vec![RadioEvent::Switched { on: false }]);
        assert_eq!(multi.poll(), Vec::new(), "said once");

        bluetooth.switch(true);
        assert_eq!(multi.poll(), vec![RadioEvent::Switched { on: true }]);

        // Stopped (hidden): nothing to say until started again.
        multi.stop();
        bluetooth.switch(false);
        assert_eq!(multi.poll(), Vec::new());
    }

    /// Bluetooth and Wi-Fi Aware as one radio: each device is seen on
    /// each, a handover goes over the radio whose handle it is, and the
    /// answer to a request goes back over the radio it came on.
    #[test]
    fn multi_radios_route_handovers_and_answers() {
        let room = "multi_radios_route_handovers_and_answers";
        let mine = Multi::new(vec![
            Arc::new(Loopback::in_room(room)),
            Arc::new(Loopback::aware(room)),
        ]);
        let theirs = Multi::new(vec![
            Arc::new(Loopback::in_room(room)),
            Arc::new(Loopback::aware(room)),
        ]);
        mine.start(&card(1, "A")).unwrap();
        theirs.start(&card(2, "B")).unwrap();
        let seen: Vec<String> = mine
            .poll()
            .into_iter()
            .filter_map(|e| match e {
                RadioEvent::Seen { handle, card } if card.name == "B" => Some(handle),
                _ => None,
            })
            .collect();
        assert_eq!(seen.len(), 2, "{seen:?}");
        let aware = seen.iter().find(|h| is_aware(h)).unwrap().clone();
        let range = InRange {
            handles: seen.clone(),
            card: card(2, "B"),
        };
        assert!(range.bluetooth() && range.aware());
        assert_eq!(range.handle(true), Some(aware.as_str()));
        assert!(!is_aware(range.handle(false).unwrap()));
        let asking = std::thread::spawn(move || mine.exchange(&aware, b"hello"));
        let id = loop {
            if let Some(id) = theirs.poll().into_iter().find_map(|e| match e {
                RadioEvent::Request { id, request, .. } if request == b"hello" => Some(id),
                _ => None,
            }) {
                break id;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(id % 2, 1, "numbered as the Aware radio's");
        theirs.respond(id, b"hi");
        assert_eq!(asking.join().unwrap().unwrap(), b"hi");
    }
}
