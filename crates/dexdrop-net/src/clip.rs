//! Universal Clipboard on the wire (docs/ARCHITECTURE.md ADR-024): items
//! copied here go to each trusted device over DexDrop's own authenticated
//! connection (mutual TLS, on the network in common or over the internet),
//! and items copied there come in the same way.
//!
//! - **The best way there, in order** (ADR-024):
//!   1. **The network in common** (Wi-Fi or Ethernet), where discovery
//!      lists the device: the fastest and cheapest, for any size, over one
//!      connection kept a while ([`IDLE`]) for the next copy.
//!   2. **Bluetooth**, for a short text ([`BLE_MAX`]) when the device is in
//!      Bluetooth range and on no network in common: sealed to a single-use
//!      key and signed by both devices ([`seal_ble`]), no network to bring
//!      up for a few hundred bytes.
//!   3. **The internet** (direct, or through the relay), when both have it.
//!
//!   Never a direct link (Wi-Fi Direct or Aware) for a clipboard: bringing
//!   one up takes seconds and may ask the user. An item no way reaches
//!   waits, and goes when the device is back in sight (Wi-Fi or
//!   Bluetooth) while it is fresh.
//! - **The newest wins.** An item not yet sent is replaced by a newer
//!   copy: an obsolete one is never sent.
//! - **Resilient.** A kept connection that broke is made again at once;
//!   a device no way reaches is tried again with a growing wait, until the
//!   item is older than Settings let it wait
//!   (`ClipboardSettings::expire_secs`).
//! - **Checked on arrival.** The engine decides what an item that came in
//!   becomes ([`ClipArrived`]): the device must be trusted and turned on,
//!   the kind and size allowed, the item fresh and newer than what the
//!   clipboard holds.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use dexdrop_core::{
    api::Route,
    clipboard::{ClipContent, ClipHeader, ClipOutcome, HARD_MAX_BYTES},
    identity::PeerId,
    protocol::{Hello, Message, clean_name},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

use crate::{
    engine::{Ctx, Internal, lock},
    session::SessionError,
    tls,
    wire::{self, WireError},
};

/// How long a channel keeps its connection with nothing to send.
pub const IDLE: Duration = Duration::from_secs(90);

/// How long the receiver waits for an item's bytes, and for the next item
/// on a kept connection.
const PAYLOAD_WAIT: Duration = Duration::from_secs(60);

/// How long the sender waits for the receiver's answer.
const ACK_WAIT: Duration = Duration::from_secs(15);

/// The longest wait between attempts to reach a device.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The longest text that goes over Bluetooth (bytes of UTF-8): what fits
/// in one GATT value (512) with the seal, both signatures' parts and the
/// framing around it.
pub const BLE_MAX: usize = 288;

/// What a sealed Bluetooth item's signature covers first.
const BLE_SIGNED: &[u8] = b"dexdrop 2026 clipboard ble v1";

/// An item copied on this device, on its way to the devices.
#[derive(Clone, Debug)]
pub(crate) struct ClipItem {
    pub id: [u8; 16],
    /// When it was copied (this device's clock).
    pub copied: Instant,
    pub content: Arc<ClipContent>,
    /// What this clipboard held when it was copied (`ClipHeader::after`).
    pub after: Option<[u8; 32]>,
}

/// An item that came in, for the engine to decide on.
pub(crate) struct ClipArrived {
    pub peer_id: PeerId,
    pub peer_name: String,
    pub header: ClipHeader,
    pub content: ClipContent,
    pub answer: oneshot::Sender<ClipOutcome>,
}

/// Sends `item` on `stream` and reads the answer.
async fn send_one<S>(stream: &mut S, item: &ClipItem) -> Result<ClipOutcome, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (kind, bytes) = item.content.encode();
    let header = ClipHeader {
        item_id: item.id,
        age_ms: item.copied.elapsed().as_millis() as u64,
        kind,
        len: bytes.len() as u32,
        after: item.after,
    };
    wire::write_msg(stream, &Message::Clip(header))
        .await
        .map_err(|e| e.to_string())?;
    stream.write_all(&bytes).await.map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;
    match wire::read_msg_within(stream, ACK_WAIT).await {
        Ok(Message::ClipAck { item_id, outcome }) if item_id == item.id => Ok(outcome),
        Ok(other) => Err(format!("expected ClipAck, got {}", other.name())),
        Err(err) => Err(err.to_string()),
    }
}

