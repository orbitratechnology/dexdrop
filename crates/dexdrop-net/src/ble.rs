//! Bluetooth Low Energy (docs/CONNECTIVITY.md 4.4, ADR-015): finding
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
//!   back a single-use invitation (what its QR code would carry). When the
//!   sender has no network in common with it and it can host, the
//!   invitation carries a direct link it starts for the transfer (ADR-011).
//!
//! The sender then dials that invitation as it dials a scanned one: the
//! network in common, the direct link, the internet. Bluetooth carries a
//! few hundred bytes, never the files.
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

/// DexDrop's GATT service.
pub const SERVICE_UUID: &str = "6f1e0a52-4c1b-4d7e-9a35-0d3a5e8b2c01";
/// Its card characteristic (read).
pub const CARD_UUID: &str = "6f1e0a52-4c1b-4d7e-9a35-0d3a5e8b2c02";
/// Its handover characteristic (write a request, read the answer).
pub const HANDOVER_UUID: &str = "6f1e0a52-4c1b-4d7e-9a35-0d3a5e8b2c03";

/// How long a handover may take: hosting a direct link takes seconds.
pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(25);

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
}

/// This platform's radio, if it has one yet (Android; the others to come).
pub fn platform() -> Option<Arc<dyn Radio>> {
    #[cfg(target_os = "android")]
    if crate::jvm::has_context() {
        return Some(Arc::new(AndroidRadio::default()));
    }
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

/// A device in Bluetooth range: its card, and the radio's way to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InRange {
    pub handle: String,
    pub card: Card,
}

/// A handover request: who asks (a claim; TLS checks it when connecting),
/// and whether it shares no network with the device, so the device hosts
/// one if it can.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub from: PeerId,
    pub need_direct: bool,
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        format!(
            "DXH1{SEP}{}{SEP}{}",
            self.from,
            if self.need_direct { "1" } else { "0" }
        )
        .into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Option<Request> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut fields = text.split(SEP);
        if fields.next()? != "DXH1" {
            return None;
        }
        Some(Request {
            from: fields.next()?.parse().ok()?,
            need_direct: fields.next()? == "1",
        })
    }
}

/// A handover's answer: an invitation's text, or why there is none.
pub fn encode_answer(answer: &Result<String, String>) -> Vec<u8> {
    match answer {
        Ok(invitation) => format!("DXI1{SEP}{invitation}"),
        Err(why) => format!("DXE1{SEP}{why}"),
    }
    .into_bytes()
}

pub fn decode_answer(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "An unreadable answer.".to_owned())?;
    match text.split_once(SEP) {
        Some(("DXI1", invitation)) => Ok(invitation.to_owned()),
        Some(("DXE1", why)) => Err(why.to_owned()),
        _ => Err("The device answered something else.".into()),
    }
}

// ---------------------------------------------------------------- loopback

/// Radios that reach each other within one process, for tests: each
/// started one sees the others' cards, and their exchanges go through
/// their engines as a radio's would.
#[derive(Clone)]
pub struct Loopback(Arc<Shared>);

struct Shared {
    handle: String,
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
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let shared = Arc::new(Shared {
            handle: format!("loopback-{n}"),
            room: room.to_owned(),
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
        lock(&self.0.state).card = Some(card.clone());
        Ok(())
    }

    fn stop(&self) {
        lock(&self.0.state).card = None;
    }

    fn poll(&self) -> Vec<RadioEvent> {
        let mut events = Vec::new();
        let now: HashMap<String, Card> = self
            .others()
            .iter()
            .filter_map(|s| Some((s.handle.clone(), lock(&s.state).card.clone()?)))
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
        let target = self
            .others()
            .into_iter()
            .find(|s| s.handle == handle && lock(&s.state).card.is_some())
            .ok_or("The device is out of Bluetooth range.")?;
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

#[cfg(test)]
mod tests {
    use super::*;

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

        let r = Request {
            from: PeerId([3; 32]),
            need_direct: true,
        };
        assert_eq!(Request::decode(&r.encode()), Some(r));
        assert_eq!(Request::decode(b"DXH1"), None);

        let ok = Ok("DEXDROP1:ABC".to_owned());
        assert_eq!(decode_answer(&encode_answer(&ok)), ok);
        let no = Err("Not visible.".to_owned());
        assert_eq!(decode_answer(&encode_answer(&no)), no);
        assert!(decode_answer(b"?").is_err());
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
}
