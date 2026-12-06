//! The engine's public contract: commands in, events and snapshots out.
//!
//! It lives in the core crate so a UI can be compiled where the engine cannot
//! run (the web preview), and is re-exported by `dexdrop-net`.

use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

use crate::{
    PeerId,
    naming::ConflictPolicy,
    protocol::TransferId,
    store::{Direction, HistoryEntry, Settings, TrustedPeer},
};

/// Where to send files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A device found nearby.
    Peer(PeerId),
    /// A QR/link invitation's text.
    Invitation(String),
    /// A short code shown by a nearby device.
    Code(String),
    /// An address, optionally pinned to the peer ID expected there.
    Address {
        addr: SocketAddr,
        peer_id: Option<PeerId>,
    },
    /// Whoever opens the transfer's invitation in a browser (ADR-012): the
    /// browser dials this device through its relay and is sent the files.
    Browser,
}

/// What the UI asks of the engine.
#[derive(Clone, Debug)]
pub enum Command {
    SendFiles {
        target: Target,
        paths: Vec<PathBuf>,
    },
    /// Sends the same files to one or several devices at once: a transfer
    /// for each (its own consent, progress, pause and resume), all from one
    /// reading of the selection. Sends with the same `group` (more devices
    /// tapped while the selection is the same) reuse that reading.
    Send {
        targets: Vec<Target>,
        paths: Vec<PathBuf>,
        group: Option<TransferId>,
    },
    /// Answer an incoming request.
    Respond {
        id: TransferId,
        accept: bool,
        trust: bool,
        conflict: ConflictPolicy,
    },
    Pause(TransferId),
    Resume(TransferId),
    Cancel(TransferId),
    /// Remove a finished transfer from the list.
    Dismiss(TransferId),
    ClearFinished,
    CreateInvitation,
    CreateCode,
    CloseInvitations,
    SetDeviceName(String),
    /// This device's avatar ([`crate::avatar`]); `None`: its initial.
    SetAvatar(Option<String>),
    SetVisible(bool),
    /// Hosts a direct link (a network for one transfer) and shows a new
    /// invitation carrying it.
    HostDirectLink,
    /// Stops hosting once no transfer uses it.
    StopDirectLink,
    /// Receives from the device whose invitation this is, one that waits
    /// to be dialed (`Invitation::for_browser`: its user chose to show an
    /// invitation rather than send to a device): dials it, joining the
    /// network it hosts if need be (the direct link's phase 5, for a device
    /// that cannot host one), and its offer arrives as a request.
    Take(String),
    SetDownloadDir(Option<PathBuf>),
    SetAutoAcceptTrusted(bool),
    /// Send to a device held close without choosing it (ADR-019).
    SetCloseSend(bool),
    /// The app has files to send and is in front: the radios look for a
    /// device brought close more often (ADR-019).
    Seeking(bool),
    SetKeepHistory(bool),
    /// Computers: keep an icon in the menu bar or tray (Settings).
    SetMenuBar(bool),
    /// Computers: the global shortcut that opens DexDrop at Send (`None`:
    /// none).
    SetShortcut(Option<String>),
    /// Sounds for requests and finished transfers.
    SetSounds(bool),
    /// Universal Clipboard's settings (ADR-024).
    SetClipboard(crate::clipboard::ClipboardSettings),
    /// Universal Clipboard with one trusted device, or not.
    SetPeerClipboard {
        peer_id: PeerId,
        on: bool,
    },
    /// This device's clipboard changed: send it to the trusted devices
    /// Universal Clipboard is on for (the engine decides whether it is a
    /// new copy: not one it just put there itself).
    ShareClipboard(crate::clipboard::ClipContent),
    /// My Devices (ADR-025): asks the device `target` reaches (one nearby,
    /// or a code it shows) to be one of this user's own devices; both
    /// screens show the same number and it confirms ([`Event::Pairing`]).
    AddMyDevice {
        target: Target,
        name: String,
        clipboard: bool,
    },
    /// Stops asking ([`Command::AddMyDevice`]).
    CancelPairing,
    /// The answer to a device asking to be one of mine
    /// ([`Event::PairRequest`]).
    RespondPair {
        id: u64,
        accept: bool,
        clipboard: bool,
    },
    /// No longer one of my devices: it stays trusted, no longer kept
    /// connected or accepted without asking.
    RemoveMyDevice(PeerId),
    /// Phones: stay reachable while the app is closed ([`Settings::background`]).
    SetBackground(bool),
    SetAllowMetered(bool),
    SetPeerAutoAccept {
        peer_id: PeerId,
        auto_accept: bool,
    },
    ForgetPeer(PeerId),
    ClearHistory,
    /// Removes one past transfer (its `transfer_id`) from the history; its
    /// files stay where they are.
    RemoveHistory(String),
    /// What the app has selected to send now (empty when nothing): copies
    /// of picked files (made by the system's pickers on phones) that
    /// neither this selection nor an unfinished transfer reads are deleted
    /// at once, and a send group with another selection is over.
    KeepPicked(Vec<std::path::PathBuf>),
    RefreshDiscovery,
    /// The user read why the local network is used (FR-004): discovery
    /// starts, and with it the system's permission prompt where there is one.
    LocalNetworkExplained,
    /// Turns transfers over the internet on or off (applies when the engine
    /// starts again; the app restarts it).
    SetInternet(bool),
    /// Shares with a browser on the local network (ADR-028): serves the page
    /// at `http://<this device>:<port>` with `paths` to download (none: the
    /// browser only sends), until [`Command::StopWebShare`] or half an hour
    /// with no request ([`Event::WebShare`]).
    StartWebShare {
        paths: Vec<PathBuf>,
    },
    StopWebShare,
    /// Lets the browser `id` in, or not ([`WebShare::browsers`]).
    AllowBrowser {
        id: String,
        allow: bool,
    },
    ExportDiagnostics,
    Shutdown,
}