/// What the engine gives a channel: an item to send, or a nudge (the
/// device came back in sight: a kept link that is down is made again now).
#[derive(Debug)]
pub(crate) enum Feed {
    Item(ClipItem),
    Wake,
}

/// How often a kept link (one of my devices, ADR-025) says it is there
/// while idle.
pub const KEEPALIVE: Duration = Duration::from_secs(25);

/// The channel to `peer`: sends the items `feed` gives, newest first, over
/// one kept connection. For a trusted device it ends once no item came for
/// [`IDLE`]; for one of my devices (`keep`) it is kept for good: connected
/// whenever the device can be reached (the network in common, else the
/// internet), pinged while idle, made again at once when it breaks and
/// when the device comes back in sight, and its state reported
/// ([`Internal::Linked`]). It ends when the engine lets go of it.
pub(crate) async fn channel(
    ctx: Arc<Ctx>,
    peer: PeerId,
    mut feed: mpsc::UnboundedReceiver<Feed>,
    keep: bool,
) {
    let mut conn: Option<crate::outgoing::Connected> = None;
    let mut pending: Option<ClipItem> = None;
    let mut failures: u32 = 0;
    let mut link = Link::new(&ctx, peer, keep);
    loop {
        link.set(conn.as_ref());
        if pending.is_none() {
            let wait = match (&conn, keep) {
                (_, false) => IDLE,
                (Some(_), true) => KEEPALIVE,
                (None, true) => backoff(failures),
            };
            let got = if wait.is_zero() {
                None
            } else {
                tokio::time::timeout(wait, feed.recv()).await.ok()
            };
            match got {
                Some(Some(Feed::Item(item))) => pending = Some(item),
                Some(Some(Feed::Wake)) => {
                    if conn.is_none() {
                        failures = 0;
                    }
                    continue;
                }
                // The engine let go of the channel.
                Some(None) => return,
                // Nothing came for a while: a trusted device's connection
                // goes; one of my devices' is pinged, or made again.
                None if !keep => return,
                None => {
                    match conn.as_mut() {
                        Some(c) => {
                            if let Err(why) = ping(&mut c.stream).await {
                                tracing::debug!("link: ping failed: {why}");
                                conn = None;
                                failures = 0;
                            }
                        }
                        None => match crate::outgoing::connect_lan(&ctx, peer).await {
                            Ok(c) => conn = linked(c, &mut failures).await,
                            Err(_) => match crate::outgoing::connect_internet(&ctx, peer).await {
                                Ok(c) => conn = linked(c, &mut failures).await,
                                Err(_) => failures += 1,
                            },
                        },
                    }
                    continue;
                }
            }
        }
        // A newer copy replaces one not yet sent.
        while let Ok(newer) = feed.try_recv() {
            if let Feed::Item(newer) = newer {
                pending = Some(newer);
            }
        }
        let Some(item) = pending.clone() else {
            continue;
        };
        let expire = Duration::from_secs(lock(&ctx.settings).clipboard.expire_secs);
        if item.copied.elapsed() > expire {
            pending = None;
            continue;
        }
        let reused = conn.is_some();
        if conn.is_none() {
            match reach(&ctx, peer, &item).await {
                Reached::Connection(c) => conn = Some(*c),
                Reached::Sent(outcome) => {
                    failures = 0;
                    pending = None;
                    delivered(&ctx, peer, &item, outcome);
                    continue;
                }
                Reached::Nothing(why) => {
                    tracing::debug!(
                        "clipboard: {} unreachable: {why}",
                        dexdrop_core::hex(&peer.0[..4])
                    );
                    failures += 1;
                    if !wait(&mut feed, &mut pending, failures).await {
                        return;
                    }
                    continue;
                }
            }
        }
        let Some(c) = conn.as_mut() else { continue };
        match send_one(&mut c.stream, &item).await {
            Ok(outcome) => {
                failures = 0;
                pending = None;
                delivered(&ctx, peer, &item, outcome);
            }
            Err(why) => {
                tracing::debug!("clipboard: send failed: {why}");
                conn = None;
                // A kept connection the other side closed meanwhile: made
                // again at once. Otherwise a growing wait.
                if !reused {
                    failures += 1;
                    if !wait(&mut feed, &mut pending, failures).await {
                        return;
                    }
                }
            }
        }
    }
}

/// The wait before trying to reach a device again: none at first, then 1,
/// 2, 4… s, to [`MAX_BACKOFF`].
fn backoff(failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    Duration::from_secs(1 << failures.min(5).saturating_sub(1)).min(MAX_BACKOFF)
}

