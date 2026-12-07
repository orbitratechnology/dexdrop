//! An engine's events for more than one listener, and for a listener that
//! comes later (docs/BACKGROUND.md, ADR-017).
//!
//! On Android the app's screen can close while the engine runs on (a
//! transfer finishing with the app swiped away, DexDrop staying reachable):
//! the screen made again must learn where things stand, and the background
//! driver (`crate::background`) listens all along. A [`Hub`] drains the
//! engine's events on a thread of its own, keeps what describes the
//! present (the status, settings, devices, transfers, requests, the
//! invitation and code showing, trusted devices, history) and replays it
//! to each new [`Hub::subscribe`]r before passing on what comes next.
//! Notices and diagnostics are moments, not state: they are not replayed.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use dexdrop_core::api::{Event, IncomingRequest, InvitationView, TransferSnapshot};
use dexdrop_core::protocol::TransferId;
use tokio::sync::mpsc;

/// What describes the engine now: the events that rebuild it, in order.
#[derive(Default)]
struct Present {
    status: Option<Event>,
    radio: Option<Event>,
    settings: Option<Event>,
    peers: Option<Event>,
    trusted: Option<Event>,
    history: Option<Event>,
    transfers: BTreeMap<TransferId, TransferSnapshot>,
    requests: BTreeMap<TransferId, IncomingRequest>,
    invitation: Option<InvitationView>,
    code: Option<Event>,
    /// The latest clipboard item from a device (ADR-024): a screen made
    /// after it came puts it on the clipboard while it is fresh.
    clip: Option<Event>,
    /// My Devices (ADR-026): the asking's state, the question asked here,
    /// how my devices are connected.
    pairing: Option<Event>,
    pair_request: Option<Event>,
    links: Option<Event>,
    web: Option<Event>,
    stopped: bool,
}

impl Present {
    fn apply(&mut self, event: &Event) {
        match event {
            Event::Status(_) => self.status = Some(event.clone()),
            Event::Radio(_) => self.radio = Some(event.clone()),
            Event::Settings(_) => self.settings = Some(event.clone()),
            Event::Peers(_) => self.peers = Some(event.clone()),
            Event::Trusted(_) => self.trusted = Some(event.clone()),
            Event::History(_) => self.history = Some(event.clone()),
            Event::Transfer(t) => {
                self.transfers.insert(t.id, t.clone());
            }
            Event::TransferRemoved(id) => {
                self.transfers.remove(id);
            }
            Event::Request(r) => {
                self.requests.insert(r.id, r.clone());
            }
            Event::RequestClosed(id) => {
                self.requests.remove(id);
            }
            Event::Invitation(view) => self.invitation = Some(view.clone()),
            Event::Code { .. } => self.code = Some(event.clone()),
            Event::InvitationsClosed => {
                self.invitation = None;
                self.code = None;
            }
            Event::PairingUsed { code: true, .. } => self.code = None,
            Event::PairingUsed { code: false, .. } => self.invitation = None,
            Event::Stopped => self.stopped = true,
            Event::Clipboard(_) => self.clip = Some(event.clone()),
            Event::Pairing(_) => self.pairing = Some(event.clone()),
            Event::PairRequest(_) => self.pair_request = Some(event.clone()),
            Event::Links(_) => self.links = Some(event.clone()),
            Event::WebShare(_) => self.web = Some(event.clone()),
            Event::Notice { .. } | Event::Diagnostics(_) | Event::ClipboardSent { .. } => {}
        }
    }

    /// The events that bring a new listener to the present.
    fn replay(&self) -> Vec<Event> {
        let mut out: Vec<Event> = [
            &self.status,
            &self.radio,
            &self.settings,
            &self.peers,
            &self.trusted,
            &self.history,
        ]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
        out.extend(self.transfers.values().cloned().map(Event::Transfer));
        out.extend(self.requests.values().cloned().map(Event::Request));
        out.extend(self.invitation.clone().map(Event::Invitation));
        out.extend(self.code.clone());
        out.extend(self.clip.clone());
        out.extend(self.pairing.clone());
        out.extend(self.pair_request.clone());
        out.extend(self.links.clone());
        out.extend(self.web.clone());
        if self.stopped {
            out.push(Event::Stopped);
        }
        out
    }
}