/// Whether nearby discovery works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoveryStatus {
    Active,
    /// Turned off in the engine's configuration (tests, CLI).
    Disabled,
    Unavailable(String),
}

/// This device as others see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub peer_id: PeerId,
    pub fingerprint: String,
    pub device_name: String,
    pub platform: String,
    pub port: u16,
    pub addrs: Vec<IpAddr>,
    pub visible: bool,
    pub discovery: DiscoveryStatus,
    /// Transfers over the internet are running (the setting is on and the
    /// endpoint started).
    pub internet: bool,
    pub avatar: Option<String>,
    /// The network this device can host for one transfer.
    pub direct: DirectState,
    /// This device can join a network another device hosts.
    pub direct_join: bool,
}

/// This device's direct link (docs/CONNECTIVITY.md 4.3): a Wi-Fi network
/// it hosts for one transfer, which a device with no network in common
/// joins with the credentials in the invitation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DirectState {
    /// This device cannot host one.
    #[default]
    Unavailable,
    Off,
    Starting,
    /// Up: its name, which the invitation now carries, and its band.
    Hosting {
        ssid: String,
        band: crate::invitation::Band,
    },
    /// It could not start; why, in words for the user.
    Failed(String),
}

/// How a connection reaches the other device. A relay is always shown
/// (PRD 9.5); local transfers never use one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Route {
    /// The local network.
    Nearby,
    /// Wi-Fi from one device straight to the other, with no network in
    /// common: Apple's peer-to-peer Wi-Fi, or a network one of them hosts
    /// (a direct link).
    PeerToPeer,
    /// The internet, on a direct path.
    Direct,
    /// The internet, through a relay server that forwards encrypted data.
    Relayed,
    /// A browser on the local network, over plain HTTP (ADR-028).
    LocalBrowser,
}

/// Sharing with a browser on the local network (ADR-028).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebShare {
    /// What to open in the browser, the likeliest first:
    /// `http://192.168.1.23:8080`.
    pub urls: Vec<String>,
    pub port: u16,
    /// What the browser can download (none: it only sends).
    pub files: u64,
    pub bytes: u64,
    /// Browsers that opened the page, the newest last.
    pub browsers: Vec<WebBrowser>,
    /// The network this device hosts, while it does: what a computer with
    /// no network in common joins (its address is the first of `urls`).
    pub network: Option<WebNetwork>,
}