/// A link just made: pinged at once (so the other side knows what the
/// connection is for), kept if it answers.
async fn linked(
    mut c: crate::outgoing::Connected,
    failures: &mut u32,
) -> Option<crate::outgoing::Connected> {
    match ping(&mut c.stream).await {
        Ok(()) => {
            *failures = 0;
            Some(c)
        }
        Err(why) => {
            tracing::debug!("link: first ping failed: {why}");
            *failures += 1;
            None
        }
    }
}

/// Says the link is there, and waits for the answer.
async fn ping<S>(stream: &mut S) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    wire::send(stream, &Message::Ping)
        .await
        .map_err(|e| e.to_string())?;
    match wire::read_msg_within(stream, ACK_WAIT).await {
        Ok(Message::Pong) => Ok(()),
        Ok(other) => Err(format!("expected Pong, got {}", other.name())),
        Err(err) => Err(err.to_string()),
    }
}

/// What a kept link last told the engine (only for my devices).
struct Link {
    ctx: Arc<Ctx>,
    peer: PeerId,
    keep: bool,
    told: Option<Option<Route>>,
}

impl Link {
    fn new(ctx: &Arc<Ctx>, peer: PeerId, keep: bool) -> Link {
        Link {
            ctx: ctx.clone(),
            peer,
            keep,
            told: None,
        }
    }