#[derive(Default)]
struct Shared {
    present: Present,
    listeners: Vec<mpsc::UnboundedSender<Event>>,
}

/// An engine's events, replayed to each listener from where things stand.
#[derive(Clone, Default)]
pub struct Hub {
    shared: Arc<Mutex<Shared>>,
}

impl Hub {
    /// A hub fed by `events`, drained on a thread of its own until the
    /// engine stops.
    pub fn new(mut events: mpsc::UnboundedReceiver<Event>) -> Hub {
        let hub = Hub::default();
        let feeding = hub.clone();
        let spawned = std::thread::Builder::new()
            .name("dexdrop-events".into())
            .spawn(move || {
                while let Some(event) = events.blocking_recv() {
                    feeding.publish(event);
                }
            });
        if let Err(err) = spawned {
            tracing::warn!("events: no thread: {err}");
        }
        hub
    }

    /// Passes `event` on to every listener and keeps what it says.
    pub fn publish(&self, event: Event) {
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        shared.present.apply(&event);
        shared
            .listeners
            .retain(|listener| listener.send(event.clone()).is_ok());
    }

    /// A new listener: first the present, then every event after it.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        for event in shared.present.replay() {
            let _ = tx.send(event);
        }
        shared.listeners.push(tx);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dexdrop_core::api::{NoticeKind, TransferState};
    use dexdrop_core::store::Direction;

    fn transfer(id: u8, state: TransferState) -> TransferSnapshot {
        let mut t = crate::engine::blank_snapshot([id; 16], Direction::Outgoing);
        t.state = state;
        t
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Event>) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(event) = rx.try_recv() {
            out.push(event);
        }
        out
    }

    /// A listener that comes later learns the present: the newest of each
    /// transfer, not removed ones, and no past notices.
    #[test]
    fn a_later_listener_learns_where_things_stand() {
        let hub = Hub::default();
        let mut early = hub.subscribe();
        hub.publish(Event::Transfer(transfer(1, TransferState::Connecting)));
        hub.publish(Event::Transfer(transfer(1, TransferState::Transferring)));
        hub.publish(Event::Transfer(transfer(2, TransferState::Connecting)));
        hub.publish(Event::TransferRemoved([2; 16]));
        hub.publish(Event::Notice {
            kind: NoticeKind::Info,
            text: "hello".into(),
        });
        hub.publish(Event::Code {
            code: "K7P2QX9M".into(),
            expires: 1,
        });
        assert_eq!(drain(&mut early).len(), 6, "the early listener heard all");

        let mut late = hub.subscribe();
        let replayed = drain(&mut late);
        assert_eq!(replayed.len(), 2, "{replayed:?}");
        assert!(matches!(
            &replayed[0],
            Event::Transfer(t) if t.id == [1; 16] && t.state == TransferState::Transferring
        ));
        assert!(matches!(&replayed[1], Event::Code { .. }));

        // Both hear what comes next; a listener gone is let go.
        hub.publish(Event::InvitationsClosed);
        assert_eq!(drain(&mut early).len(), 1);
        drop(late);
        hub.publish(Event::Stopped);
        assert_eq!(drain(&mut early).len(), 1);
        assert_eq!(hub.shared.lock().unwrap().listeners.len(), 1);
        let replayed = drain(&mut hub.subscribe());
        assert!(matches!(replayed.last(), Some(Event::Stopped)));
        assert!(!replayed.iter().any(|e| matches!(e, Event::Code { .. })));
    }

    /// Fed by an engine's channel, on a thread of its own.
    #[test]
    fn a_hub_drains_its_channel() {
        let (tx, rx) = mpsc::unbounded_channel();
        let hub = Hub::new(rx);
        let mut listener = hub.subscribe();
        tx.send(Event::Transfer(transfer(3, TransferState::Preparing)))
            .unwrap();
        let got = listener.blocking_recv().unwrap();
        assert!(matches!(got, Event::Transfer(t) if t.id == [3; 16]));
    }
}