/// A browser that opened the shared page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebBrowser {
    pub id: String,
    pub addr: IpAddr,
    /// "Chrome on Windows", from what it says it is.
    pub name: String,
    /// Let in, kept out, or not answered yet.
    pub allowed: Option<bool>,
}

/// A network a computer joins to reach this device's page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebNetwork {
    pub ssid: String,
    pub passphrase: String,
}

impl WebNetwork {
    /// The QR code phones join a Wi-Fi network with.
    pub fn wifi_qr(&self) -> String {
        let esc = |s: &str| {
            s.chars()
                .flat_map(|c| match c {
                    '\\' | ';' | ',' | ':' | '"' => vec!['\\', c],
                    c => vec![c],
                })
                .collect::<String>()
        };
        format!(
            "WIFI:T:WPA;S:{};P:{};;",
            esc(&self.ssid),
            esc(&self.passphrase)
        )
    }
}

/// Adding one of my devices, on the device that asked (ADR-025).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Pairing {
    #[default]
    Idle,
    /// Reaching it.
    Connecting { name: String },
    /// Waiting for the other device's user: both screens show `sas`.
    Confirming {
        peer_id: PeerId,
        name: String,
        sas: String,
    },
    /// It is one of my devices now.
    Added { peer_id: PeerId, name: String },
    /// Not added: why, in a sentence.
    Failed(String),
}

/// A device asking to be one of mine (ADR-025).
#[derive(Clone, Debug, PartialEq)]
pub struct PairRequest {
    pub id: u64,
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub avatar: Option<String>,
    /// The number the asking device shows too.
    pub sas: String,
    /// It asks to share the clipboard.
    pub clipboard: bool,
    /// Over the internet (shown, as for a transfer).
    pub route: Route,
}

/// One of my devices, connected (ADR-025).
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceLink {
    pub peer_id: PeerId,
    pub route: Route,
}

/// A device the user can send to.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerInfo {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub fingerprint: String,
    pub trusted: bool,
    pub code_open: bool,
    /// The average speed of the last measured transfer with this device
    /// (bytes per second); only measured data, never estimated (FR-016).
    pub last_rate: Option<f64>,
    /// On the local network now. `false`: a known device, reached over the
    /// internet.
    pub nearby: bool,
    pub avatar: Option<String>,
    /// How it was found nearby: more than one way can hold at once (none for
    /// a device reached over the internet).
    pub via: Via,
    /// How close it is (ADR-019): held against this device or not.
    pub proximity: Proximity,
    /// How well its radio is heard (Bluetooth, Wi-Fi Aware): where Home's
    /// radar places it.
    pub reach: Reach,
}

/// The ways a nearby device was found. A device found several ways is
/// listed once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Via {
    /// The local network (mDNS/Bonjour/NSD; Apple's peer-to-peer Wi-Fi).
    pub network: bool,
    /// Bluetooth LE (ADR-018).
    pub bluetooth: bool,
    /// Wi-Fi Aware (Android).
    pub aware: bool,
}

/// How close a nearby device is, from its radio's signal (ADR-019).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Proximity {
    /// In range, or found another way: not held close.
    #[default]
    Far,
    /// Held close to this device.
    Close,
    /// Held close, and clearly closer than any other device: the one to
    /// send to.
    Closest,
}

/// How well a nearby device's radio is heard, coarsely and steadily (it
/// changes only past a margin): the rings of Home's radar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    /// Not heard by radio: found on the network, or over the internet.
    #[default]
    Unknown,
    /// Heard faintly: across the room, or further.
    Faint,
    /// Heard well: in the same room, a few steps away.
    Strong,
}

/// Where a transfer stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferState {
    /// Reading the files to send.
    Preparing,
    Connecting,
    /// Waiting for the other device to accept.
    Waiting,
    /// Incoming: waiting for this device's user.
    Requested,
    Transferring,
    Paused {
        by_peer: bool,
    },
    /// The connection dropped; resumes automatically or on request.
    Interrupted {
        reason: String,
        retrying: bool,
    },
    Completed,
    /// Finished, but some files failed or were skipped.
    CompletedWithIssues,
    Declined(String),
    Cancelled {
        by_peer: bool,
    },
    Failed(String),
}

