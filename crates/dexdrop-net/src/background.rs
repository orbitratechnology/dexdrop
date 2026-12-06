//! What DexDrop shows outside the app, and what its buttons do
//! (docs/BACKGROUND.md, ADR-017). On Android it runs beside the engine,
//! whether or not the app's screen is open:
//!
//! - **The service's notification** ([`ServiceView`]): the transfers moving
//!   or paused, their progress, and *Pause* or *Resume* and *Stop*. With
//!   none, and [`Settings::background`] on, *Ready to receive* and *Turn
//!   off*, the service keeping DexDrop reachable while it is closed.
//!   Without either, no service.
//! - **A request** ([`RequestView`]): who wants to send what, with the
//!   verification number, *Accept* and *Decline*. Shown only while the
//!   app is not in front (its own sheet asks then).
//! - **A transfer over** ([`Finished`]): received, sent, or why not. Also
//!   only while the app is not in front.
//!
//! [`Model`] is the whole of it, from the engine's events, and is tested
//! here; on Android [`attach`] runs it against the Java side
//! (`android/dev/dexdrop/TransferService.java`), and turns the buttons
//! pressed back into commands.
//!
//! [`Settings::background`]: dexdrop_core::store::Settings::background

use std::collections::{BTreeMap, BTreeSet};

use dexdrop_core::{
    api::{Command, Event, IncomingRequest, TransferSnapshot, TransferState},
    format,
    naming::ConflictPolicy,
    protocol::TransferId,
    store::Direction,
};

/// A button of a notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Pause,
    Resume,
    Stop,
    /// Stop staying reachable while closed.
    TurnOff,
}

impl Action {
    /// The word the Java side sends back.
    pub fn name(self) -> &'static str {
        match self {
            Action::Pause => "pause",
            Action::Resume => "resume",
            Action::Stop => "stop",
            Action::TurnOff => "turn-off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Pause => "Pause",
            Action::Resume => "Resume",
            Action::Stop => "Stop",
            Action::TurnOff => "Turn off",
        }
    }
}

/// The service's notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceView {
    pub title: String,
    pub text: String,
    /// Whole percent done; `None` while not known, or with nothing moving.
    pub percent: Option<u8>,
    /// Something is being sent (the status bar's arrow points up).
    pub upload: bool,
    /// Files are moving, or about to (connecting): the service is a data
    /// transfer too (Android's `dataSync`, with Wi-Fi locks), not only
    /// reachable. Not while transfers wait for a device or a retry: the
    /// locks would keep the Wi-Fi awake for nothing, and Android caps a
    /// data transfer's day.
    pub moving: bool,
    pub actions: Vec<Action>,
}

impl ServiceView {
    /// Transfers are on their way (not only *Ready to receive*).
    pub fn transfers(&self) -> bool {
        self.actions != [Action::TurnOff]
    }
}

/// A request waiting for an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestView {
    pub id: TransferId,
    pub title: String,
    pub text: String,
}

/// A transfer that ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub id: TransferId,
    pub title: String,
    pub text: String,
    /// It went well.
    pub success: bool,
}

/// What changes outside the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Post {
    /// The service's notification, or no service.
    Service(Option<ServiceView>),
    Request(RequestView),
    RequestGone(TransferId),
    Finished(Finished),
}

/// Transfers on their way: going, or paused to be resumed.
fn present(state: &TransferState) -> bool {
    matches!(
        state,
        TransferState::Preparing
            | TransferState::Connecting
            | TransferState::Waiting
            | TransferState::Transferring
            | TransferState::Paused { .. }
            | TransferState::Interrupted { retrying: true, .. }
    )
}

fn paused(state: &TransferState) -> bool {
    matches!(state, TransferState::Paused { .. })
}