    /// Tells the engine how the device is connected, when that changed.
    fn set(&mut self, conn: Option<&crate::outgoing::Connected>) {
        if !self.keep {
            return;
        }
        let now = conn.map(|c| c.route());
        if self.told != Some(now) {
            self.told = Some(now);
            let _ = self.ctx.internal.send(Internal::Linked {
                peer: self.peer,
                route: now,
            });
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if self.keep && self.told.is_some_and(|r| r.is_some()) {
            let _ = self.ctx.internal.send(Internal::Linked {
                peer: self.peer,
                route: None,
            });
        }
    }
}

fn delivered(ctx: &Ctx, peer: PeerId, item: &ClipItem, outcome: ClipOutcome) {
    let _ = ctx.internal.send(Internal::ClipDelivered {
        peer,
        item_id: item.id,
        outcome,
    });
}

/// How an item reached a device, or not.
enum Reached {
    /// A connection to send it on (and keep).
    Connection(Box<crate::outgoing::Connected>),
    /// Sent another way (Bluetooth), with the device's answer.
    Sent(ClipOutcome),
    /// No way reaches the device now: why.
    Nothing(String),
}

/// The best way to `peer` for `item` (see the module's notes): the network
/// in common, Bluetooth for a short text, the internet.
async fn reach(ctx: &Arc<Ctx>, peer: PeerId, item: &ClipItem) -> Reached {
    let lan = match crate::outgoing::connect_lan(ctx, peer).await {
        Ok(c) => return Reached::Connection(Box::new(c)),
        Err(why) => why,
    };
    let ble = match send_ble(ctx, peer, item).await {
        Ok(outcome) => return Reached::Sent(outcome),
        Err(why) => why,
    };
    match crate::outgoing::connect_internet(ctx, peer).await {
        Ok(c) => Reached::Connection(Box::new(c)),
        Err(internet) => Reached::Nothing(format!("{lan}; {ble}; {internet}")),
    }
}

/// The text of `content` when it is short enough for Bluetooth (a rich
/// text goes as its plain text there).
pub(crate) fn ble_text(content: &ClipContent) -> Option<&str> {
    let text = match content {
        ClipContent::Text(text) | ClipContent::Html { text, .. } => text,
        ClipContent::Image { .. } => return None,
    };
    (!text.is_empty() && text.len() <= BLE_MAX).then_some(text.as_str())
}

/// Sends a short text to `peer` over Bluetooth when it is in range: asks
/// for a single-use key (sealed to a fresh one and signed by the device,
/// which proves it is `peer`), then writes the item sealed with it and
/// signed by this device.
async fn send_ble(ctx: &Arc<Ctx>, peer: PeerId, item: &ClipItem) -> Result<ClipOutcome, String> {
    let text = ble_text(&item.content)
        .ok_or("too long for Bluetooth")?
        .to_owned();
    let radio = ctx.radio.clone().ok_or("no Bluetooth")?;
    let handle = lock(&ctx.ble_peers)
        .get(&peer)
        .and_then(|r| r.handle(false).map(str::to_owned))
        .ok_or("not in Bluetooth range")?;
    let ctx = ctx.clone();
    let (id, copied, after) = (item.id, item.copied, item.after);
    tokio::task::spawn_blocking(move || {
        let (secret, public) = crate::ble::fresh_key().ok_or("no key")?;
        let me = ctx.identity.peer_id();
        let answer = radio.exchange(&handle, &crate::ble::clip_ask(&me, &public))?;
        let key = crate::ble::open_answer(secret, &public, Some(peer), &answer)?;
        let key: [u8; 32] = crate::ble::unhex(&key)
            .and_then(|k| k.try_into().ok())
            .ok_or("an unreadable key")?;
        let age = copied.elapsed().as_millis() as u64;
        let sealed =
            seal_ble(&ctx.identity, &key, &me, id, age, after, &text).ok_or("not sealed")?;
        let answer = radio.exchange(&handle, &crate::ble::clip_item(&me, &sealed))?;
        crate::ble::read_clip_taken(&answer).ok_or_else(|| crate::ble::open_answer_refusal(&answer))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn ble_key(key: &[u8; 32]) -> Option<ring::aead::LessSafeKey> {
    ring::aead::UnboundKey::new(&ring::aead::CHACHA20_POLY1305, key)
        .ok()
        .map(ring::aead::LessSafeKey::new)
}

/// A short text sealed for Bluetooth with the single-use `key` the device
/// gave: this device's identity key (32) and its signature (64) over the
/// key and the item, the item's ID (16), age (8, big-endian), what the
/// clipboard held when it was copied (32, zeros for nothing) and text, all
/// sealed with ChaCha20-Poly1305 (the key is used once: a zero nonce).
pub(crate) fn seal_ble(
    identity: &dexdrop_core::Identity,
    key: &[u8; 32],
    from: &PeerId,
    item_id: [u8; 16],
    age_ms: u64,
    after: Option<[u8; 32]>,
    text: &str,
) -> Option<Vec<u8>> {
    let signer =
        ring::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(identity.key_pkcs8()).ok()?;
    let id_key = ring::signature::KeyPair::public_key(&signer)
        .as_ref()
        .to_vec();
    let item = [
        item_id.as_slice(),
        &age_ms.to_be_bytes(),
        &after.unwrap_or([0; 32]),
        text.as_bytes(),
    ]
    .concat();
    let signature = signer.sign(&[BLE_SIGNED, key.as_slice(), &item].concat());
    let mut body = [id_key.as_slice(), signature.as_ref(), &item].concat();
    ble_key(key)?
        .seal_in_place_append_tag(
            ring::aead::Nonce::assume_unique_for_key([0; 12]),
            ring::aead::Aad::from([BLE_SIGNED, from.0.as_slice()].concat()),
            &mut body,
        )
        .ok()?;
    Some(body)
}

/// What [`seal_ble`] sealed, once it opens with `key` and its signature is
/// `from`'s: the item's header and its text.
pub(crate) fn open_ble(
    key: &[u8; 32],
    from: &PeerId,
    sealed: &[u8],
) -> Option<(ClipHeader, ClipContent)> {
    let mut body = sealed.to_vec();
    let plain = ble_key(key)?
        .open_in_place(
            ring::aead::Nonce::assume_unique_for_key([0; 12]),
            ring::aead::Aad::from([BLE_SIGNED, from.0.as_slice()].concat()),
            &mut body,
        )
        .ok()?;
    if plain.len() < 32 + 64 + 56 {
        return None;
    }
    let id_key: [u8; 32] = plain[..32].try_into().ok()?;
    if PeerId::from_ed25519_key(&id_key) != *from {
        return None;
    }
    let item = &plain[96..];
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, id_key)
        .verify(&[BLE_SIGNED, key.as_slice(), item].concat(), &plain[32..96])
        .ok()?;
    let text = String::from_utf8(item[56..].to_vec()).ok()?;
    let after: [u8; 32] = item[24..56].try_into().ok()?;
    let header = ClipHeader {
        item_id: item[..16].try_into().ok()?,
        age_ms: u64::from_be_bytes(item[16..24].try_into().ok()?),
        kind: dexdrop_core::clipboard::ClipKind::Text,
        len: text.len() as u32,
        after: (after != [0; 32]).then_some(after),
    };
    Some((header, ClipContent::Text(text)))
}

/// Waits before the next attempt (1, 2, 4… s, to [`MAX_BACKOFF`]), or less
/// when a newer item comes; `false` when the engine let go of the channel.
async fn wait(
    feed: &mut mpsc::UnboundedReceiver<Feed>,
    pending: &mut Option<ClipItem>,
    failures: u32,
) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(backoff(failures)) => true,
        newer = feed.recv() => match newer {
            Some(Feed::Item(item)) => {
                *pending = Some(item);
                true
            }
            Some(Feed::Wake) => true,
            None => false,
        },
    }
}

/// A device's connection that brought a clipboard item, or a kept link's
/// ping, instead of an offer: takes its items, each answered with what the
/// engine made of it, and answers its pings, until the sender lets the
/// connection go.
pub(crate) async fn serve<S>(
    ctx: Arc<Ctx>,
    mut stream: S,
    peer: tls::PeerSession,
    hello: Hello,
    first: Message,
) -> Result<(), SessionError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let name = clean_name(&hello.device_name);
    let mut message = first;
    loop {
        match message {
            Message::Ping => wire::send(&mut stream, &Message::Pong).await?,
            Message::Clip(header) => {
                if u64::from(header.len) > HARD_MAX_BYTES {
                    return Err(SessionError::Protocol("clipboard item too large".into()));
                }
                let mut bytes = vec![0u8; header.len as usize];
                tokio::time::timeout(PAYLOAD_WAIT, stream.read_exact(&mut bytes))
                    .await
                    .map_err(|_| SessionError::Wire(WireError::Timeout))?
                    .map_err(|e| SessionError::Wire(WireError::Io(e)))?;
                let outcome = match ClipContent::decode(&header.kind, bytes) {
                    None => ClipOutcome::Refused,
                    Some(content) => {
                        let (answer, outcome) = oneshot::channel();
                        let arrived = ClipArrived {
                            peer_id: peer.peer_id,
                            peer_name: name.clone(),
                            header: header.clone(),
                            content,
                            answer,
                        };
                        if ctx
                            .internal
                            .send(Internal::ClipArrived(Box::new(arrived)))
                            .is_err()
                        {
                            return Ok(());
                        }
                        outcome.await.unwrap_or(ClipOutcome::Refused)
                    }
                };
                wire::send(
                    &mut stream,
                    &Message::ClipAck {
                        item_id: header.item_id,
                        outcome,
                    },
                )
                .await?;
            }
            _ => return Ok(()),
        }
        // The next item or ping on the same connection, or the sender lets
        // it go (a kept link pings well within this).
        match wire::read_msg_within(&mut stream, IDLE + PAYLOAD_WAIT).await {
            Ok(next) => message = next,
            Err(WireError::Closed) | Err(WireError::Timeout) => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A short text sealed for Bluetooth opens with its key and sender only:
    /// not with another key, not as another device's, not altered.
    #[test]
    fn bluetooth_items_open_for_their_key_and_sender_only() {
        let dir = tempfile::tempdir().unwrap();
        let identity = dexdrop_core::Identity::load_or_create_with(
            &dir.path().join("identity"),
            dexdrop_core::keystore::KeyStorage::File,
        )
        .unwrap();
        let me = identity.peer_id();
        let key = [7u8; 32];
        let sealed = seal_ble(
            &identity,
            &key,
            &me,
            [1; 16],
            1234,
            Some([5; 32]),
            "https://example.com",
        )
        .unwrap();
        let (header, content) = open_ble(&key, &me, &sealed).unwrap();
        assert_eq!(header.item_id, [1; 16]);
        assert_eq!(header.age_ms, 1234);
        assert_eq!(header.after, Some([5; 32]));
        assert_eq!(content, ClipContent::Text("https://example.com".into()));
        assert!(open_ble(&[8; 32], &me, &sealed).is_none(), "another key");
        assert!(
            open_ble(&key, &PeerId([9; 32]), &sealed).is_none(),
            "another sender"
        );
        let mut altered = sealed.clone();
        altered[40] ^= 1;
        assert!(open_ble(&key, &me, &altered).is_none(), "altered");
        // The longest text fits in one GATT value with the framing.
        let long = "x".repeat(BLE_MAX);
        let sealed = seal_ble(&identity, &key, &me, [1; 16], 0, Some([5; 32]), &long).unwrap();
        assert!(crate::ble::clip_item(&me, &sealed).len() <= 512);
        assert!(crate::ble::is_whole(&crate::ble::clip_item(&me, &sealed)));
        assert!(ble_text(&ClipContent::Text("x".repeat(BLE_MAX + 1))).is_none());
    }
}