impl TransferState {
    /// Whether the transfer has ended for good.
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            TransferState::Completed
                | TransferState::CompletedWithIssues
                | TransferState::Declined(_)
                | TransferState::Cancelled { .. }
                | TransferState::Failed(_)
        )
    }

    /// A short status line.
    pub fn label(&self) -> String {
        match self {
            TransferState::Preparing => "Preparing…".into(),
            TransferState::Connecting => "Connecting…".into(),
            TransferState::Waiting => "Waiting for the other device to accept…".into(),
            TransferState::Requested => "Waiting for your answer".into(),
            TransferState::Transferring => "Transferring".into(),
            TransferState::Paused { by_peer: false } => "Paused".into(),
            TransferState::Paused { by_peer: true } => "Paused by the other device".into(),
            TransferState::Interrupted {
                reason,
                retrying: true,
            } => format!("{reason} Retrying…"),
            TransferState::Interrupted { reason, .. } => reason.clone(),
            TransferState::Completed => "Completed".into(),
            TransferState::CompletedWithIssues => "Completed with issues".into(),
            TransferState::Declined(reason) => reason.clone(),
            TransferState::Cancelled { by_peer: false } => "Cancelled".into(),
            TransferState::Cancelled { by_peer: true } => "Cancelled by the other device".into(),
            TransferState::Failed(reason) => reason.clone(),
        }
    }
}

/// A transfer as the UI shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferSnapshot {
    pub id: TransferId,
    pub direction: Direction,
    pub peer_id: Option<PeerId>,
    pub peer_name: String,
    pub peer_platform: String,
    pub label: String,
    pub files: u64,
    pub folders: u64,
    pub total_bytes: u64,
    pub bytes_done: u64,
    pub files_done: u64,
    pub files_failed: u64,
    pub files_skipped: u64,
    /// Bytes per second, once measured.
    pub rate: Option<f64>,
    /// Seconds left, once the rate is stable.
    pub eta: Option<u64>,
    pub state: TransferState,
    /// The verification number of the current session.
    pub sas: Option<String>,
    /// Incoming: the folder the files are saved in.
    pub saved_to: Option<PathBuf>,
    /// The first few failures: (relative path, explanation).
    pub failures: Vec<(String, String)>,
    pub current: Option<String>,
    pub started: u64,
    /// The measured average speed while transferring, once finished.
    pub average_rate: Option<f64>,
    /// Incoming, completed: the files saved (up to 100), to share or
    /// export them from app-private storage on phones (FR-042).
    pub saved_files: Vec<std::path::PathBuf>,
    /// How the data goes, once connected.
    pub route: Option<Route>,
    pub peer_avatar: Option<String>,
    /// The files (up to [`crate::store::FileItem::LISTED`]): outgoing once
    /// the selection is read, incoming once saved.
    pub items: Vec<crate::store::FileItem>,
    /// Outgoing: sent with others, the same files to several devices (the
    /// `group` of [`Command::Send`]).
    pub group: Option<TransferId>,
    /// Outgoing to a browser ([`Target::Browser`]): the invitation to open
    /// there, while no browser has.
    pub browser_invitation: Option<String>,
}

/// An empty snapshot (a transfer the engine no longer reports): cancelled,
/// nothing moved.
impl Default for TransferSnapshot {
    fn default() -> Self {
        Self {
            id: [0; 16],
            direction: Direction::Outgoing,
            peer_id: None,
            peer_name: String::new(),
            peer_platform: String::new(),
            label: String::new(),
            files: 0,
            folders: 0,
            total_bytes: 0,
            bytes_done: 0,
            files_done: 0,
            files_failed: 0,
            files_skipped: 0,
            rate: None,
            eta: None,
            state: TransferState::Cancelled { by_peer: false },
            sas: None,
            saved_to: None,
            failures: Vec::new(),
            current: None,
            started: 0,
            average_rate: None,
            saved_files: Vec::new(),
            route: None,
            peer_avatar: None,
            items: Vec::new(),
            group: None,
            browser_invitation: None,
        }
    }
}