/// The transfer ids in hexadecimal, as the Java side carries them.
pub fn hex_id(id: &TransferId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_id(hex: &str) -> Option<TransferId> {
    let hex = hex.trim();
    if hex.len() != 32 {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(id)
}

/// What shows outside the app, from the engine's events.
#[derive(Debug, Default)]
pub struct Model {
    transfers: BTreeMap<TransferId, TransferSnapshot>,
    requests: BTreeSet<TransferId>,
    stay: bool,
    name: String,
    visible: bool,
    shown: Option<Option<ServiceView>>,
}

impl Model {
    /// What `event` changes outside the app.
    pub fn apply(&mut self, event: &Event) -> Vec<Post> {
        let mut posts = Vec::new();
        match event {
            Event::Settings(s) => self.stay = s.background,
            Event::Status(s) => {
                self.name = s.device_name.clone();
                self.visible = s.visible;
            }
            Event::Transfer(t) => {
                // The driver listens from the engine's start, so a
                // transfer first seen finished (a small one, accepted
                // without asking, over before its first progress) ended
                // now: it is told too.
                let before = self.transfers.insert(t.id, t.clone());
                let was_over = before.as_ref().is_some_and(|b| b.state.is_finished());
                if t.state.is_finished() && !was_over {
                    posts.extend(finished(t));
                }
            }
            Event::TransferRemoved(id) => {
                self.transfers.remove(id);
            }
            Event::Request(r) => {
                if self.requests.insert(r.id) {
                    posts.push(Post::Request(request(r)));
                }
            }
            Event::RequestClosed(id) => {
                if self.requests.remove(id) {
                    posts.push(Post::RequestGone(*id));
                }
            }
            _ => return posts,
        }
        let view = self.service();
        if self.shown.as_ref() != Some(&view) {
            self.shown = Some(view.clone());
            posts.push(Post::Service(view));
        }
        posts
    }

    /// The service's notification now, or no service.
    pub fn service(&self) -> Option<ServiceView> {
        let active: Vec<&TransferSnapshot> = self
            .transfers
            .values()
            .filter(|t| present(&t.state))
            .collect();
        if active.is_empty() {
            return self.stay.then(|| ServiceView {
                title: "Ready to receive".into(),
                text: if self.visible && !self.name.is_empty() {
                    format!("Nearby devices see “{}”", self.name)
                } else {
                    "Others can send to you with your code".into()
                },
                percent: None,
                upload: false,
                moving: false,
                actions: vec![Action::TurnOff],
            });
        }
        let upload = active.iter().any(|t| t.direction == Direction::Outgoing);
        let download = active.iter().any(|t| t.direction == Direction::Incoming);
        let title = match active.as_slice() {
            [one] if upload => format!("Sending {} to {}", one.label, one.peer_name),
            [one] => format!("Receiving {} from {}", one.label, one.peer_name),
            many if upload && download => format!("{} transfers", many.len()),
            many if upload => format!("Sending to {} devices", many.len()),
            many => format!("Receiving {} transfers", many.len()),
        };
        let all_paused = active.iter().all(|t| paused(&t.state));
        let total: u64 = active.iter().map(|t| t.total_bytes).sum();
        let done: u64 = active.iter().map(|t| t.bytes_done.min(t.total_bytes)).sum();
        let percent = (total > 0).then(|| (done as f64 / total as f64 * 100.0).floor() as u8);
        let progress = match percent {
            Some(p) => format!("{p}% · {} of {}", format::bytes(done), format::bytes(total)),
            None => "Getting ready…".to_owned(),
        };
        Some(ServiceView {
            title,
            text: if all_paused {
                format!("Paused · {progress}")
            } else {
                progress
            },
            percent,
            upload,
            moving: active.iter().any(|t| {
                matches!(
                    t.state,
                    TransferState::Connecting | TransferState::Transferring
                )
            }),
            actions: if all_paused {
                vec![Action::Resume, Action::Stop]
            } else {
                vec![Action::Pause, Action::Stop]
            },
        })
    }

    /// The commands a button pressed outside the app stands for: `action`
    /// with its `arg` (a request's id for *Accept* and *Decline*).
    pub fn commands(&self, action: &str, arg: &str) -> Vec<Command> {
        let ids = |keep: fn(&TransferState) -> bool| -> Vec<TransferId> {
            self.transfers
                .values()
                .filter(|t| keep(&t.state))
                .map(|t| t.id)
                .collect()
        };
        match action {
            "pause" => ids(|s| present(s) && !paused(s))
                .into_iter()
                .map(Command::Pause)
                .collect(),
            "resume" => ids(paused).into_iter().map(Command::Resume).collect(),
            "stop" => ids(present).into_iter().map(Command::Cancel).collect(),
            "turn-off" => vec![Command::SetBackground(false)],
            "accept" | "decline" => parse_id(arg)
                .map(|id| Command::Respond {
                    id,
                    accept: action == "accept",
                    trust: false,
                    conflict: ConflictPolicy::KeepBoth,
                })
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }
}

fn request(r: &IncomingRequest) -> RequestView {
    let what = format::item_count(r.files, r.folders);
    RequestView {
        id: r.id,
        title: format!("{} wants to send {}", r.peer_name, r.label),
        text: format!(
            "{what} · {} · Check the number: {}",
            format::bytes(r.total_bytes),
            r.sas
        ),
    }
}

fn finished(t: &TransferSnapshot) -> Option<Post> {
    let incoming = t.direction == Direction::Incoming;
    let (title, text, success) = match &t.state {
        TransferState::Completed => (
            if incoming {
                format!("Received {}", t.label)
            } else {
                format!("Sent {}", t.label)
            },
            if incoming {
                format!("From {}", t.peer_name)
            } else {
                format!("To {}", t.peer_name)
            },
            true,
        ),
        TransferState::CompletedWithIssues => (
            if incoming {
                format!("Received {}, with problems", t.label)
            } else {
                format!("Sent {}, with problems", t.label)
            },
            format!(
                "{} could not be copied. Open DexDrop to see which.",
                t.files_failed
            ),
            false,
        ),
        TransferState::Declined(_) => (
            format!("{} declined {}", t.peer_name, t.label),
            "Nothing was sent.".into(),
            false,
        ),
        TransferState::Failed(why) => (
            if incoming {
                format!("Could not receive {}", t.label)
            } else {
                format!("Could not send {}", t.label)
            },
            why.clone(),
            false,
        ),
        // Stopped by someone: no news to tell.
        _ => return None,
    };
    Some(Post::Finished(Finished {
        id: t.id,
        title,
        text,
        success,
    }))
}

/// Android: runs the model beside the engine (its events from `hub`), and
/// turns notification buttons into commands for `handle`.
#[cfg(target_os = "android")]
pub fn attach(hub: &crate::hub::Hub, handle: crate::EngineHandle) {
    crate::android_service::run(hub, handle);
}

/// iOS: keeps DexDrop running while transfers move, after the user leaves
/// it (`crate::ios_background`).
#[cfg(target_os = "ios")]
pub fn attach(hub: &crate::hub::Hub, handle: crate::EngineHandle) {
    crate::ios_background::run(hub, handle);
}

/// Elsewhere the app shows what is moving itself.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn attach(_hub: &crate::hub::Hub, _handle: crate::EngineHandle) {}

/// Whether the system keeps DexDrop's transfers going after it leaves the
/// screen, so the app need not ask the user to come back: Android's
/// service always does; iOS's continued task once it was granted.
pub fn covered() -> bool {
    #[cfg(target_os = "ios")]
    {
        crate::ios_background::covered()
    }
    #[cfg(target_os = "android")]
    {
        true
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dexdrop_core::{PeerId, api::Status, store::Settings};

    fn transfer(id: u8, direction: Direction, state: TransferState) -> TransferSnapshot {
        let mut t = crate::engine::blank_snapshot([id; 16], direction);
        t.label = "talk.pdf".into();
        t.peer_name = "Pixel".into();
        t.total_bytes = 1000;
        t.bytes_done = 400;
        t.state = state;
        t
    }

    fn settings(background: bool) -> Event {
        Event::Settings(Settings {
            background,
            ..Settings::default()
        })
    }

    /// Commands compared as they print (they have no equality).
    fn same(got: Vec<Command>, want: Vec<Command>) {
        assert_eq!(format!("{got:?}"), format!("{want:?}"));
    }

    fn services(posts: &[Post]) -> Vec<Option<ServiceView>> {
        posts
            .iter()
            .filter_map(|p| match p {
                Post::Service(v) => Some(v.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ready_to_receive_while_staying_reachable() {
        let mut model = Model::default();
        assert_eq!(services(&model.apply(&settings(false))), vec![None]);
        let posts = model.apply(&settings(true));
        let view = services(&posts)[0].clone().unwrap();
        assert_eq!(view.title, "Ready to receive");
        assert_eq!(view.actions, vec![Action::TurnOff]);
        assert!(!view.moving);
        assert!(
            !view.transfers(),
            "ready is not a transfer (iOS ends its task)"
        );
        // Its name, once known.
        let mut status = Status {
            peer_id: PeerId([1; 32]),
            fingerprint: String::new(),
            device_name: "Ada's Pixel".into(),
            platform: "android".into(),
            port: 1,
            addrs: Vec::new(),
            visible: true,
            discovery: dexdrop_core::api::DiscoveryStatus::Active,
            internet: false,
            avatar: None,
            direct: Default::default(),
            direct_join: false,
        };
        let view = services(&model.apply(&Event::Status(status.clone())))[0]
            .clone()
            .unwrap();
        assert_eq!(view.text, "Nearby devices see “Ada's Pixel”");
        status.visible = false;
        let view = services(&model.apply(&Event::Status(status)))[0]
            .clone()
            .unwrap();
        assert!(view.text.contains("code"));
        // Nothing changed: nothing posted.
        assert!(model.apply(&settings(true)).is_empty());
    }

    #[test]
    fn progress_with_pause_and_stop_then_the_end() {
        let mut model = Model::default();
        model.apply(&settings(false));
        let posts = model.apply(&Event::Transfer(transfer(
            1,
            Direction::Outgoing,
            TransferState::Transferring,
        )));
        let view = services(&posts)[0].clone().unwrap();
        assert_eq!(view.title, "Sending talk.pdf to Pixel");
        assert_eq!(view.percent, Some(40));
        assert!(view.text.starts_with("40% · "));
        assert!(view.moving && view.upload);
        assert_eq!(view.actions, vec![Action::Pause, Action::Stop]);
        assert!(view.transfers());
        same(model.commands("pause", ""), vec![Command::Pause([1; 16])]);
        same(model.commands("stop", ""), vec![Command::Cancel([1; 16])]);

        // Paused: Resume, and the service no longer moves data.
        let paused = TransferState::Paused { by_peer: false };
        let view =
            services(&model.apply(&Event::Transfer(transfer(1, Direction::Outgoing, paused))))[0]
                .clone()
                .unwrap();
        assert!(view.text.starts_with("Paused · 40%"));
        assert_eq!(view.actions, vec![Action::Resume, Action::Stop]);
        assert!(!view.moving);
        same(model.commands("resume", ""), vec![Command::Resume([1; 16])]);

        // Waiting to retry: still shown, its Wi-Fi let go.
        let retrying = TransferState::Interrupted {
            reason: "The other device left.".into(),
            retrying: true,
        };
        let view =
            services(&model.apply(&Event::Transfer(transfer(1, Direction::Outgoing, retrying))))[0]
                .clone()
                .unwrap();
        assert!(!view.moving);
        assert!(view.transfers());
        model.apply(&Event::Transfer(transfer(
            1,
            Direction::Outgoing,
            TransferState::Waiting,
        )));
        assert!(!model.service().unwrap().moving);

        // Over: said once, and no service left (not staying reachable).
        let posts = model.apply(&Event::Transfer(transfer(
            1,
            Direction::Outgoing,
            TransferState::Completed,
        )));
        assert!(posts.contains(&Post::Finished(Finished {
            id: [1; 16],
            title: "Sent talk.pdf".into(),
            text: "To Pixel".into(),
            success: true,
        })));
        assert_eq!(services(&posts), vec![None]);
        let again = model.apply(&Event::Transfer(transfer(
            1,
            Direction::Outgoing,
            TransferState::Completed,
        )));
        assert!(!again.iter().any(|p| matches!(p, Post::Finished(_))));
    }

    /// A transfer over before the driver saw it move (small, accepted
    /// without asking) is told all the same, once.
    #[test]
    fn a_transfer_first_seen_finished_is_told() {
        let mut model = Model::default();
        let done = Event::Transfer(transfer(4, Direction::Incoming, TransferState::Completed));
        let posts = model.apply(&done);
        assert!(posts.iter().any(|p| matches!(
            p,
            Post::Finished(f) if f.title == "Received talk.pdf" && f.text == "From Pixel"
        )));
        assert!(
            !model
                .apply(&done)
                .iter()
                .any(|p| matches!(p, Post::Finished(_)))
        );
    }

    #[test]
    fn several_transfers_and_failures_say_what_happened() {
        let mut model = Model::default();
        model.apply(&Event::Transfer(transfer(
            1,
            Direction::Incoming,
            TransferState::Transferring,
        )));
        let posts = model.apply(&Event::Transfer(transfer(
            2,
            Direction::Incoming,
            TransferState::Connecting,
        )));
        let view = services(&posts)[0].clone().unwrap();
        assert_eq!(view.title, "Receiving 2 transfers");
        assert_eq!(view.percent, Some(40));
        let posts = model.apply(&Event::Transfer(transfer(
            2,
            Direction::Incoming,
            TransferState::Failed("The other device left.".into()),
        )));
        assert!(posts.iter().any(|p| matches!(
            p,
            Post::Finished(f) if f.title == "Could not receive talk.pdf" && !f.success
        )));
        // Cancelled by the user: nothing to tell.
        let posts = model.apply(&Event::Transfer(transfer(
            1,
            Direction::Incoming,
            TransferState::Cancelled { by_peer: false },
        )));
        assert!(!posts.iter().any(|p| matches!(p, Post::Finished(_))));
    }

    #[test]
    fn requests_come_and_go_and_their_buttons_answer() {
        let mut model = Model::default();
        let request = IncomingRequest {
            id: [7; 16],
            peer_id: PeerId([2; 32]),
            peer_name: "Pixel".into(),
            peer_platform: "android".into(),
            fingerprint: String::new(),
            sas: "123 456".into(),
            label: "Holiday".into(),
            files: 3,
            folders: 1,
            total_bytes: 2_000_000,
            sample: Vec::new(),
            items: Vec::new(),
            more: 0,
            trusted: false,
            via_invitation: false,
            destination: std::path::PathBuf::new(),
            free_space: None,
            route: dexdrop_core::api::Route::Nearby,
            peer_avatar: None,
        };
        let posts = model.apply(&Event::Request(request.clone()));
        let Some(Post::Request(view)) = posts.first() else {
            panic!("no request posted: {posts:?}");
        };
        assert_eq!(view.title, "Pixel wants to send Holiday");
        assert!(view.text.contains("123 456"), "{}", view.text);
        assert!(
            model.apply(&Event::Request(request)).is_empty(),
            "posted twice"
        );
        let id = hex_id(&[7; 16]);
        same(
            model.commands("accept", &id),
            vec![Command::Respond {
                id: [7; 16],
                accept: true,
                trust: false,
                conflict: ConflictPolicy::KeepBoth,
            }],
        );
        assert!(matches!(
            model.commands("decline", &id)[..],
            [Command::Respond { accept: false, .. }]
        ));
        assert!(model.commands("accept", "zz").is_empty());
        assert_eq!(
            model.apply(&Event::RequestClosed([7; 16])),
            vec![Post::RequestGone([7; 16])]
        );
        same(
            model.commands("turn-off", ""),
            vec![Command::SetBackground(false)],
        );
        assert!(model.commands("unknown", "").is_empty());
    }
}