impl TransferSnapshot {
    /// A copy without its lists (`failures`, `saved_files`, `items`, up to
    /// a hundred entries each): what a page's many bindings read on every
    /// progress update, copied without the lists they do not read. Every
    /// field is named, so a new list cannot slip into the copy unnoticed.
    pub fn without_lists(&self) -> Self {
        Self {
            id: self.id,
            direction: self.direction,
            peer_id: self.peer_id,
            peer_name: self.peer_name.clone(),
            peer_platform: self.peer_platform.clone(),
            label: self.label.clone(),
            files: self.files,
            folders: self.folders,
            total_bytes: self.total_bytes,
            bytes_done: self.bytes_done,
            files_done: self.files_done,
            files_failed: self.files_failed,
            files_skipped: self.files_skipped,
            rate: self.rate,
            eta: self.eta,
            state: self.state.clone(),
            sas: self.sas.clone(),
            saved_to: self.saved_to.clone(),
            failures: Vec::new(),
            current: self.current.clone(),
            started: self.started,
            average_rate: self.average_rate,
            saved_files: Vec::new(),
            route: self.route,
            peer_avatar: self.peer_avatar.clone(),
            items: Vec::new(),
            group: self.group,
            browser_invitation: self.browser_invitation.clone(),
        }
    }

    pub fn progress(&self) -> f64 {
        if self.total_bytes == 0 {
            if self.state.is_finished() { 1.0 } else { 0.0 }
        } else {
            (self.bytes_done as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        }
    }

    pub fn can_pause(&self) -> bool {
        self.direction == Direction::Outgoing
            && matches!(
                self.state,
                TransferState::Transferring
                    | TransferState::Connecting
                    | TransferState::Interrupted { .. }
            )
    }

    pub fn can_resume(&self) -> bool {
        self.direction == Direction::Outgoing
            && matches!(
                self.state,
                TransferState::Paused { .. }
                    | TransferState::Interrupted {
                        retrying: false,
                        ..
                    }
                    | TransferState::Failed(_)
            )
    }

    pub fn can_cancel(&self) -> bool {
        !self.state.is_finished() && self.state != TransferState::Requested
    }

    pub fn can_dismiss(&self) -> bool {
        self.state.is_finished()
    }
}

/// An incoming offer waiting for the user (FR-040, FR-041).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingRequest {
    pub id: TransferId,
    pub peer_id: PeerId,
    pub peer_name: String,
    pub peer_platform: String,
    pub fingerprint: String,
    /// The 6-digit number the sender's screen shows too.
    pub sas: String,
    pub label: String,
    pub files: u64,
    pub folders: u64,
    pub total_bytes: u64,
    /// Up to five top-level names.
    pub sample: Vec<String>,
    /// The top-level files and folders, in the sender's order, for the
    /// question's list (at most [`RequestItem::MAX`]; `more` the rest).
    pub items: Vec<RequestItem>,
    pub more: u64,
    pub trusted: bool,
    pub via_invitation: bool,
    pub destination: PathBuf,
    pub free_space: Option<u64>,
    /// How the sender's connection arrived (over the internet: shown).
    pub route: Route,
    pub peer_avatar: Option<String>,
}

/// One top-level file or folder of an incoming request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestItem {
    pub name: String,
    /// The file's size, or everything the folder holds.
    pub bytes: u64,
    /// A folder: how many files it holds; `None` for a file.
    pub folder_files: Option<u64>,
    /// Its picture, when the sender sent one (`dexdrop_core::preview`): a
    /// PNG `data:` URI made on this device.
    pub preview: Option<String>,
}

impl RequestItem {
    /// The most items a request lists.
    pub const MAX: usize = 50;

    /// The top-level items of a manifest (`entries` and their safe path
    /// `components`), the first [`Self::MAX`], and how many more there are;
    /// with the pictures that came for files at `index` (made safe by
    /// `show`).
    pub fn list(
        entries: &[crate::protocol::WireEntry],
        components: &[Vec<String>],
        previews: &[crate::protocol::Preview],
    ) -> (Vec<RequestItem>, u64) {
        use crate::protocol::EntryKind;
        let mut items: Vec<RequestItem> = Vec::new();
        let mut index_of = std::collections::HashMap::<String, usize>::new();
        let mut top_level = 0u64;
        for (i, (entry, comps)) in entries.iter().zip(components).enumerate() {
            let Some(top) = comps.first() else { continue };
            let file = entry.kind == EntryKind::File;
            if comps.len() == 1 {
                top_level += 1;
                if items.len() >= Self::MAX {
                    continue;
                }
                let preview = previews
                    .iter()
                    .find(|p| p.index as usize == i && file)
                    .and_then(|p| crate::preview::show(&p.jpeg));
                index_of.insert(top.clone(), items.len());
                items.push(RequestItem {
                    name: top.clone(),
                    bytes: if file { entry.size } else { 0 },
                    folder_files: (!file).then_some(0),
                    preview,
                });
            } else if file && let Some(&at) = index_of.get(top) {
                let item = &mut items[at];
                item.bytes = item.bytes.saturating_add(entry.size);
                if let Some(n) = &mut item.folder_files {
                    *n += 1;
                }
            }
        }
        let more = top_level.saturating_sub(items.len() as u64);
        (items, more)
    }
}

impl IncomingRequest {
    pub fn enough_space(&self) -> bool {
        self.free_space.is_none_or(|free| free >= self.total_bytes)
    }
}

/// A QR/link invitation to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvitationView {
    pub text: String,
    pub qr_width: usize,
    pub qr_modules: Vec<bool>,
    pub expires: u64,
}

/// How serious a notice is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Error,
}

/// What this device's radio (Bluetooth, and Wi-Fi Aware on Android) is
/// doing (ADR-018): shown in Settings so a device that finds no one says
/// why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RadioState {
    /// Advertising and looking for devices.
    Looking,
    /// Stopped: this device is hidden from others.
    Hidden,
    /// It could not start: why, in words for the user ("Bluetooth is
    /// off.").
    Unavailable(String),
}

/// An item copied on another device, to put on this one's clipboard.
#[derive(Clone, Debug)]
pub struct ClipArrival {
    pub item_id: [u8; 16],
    pub from: PeerId,
    pub from_name: String,
    pub content: crate::clipboard::ClipContent,
    /// When it came (Unix milliseconds): a screen made later puts it on
    /// the clipboard only while it is fresh.
    pub received_ms: u64,
}

/// What the engine reports.
#[derive(Clone, Debug)]
pub enum Event {
    /// The radio started, stopped or could not start (only where there is
    /// one).
    Radio(RadioState),
    /// An item copied on a trusted device, for this device's clipboard
    /// (Universal Clipboard, ADR-024).
    Clipboard(ClipArrival),
    /// A device answered for an item copied here: what it made of it
    /// (diagnostics, tests; nothing shows).
    ClipboardSent {
        peer_id: PeerId,
        outcome: crate::clipboard::ClipOutcome,
    },
    /// Where adding one of my devices stands (ADR-025), on the device that
    /// asked.
    Pairing(Pairing),
    /// A device asks to be one of mine; `None`: the question is gone
    /// (answered, given up, or the device left).
    PairRequest(Option<PairRequest>),
    /// How each of my devices is connected now (only the connected ones).
    Links(Vec<DeviceLink>),
    /// Sharing with a browser on the local network, or not (`None`).
    WebShare(Option<WebShare>),
    Status(Status),
    Settings(Settings),
    Peers(Vec<PeerInfo>),
    Transfer(TransferSnapshot),
    TransferRemoved(TransferId),
    Request(IncomingRequest),
    RequestClosed(TransferId),
    Invitation(InvitationView),
    Code {
        code: String,
        expires: u64,
    },
    InvitationsClosed,
    /// A device connected with this device's code (`code`) or its QR/link
    /// invitation; that code or invitation no longer works.
    PairingUsed {
        code: bool,
        by: String,
    },
    Trusted(Vec<TrustedPeer>),
    History(Vec<HistoryEntry>),
    Notice {
        kind: NoticeKind,
        text: String,
    },
    Diagnostics(String),
    Stopped,
}
