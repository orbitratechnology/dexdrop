//! The transfer engine: one actor that owns discovery, the listener, every
//! transfer and the local stores. The UI sends [`Command`]s and renders the
//! [`Event`]s it gets back; it never touches sockets or files (PRD 9.1).
//!
//! Progress is sampled a few times a second and only changed snapshots are
//! sent, so the UI sees at most ~4 updates per second per transfer (PRD 7.4).

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use dexdrop_core::{
    Identity, PeerId, format,
    invitation::{self, DEFAULT_TTL_SECS, InvitationBook},
    journal::{OutgoingRecord, ReceiveJournal, remove_partials},
    manifest::Manifest,
    naming::ConflictPolicy,
    protocol::{DEFAULT_CHUNK_SIZE, RejectReason, TransferId},
    store::{
        Direction, FileItem, History, HistoryEntry, Outcome, Settings, StateDir, TrustList,
        TrustedPeer,
    },
    unix_now,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, watch},
};

use crate::{
    discovery::{Advertisement, Discovered, Discovery, DiscoveryEvent, local_addrs},
    incoming, outgoing,
    session::{Control, Live, LiveCell, SessionEnd},
    tls::TlsContext,
};
use dexdrop_core::api::*;

/// How the engine is set up.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// Private app data (identity, settings, journals).
    pub state_dir: PathBuf,
    /// Where received files go unless the user picks another folder.
    pub default_download_dir: PathBuf,
    /// `"linux"`, `"windows"`, `"macos"`, `"android"`, `"ios"`.
    pub platform: String,
    /// The device name until the user sets one.
    pub default_device_name: String,
    /// Advertise and browse with mDNS.
    pub discovery: bool,
    /// Discovery waits until the user has read why the local network is
    /// used (`Settings::local_network_explained`, FR-004), so a system
    /// permission prompt follows an explanation. Apps set it where the OS
    /// asks (iOS, macOS); default off.
    pub explain_local_network_first: bool,
    /// Transfers over the internet (Iroh, Phase 6); `None`: local only.
    pub remote: Option<crate::remote::RemoteConfig>,
    /// The address to listen on.
    pub listen: IpAddr,
    /// Overrides the settings' port.
    pub port: Option<u16>,
    pub chunk_size: u32,
    /// Caps the sending rate, in bytes per second (`None`: no cap).
    pub max_send_rate: Option<u64>,
    /// Caps the receiving rate, in bytes per second (`None`: no cap).
    pub max_receive_rate: Option<u64>,
    /// Where a new identity's private key is kept (and where an existing
    /// one moves to): the platform's choice unless set.
    pub key_storage: dexdrop_core::keystore::KeyStorage,
    /// Hosting and joining a network for one transfer (the direct link,
    /// docs/CONNECTIVITY.md 4.3); `None` where the platform has none yet.
    pub direct_link: Option<Arc<dyn crate::direct::DirectLink>>,
    /// Bluetooth Low Energy: finding devices with no network in common and
    /// handing over what connects them (ADR-018); `None` where the
    /// platform has none yet.
    pub radio: Option<Arc<dyn crate::ble::Radio>>,
    /// How long invitations and codes stay open, in seconds (tests shorten
    /// it to see Receive's renewed).
    pub invitation_ttl: u64,
    /// How long a handover or an offer waits for the direct link to start
    /// before it is answered without it (addresses and the internet): the
    /// asker waits 75 s for its answer, so the default 60 s leaves the
    /// housekeeping tick (5 s) and the radio time (ADR-020).
    pub hosting_budget: Duration,
    /// The free space the download folder is taken to have (tests).
    #[doc(hidden)]
    pub free_space: Option<u64>,
    /// What discovery is taken to have said when the engine starts (tests:
    /// a device listed and not answering there, discovery stopping).
    #[doc(hidden)]
    pub discovered: Vec<DiscoveryEvent>,
    /// The page served to a browser on the local network (ADR-029): this
    /// build's (`dexdrop_webbundle::BUNDLE`, empty without it), or a test's.
    pub web_bundle: &'static [dexdrop_webbundle::Asset],
}

impl EngineConfig {
    pub fn new(
        state_dir: impl Into<PathBuf>,
        download_dir: impl Into<PathBuf>,
        platform: &str,
    ) -> Self {
        Self {
            state_dir: state_dir.into(),
            default_download_dir: download_dir.into(),
            platform: platform.to_owned(),
            default_device_name: String::new(),
            discovery: true,
            explain_local_network_first: false,
            remote: None,
            listen: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: None,
            chunk_size: DEFAULT_CHUNK_SIZE,
            max_send_rate: None,
            max_receive_rate: None,
            key_storage: dexdrop_core::keystore::KeyStorage::platform_default(),
            direct_link: None,
            radio: None,
            invitation_ttl: DEFAULT_TTL_SECS,
            hosting_budget: Duration::from_secs(60),
            free_space: None,
            discovered: Vec::new(),
            web_bundle: dexdrop_webbundle::BUNDLE,
        }
    }
}

/// Errors starting the engine.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("identity: {0}")]
    Identity(#[from] dexdrop_core::identity::IdentityError),
    #[error("TLS: {0}")]
    Tls(#[from] rustls::Error),
    #[error("network: {0}")]
    Io(#[from] std::io::Error),
}

/// A handle that sends commands to a running engine.
#[derive(Clone, Debug)]
pub struct EngineHandle {
    commands: mpsc::UnboundedSender<Command>,
}

impl EngineHandle {
    /// Sends a command; ignored once the engine stopped.
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Whether the engine stopped (it takes no more commands).
    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }
}

/// An engine running on its own thread and Tokio runtime.
pub struct Engine {
    handle: EngineHandle,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    /// Starts the engine on a dedicated thread; events arrive on the receiver.
    pub fn start(
        config: EngineConfig,
    ) -> Result<(Engine, mpsc::UnboundedReceiver<Event>), EngineError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .thread_name("dexdrop-engine")
            .enable_all()
            .build()?;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("dexdrop-engine".into())
            .spawn(move || {
                runtime.block_on(async move {
                    match spawn(config).await {
                        Ok((handle, events, done)) => {
                            let _ = ready_tx.send(Ok((handle, events)));
                            let _ = done.await;
                        }
                        Err(err) => {
                            let _ = ready_tx.send(Err(err));
                        }
                    }
                });
            })?;
        let (handle, events) = ready_rx
            .recv()
            .map_err(|_| std::io::Error::other("the engine thread stopped"))??;
        Ok((
            Engine {
                handle,
                thread: Some(thread),
            },
            events,
        ))
    }

    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }

    pub fn send(&self, command: Command) {
        self.handle.send(command);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.handle.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts the engine on the current Tokio runtime. The returned receiver
/// resolves when the engine stops.
pub async fn spawn(
    config: EngineConfig,
) -> Result<
    (
        EngineHandle,
        mpsc::UnboundedReceiver<Event>,
        oneshot::Receiver<()>,
    ),
    EngineError,
> {
    let state = StateDir::new(&config.state_dir);
    std::fs::create_dir_all(state.root())?;
    let identity = Identity::load_or_create_with(&state.identity(), config.key_storage)?;
    let tls = TlsContext::new(&identity)?;

    let mut settings = Settings::load(&state.settings());
    if settings.device_name.trim().is_empty() {
        settings.device_name = if config.default_device_name.trim().is_empty() {
            default_device_name(&config.platform, &identity.peer_id())
        } else {
            config.default_device_name.clone()
        };
        let _ = settings.save(&state.settings());
    }

    let port = config.port.unwrap_or(settings.port);
    let listener = match bind_listener(config.listen, port) {
        Ok(listener) => listener,
        Err(_) if port != 0 => bind_listener(config.listen, 0)?,
        Err(err) => return Err(err.into()),
    };
    let port = listener.local_addr()?.port();

    // The internet endpoint: a failure (no network, a blocked port) leaves
    // local transfers working.
    let remote = match &config.remote {
        Some(_) if !settings.internet => None,
        Some(remote_config) => match crate::remote::bind(&identity, remote_config).await {
            Ok(endpoint) => Some(endpoint),
            Err(err) => {
                tracing::warn!("internet transfers unavailable: {err}");
                None
            }
        },
        None => None,
    };

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (internal_tx, internal_rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = oneshot::channel();

    let me = identity.peer_id();
    let ctx = Arc::new(Ctx {
        identity,
        tls,
        state: state.clone(),
        platform: config.platform.clone(),
        chunk_size: config.chunk_size,
        max_send_rate: config.max_send_rate,
        max_receive_rate: config.max_receive_rate,
        settings: Mutex::new(settings.clone()),
        invitations: Mutex::new(InvitationBook::default()),
        peers: Mutex::new(HashMap::new()),
        internal: internal_tx.clone(),
        remote: remote.clone(),
        known: Mutex::new(dexdrop_core::store::KnownPeers::load(&state.known())),
        direct: config.direct_link.clone(),
        radio: config.radio.clone(),
        ble_peers: Mutex::new(HashMap::new()),
        reached: Mutex::new(HashMap::new()),
        port,
        asking: Mutex::new(HashSet::new()),
        hosting_for: Mutex::new(HashSet::new()),
        joining: Mutex::new(HashMap::new()),
        network_turns: Default::default(),
        hosted: Mutex::new(None),
        direct_failure: Mutex::new(std::collections::VecDeque::new()),
        browsers: Default::default(),
    });

    // Incoming internet connections: the same handler as local ones, a
    // bounded number at once.
    let remote_task = remote.map(|endpoint| {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let slots = Arc::new(tokio::sync::Semaphore::new(MAX_INBOUND));
            while let Some(incoming) = endpoint.accept().await {
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    continue; // Dropped: too many connections.
                };
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(conn)) =
                        tokio::time::timeout(Duration::from_secs(20), incoming.into_future()).await
                        && let Ok(link) = crate::remote::accept(conn.clone()).await
                    {
                        let via = if conn.alpn() == crate::remote::WEB_ALPN {
                            incoming::Via::Web(conn)
                        } else {
                            incoming::Via::Internet(conn)
                        };
                        incoming::handle(ctx, link, via).await;
                    }
                    drop(slot);
                });
            }
        })
    });

    let accept_ctx = ctx.clone();
    let listen = config.listen;
    let listener_task = tokio::spawn(async move {
        let mut listener = Some(listener);
        // Bounds what unknown peers can hold open: in total and per address.
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_INBOUND));
        let per_ip: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
        let mut failures = 0u32;
        loop {
            let Some(active) = listener.as_ref() else {
                match bind_listener(listen, port) {
                    Ok(fresh) => {
                        tracing::info!("listening again on port {port}");
                        listener = Some(fresh);
                    }
                    Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
                }
                continue;
            };
            match active.accept().await {
                Ok((tcp, from)) => {
                    failures = 0;
                    // IPv4 peers reach the dual-stack socket as
                    // ::ffff:a.b.c.d: one count per peer either way.
                    let ip = from.ip().to_canonical();
                    let Ok(slot) = slots.clone().try_acquire_owned() else {
                        continue; // Dropped: too many connections.
                    };
                    {
                        let mut counts = lock(&per_ip);
                        let count = counts.entry(ip).or_default();
                        if *count >= MAX_INBOUND_PER_IP {
                            continue;
                        }
                        *count += 1;
                    }
                    let (ctx, per_ip) = (accept_ctx.clone(), per_ip.clone());
                    tokio::spawn(async move {
                        incoming::handle(
                            ctx,
                            crate::tls::tcp_link(tcp),
                            incoming::Via::Nearby(from),
                        )
                        .await;
                        let mut counts = lock(&per_ip);
                        if let Some(count) = counts.get_mut(&ip) {
                            *count -= 1;
                            if *count == 0 {
                                counts.remove(&ip);
                            }
                        }
                        drop(slot);
                    });
                }
                Err(err) => {
                    tracing::warn!("accept failed: {err}");
                    failures += 1;
                    // A socket that keeps failing (iOS reclaims a
                    // suspended app's sockets) is opened again on the
                    // same port, which discovery advertises.
                    if failures.is_multiple_of(10) {
                        // Closed first, so the port is free for the new one.
                        listener = None;
                        continue;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });

    let own_platform = ctx.platform.clone();
    let mut actor = Actor {
        config,
        ctx,
        events: event_tx,
        trust: TrustList::load(&state.trusted()),
        history: History::load(&state.history()),
        transfers: HashMap::new(),
        order: Vec::new(),
        discovery: None,
        discovery_status: DiscoveryStatus::Disabled,
        advertised: None,
        addrs: Vec::new(),
        port,
        listener_task,
        remote_task,
        internal: None,
        group_manifest: None,
        selected: Vec::new(),
        direct_state: DirectState::Unavailable,
        direct_stop: false,
        invitation_lacks_relay: false,
        waiting_for_relay: false,
        shown_invitation: None,
        shown_code: None,
        link_owner: None,
        link_stopping: false,
        start_after_stop: None,
        discovery_retry: None,
        fading: HashMap::new(),
        radio_fading: HashMap::new(),
        radio_card: None,
        radio_failed: None,
        radio_polling: false,
        radio_state: None,
        proximity: dexdrop_core::proximity::Estimator::new(&own_platform),
        seeking: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        pending_handovers: Vec::new(),
        ble_offers: Vec::new(),
        bluetooth_waits: std::collections::HashSet::new(),
        awaiting_offers: HashMap::new(),
        clip: dexdrop_core::clipboard::ClipState::new(me),
        clip_epoch: Instant::now(),
        clip_channels: HashMap::new(),
        pairing_task: None,
        pairing: Pairing::Idle,
        pair_asked: None,
        next_pair: 1,
        links: HashMap::new(),
        clip_latest: None,
        clip_nudged: HashMap::new(),
        clip_tickets: HashMap::new(),
        web: None,
        web_starting: false,
        handover_hosted: None,
        hosting_aware: false,
    };
    if actor.ctx.direct.as_ref().is_some_and(|d| d.can_host()) {
        actor.direct_state = DirectState::Off;
    }
    actor.boot(internal_tx);
    tokio::spawn(async move {
        actor.run(cmd_rx, internal_rx).await;
        let _ = done_tx.send(());
    });
    Ok((EngineHandle { commands: cmd_tx }, event_rx, done_rx))
}

/// Listens on `listen` and `port`. The default, the unspecified IPv4
/// address, means every address: one dual-stack socket takes IPv4 and IPv6,
/// because discovery advertises IPv6 addresses too and a peer may resolve
/// only those (Android's NsdManager often does). IPv4 only where IPv6 is
/// unavailable.
fn bind_listener(listen: IpAddr, port: u16) -> std::io::Result<TcpListener> {
    if listen == IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        && let Ok(listener) = bind_dual_stack(port)
    {
        return Ok(listener);
    }
    let listener = std::net::TcpListener::bind(SocketAddr::new(listen, port))?;
    crate::link::allow_peer_to_peer(&listener)?;
    listener.set_nonblocking(true)?;
    TcpListener::from_std(listener)
}

/// A listener on `port` on every address, IPv6 and IPv4 (sharing with a
/// browser, ADR-029).
pub(crate) fn bind_any(port: u16) -> std::io::Result<TcpListener> {
    bind_dual_stack(port).or_else(|_| {
        let listener =
            std::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))?;
        listener.set_nonblocking(true)?;
        TcpListener::from_std(listener)
    })
}

fn bind_dual_stack(port: u16) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    // Windows defaults to IPv6 only; say so explicitly everywhere.
    socket.set_only_v6(false)?;
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    // Before listening: connections over Apple's peer-to-peer Wi-Fi too.
    crate::link::allow_peer_to_peer(&socket)?;
    socket.bind(&SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port).into())?;
    socket.listen(1024)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

/// The name a new install shows: the system's own name for the device
/// where it has one people recognize (a computer's name, a phone's
/// model), else its kind and a few characters of its ID.
fn default_device_name(platform: &str, id: &PeerId) -> String {
    if let Some(name) = system_device_name(platform) {
        return name;
    }
    let kind = match platform {
        "android" => "Android device",
        "ios" => "iPhone",
        "macos" => "Mac",
        "windows" => "Windows PC",
        "linux" => "Linux PC",
        "web" => "Browser",
        _ => "Device",
    };
    format!("{kind} {}", id.to_string()[..4].to_ascii_uppercase())
}

/// The system's name for this device, if it is one a person would know it
/// by: Android's model ("Pixel 8"); a computer's name, tidied
/// ("Annas-MacBook-Air.local" is "Annas MacBook Air"), unless it is a
/// generated one ("DESKTOP-7F3K2LQ", "localhost"). iOS gives apps only
/// "iPhone", so the kind and ID do better there.
fn system_device_name(platform: &str) -> Option<String> {
    let raw = match platform {
        "android" => crate::assets::android_property(c"ro.product.model")?,
        "macos" | "linux" => hostname()?,
        "windows" => std::env::var("COMPUTERNAME").ok()?,
        _ => return None,
    };
    tidy_device_name(&raw)
}

fn tidy_device_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let name = name.strip_suffix(".local").unwrap_or(name);
    let name = name.strip_suffix(".lan").unwrap_or(name);
    let generated = ["DESKTOP-", "LAPTOP-", "WIN-"]
        .iter()
        .any(|p| name.to_ascii_uppercase().starts_with(p))
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "" | "localhost" | "localhost.localdomain" | "ubuntu" | "debian" | "fedora"
        )
        // A container's or a cloud machine's: "3f9a1c27b4e0", "ip-10-0-0-12".
        || (name.len() >= 8 && name.chars().all(|c| c.is_ascii_hexdigit()))
        || name.starts_with("ip-");
    if generated {
        return None;
    }
    let name: String = name
        .chars()
        .map(|c| if c == '-' || c == '_' { ' ' } else { c })
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then(|| name.chars().take(40).collect())
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buf = [0 as libc::c_char; 256];
    // SAFETY: the buffer and its length; the name is NUL-terminated within
    // it on success (the last byte stays 0 if it was cut).
    if unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len() - 1) } != 0 {
        return None;
    }
    // SAFETY: NUL-terminated, see above.
    let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
    Some(name.to_string_lossy().into_owned())
}

#[cfg(not(unix))]
fn hostname() -> Option<String> {
    None
}

/// What the engine's tasks share.
pub(crate) struct Ctx {
    pub identity: Identity,
    pub tls: TlsContext,
    pub state: StateDir,
    pub platform: String,
    pub chunk_size: u32,
    pub max_send_rate: Option<u64>,
    pub max_receive_rate: Option<u64>,
    pub settings: Mutex<Settings>,
    pub invitations: Mutex<InvitationBook>,
    pub peers: Mutex<HashMap<PeerId, Discovered>>,
    pub internal: mpsc::UnboundedSender<Internal>,
    /// The internet endpoint, when transfers over the internet are on.
    pub remote: Option<iroh::Endpoint>,
    /// Devices this one exchanged files with: reachable over the internet.
    pub known: Mutex<dexdrop_core::store::KnownPeers>,
    /// The platform's direct link, if it has one.
    pub direct: Option<Arc<dyn crate::direct::DirectLink>>,
    /// The network this device hosts now, if any.
    pub hosted: Mutex<Option<crate::direct::Hosted>>,
    /// Why the direct link was last not used (hosting, joining or reaching
    /// it failed, or the device answered without one) and when, Unix
    /// seconds: the diagnostics say it, as a transfer that went over the
    /// internet instead does not.
    /// Why the direct link was last not used, newest first: the last few,
    /// so a later failure (a join) does not hide an earlier one (hosting).
    pub direct_failure: Mutex<std::collections::VecDeque<(u64, String)>>,
    /// Transfers waiting for a browser to open their invitation.
    pub browsers: crate::browser::Waiting,
    /// The platform's Bluetooth, if it has one.
    pub radio: Option<Arc<dyn crate::ble::Radio>>,
    /// Devices in Bluetooth range, by peer ID: their cards and how to
    /// reach them.
    pub ble_peers: Mutex<HashMap<PeerId, crate::ble::InRange>>,
    /// The network address each device was last reached at, for this run:
    /// Universal Clipboard tries it when discovery does not list the device
    /// (multicast blocked on the network, an announcement not yet heard).
    pub reached: Mutex<HashMap<PeerId, std::net::SocketAddr>>,
    /// The port this device listens on (one of my devices pairing with it
    /// learns it, to reach it back).
    pub port: u16,
    /// Devices this one is asking over Bluetooth right now (a handover
    /// waiting for its answer): one that asks back meanwhile is tie-broken
    /// (ADR-020).
    pub asking: Mutex<HashSet<PeerId>>,
    /// Devices whose handover this one hosts a Wi-Fi Direct group for:
    /// asking one of them, it says so, and is offered to there rather than
    /// asked to host a second group. Cleared when the group stops.
    pub hosting_for: Mutex<HashSet<PeerId>>,
    /// Devices that handed this one a Wi-Fi Direct group they host, and
    /// when: asked by one of them meanwhile, this device joins that group
    /// rather than host a second ([`JOINING_FOR`]).
    pub joining: Mutex<HashMap<PeerId, Instant>>,
    /// The Wi-Fi network joined for transfers: one at a time.
    pub network_turns: Arc<crate::direct::Turns>,
}

/// How long a group handed over is taken to be up for its host's own
/// requests: a stale one costs only an offer where a handover would do.
pub(crate) const JOINING_FOR: Duration = Duration::from_secs(120);

impl Ctx {
    pub fn device_name(&self) -> String {
        lock(&self.settings).device_name.clone()
    }

    pub(crate) fn avatar(&self) -> Option<String> {
        lock(&self.settings).avatar.clone()
    }

    /// Notes why the direct link was not used (the diagnostics say it).
    pub(crate) fn direct_failed(&self, why: impl Into<String>) {
        let why = why.into();
        tracing::info!("direct link: {why}");
        let mut failures = lock(&self.direct_failure);
        failures.push_front((unix_now(), why));
        failures.truncate(DIRECT_FAILURES_KEPT);
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The decision about an incoming offer.
pub(crate) enum Decision {
    Accept {
        journal: Box<ReceiveJournal>,
        live: LiveCell,
        control: watch::Receiver<Control>,
    },
    Reject(RejectReason),
}

/// An incoming offer, after the handshake.
pub(crate) struct OfferArrived {
    pub peer_id: PeerId,
    pub peer_name: String,
    pub peer_platform: String,
    pub sas: String,
    pub via_invitation: bool,
    pub offer: crate::session::ReceivedOffer,
    pub decide: oneshot::Sender<Decision>,
    pub route: Route,
    pub avatar: Option<String>,
    /// The sender's raw Ed25519 key, remembered once the transfer completes.
    pub key: Option<[u8; 32]>,
}

/// Messages from the engine's tasks to the actor.
pub(crate) enum Internal {
    Discovery(DiscoveryEvent),
    Offer(Box<OfferArrived>),
    /// The sender of a pending request went away.
    RequestGone(TransferId),
    /// A code or invitation was used to connect.
    PairingUsed {
        code: bool,
        by: String,
    },
    /// An incoming session ended.
    IncomingEnded {
        id: TransferId,
        result: Result<SessionEnd, String>,
        journal: Box<ReceiveJournal>,
    },
    /// Outgoing transfers' manifest is ready (or failed): one reading of
    /// the selection for every device it goes to.
    ManifestReady {
        ids: Vec<TransferId>,
        group: Option<TransferId>,
        paths: Vec<PathBuf>,
        result: Result<Manifest, String>,
    },
    OutgoingState {
        id: TransferId,
        state: TransferState,
    },
    OutgoingPeer {
        id: TransferId,
        peer_id: PeerId,
        name: String,
        platform: String,
        sas: String,
        route: Route,
        key: Option<[u8; 32]>,
        avatar: Option<String>,
    },
    /// How a transfer's connection goes now.
    Route {
        id: TransferId,
        route: Route,
    },
    OutgoingEnded {
        id: TransferId,
        state: TransferState,
    },
    /// Hosting a direct link started, or could not.
    DirectHosted(Result<crate::direct::Hosted, String>),
    /// The platform stopped hosting.
    DirectStopped,
    /// The internet endpoint reached its home relay (or gave up waiting).
    RelayKnown,
    /// What the Bluetooth radio saw and was asked.
    Ble(Vec<crate::ble::RadioEvent>),
    /// The radio started, or why not.
    RadioStarted(Result<(), String>),
    /// A transfer to a browser: the invitation to open there, or none once
    /// a browser came or the wait ended.
    /// A transfer waits to be dialed with this token (`None`: no longer):
    /// the engine shows the invitation that carries it.
    Waiting {
        id: TransferId,
        token: Option<[u8; 16]>,
    },
    /// A sender's invitation could not be taken: why.
    TakeFailed(String),
    /// A send to a device found over Bluetooth that asked this one to host
    /// (`ble::host_for_me`): its transfer waits for `token`; this device
    /// hosts, then writes the device the wait's invitation sealed to
    /// `key`.
    BleOffer {
        id: TransferId,
        handle: String,
        peer: Option<PeerId>,
        key: [u8; 32],
        token: [u8; 16],
    },
    /// A Bluetooth offer could not be delivered: the wait for `token` ends.
    BleOfferFailed {
        token: [u8; 16],
        why: String,
    },
    /// A clipboard item came in from a device (ADR-024).
    ClipArrived(Box<crate::clip::ClipArrived>),
    /// Adding one of my devices moved on (ADR-026).
    PairProgress(Pairing),
    /// A device was added as one of mine, by this device's asking.
    Paired(Box<crate::mine::Paired>),
    /// A device asks to be one of mine.
    PairAsked(Box<crate::mine::PairAsked>),
    /// The device that asked gave up.
    PairGone(PeerId),
    /// How one of my devices is connected now (`None`: not).
    Linked {
        peer: PeerId,
        route: Option<Route>,
    },
    /// Sharing with a browser started (its files read, its port bound), or
    /// could not.
    WebStarted(Result<(Arc<crate::webshare::Share>, tokio::task::JoinHandle<()>), String>),
    /// A browser opened the shared page (or another change to show).
    WebChanged,
    /// No request for a long while: sharing stops.
    WebIdle,
    /// A browser's first download: its transfer, and the counter its bytes
    /// go to.
    WebDownload {
        name: String,
        label: String,
        files: u64,
        bytes: u64,
        reply: oneshot::Sender<(TransferId, LiveCell)>,
    },
    /// A browser downloaded every file.
    WebDownloadEnded {
        id: TransferId,
        complete: bool,
    },
    /// A device answered for a clipboard item sent to it.
    ClipDelivered {
        peer: PeerId,
        item_id: [u8; 16],
        outcome: dexdrop_core::clipboard::ClipOutcome,
    },
}

/// An invitation to write to a device over Bluetooth once this device
/// hosts its network (`Internal::BleOffer`).
struct PendingOffer {
    handle: String,
    peer: Option<PeerId>,
    key: [u8; 32],
    token: [u8; 16],
    expires: u64,
    /// When it came: past the hosting budget it goes without the link.
    since: Instant,
}

/// How long a device that asked to be hosted for waits for the offer.
const OFFER_WAIT: Duration = Duration::from_secs(120);

/// How many reasons the direct link was not used the diagnostics keep.
const DIRECT_FAILURES_KEPT: usize = 5;

struct Transfer {
    snap: TransferSnapshot,
    live: LiveCell,
    control: watch::Sender<Control>,
    decide: Option<oneshot::Sender<Decision>>,
    request: Option<(IncomingRequest, crate::session::ReceivedOffer)>,
    outgoing: Option<OutgoingPlan>,
    running: bool,
    rate: RateMeter,
    /// The other device's raw Ed25519 key, once connected.
    peer_key: Option<[u8; 32]>,
    /// Waiting to be dialed: its invitation's token and expiry.
    waiting: Option<([u8; 16], u64)>,
    /// The sender came back for this transfer while its old session still
    /// runs here (its link died unnoticed): the old one is paused, keeping
    /// its progress, and this one resumes when it has ended.
    takeover: Option<OfferArrived>,
}

struct OutgoingPlan {
    target: Target,
    manifest: Option<Arc<Manifest>>,
    resume: bool,
    /// What was chosen to send (the manifest is read from it later, off
    /// the engine's thread): kept while that reading goes on.
    paths: Vec<PathBuf>,
}

#[derive(Default)]
struct RateMeter {
    last: Option<(Instant, u64)>,
    rate: Option<f64>,
    since: Option<Instant>,
    /// Time spent transferring and bytes moved in it, over all sessions:
    /// the measured average (FR-016), excluding waits and pauses.
    tick: Option<(Instant, u64)>,
    active: Duration,
    moved: u64,
}

impl RateMeter {
    /// Adds the time and bytes since the last tick while transferring.
    fn accumulate(&mut self, now: Instant, bytes: u64, active: bool) {
        if let Some((at, before)) = self.tick {
            self.active += now.duration_since(at);
            self.moved += bytes.saturating_sub(before);
        }
        self.tick = active.then_some((now, bytes));
    }

    /// The average rate, once enough was measured to mean something.
    fn average(&mut self, final_bytes: u64) -> Option<f64> {
        self.accumulate(Instant::now(), final_bytes, false);
        (self.active >= Duration::from_millis(800) && self.moved >= 1_000_000)
            .then_some(self.moved as f64 / self.active.as_secs_f64())
    }

    fn sample(&mut self, bytes: u64, active: bool) -> (Option<f64>, bool) {
        let now = Instant::now();
        self.accumulate(now, bytes, active);
        if !active {
            self.last = None;
            self.since = None;
            self.rate = None;
            return (None, false);
        }
        let since = *self.since.get_or_insert(now);
        if let Some((at, before)) = self.last {
            let dt = now.duration_since(at).as_secs_f64();
            if dt >= 0.2 {
                let instant = bytes.saturating_sub(before) as f64 / dt;
                self.rate = Some(match self.rate {
                    Some(r) => r * 0.7 + instant * 0.3,
                    None => instant,
                });
                self.last = Some((now, bytes));
            }
        } else {
            self.last = Some((now, bytes));
        }
        // An estimate only after a few seconds of samples (PRD 7.4).
        (
            self.rate,
            now.duration_since(since) >= Duration::from_secs(3),
        )
    }
}

struct Actor {
    /// Universal Clipboard (ADR-024): what the clipboard holds, as the
    /// rules that keep the devices agreeing see it; their clock's start.
    clip: dexdrop_core::clipboard::ClipState,
    clip_epoch: Instant,
    /// Each device's channel (its kept connection), by device.
    /// Each kept channel says whether it is one of my devices' link.
    clip_channels: HashMap<PeerId, (mpsc::UnboundedSender<crate::clip::Feed>, bool)>,
    /// My Devices (ADR-026): the asking under way, where it stands, the
    /// question asked here, and how each of my devices is connected.
    pairing_task: Option<tokio::task::AbortHandle>,
    pairing: Pairing,
    pair_asked: Option<(u64, crate::mine::PairAsked)>,
    next_pair: u64,
    links: HashMap<PeerId, Route>,
    /// The latest item copied here, and the devices that have it: one that
    /// comes back in sight gets it while it is fresh.
    clip_latest: Option<(crate::clip::ClipItem, std::collections::HashSet<PeerId>)>,
    /// When each device was last given the latest item on coming in sight
    /// (a radio reports a device often: at most every few seconds).
    clip_nudged: HashMap<PeerId, Instant>,
    /// The single-use key each device asking over Bluetooth was given for
    /// its item, and when.
    clip_tickets: HashMap<PeerId, ([u8; 32], Instant)>,
    /// Sharing with a browser on the local network (ADR-029): the share and
    /// its server; `web_starting` while its files are read.
    web: Option<(Arc<crate::webshare::Share>, tokio::task::JoinHandle<()>)>,
    web_starting: bool,
    config: EngineConfig,
    ctx: Arc<Ctx>,
    events: mpsc::UnboundedSender<Event>,
    trust: TrustList,
    history: History,
    transfers: HashMap<TransferId, Transfer>,
    order: Vec<TransferId>,
    discovery: Option<Discovery>,
    discovery_status: DiscoveryStatus,
    advertised: Option<Advertisement>,
    addrs: Vec<IpAddr>,
    port: u16,
    listener_task: tokio::task::JoinHandle<()>,
    remote_task: Option<tokio::task::JoinHandle<()>>,
    internal: Option<mpsc::UnboundedSender<Internal>>,
    /// The last group's reading of its selection, reused when more devices
    /// are sent the same files (one at a time: a large folder's manifest
    /// holds every entry).
    group_manifest: Option<(TransferId, Vec<PathBuf>, Arc<Manifest>)>,
    /// What the app has selected to send (`Command::KeepPicked`).
    selected: Vec<PathBuf>,
    direct_state: DirectState,
    /// Hosting stops once no incoming transfer uses the network.
    direct_stop: bool,
    /// The invitation showing was made before the internet endpoint knew
    /// its home relay: a browser cannot use it (ADR-012), so a new one is
    /// made once the relay is known.
    invitation_lacks_relay: bool,
    /// Waiting for the home relay (one wait at a time).
    waiting_for_relay: bool,
    /// An invitation is shown (Receive's QR code, the one NFC shares; made,
    /// not closed), and when it expires: a network change makes it anew
    /// with the addresses this device has now, and it is made anew before
    /// it expires.
    shown_invitation: Option<u64>,
    /// Receive's code shows, and when it expires: a new one follows it.
    shown_code: Option<u64>,
    /// What started the direct link up or starting (ADR-020): only the
    /// user's own stops when Receive closes, the others when idle.
    link_owner: Option<LinkOwner>,
    /// The platform is stopping the link (`Internal::DirectStopped`
    /// follows): a start waits for it.
    link_stopping: bool,
    /// A start asked for while the link stopped (whether Wi-Fi Aware).
    start_after_stop: Option<bool>,
    /// Discovery stopped with an error (an iPhone back from the
    /// background, mDNSResponder restarting): when to start it again, and
    /// how many times it failed in a row (the wait doubles, to a minute).
    discovery_retry: Option<(Instant, u32)>,
    /// Devices discovery said were gone, and when: they stay listed a few
    /// seconds, so one lost announcement (a phone's Wi-Fi napping, a busy
    /// network dropping multicast) does not make them blink out and back.
    fading: HashMap<PeerId, Instant>,
    /// Devices whose last radio handle was lost, and when they go from the
    /// list: the same fade as the network's, so one that drops out of a
    /// scan for a moment does not blink out of Nearby.
    radio_fading: HashMap<PeerId, Instant>,
    /// The card the radio serves now (`None`: off).
    radio_card: Option<crate::ble::Card>,
    /// When the radio last could not start (Bluetooth off, not allowed):
    /// tried again a while later.
    radio_failed: Option<Instant>,
    /// Whether the radio's events are being read.
    radio_polling: bool,
    /// What the app was last told of the radio (Settings shows it).
    radio_state: Option<dexdrop_core::api::RadioState>,
    /// How close each device in radio range is (ADR-019).
    proximity: dexdrop_core::proximity::Estimator,
    /// The app has files to send and is in front: the radios are read more
    /// often, so a device brought close is noticed at once.
    seeking: Arc<std::sync::atomic::AtomicBool>,
    /// Handover requests waiting for the direct link this device starts
    /// for them.
    pending_handovers: Vec<(u64, crate::ble::Request, Instant)>,
    /// Invitations to write over Bluetooth once hosting is up.
    ble_offers: Vec<PendingOffer>,
    /// Sends waiting for a device that asked over Bluetooth: no browser
    /// invitation is shown for them.
    bluetooth_waits: std::collections::HashSet<TransferId>,
    /// Devices this one asked to host for it, with the fresh key their
    /// offer is sealed to.
    awaiting_offers: HashMap<PeerId, (ring::agreement::EphemeralPrivateKey, [u8; 32], Instant)>,
    /// When a handover last started the direct link: stopped once idle.
    handover_hosted: Option<Instant>,
    /// The network starting is a Wi-Fi Aware service (not a Wi-Fi Direct
    /// group).
    hosting_aware: bool,
}

/// What started the direct link (ADR-020).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkOwner {
    /// The user, on Receive (or Send's invitation): it stays up while that
    /// page shows, and its failure shows there.
    User,
    /// A device asked over Bluetooth or Wi-Fi Aware: it stops once idle,
    /// and a failure goes to the diagnostics and the device's answer.
    Handover,
    /// A send to a device that asked this one to host for it.
    Offer,
}

/// How long before it expires a shown invitation is made anew (the old one
/// stays good until then).
const RENEW_BEFORE_SECS: u64 = 30;

/// How long a device discovery lost stays listed, unless it is seen again.
const FADE: Duration = Duration::from_secs(8);

/// How long a direct link a handover started stays up unused.
const HANDOVER_HOSTING: Duration = Duration::from_secs(180);

/// How long a radio that could not start waits to be tried again.
const RADIO_RETRY: Duration = Duration::from_secs(30);

/// How often the radios are read: usually, and while the app looks for a
/// device brought close (ADR-019).
const RADIO_POLL: Duration = Duration::from_millis(500);
const RADIO_POLL_SEEKING: Duration = Duration::from_millis(150);

/// How long an invitation waits for its home relay before it stays as it
/// is (devices on the same network or with a direct path still use it).
const RELAY_WAIT: Duration = Duration::from_secs(60);

const MAX_PENDING_REQUESTS: usize = 8;
/// Inbound connections at once, in total and from one address.
const MAX_INBOUND: usize = 32;
const MAX_INBOUND_PER_IP: usize = 6;
/// Saved files listed on a finished incoming transfer (a share sheet takes
/// at most 100).
const MAX_SAVED_LISTED: usize = 100;
const STALE_JOURNAL_SECS: u64 = 7 * 24 * 3600;

impl Actor {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Tells the app what the radio does, when that changed.
    fn radio_is(&mut self, state: dexdrop_core::api::RadioState) {
        if self.radio_state.as_ref() != Some(&state) {
            self.radio_state = Some(state.clone());
            self.emit(Event::Radio(state));
        }
    }

    fn notice(&self, kind: NoticeKind, text: impl Into<String>) {
        self.emit(Event::Notice {
            kind,
            text: text.into(),
        });
    }

    fn boot(&mut self, internal: mpsc::UnboundedSender<Internal>) {
        self.addrs = local_addrs();
        self.internal = Some(internal);
        if self.config.discovery && !self.awaiting_explanation() {
            self.start_discovery();
        }
        self.readvertise();
        self.restore();
        self.emit_status();
        self.emit(Event::Settings(lock(&self.ctx.settings).clone()));
        self.emit_peers();
        self.emit(Event::Trusted(self.trust.peers.clone()));
        self.emit(Event::History(self.history.entries.clone()));
        // My devices: kept connected from the start (ADR-026).
        self.ensure_links();
    }

    /// Whether discovery waits for the user to read why the local network is
    /// used: on the platforms that ask permission for it (FR-004).
    fn awaiting_explanation(&self) -> bool {
        self.config.explain_local_network_first && !lock(&self.ctx.settings).local_network_explained
    }

    fn start_discovery(&mut self) {
        let Some(internal) = self.internal.clone() else {
            return;
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        match Discovery::start(self.ctx.identity.peer_id(), tx) {
            Ok(discovery) => {
                self.discovery = Some(discovery);
                self.discovery_status = DiscoveryStatus::Active;
                tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        if internal.send(Internal::Discovery(event)).is_err() {
                            break;
                        }
                    }
                });
            }
            Err(err) => {
                self.discovery_status = DiscoveryStatus::Unavailable(err);
                let failures = self.discovery_retry.map_or(0, |(_, n)| n) + 1;
                let wait = Duration::from_secs((2u64 << failures.min(5)).min(60));
                self.discovery_retry = Some((Instant::now() + wait, failures));
            }
        }
    }

    /// Loads interrupted transfers from disk (resume after restart).
    fn restore(&mut self) {
        let now = unix_now();
        for journal in self.ctx.state.incoming().list_journals() {
            if now.saturating_sub(journal.created) > STALE_JOURNAL_SECS {
                remove_partials(&journal);
                let _ = self.ctx.state.incoming().remove(&journal.transfer_id);
                continue;
            }
            let mut snap = blank_snapshot(journal.transfer_id, Direction::Incoming);
            snap.peer_id = Some(journal.peer_id);
            snap.peer_name = journal.peer_name.clone();
            snap.label = journal.label.clone();
            snap.total_bytes = journal.total_bytes;
            snap.bytes_done = journal.verified_bytes();
            snap.saved_to = Some(journal.destination.clone());
            snap.state = TransferState::Interrupted {
                reason: format!("Waiting for {} to resume.", journal.peer_name),
                retrying: false,
            };
            self.insert(snap, None);
        }
        for record in self.ctx.state.outgoing().list::<OutgoingRecord>() {
            let mut snap = blank_snapshot(record.transfer_id, Direction::Outgoing);
            snap.peer_id = Some(record.peer_id);
            snap.peer_name = record.peer_name.clone();
            snap.peer_platform = record.peer_platform.clone();
            fill_from_manifest(&mut snap, &record.manifest);
            snap.state = TransferState::Interrupted {
                reason: "Interrupted when the app closed.".into(),
                retrying: false,
            };
            let plan = OutgoingPlan {
                target: Target::Peer(record.peer_id),
                manifest: Some(Arc::new(record.manifest.clone())),
                resume: true,
                paths: Vec::new(),
            };
            self.insert(snap, Some(plan));
            if let Some(t) = self.transfers.get_mut(&record.transfer_id) {
                t.outgoing.as_mut().expect("just set").target = if record.addrs.is_empty() {
                    Target::Peer(record.peer_id)
                } else {
                    Target::Address {
                        addr: record.addrs[0],
                        peer_id: Some(record.peer_id),
                    }
                };
            }
        }
        self.tidy();
    }

    /// Copies of picked files nothing needs any more go, at once: DexDrop's
    /// `staging` and NSH's picker copies (`nsh-picker`, `nsh-picked-*` in
    /// the app's cache). Kept: what the app has selected, what unfinished
    /// transfers and the open send group read, and copies written in the
    /// last minute (a pick being copied, not yet in the selection). Run at
    /// start, when the selection changes and when a transfer ends, so a
    /// picked 1 GB video does not stay in the app's storage.
    fn tidy(&self) {
        let needed = self.needed_sources();
        let staging = self.ctx.state.staging();
        let mut roots = vec![(staging.clone(), FRESH)];
        for dir in picker_dirs(&staging) {
            // A computer's temporary folder is shared with other apps:
            // there only what is an hour old goes.
            let shared = cfg!(not(any(target_os = "android", target_os = "ios")))
                && dir.parent() == Some(std::env::temp_dir().as_path());
            roots.push((
                dir,
                if shared {
                    Duration::from_secs(3600)
                } else {
                    FRESH
                },
            ));
        }
        for (root, after) in roots {
            // What is inside each root: the roots stay (NSH writes into
            // its own; staging is made again when needed anyway).
            match std::fs::read_dir(&root) {
                Ok(entries) if root.is_dir() => {
                    for e in entries.flatten() {
                        purge_tree(&e.path(), &needed, after);
                    }
                }
                _ => purge_tree(&root, &needed, after),
            }
        }
    }

    /// The source files the selection, unfinished transfers and the open
    /// send group read.
    fn needed_sources(&self) -> Vec<std::path::PathBuf> {
        let mut needed: Vec<std::path::PathBuf> = self.selected.clone();
        for t in self.transfers.values() {
            // A failed transfer can still be retried (it reads again).
            if t.snap.state.is_finished() && !matches!(t.snap.state, TransferState::Failed(_)) {
                continue;
            }
            let Some(plan) = t.outgoing.as_ref() else {
                continue;
            };
            needed.extend(plan.paths.iter().cloned());
            if let Some(m) = &plan.manifest {
                needed.extend(m.entries.iter().filter_map(|e| e.source.clone()));
            }
        }
        if let Some((_, paths, _)) = &self.group_manifest {
            needed.extend(paths.iter().cloned());
        }
        needed
    }

    /// What the app has selected now: a send group with another selection
    /// is over (its transfers keep what they read until they end), and
    /// copies nothing needs go.
    fn keep_picked(&mut self, paths: Vec<PathBuf>) {
        if self
            .group_manifest
            .as_ref()
            .is_some_and(|(_, group, _)| *group != paths)
        {
            self.group_manifest = None;
        }
        let dropped: Vec<PathBuf> = self
            .selected
            .iter()
            .filter(|p| !paths.contains(p))
            .cloned()
            .collect();
        self.selected = paths;
        self.release(dropped);
        self.tidy();
    }

    /// Copies among `paths` (whole picks: a file or a folder) that nothing
    /// needs go now, however new: they were read, or put aside.
    fn release(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let staging = self.ctx.state.staging();
        let needed = self.needed_sources();
        for p in paths {
            if is_copy(&p, &staging)
                && !needed.iter().any(|n| p.starts_with(n) || n.starts_with(&p))
            {
                let _ = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
            }
        }
    }

    fn insert(&mut self, snap: TransferSnapshot, outgoing: Option<OutgoingPlan>) {
        let id = snap.id;
        let (control, _) = watch::channel(Control::Run);
        self.emit(Event::Transfer(snap.clone()));
        if !self.transfers.contains_key(&id) {
            self.order.push(id);
        }
        self.transfers.insert(
            id,
            Transfer {
                snap,
                live: Arc::new(Mutex::new(Live::default())),
                control,
                decide: None,
                request: None,
                outgoing,
                running: false,
                rate: RateMeter::default(),
                peer_key: None,
                waiting: None,
                takeover: None,
            },
        );
    }

    async fn run(
        &mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut internal: mpsc::UnboundedReceiver<Internal>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut slow_tick = tokio::time::interval(Duration::from_secs(5));
        for event in std::mem::take(&mut self.config.discovered) {
            self.discovery_event(event);
        }
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Shutdown) | None => break,
                    Some(command) => self.command(command),
                },
                Some(message) = internal.recv() => self.internal(message),
                _ = tick.tick() => self.sample(),
                _ = slow_tick.tick() => self.housekeeping(),
            }
        }
        self.shutdown();
        if lock(&self.ctx.hosted).take().is_some()
            && let Some(link) = self.ctx.direct.clone()
        {
            let _ = tokio::task::spawn_blocking(move || link.stop()).await;
        }
        // Iroh says goodbye to peers and relays before the runtime stops.
        if let Some(endpoint) = self.ctx.remote.clone() {
            let _ = tokio::time::timeout(Duration::from_secs(2), endpoint.close()).await;
        }
    }

    fn shutdown(&mut self) {
        for t in self.transfers.values() {
            if t.running {
                let _ = t.control.send(Control::Pause);
            }
        }
        self.listener_task.abort();
        if let Some(task) = &self.remote_task {
            task.abort();
        }
        self.discovery = None;
        self.emit(Event::Stopped);
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, command: Command) {
        match command {
            Command::SendFiles { target, paths } => self.send_files(vec![target], paths, None),
            Command::Send {
                targets,
                paths,
                group,
            } => self.send_files(targets, paths, group),
            Command::Respond {
                id,
                accept,
                trust,
                conflict,
            } => self.respond(id, accept, trust, conflict),
            Command::Pause(id) => {
                if let Some(t) = self.transfers.get_mut(&id)
                    && t.snap.can_pause()
                {
                    let _ = t.control.send(Control::Pause);
                    if !t.running {
                        t.snap.state = TransferState::Paused { by_peer: false };
                        let _ = self.events.send(Event::Transfer(t.snap.clone()));
                    }
                }
            }
            Command::Resume(id) => self.resume(id),
            Command::Cancel(id) => self.cancel(id),
            Command::Dismiss(id) => {
                if self
                    .transfers
                    .get(&id)
                    .is_some_and(|t| t.snap.can_dismiss())
                {
                    self.transfers.remove(&id);
                    self.order.retain(|x| x != &id);
                    self.emit(Event::TransferRemoved(id));
                }
            }
            Command::ClearFinished => {
                let finished: Vec<_> = self
                    .transfers
                    .iter()
                    .filter(|(_, t)| t.snap.can_dismiss())
                    .map(|(id, _)| *id)
                    .collect();
                for id in finished {
                    self.transfers.remove(&id);
                    self.order.retain(|x| x != &id);
                    self.emit(Event::TransferRemoved(id));
                }
            }
            Command::CreateInvitation => self.create_invitation(),
            Command::CreateCode => self.new_code(),
            Command::CloseInvitations => {
                // What was shown closes; a token handed over Bluetooth
                // stays until used or expired (ADR-020).
                lock(&self.ctx.invitations).close_shown();
                self.invitation_lacks_relay = false;
                self.shown_invitation = None;
                self.shown_code = None;
                self.readvertise();
                self.emit(Event::InvitationsClosed);
                // The user's own link: no one else can join without an
                // invitation (once nothing waits on it). A link a handover
                // or an offer started stops when idle.
                if self.link_owner == Some(LinkOwner::User) {
                    self.stop_hosting_when_idle();
                } else if matches!(self.direct_state, DirectState::Failed(_)) {
                    self.direct_state = DirectState::Off;
                    self.emit_status();
                }
            }
            Command::HostDirectLink => self.host_direct_link(),
            Command::Take(text) => {
                let ctx = self.ctx.clone();
                let internal = self.ctx.internal.clone();
                tokio::spawn(async move {
                    if let Err(why) = crate::incoming::take(ctx, text).await {
                        let _ = internal.send(Internal::TakeFailed(why));
                    }
                });
            }
            // Receive's Stop, or the page that showed Send's invitation
            // closing: the user's own link only.
            Command::StopDirectLink => match self.link_owner {
                Some(LinkOwner::User) => self.stop_hosting_when_idle(),
                _ if matches!(self.direct_state, DirectState::Failed(_)) => {
                    self.direct_state = DirectState::Off;
                    self.emit_status();
                }
                _ => {}
            },
            Command::SetDeviceName(name) => {
                let name: String = name.trim().chars().take(48).collect();
                if name.is_empty() {
                    self.notice(NoticeKind::Error, "The device name cannot be empty.");
                    return;
                }
                self.update_settings(|s| s.device_name = name);
                self.readvertise();
                self.emit_status();
            }
            Command::SetAvatar(avatar) => {
                let avatar = dexdrop_core::avatar::Avatar::clean(avatar.as_deref());
                self.update_settings(|s| s.avatar = avatar);
                self.readvertise();
                self.emit_status();
            }
            Command::SetVisible(visible) => {
                self.update_settings(|s| s.visible = visible);
                self.readvertise();
                self.emit_status();
            }
            Command::SetDownloadDir(dir) => self.update_settings(|s| s.download_dir = dir),
            Command::SetAutoAcceptTrusted(on) => {
                self.update_settings(|s| s.auto_accept_trusted = on)
            }
            Command::SetCloseSend(on) => self.update_settings(|s| s.close_send = on),
            Command::Seeking(on) => {
                let was = self.seeking.swap(on, std::sync::atomic::Ordering::Relaxed);
                if was != on
                    && let Some(radio) = self.ctx.radio.clone()
                {
                    tokio::task::spawn_blocking(move || radio.seeking(on));
                }
            }
            Command::SetKeepHistory(on) => {
                self.update_settings(|s| s.keep_history = on);
                if !on {
                    self.clear_history();
                }
            }
            Command::SetAllowMetered(on) => self.update_settings(|s| s.allow_metered = on),
            Command::SetMenuBar(on) => self.update_settings(|s| s.menu_bar = on),
            Command::SetShortcut(keys) => self.update_settings(|s| s.shortcut = keys),
            Command::SetSounds(on) => self.update_settings(|s| s.sounds = on),
            Command::SetClipboard(clipboard) => {
                let off = !clipboard.enabled;
                self.update_settings(|s| s.clipboard = clipboard);
                if off {
                    // Off: nothing more goes out; the connections go, but
                    // my devices' links, which are not the clipboard's.
                    self.clip_channels.retain(|_, (_, keep)| *keep);
                    self.clip_latest = None;
                }
            }
            Command::AddMyDevice {
                target,
                name,
                clipboard,
            } => self.add_my_device(target, name, clipboard),
            Command::CancelPairing => {
                if let Some(task) = self.pairing_task.take() {
                    task.abort();
                }
                self.set_pairing(Pairing::Idle);
            }
            Command::RespondPair {
                id,
                accept,
                clipboard,
            } => self.respond_pair(id, accept, clipboard),
            Command::RemoveMyDevice(peer_id) => self.remove_my_device(peer_id),
            Command::SetPeerClipboard { peer_id, on } => self.set_peer_clipboard(peer_id, on),
            Command::ShareClipboard(content) => self.share_clipboard(content),
            Command::SetBackground(on) => self.update_settings(|s| s.background = on),
            Command::SetPeerAutoAccept {
                peer_id,
                auto_accept,
            } => {
                if let Some(peer) = self.trust.peers.iter_mut().find(|p| p.peer_id == peer_id) {
                    peer.auto_accept = auto_accept;
                    let _ = self.trust.save(&self.ctx.state.trusted());
                    self.emit(Event::Trusted(self.trust.peers.clone()));
                }
            }
            Command::ForgetPeer(peer_id) => {
                self.drop_link(peer_id);
                if self.trust.forget(&peer_id) {
                    let _ = self.trust.save(&self.ctx.state.trusted());
                    self.emit(Event::Trusted(self.trust.peers.clone()));
                }
                let forgot = lock(&self.ctx.known).forget(&peer_id);
                if forgot {
                    let _ = lock(&self.ctx.known).save(&self.ctx.state.known());
                }
                self.emit_peers();
            }
            Command::ClearHistory => self.clear_history(),
            Command::KeepPicked(paths) => self.keep_picked(paths),
            Command::RemoveHistory(id) => {
                let before = self.history.entries.len();
                self.history.entries.retain(|e| e.transfer_id != id);
                if self.history.entries.len() != before {
                    let _ = self.history.save(&self.ctx.state.history());
                    self.emit(Event::History(self.history.entries.clone()));
                }
            }
            Command::SetInternet(on) => self.update_settings(|s| s.internet = on),
            Command::StartWebShare { paths } => self.start_web_share(paths),
            Command::StopWebShare => self.stop_web_share(),
            Command::AllowBrowser { id, allow } => {
                if let Some((share, _)) = &self.web
                    && share.allow(&id, allow)
                {
                    self.emit_web();
                }
            }
            Command::LocalNetworkExplained => {
                self.update_settings(|s| s.local_network_explained = true);
                if self.config.discovery && self.discovery.is_none() {
                    self.start_discovery();
                    self.advertised = None;
                    self.readvertise();
                    self.emit_status();
                }
            }
            Command::RefreshDiscovery => {
                // Bluetooth may have been turned on or allowed meanwhile.
                self.radio_failed = None;
                // The app came back (from the background, from sleep) or
                // the user asked: discovery runs again if it had stopped,
                // the network is read anew, and what stalled tries again.
                if self.config.discovery
                    && !self.awaiting_explanation()
                    && !matches!(self.discovery_status, DiscoveryStatus::Active)
                {
                    self.discovery = None;
                    self.start_discovery();
                }
                self.network_changed(local_addrs());
                self.advertised = None;
                self.readvertise();
                self.emit_status();
                self.nudge(None);
            }
            Command::ExportDiagnostics => {
                let report = self.diagnostics();
                // The radio's own account comes from its platform (a call
                // into Java on Android): read off the engine's thread.
                let radio = self.ctx.radio.clone();
                let state = self.radio_state.clone();
                let events = self.events.clone();
                tokio::task::spawn_blocking(move || {
                    let status = radio.as_ref().and_then(|r| r.status());
                    let report = with_radio(&report, state.as_ref(), status.as_deref());
                    let _ = events.send(Event::Diagnostics(report));
                });
            }
            Command::Shutdown => {}
        }
    }

    // ------------------------------------------------ Universal Clipboard

    /// This device's milliseconds for the clipboard's rules.
    fn clip_now(&self) -> u64 {
        self.clip_epoch.elapsed().as_millis() as u64
    }

    /// The trusted devices Universal Clipboard is on for.
    fn clip_peers(&self) -> Vec<PeerId> {
        let me = self.ctx.identity.peer_id();
        self.trust
            .peers
            .iter()
            .filter(|t| t.clipboard && t.peer_id != me)
            .map(|t| t.peer_id)
            .collect()
    }

    /// This device's clipboard changed: a new copy goes to every device
    /// Universal Clipboard is on for; what this device just put there, or
    /// what it held already, does not.
    fn share_clipboard(&mut self, content: dexdrop_core::clipboard::ClipContent) {
        let settings = lock(&self.ctx.settings).clipboard.clone();
        if !settings.allows(&content) {
            return;
        }
        let now = self.clip_now();
        let after = self.clip.current_hash();
        if !self.clip.local(content.hash(), now) {
            return;
        }
        let item = crate::clip::ClipItem {
            id: dexdrop_core::random_bytes(),
            copied: Instant::now(),
            content: Arc::new(content),
            after,
        };
        self.clip_latest = Some((item.clone(), std::collections::HashSet::new()));
        for peer in self.clip_peers() {
            self.clip_send(peer, item.clone());
        }
    }

    /// Hands `item` to `peer`'s channel, starting it (again) when needed.
    fn clip_send(&mut self, peer: PeerId, item: crate::clip::ClipItem) {
        if let Some((tx, _)) = self.clip_channels.get(&peer)
            && tx.send(crate::clip::Feed::Item(item.clone())).is_ok()
        {
            return;
        }
        let tx = self.spawn_channel(peer);
        let _ = tx.send(crate::clip::Feed::Item(item));
    }

    /// Starts `peer`'s channel: kept for good when it is one of my devices
    /// (its link, ADR-026), else for a while after each item.
    fn spawn_channel(&mut self, peer: PeerId) -> mpsc::UnboundedSender<crate::clip::Feed> {
        let keep = self.trust.get(&peer).is_some_and(|t| t.mine);
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(crate::clip::channel(self.ctx.clone(), peer, rx, keep));
        self.clip_channels.insert(peer, (tx.clone(), keep));
        tx
    }

    /// `peer` is in sight again: it gets the latest item if it has not and
    /// the item is fresh.
    fn clip_nudge(&mut self, peer: PeerId) {
        // One of my devices back in sight: its link, if down, is made again
        // now rather than after its wait.
        if let Some((tx, true)) = self.clip_channels.get(&peer)
            && !self.links.contains_key(&peer)
            && !self
                .clip_nudged
                .get(&peer)
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
        {
            let _ = tx.send(crate::clip::Feed::Wake);
        }
        let settings = lock(&self.ctx.settings).clipboard.clone();
        let Some((item, sent)) = self.clip_latest.clone() else {
            return;
        };
        if !settings.enabled
            || sent.contains(&peer)
            || item.copied.elapsed() > Duration::from_secs(settings.expire_secs)
            || !self.clip_peers().contains(&peer)
            || self
                .clip_nudged
                .get(&peer)
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        self.clip_nudged.insert(peer, Instant::now());
        self.clip_send(peer, item);
    }

    /// A trusted device in Bluetooth range asks to send a short text: it
    /// gets a single-use key, sealed to its fresh one and signed by this
    /// device (as a handover's invitation).
    fn clip_ble_ask(&mut self, id: u64, from: PeerId, key: [u8; 32]) {
        let enabled = lock(&self.ctx.settings).clipboard.enabled;
        if !enabled || !self.trust.get(&from).is_some_and(|t| t.clipboard) {
            self.respond_ble(id, crate::ble::refusal("Universal Clipboard is off."));
            return;
        }
        self.clip_tickets
            .retain(|_, (_, at)| at.elapsed() < crate::ble::HANDOVER_TIMEOUT);
        let ticket: [u8; 32] = dexdrop_core::random_bytes();
        self.clip_tickets.insert(from, (ticket, Instant::now()));
        let request = crate::ble::Request {
            from,
            need_direct: false,
            aware: false,
            hosts: false,
            hosting: false,
            key,
        };
        let sealed = crate::ble::seal_answer(
            &self.ctx.identity,
            &request,
            &Ok(dexdrop_core::hex(&ticket)),
        );
        self.respond_ble(id, sealed);
    }

    /// The item a device asked for a key for: opened with that key, checked
    /// as one that came over the network, answered.
    fn clip_ble_item(&mut self, id: u64, from: PeerId, sealed: &[u8]) {
        let opened = self
            .clip_tickets
            .remove(&from)
            .filter(|(_, at)| at.elapsed() < crate::ble::HANDOVER_TIMEOUT)
            .and_then(|(key, _)| crate::clip::open_ble(&key, &from, sealed));
        let Some((header, content)) = opened else {
            self.respond_ble(id, crate::ble::refusal("An unreadable item."));
            return;
        };
        let (answer, mut outcome) = tokio::sync::oneshot::channel();
        let name = lock(&self.ctx.ble_peers)
            .get(&from)
            .map(|r| r.card.name.clone())
            .unwrap_or_default();
        self.clip_arrived(crate::clip::ClipArrived {
            peer_id: from,
            peer_name: name,
            header,
            content,
            answer,
        });
        let outcome = outcome
            .try_recv()
            .unwrap_or(dexdrop_core::clipboard::ClipOutcome::Refused);
        self.respond_ble(id, crate::ble::clip_taken(outcome));
    }

    fn clip_delivered(
        &mut self,
        peer: PeerId,
        item_id: [u8; 16],
        outcome: dexdrop_core::clipboard::ClipOutcome,
    ) {
        tracing::debug!(
            "clipboard: {:?} at {}",
            outcome,
            dexdrop_core::hex(&peer.0[..4])
        );
        self.emit(Event::ClipboardSent {
            peer_id: peer,
            outcome,
        });
        if let Some((item, sent)) = &mut self.clip_latest
            && item.id == item_id
        {
            sent.insert(peer);
        }
    }

    /// An item copied on a device came in: for this device's clipboard
    /// when the device is trusted and turned on, its kind and size allowed,
    /// it is fresh, and nothing newer is on the clipboard.
    fn clip_arrived(&mut self, arrived: crate::clip::ClipArrived) {
        use dexdrop_core::clipboard::{Arrival, ClipOutcome};
        let settings = lock(&self.ctx.settings).clipboard.clone();
        let turned_on = self
            .trust
            .get(&arrived.peer_id)
            .is_some_and(|t| t.clipboard);
        let fresh = arrived.header.age_ms <= settings.expire_secs.saturating_mul(1000);
        let outcome = if !turned_on || !fresh || !settings.allows(&arrived.content) {
            ClipOutcome::Refused
        } else {
            let now = self.clip_now();
            match self.clip.arrived_after(
                arrived.peer_id,
                arrived.content.hash(),
                arrived.header.age_ms,
                now,
                arrived.header.after,
            ) {
                Arrival::Apply => {
                    let name = self
                        .trust
                        .get(&arrived.peer_id)
                        .map(|t| t.name.clone())
                        .unwrap_or(arrived.peer_name);
                    self.emit(Event::Clipboard(dexdrop_core::api::ClipArrival {
                        item_id: arrived.header.item_id,
                        from: arrived.peer_id,
                        from_name: name,
                        content: arrived.content,
                        received_ms: std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0),
                    }));
                    ClipOutcome::Applied
                }
                Arrival::Duplicate | Arrival::Stale => ClipOutcome::Ignored,
            }
        };
        let _ = arrived.answer.send(outcome);
    }

    /// Universal Clipboard with one trusted device, or not.
    fn set_peer_clipboard(&mut self, peer_id: PeerId, on: bool) {
        let Some(peer) = self.trust.peers.iter_mut().find(|t| t.peer_id == peer_id) else {
            return;
        };
        peer.clipboard = on;
        let mine = peer.mine;
        let _ = self.trust.save(&self.ctx.state.trusted());
        // Off: its connection goes, unless it is one of my devices' link.
        if !on && !mine {
            self.clip_channels.remove(&peer_id);
        }
        self.emit(Event::Trusted(self.trust.peers.clone()));
    }

    // ------------------------------------------------------- My Devices

    fn set_pairing(&mut self, pairing: Pairing) {
        self.pairing = pairing.clone();
        self.emit(Event::Pairing(pairing));
    }

    /// Asks the device `target` reaches to be one of mine (one asking at a
    /// time: a new one replaces it).
    fn add_my_device(&mut self, target: Target, name: String, clipboard: bool) {
        if let Some(task) = self.pairing_task.take() {
            task.abort();
        }
        let task = tokio::spawn(crate::mine::ask(self.ctx.clone(), target, name, clipboard));
        self.pairing_task = Some(task.abort_handle());
    }

    /// A device asks to be one of mine: one already mine is answered yes at
    /// once; otherwise the user is asked (one question at a time).
    fn pair_asked(&mut self, asked: crate::mine::PairAsked) {
        if let Some(t) = self.trust.get(&asked.peer_id).filter(|t| t.mine) {
            let clipboard = t.clipboard;
            let _ = asked.answer.send((true, clipboard));
            self.make_mine(crate::mine::Paired {
                peer_id: asked.peer_id,
                name: asked.name,
                platform: asked.platform,
                avatar: asked.avatar,
                key: asked.key,
                clipboard,
            });
            return;
        }
        if self.pair_asked.is_some() {
            let _ = asked.answer.send((false, false));
            return;
        }
        let id = self.next_pair;
        self.next_pair += 1;
        self.emit(Event::PairRequest(Some(PairRequest {
            id,
            peer_id: asked.peer_id,
            name: asked.name.clone(),
            platform: asked.platform.clone(),
            avatar: asked.avatar.clone(),
            sas: asked.sas.clone(),
            clipboard: asked.clipboard,
            route: asked.route,
        })));
        self.pair_asked = Some((id, asked));
    }

    fn respond_pair(&mut self, id: u64, accept: bool, clipboard: bool) {
        let Some((asked_id, _)) = &self.pair_asked else {
            return;
        };
        if *asked_id != id {
            return;
        }
        let Some((_, asked)) = self.pair_asked.take() else {
            return;
        };
        self.emit(Event::PairRequest(None));
        let _ = asked.answer.send((accept, clipboard));
        if accept {
            let name = asked.name.clone();
            self.make_mine(crate::mine::Paired {
                peer_id: asked.peer_id,
                name: asked.name,
                platform: asked.platform,
                avatar: asked.avatar,
                key: asked.key,
                clipboard,
            });
            self.notice(
                NoticeKind::Success,
                format!("{name} is one of your devices."),
            );
        }
    }

    /// `paired` is one of my devices: trusted, accepted without asking, its
    /// clipboard shared as chosen (Universal Clipboard turned on for it),
    /// its internet address kept, and kept connected.
    fn make_mine(&mut self, paired: crate::mine::Paired) {
        let crate::mine::Paired {
            peer_id,
            name,
            platform,
            avatar,
            key,
            clipboard,
        } = paired;
        self.trust.trust(TrustedPeer {
            peer_id,
            name: name.clone(),
            platform: platform.clone(),
            auto_accept: true,
            added: self
                .trust
                .get(&peer_id)
                .map(|t| t.added)
                .unwrap_or_else(unix_now),
            avatar: avatar.clone(),
            clipboard,
            mine: true,
        });
        let _ = self.trust.save(&self.ctx.state.trusted());
        if clipboard && !lock(&self.ctx.settings).clipboard.enabled {
            // Android's clipboard carries text only.
            let images = self.ctx.platform != "android";
            self.update_settings(|s| {
                s.clipboard.enabled = true;
                s.clipboard.images = s.clipboard.images && images;
            });
        }
        if let Some(key) = key {
            self.remember(peer_id, name, platform, avatar, key);
        }
        self.emit(Event::Trusted(self.trust.peers.clone()));
        self.emit_peers();
        // A channel it had as a trusted device becomes its kept link.
        if self
            .clip_channels
            .get(&peer_id)
            .is_some_and(|(_, keep)| !keep)
        {
            self.clip_channels.remove(&peer_id);
        }
        self.ensure_links();
    }

    /// No longer one of my devices: still trusted, no longer kept connected
    /// or accepted without asking.
    fn remove_my_device(&mut self, peer_id: PeerId) {
        let Some(peer) = self.trust.peers.iter_mut().find(|t| t.peer_id == peer_id) else {
            return;
        };
        peer.mine = false;
        peer.auto_accept = false;
        let _ = self.trust.save(&self.ctx.state.trusted());
        self.drop_link(peer_id);
        self.emit(Event::Trusted(self.trust.peers.clone()));
    }

    /// Each of my devices has its kept link.
    fn ensure_links(&mut self) {
        let mine: Vec<PeerId> = self
            .trust
            .peers
            .iter()
            .filter(|t| t.mine)
            .map(|t| t.peer_id)
            .collect();
        for peer in mine {
            let alive = self
                .clip_channels
                .get(&peer)
                .is_some_and(|(tx, keep)| *keep && !tx.is_closed());
            if !alive {
                self.spawn_channel(peer);
            }
        }
    }

    /// `peer`'s channel and link go.
    fn drop_link(&mut self, peer: PeerId) {
        self.clip_channels.remove(&peer);
        if self.links.remove(&peer).is_some() {
            self.emit_links();
        }
    }

    /// Starts sharing with a browser on the local network (ADR-029): the
    /// selection is read off the engine's thread, the port bound, then the
    /// page served until stopped.
    fn start_web_share(&mut self, paths: Vec<PathBuf>) {
        if self.web.is_some() || self.web_starting {
            self.stop_web_share();
        }
        let assets = self.config.web_bundle;
        if !assets.iter().any(|a| a.path == "/index.html") {
            self.notice(
                NoticeKind::Error,
                "This version of DexDrop cannot share with a browser.",
            );
            self.emit(Event::WebShare(None));
            return;
        }
        self.web_starting = true;
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let started = async {
                let manifest = if paths.is_empty() {
                    None
                } else {
                    let read = tokio::task::spawn_blocking(move || Manifest::build(&paths))
                        .await
                        .map_err(|_| "The files could not be read.".to_string())?;
                    Some(read.map_err(|e| format!("The files could not be read ({e})."))?)
                };
                let listener = crate::webshare::bind()
                    .map_err(|_| "No port is free to share on.".to_string())?;
                let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
                let share = Arc::new(crate::webshare::Share::new(manifest.as_ref(), port, assets));
                let task =
                    tokio::spawn(crate::webshare::serve(ctx.clone(), share.clone(), listener));
                Ok::<_, String>((share, task))
            };
            let _ = ctx.internal.send(Internal::WebStarted(started.await));
        });
    }

    /// Stops sharing with a browser: what a browser downloaded in part is
    /// cancelled (nothing downloaded: no trace), what it was sending ends.
    fn stop_web_share(&mut self) {
        self.web_starting = false;
        let Some((share, task)) = self.web.take() else {
            self.emit(Event::WebShare(None));
            return;
        };
        task.abort();
        let (downloads, uploads) = share.take_unfinished();
        for (id, _live, any) in downloads {
            if any {
                self.web_download_ended(id, false);
            } else if let Some(t) = self.transfers.remove(&id) {
                self.order.retain(|o| *o != id);
                drop(t);
                self.emit(Event::TransferRemoved(id));
            }
        }
        for ended in uploads {
            self.incoming_ended(
                ended.id,
                Ok(SessionEnd::Cancelled { by_peer: false }),
                ended.journal,
            );
        }
        self.emit(Event::WebShare(None));
    }

    /// A browser's downloads ended: every file (complete), or sharing
    /// stopped first.
    fn web_download_ended(&mut self, id: TransferId, complete: bool) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        t.running = false;
        apply_live(&mut t.snap, &t.live);
        t.snap.average_rate = t.rate.average(t.snap.bytes_done);
        t.snap.rate = None;
        t.snap.eta = None;
        t.snap.current = None;
        t.snap.state = if complete {
            t.snap.bytes_done = t.snap.total_bytes;
            TransferState::Completed
        } else {
            TransferState::Cancelled { by_peer: false }
        };
        let snap = t.snap.clone();
        self.emit(Event::Transfer(snap.clone()));
        self.record_history(&snap);
        if complete {
            self.notice(
                NoticeKind::Success,
                format!("Sent {} to {}.", snap.label, snap.peer_name),
            );
        }
    }

    /// What sharing with a browser shows: where to open it, and who did.
    fn emit_web(&mut self) {
        let Some((share, _)) = &self.web else {
            return;
        };
        let port = share.port;
        let hosted = lock(&self.ctx.hosted).clone();
        let mut ips: Vec<IpAddr> = Vec::new();
        if let Some(h) = &hosted {
            ips.push(h.ip);
        }
        let mut lan: Vec<IpAddr> = self
            .addrs
            .iter()
            .copied()
            .filter(|ip| !ip.is_loopback() && !ips.contains(ip))
            .collect();
        // IPv4 first: shorter to type, and what every network gives.
        lan.sort_by_key(|ip| !ip.is_ipv4());
        ips.extend(lan);
        let urls = ips
            .iter()
            .map(|ip| match ip {
                IpAddr::V4(v4) => format!("http://{v4}:{port}"),
                IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
            })
            .collect();
        let state = dexdrop_core::api::WebShare {
            urls,
            port,
            files: share.files.len() as u64,
            bytes: share.bytes(),
            browsers: share
                .browsers()
                .into_iter()
                .map(|b| dexdrop_core::api::WebBrowser {
                    id: b.id,
                    addr: b.addr,
                    name: b.name,
                    allowed: b.allowed,
                })
                .collect(),
            network: hosted.map(|h| dexdrop_core::api::WebNetwork {
                ssid: h.ssid,
                passphrase: h.passphrase,
            }),
        };
        self.emit(Event::WebShare(Some(state)));
    }

    fn emit_links(&self) {
        let mut links: Vec<DeviceLink> = self
            .links
            .iter()
            .map(|(peer_id, route)| DeviceLink {
                peer_id: *peer_id,
                route: *route,
            })
            .collect();
        links.sort_by_key(|l| l.peer_id.0);
        self.emit(Event::Links(links));
    }

    fn update_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        let settings = {
            let mut settings = lock(&self.ctx.settings);
            f(&mut settings);
            settings.clone()
        };
        if let Err(err) = settings.save(&self.ctx.state.settings()) {
            self.notice(NoticeKind::Error, format!("Could not save settings: {err}"));
        }
        self.emit(Event::Settings(settings));
    }

    fn clear_history(&mut self) {
        self.history.entries.clear();
        let _ = self.history.save(&self.ctx.state.history());
        self.emit(Event::History(Vec::new()));
    }

    /// Sends `paths` to each of `targets`: a transfer each, all started
    /// from one reading of the selection, in parallel (each its own TLS
    /// session, consent and journal).
    fn send_files(&mut self, targets: Vec<Target>, paths: Vec<PathBuf>, group: Option<TransferId>) {
        if paths.is_empty() {
            return;
        }
        let ids: Vec<TransferId> = targets
            .into_iter()
            .filter_map(|target| self.new_outgoing(target, &paths, group))
            .collect();
        if ids.is_empty() {
            return;
        }
        // More devices for the same group and selection: no second reading.
        if let Some((g, p, manifest)) = &self.group_manifest
            && Some(*g) == group
            && *p == paths
        {
            let manifest = manifest.clone();
            for id in ids {
                self.manifest_ready(id, manifest.clone());
            }
            return;
        }
        let internal = self.ctx.internal.clone();
        tokio::task::spawn_blocking(move || {
            let result = Manifest::build(&paths).map_err(|e| e.to_string());
            let _ = internal.send(Internal::ManifestReady {
                ids,
                group,
                paths,
                result,
            });
        });
    }

    /// A transfer of `paths` to `target`, preparing; `None` when the
    /// target is not valid (the user was told).
    fn new_outgoing(
        &mut self,
        target: Target,
        paths: &[PathBuf],
        group: Option<TransferId>,
    ) -> Option<TransferId> {
        let id = dexdrop_core::random_id();
        let mut snap = blank_snapshot(id, Direction::Outgoing);
        match &target {
            Target::Peer(peer_id) => {
                snap.peer_id = Some(*peer_id);
                if let Some(peer) = lock(&self.ctx.peers).get(peer_id) {
                    snap.peer_name = peer.name.clone();
                    snap.peer_platform = peer.platform.clone();
                } else if let Some(trusted) = self.trust.get(peer_id) {
                    snap.peer_name = trusted.name.clone();
                    snap.peer_platform = trusted.platform.clone();
                } else if let Some(known) = lock(&self.ctx.known)
                    .peers
                    .iter()
                    .find(|k| k.peer_id == *peer_id)
                {
                    // Known from before, now over the internet.
                    snap.peer_name = known.name.clone();
                    snap.peer_platform = known.platform.clone();
                } else if let Some(in_range) = lock(&self.ctx.ble_peers).get(peer_id) {
                    // Found over Bluetooth or Wi-Fi Aware only: its card.
                    snap.peer_name = in_range.card.name.clone();
                    snap.peer_platform = in_range.card.platform.clone();
                }
            }
            Target::Invitation(text) => match invitation::Invitation::decode(text, unix_now()) {
                Ok(inv) => {
                    snap.peer_id = Some(inv.peer_id);
                    snap.peer_name = inv.name;
                }
                Err(err) => {
                    self.notice(NoticeKind::Error, err.to_string());
                    return None;
                }
            },
            Target::Code(code) => {
                if invitation::normalize_code(code).is_none() {
                    self.notice(
                        NoticeKind::Error,
                        "Codes have 8 letters and digits, like K7P2-QX9M.",
                    );
                    return None;
                }
                snap.peer_name = "Device with code".into();
            }
            Target::Address { addr, peer_id } => {
                snap.peer_id = *peer_id;
                snap.peer_name = addr.to_string();
            }
            // Whoever opens its invitation: a browser (over the internet),
            // or a device nearby or on the direct link this one hosts.
            Target::Browser => {
                snap.peer_name = "Whoever opens the invitation".into();
                snap.peer_platform = "web".into();
            }
        }
        snap.state = TransferState::Preparing;
        snap.group = group;
        snap.label = paths
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.insert(
            snap,
            Some(OutgoingPlan {
                target,
                manifest: None,
                resume: false,
                paths: paths.to_vec(),
            }),
        );
        Some(id)
    }

    /// The selection of transfer `id` is read: fill it in and start.
    fn manifest_ready(&mut self, id: TransferId, manifest: Arc<Manifest>) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        fill_from_manifest(&mut t.snap, &manifest);
        if let Some(plan) = &mut t.outgoing {
            plan.manifest = Some(manifest);
        }
        if t.snap.state == TransferState::Preparing {
            self.start_outgoing(id);
        }
    }

    fn start_outgoing(&mut self, id: TransferId) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        let Some(plan) = &mut t.outgoing else { return };
        let Some(manifest) = plan.manifest.clone() else {
            return;
        };
        if t.running {
            return;
        }
        let (control, control_rx) = watch::channel(Control::Run);
        t.control = control;
        t.running = true;
        *lock(&t.live) = Live::default();
        t.snap.state = TransferState::Connecting;
        let job = outgoing::Job {
            id,
            target: plan.target.clone(),
            manifest,
            resume: plan.resume,
            live: t.live.clone(),
            control: control_rx,
        };
        plan.resume = true;
        let _ = self.events.send(Event::Transfer(t.snap.clone()));
        tokio::spawn(outgoing::run(self.ctx.clone(), job));
    }

    fn resume(&mut self, id: TransferId) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        if !t.snap.can_resume() {
            return;
        }
        if t.running {
            let _ = t.control.send(Control::Run);
        } else {
            self.start_outgoing(id);
        }
    }

    fn cancel(&mut self, id: TransferId) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        if !t.snap.can_cancel() {
            return;
        }
        if t.running {
            let _ = t.control.send(Control::Cancel);
            return;
        }
        // Not connected: clean up locally.
        match t.snap.direction {
            Direction::Incoming => {
                if let Ok(Some(journal)) = self.ctx.state.incoming().load_journal(&id) {
                    remove_partials(&journal);
                }
                let _ = self.ctx.state.incoming().remove(&id);
            }
            Direction::Outgoing => {
                let _ = self.ctx.state.outgoing().remove(&id);
            }
        }
        t.snap.state = TransferState::Cancelled { by_peer: false };
        t.snap.rate = None;
        t.snap.eta = None;
        let snap = t.snap.clone();
        self.emit(Event::Transfer(snap.clone()));
        self.record_history(&snap);
    }

    fn respond(&mut self, id: TransferId, accept: bool, trust: bool, conflict: ConflictPolicy) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        let (Some(decide), Some((request, offer))) = (t.decide.take(), t.request.take()) else {
            return;
        };
        self.emit(Event::RequestClosed(id));
        if !accept {
            let _ = decide.send(Decision::Reject(RejectReason::Declined));
            let t = self.transfers.get_mut(&id).expect("present");
            t.snap.state = TransferState::Declined("You declined.".into());
            let snap = t.snap.clone();
            self.emit(Event::Transfer(snap.clone()));
            self.record_history(&snap);
            return;
        }
        // Measured again now (the request may have waited), less what the
        // transfers accepted before still have to write: two accepted at
        // once must not both count on the same free space.
        let free = self
            .free_space(&request.destination)
            .or(request.free_space)
            .map(|free| free.saturating_sub(self.reserved_bytes(id)));
        if free.is_some_and(|free| free < request.total_bytes) {
            let _ = decide.send(Decision::Reject(RejectReason::NotEnoughSpace));
            let t = self.transfers.get_mut(&id).expect("present");
            t.snap.state = TransferState::Failed("Not enough free space.".into());
            let _ = self.events.send(Event::Transfer(t.snap.clone()));
            self.notice(
                NoticeKind::Error,
                "There is not enough free space for this transfer.",
            );
            return;
        }
        // A browser on the local network has no key to trust (ADR-029).
        if trust && request.route != Route::LocalBrowser {
            self.trust.trust(TrustedPeer {
                peer_id: request.peer_id,
                name: request.peer_name.clone(),
                platform: request.peer_platform.clone(),
                // Trusted when accepting: its next transfers need no answer
                // (Settings and the device's row switch that off).
                auto_accept: true,
                added: unix_now(),
                avatar: request.peer_avatar.clone(),
                // Universal Clipboard with it unless it was turned off for
                // it before (ADR-024).
                clipboard: self.trust.get(&request.peer_id).is_none_or(|t| t.clipboard),
                // One of my devices stays one (ADR-026).
                mine: self.trust.get(&request.peer_id).is_some_and(|t| t.mine),
            });
            let _ = self.trust.save(&self.ctx.state.trusted());
            self.emit(Event::Trusted(self.trust.peers.clone()));
            self.emit_peers();
        }
        let journal = new_journal(&request, &offer, conflict);
        self.start_incoming(id, journal, decide);
    }

    /// Free space where `dir` is.
    fn free_space(&self, dir: &std::path::Path) -> Option<u64> {
        self.config
            .free_space
            .or_else(|| dexdrop_core::fsutil::available_space(dir))
    }

    /// What the accepted incoming transfers other than `except` still have
    /// to write: free space already spoken for (an interrupted one resumes
    /// into it).
    fn reserved_bytes(&self, except: TransferId) -> u64 {
        self.transfers
            .iter()
            .filter(|(id, t)| {
                **id != except
                    && t.snap.direction == Direction::Incoming
                    && t.snap.state != TransferState::Requested
                    && !t.snap.state.is_finished()
            })
            .map(|(_, t)| t.snap.total_bytes.saturating_sub(t.snap.bytes_done))
            .sum()
    }

    fn start_incoming(
        &mut self,
        id: TransferId,
        mut journal: ReceiveJournal,
        decide: oneshot::Sender<Decision>,
    ) {
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        let (control, control_rx) = watch::channel(Control::Run);
        t.control = control;
        t.running = true;
        *lock(&t.live) = Live::default();
        t.snap.saved_to = Some(journal.destination.clone());
        t.snap.state = TransferState::Transferring;
        let _ = self.ctx.state.incoming().save_journal(&mut journal);
        let decision = Decision::Accept {
            journal: Box::new(journal),
            live: t.live.clone(),
            control: control_rx,
        };
        if decide.send(decision).is_err() {
            t.running = false;
            t.snap.state = TransferState::Interrupted {
                reason: "The other device left.".into(),
                retrying: false,
            };
        }
        let _ = self.events.send(Event::Transfer(t.snap.clone()));
    }

    /// A new code for Receive, in place of the one before.
    fn new_code(&mut self) {
        let (code, expires) = lock(&self.ctx.invitations).create_code(self.config.invitation_ttl);
        self.shown_code = Some(expires);
        self.readvertise();
        self.emit(Event::Code { code, expires });
    }

    fn create_invitation(&mut self) {
        let addrs: Vec<SocketAddr> = self
            .addrs
            .iter()
            .take(4)
            .map(|ip| SocketAddr::new(*ip, self.port))
            .collect();
        let direct = self.direct_hint(false);
        if addrs.is_empty() && self.ctx.remote.is_none() && direct.is_none() {
            self.notice(
                NoticeKind::Error,
                "This device is not connected to a network.",
            );
            return;
        }
        let name = self.ctx.device_name();
        let remote = self.ctx.remote.as_ref().and_then(|endpoint| {
            Some(dexdrop_core::invitation::RemoteHint {
                key: self.ctx.identity.ed25519_key()?,
                relay: crate::remote::home_relay(endpoint),
            })
        });
        let mut inv = lock(&self.ctx.invitations).create(
            self.ctx.identity.peer_id(),
            &name,
            addrs,
            remote,
            self.config.invitation_ttl,
        );
        inv.direct = direct;
        self.shown_invitation = Some(inv.expires);
        self.invitation_lacks_relay = inv.remote.as_ref().is_some_and(|r| r.relay.is_none());
        if self.invitation_lacks_relay {
            self.wait_for_relay();
        }
        let text = inv.encode();
        // The QR code is the web page's link to it: the apps read the
        // invitation in it, and a phone's camera opens the page, which
        // sends to this device from a browser.
        let (qr_width, qr_modules) =
            invitation::qr_matrix(&invitation::link(&text)).unwrap_or((0, Vec::new()));
        self.emit(Event::Invitation(InvitationView {
            text,
            qr_width,
            qr_modules,
            expires: inv.expires,
        }));
    }

    /// Says `Internal::RelayKnown` once this device reaches its relay, or
    /// after `RELAY_WAIT` if it does not.
    fn wait_for_relay(&mut self) {
        if self.waiting_for_relay {
            return;
        }
        let Some(endpoint) = self.ctx.remote.clone() else {
            return;
        };
        self.waiting_for_relay = true;
        let internal = self.ctx.internal.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
            let _ = internal.send(Internal::RelayKnown);
        });
    }

    /// The invitation of a transfer that waits to be dialed (ADR-011
    /// phase 5, ADR-012): whoever opens it receives. It carries what this
    /// device can be reached by now: its addresses, the network it hosts,
    /// and its internet address (which a browser needs).
    fn waiting_invitation(&self, token: [u8; 16], expires: u64) -> String {
        let addrs: Vec<SocketAddr> = self
            .addrs
            .iter()
            .take(4)
            .map(|ip| SocketAddr::new(*ip, self.port))
            .collect();
        self.wait_invitation(token, expires, addrs).encode()
    }

    /// The invitation written over Bluetooth to a device that asked this
    /// one to host: the network it hosts and its internet address, without
    /// addresses on networks the device was not found on (it must fit a
    /// GATT value).
    fn offer_invitation(&self, token: [u8; 16], expires: u64) -> String {
        crate::ble::fit(self.wait_invitation(token, expires, Vec::new()))
    }

    fn wait_invitation(
        &self,
        token: [u8; 16],
        expires: u64,
        addrs: Vec<SocketAddr>,
    ) -> invitation::Invitation {
        let direct = self.direct_hint(false);
        let remote = self.ctx.remote.as_ref().and_then(|endpoint| {
            Some(dexdrop_core::invitation::RemoteHint {
                key: self.ctx.identity.ed25519_key()?,
                relay: crate::remote::home_relay(endpoint),
            })
        });
        invitation::Invitation {
            peer_id: self.ctx.identity.peer_id(),
            name: self.ctx.device_name(),
            addrs,
            token,
            expires,
            remote,
            direct,
            for_browser: true,
        }
    }

    /// Shows each waiting transfer the invitation that reaches this device
    /// now (after the relay, the addresses or the direct link changed).
    fn refresh_waiting(&mut self) {
        let waiting: Vec<(TransferId, [u8; 16], u64)> = self
            .transfers
            .iter()
            .filter(|(id, _)| !self.bluetooth_waits.contains(*id))
            .filter_map(|(id, t)| t.waiting.map(|(token, expires)| (*id, token, expires)))
            .collect();
        let gone: Vec<TransferId> = self
            .transfers
            .iter()
            .filter(|(_, t)| t.waiting.is_none() && t.snap.browser_invitation.is_some())
            .map(|(id, _)| *id)
            .collect();
        for (id, token, expires) in waiting {
            let text = Some(self.waiting_invitation(token, expires));
            if let Some(t) = self.transfers.get_mut(&id)
                && t.snap.browser_invitation != text
            {
                t.snap.browser_invitation = text;
                let _ = self.events.send(Event::Transfer(t.snap.clone()));
            }
        }
        for id in gone {
            if let Some(t) = self.transfers.get_mut(&id) {
                t.snap.browser_invitation = None;
                let _ = self.events.send(Event::Transfer(t.snap.clone()));
            }
        }
    }

    // ------------------------------------------------------------ Bluetooth

    /// Serves this device's card over Bluetooth while it is visible, and
    /// scans; stops when hidden. Reads the radio's events from then on.
    fn sync_radio(&mut self) {
        let Some(radio) = self.ctx.radio.clone() else {
            return;
        };
        // Where the system asks first (iPhones, Macs), not before the app
        // has said why (FR-004): its prompt follows the explanation.
        if self.awaiting_explanation() {
            return;
        }
        let settings = lock(&self.ctx.settings).clone();
        let wanted = settings.visible.then(|| crate::ble::Card {
            peer_id: self.ctx.identity.peer_id(),
            name: settings.device_name.clone(),
            platform: self.ctx.platform.clone(),
            avatar: settings.avatar.clone(),
        });
        if wanted.is_none() {
            self.radio_is(dexdrop_core::api::RadioState::Hidden);
        }
        if wanted == self.radio_card {
            return;
        }
        if wanted.is_some()
            && self.radio_card.is_none()
            && self
                .radio_failed
                .is_some_and(|at| at.elapsed() < RADIO_RETRY)
        {
            return;
        }
        self.radio_card = wanted.clone();
        let internal = self.ctx.internal.clone();
        let starting = radio.clone();
        tokio::task::spawn_blocking(move || match wanted {
            Some(card) => {
                let _ = internal.send(Internal::RadioStarted(starting.start(&card)));
            }
            None => starting.stop(),
        });
        if !self.radio_polling {
            self.radio_polling = true;
            let internal = self.ctx.internal.clone();
            let seeking = self.seeking.clone();
            tokio::spawn(async move {
                loop {
                    // Faster while the app looks for a device brought close.
                    let pace = if seeking.load(std::sync::atomic::Ordering::Relaxed) {
                        RADIO_POLL_SEEKING
                    } else {
                        RADIO_POLL
                    };
                    tokio::time::sleep(pace).await;
                    let polling = radio.clone();
                    let Ok(events) = tokio::task::spawn_blocking(move || polling.poll()).await
                    else {
                        return;
                    };
                    // Sent even when empty: a device no longer heard stops
                    // being close.
                    if internal.send(Internal::Ble(events)).is_err() {
                        return;
                    }
                }
            });
        }
    }

    fn ble_events(&mut self, events: Vec<crate::ble::RadioEvent>) {
        use crate::ble::RadioEvent;
        let me = self.ctx.identity.peer_id();
        let mut changed = false;
        let mut found = Vec::new();
        for event in events {
            match event {
                RadioEvent::Seen { handle, card } => {
                    if card.peer_id == me {
                        continue;
                    }
                    found.push(card.peer_id);
                    self.radio_fading.remove(&card.peer_id);
                    let mut peers = lock(&self.ctx.ble_peers);
                    // A handle is one device's: one that now says it is
                    // another (a new identity) leaves the old entry.
                    for p in peers.values_mut() {
                        if p.card.peer_id != card.peer_id {
                            p.handles.retain(|h| *h != handle);
                        }
                    }
                    peers.retain(|_, p| !p.handles.is_empty());
                    let entry = peers
                        .entry(card.peer_id)
                        .or_insert_with(|| crate::ble::InRange {
                            handles: Vec::new(),
                            card: card.clone(),
                        });
                    entry.card = card;
                    // The newest last: a device seen again under a new
                    // handle (an Aware subscription made anew) is reached
                    // by it, not the old one (`InRange::handle`).
                    entry.handles.retain(|h| *h != handle);
                    entry.handles.push(handle);
                    changed = true;
                }
                RadioEvent::Lost { handle } => {
                    let mut peers = lock(&self.ctx.ble_peers);
                    for (id, p) in peers.iter_mut() {
                        if !p.handles.contains(&handle) {
                            continue;
                        }
                        // Its last way: kept (as it was) while it fades.
                        if p.handles.len() == 1 {
                            self.radio_fading
                                .entry(*id)
                                .or_insert_with(|| Instant::now() + FADE);
                        } else {
                            p.handles.retain(|h| *h != handle);
                            changed = true;
                        }
                    }
                }
                RadioEvent::Heard {
                    handle,
                    at_ms,
                    sample,
                } => {
                    let peers = lock(&self.ctx.ble_peers);
                    if let Some(p) = peers.values().find(|p| p.handles.contains(&handle)) {
                        let reading = match sample {
                            crate::ble::Sample::Rssi(dbm) => {
                                dexdrop_core::proximity::Reading::Rssi(dbm)
                            }
                            crate::ble::Sample::DistanceMm(mm) => {
                                dexdrop_core::proximity::Reading::DistanceMm(mm)
                            }
                        };
                        self.proximity
                            .hear(p.card.peer_id, &p.card.platform, at_ms, reading);
                    }
                }
                // On: started again now, not at the next retry; off: what it
                // found is gone (the radio said so), and it starts once on.
                RadioEvent::Switched { on } => {
                    self.radio_card = None;
                    self.radio_failed = (!on).then(Instant::now);
                    if on {
                        self.sync_radio();
                    } else {
                        self.radio_is(dexdrop_core::api::RadioState::Unavailable(
                            "Bluetooth is off.".into(),
                        ));
                    }
                }
                RadioEvent::Request { id, request, .. } => {
                    if crate::ble::read_offer(&request).is_some() {
                        self.take_offer(id, &request);
                    } else if let Some((from, key)) = crate::ble::read_clip_ask(&request) {
                        self.clip_ble_ask(id, from, key);
                    } else if let Some((from, sealed)) = crate::ble::read_clip_item(&request) {
                        self.clip_ble_item(id, from, sealed);
                    } else {
                        self.handover(id, &request);
                    }
                }
            }
        }
        changed |= self.proximity.tick(crate::ble::now_ms());
        if changed {
            self.emit_peers();
        }
        // In range again: a send to it that stopped for want of a link
        // starts again.
        for peer in found {
            self.nudge(Some(peer));
            // And the latest clipboard item, while it is fresh.
            self.clip_nudge(peer);
        }
    }

    /// A device asks over Bluetooth how to reach this one: a single-use
    /// invitation, carrying a direct link when it has no network in common
    /// with this device and this device can host one (once it is up).
    fn handover(&mut self, id: u64, request: &[u8]) {
        let Some(request) = crate::ble::Request::decode(request) else {
            self.respond_ble(id, crate::ble::refusal("An unreadable request."));
            return;
        };
        if !lock(&self.ctx.settings).visible {
            self.answer_handover(id, &request, Err("The device is hidden.".into()));
            return;
        }
        let can_host = self.ctx.direct.as_ref().is_some_and(|d| d.can_host());
        // Wi-Fi Aware when both can: no prompt on the joiner, and both keep
        // their Wi-Fi network.
        let aware = request.aware && self.ctx.direct.as_ref().is_some_and(|d| d.can_aware());
        // This device cannot host but can join (an iPhone, a Mac), and the
        // requester can host: it is asked to, and to write its invitation
        // back sealed to a fresh key; this device then takes the files.
        let can_join = self.ctx.direct.as_ref().is_some_and(|d| d.can_join());
        // Two phones asking each other at once would each host a Wi-Fi
        // Direct group, and a phone has one: the one already hosting for
        // the other (it says so, or handed it its group), else the lower
        // peer ID, hosts; the other joins it and has its files offered
        // there, as a device that cannot host does (ADR-020).
        let joining = lock(&self.ctx.joining)
            .get(&request.from)
            .is_some_and(|at| at.elapsed() < JOINING_FOR);
        let crossing = request.hosts
            && !aware
            && (request.hosting
                || joining
                || (lock(&self.ctx.asking).contains(&request.from)
                    && self.ctx.identity.peer_id() > request.from));
        if request.hosts
            && (!can_host || crossing)
            && !aware
            && can_join
            && let Some((secret, key)) = crate::ble::fresh_key()
        {
            self.awaiting_offers
                .retain(|_, (_, _, at)| at.elapsed() < OFFER_WAIT);
            self.awaiting_offers
                .insert(request.from, (secret, key, Instant::now()));
            self.answer_handover(id, &request, Ok(crate::ble::host_for_me(&key)));
            return;
        }
        // A device without Wi-Fi Aware while this one hosts an Aware link
        // (no Wi-Fi Direct group beside it): a group in its place when
        // nothing uses the Aware link, else answered without a link.
        let aware_up = lock(&self.ctx.hosted)
            .as_ref()
            .is_some_and(|h| h.band == dexdrop_core::invitation::Band::Aware);
        if request.need_direct && !aware && can_host && aware_up {
            if self.link_in_use() {
                self.ctx.direct_failed(
                    "a device without Wi-Fi Aware asked while an Aware link was in use",
                );
                let answer = self.handover_invitation(false);
                self.answer_handover(id, &request, answer);
                return;
            }
            lock(&self.ctx.hosted).take();
            self.link_owner = None;
            self.stop_link();
        }
        if request.need_direct && !aware && can_host {
            lock(&self.ctx.hosting_for).insert(request.from);
        }
        if request.need_direct && (can_host || aware) && lock(&self.ctx.hosted).is_none() {
            let starting = self.direct_state == DirectState::Starting;
            self.pending_handovers.push((id, request, Instant::now()));
            self.handover_hosted = Some(Instant::now());
            if !starting {
                self.start_hosting(aware, LinkOwner::Handover);
            }
            return;
        }
        if lock(&self.ctx.hosted).is_some() {
            self.handover_hosted = Some(Instant::now());
        }
        let answer = self.handover_invitation(request.aware);
        self.answer_handover(id, &request, answer);
    }

    /// The invitation of a device this one asked to host for it, written
    /// over Bluetooth: opened with the key it was sealed to, checked to be
    /// that device's, and taken (the files then ask to be accepted as any
    /// do).
    fn take_offer(&mut self, id: u64, bytes: &[u8]) {
        let Some((from, sealed)) = crate::ble::read_offer(bytes) else {
            return;
        };
        if !lock(&self.ctx.settings).visible {
            self.respond_ble(id, crate::ble::refusal("The device is hidden."));
            return;
        }
        let peer = self
            .awaiting_offers
            .iter()
            .find(|(p, (_, _, at))| p.0[..8] == from && at.elapsed() < OFFER_WAIT)
            .map(|(p, _)| *p);
        let Some((peer, (secret, key, _))) =
            peer.and_then(|p| self.awaiting_offers.remove(&p).map(|a| (p, a)))
        else {
            self.respond_ble(id, crate::ble::refusal("No invitation was asked for."));
            return;
        };
        let text = match crate::ble::open_answer(secret, &key, Some(peer), sealed) {
            Ok(text) => text,
            Err(why) => {
                self.respond_ble(id, crate::ble::refusal(&why));
                return;
            }
        };
        let valid = invitation::Invitation::decode(&text, unix_now())
            .is_ok_and(|inv| inv.peer_id == peer && inv.for_browser);
        if !valid {
            self.respond_ble(id, crate::ble::refusal("Not an invitation to take."));
            return;
        }
        self.respond_ble(id, crate::ble::TAKEN.to_vec());
        let ctx = self.ctx.clone();
        let internal = self.ctx.internal.clone();
        tokio::spawn(async move {
            if let Err(why) = crate::incoming::take(ctx, text).await {
                let _ = internal.send(Internal::TakeFailed(why));
            }
        });
    }

    /// A send to a device that asked this one to host: hosting starts (when
    /// it can and is not up), and the invitation goes out once it is.
    fn ble_offer(&mut self, offer: PendingOffer, id: TransferId) {
        self.bluetooth_waits.insert(id);
        self.ble_offers.push(offer);
        let can_host = self.ctx.direct.as_ref().is_some_and(|d| d.can_host());
        if can_host && lock(&self.ctx.hosted).is_none() {
            self.handover_hosted = Some(Instant::now());
            if self.direct_state != DirectState::Starting {
                self.start_hosting(false, LinkOwner::Offer);
            }
            return;
        }
        if lock(&self.ctx.hosted).is_some() {
            self.handover_hosted = Some(Instant::now());
        }
        self.send_offers();
    }

    /// Writes each waiting offer's invitation (this device's network and
    /// internet address, sealed to the device's key) over Bluetooth.
    fn send_offers(&mut self) {
        let offers = std::mem::take(&mut self.ble_offers);
        self.send_these_offers(offers);
    }

    fn send_these_offers(&mut self, offers: Vec<PendingOffer>) {
        let Some(radio) = self.ctx.radio.clone() else {
            return;
        };
        for o in offers {
            let text = self.offer_invitation(o.token, o.expires);
            let request = crate::ble::Request {
                from: o.peer.unwrap_or(PeerId([0; 32])),
                need_direct: false,
                aware: false,
                hosts: false,
                hosting: false,
                key: o.key,
            };
            let sealed = crate::ble::seal_answer(&self.ctx.identity, &request, &Ok(text));
            let bytes = crate::ble::offer(&self.ctx.identity.peer_id(), &sealed);
            let radio = radio.clone();
            let internal = self.ctx.internal.clone();
            let (handle, token) = (o.handle, o.token);
            tokio::task::spawn_blocking(move || {
                let why = match radio.exchange(&handle, &bytes) {
                    Ok(answer) if answer.starts_with(crate::ble::TAKEN) => return,
                    Ok(answer) => crate::ble::open_answer_refusal(&answer),
                    Err(why) => why,
                };
                let _ = internal.send(Internal::BleOfferFailed { token, why });
            });
        }
    }

    /// Answers a handover sealed to its requester's key and signed by this
    /// device (`ble::seal_answer`).
    fn answer_handover(
        &self,
        id: u64,
        request: &crate::ble::Request,
        answer: Result<String, String>,
    ) {
        let bytes = crate::ble::seal_answer(&self.ctx.identity, request, &answer);
        self.respond_ble(id, bytes);
    }

    fn respond_ble(&self, id: u64, bytes: Vec<u8>) {
        let Some(radio) = self.ctx.radio.clone() else {
            return;
        };
        tokio::task::spawn_blocking(move || radio.respond(id, &bytes));
    }

    /// The network this device hosts, for an invitation. A Wi-Fi Aware
    /// service only for a device that said it can join one (`aware`): no
    /// QR code carries it, as versions before it could not read the code.
    fn direct_hint(&self, aware: bool) -> Option<dexdrop_core::invitation::DirectHint> {
        lock(&self.ctx.hosted)
            .as_ref()
            .filter(|h| aware || h.band != dexdrop_core::invitation::Band::Aware)
            .map(|h| dexdrop_core::invitation::DirectHint {
                ssid: h.ssid.clone(),
                passphrase: h.passphrase.clone(),
                band: h.band,
                host: SocketAddr::new(h.ip, self.port),
            })
    }

    /// A new single-use invitation to this device: its addresses, the
    /// network it hosts, its internet address.
    fn handover_invitation(&self, aware: bool) -> Result<String, String> {
        let addrs: Vec<SocketAddr> = self
            .addrs
            .iter()
            .take(4)
            .map(|ip| SocketAddr::new(*ip, self.port))
            .collect();
        let direct = self.direct_hint(aware);
        let remote = self.ctx.remote.as_ref().and_then(|endpoint| {
            Some(dexdrop_core::invitation::RemoteHint {
                key: self.ctx.identity.ed25519_key()?,
                relay: crate::remote::home_relay(endpoint),
            })
        });
        if addrs.is_empty() && remote.is_none() && direct.is_none() {
            return Err("The device is on no network and cannot host one.".into());
        }
        let mut inv = lock(&self.ctx.invitations).create_for(
            invitation::Purpose::Handover,
            self.ctx.identity.peer_id(),
            &self.ctx.device_name(),
            addrs,
            remote,
            self.config.invitation_ttl,
        );
        inv.direct = direct;
        Ok(crate::ble::fit(inv))
    }

    // ------------------------------------------------------------ direct link

    /// Starts hosting a network for one transfer (off the engine's thread:
    /// the platform's call blocks); a new invitation carries it once up.
    fn host_direct_link(&mut self) {
        self.start_hosting(false, LinkOwner::User);
    }

    /// Hosts a network (`aware`: a Wi-Fi Aware service) for one transfer,
    /// started by `owner`. The user's start takes over a link already up
    /// (it then stays while Receive shows).
    fn start_hosting(&mut self, aware: bool, owner: LinkOwner) {
        if !self
            .ctx
            .direct
            .as_ref()
            .is_some_and(|d| if aware { d.can_aware() } else { d.can_host() })
        {
            self.notice(NoticeKind::Error, "This device cannot host a direct link.");
            return;
        }
        if owner == LinkOwner::User || self.link_owner.is_none() {
            self.link_owner = Some(owner);
        }
        self.direct_stop = false;
        match self.direct_state {
            DirectState::Starting => return,
            // Up (not on its way down): new invitations are all it takes.
            DirectState::Hosting { .. } if lock(&self.ctx.hosted).is_some() => {
                if self.carries_link() {
                    self.create_invitation();
                }
                self.refresh_waiting();
                return;
            }
            _ => {}
        }
        self.direct_state = DirectState::Starting;
        self.hosting_aware = aware;
        self.emit_status();
        // Never at the same time as the platform stops the last one: it
        // would tear the new network down (`Internal::DirectStopped`
        // starts it).
        if self.link_stopping {
            self.start_after_stop = Some(aware);
            return;
        }
        self.spawn_host(aware);
    }

    /// Asks the platform for the network, off the engine's thread.
    fn spawn_host(&mut self, aware: bool) {
        let Some(link) = self.ctx.direct.clone() else {
            return;
        };
        let internal = self.ctx.internal.clone();
        tokio::task::spawn_blocking(move || {
            let hosted = if aware {
                link.host_aware()
            } else {
                link.host()
            };
            let _ = internal.send(Internal::DirectHosted(hosted));
        });
    }

    fn direct_hosted(&mut self, result: Result<crate::direct::Hosted, String>) {
        if let Err(why) = &result {
            let what = if self.hosting_aware {
                "Wi-Fi Aware"
            } else {
                "Wi-Fi Direct"
            };
            self.ctx
                .direct_failed(format!("hosting over {what} failed: {why}"));
            // Wi-Fi Aware could not host for a handover: a Wi-Fi Direct
            // group still keeps the files off the internet.
            let can_host = self.ctx.direct.as_ref().is_some_and(|d| d.can_host());
            if self.hosting_aware
                && can_host
                && !self.direct_stop
                && self.direct_state == DirectState::Starting
                && !self.pending_handovers.is_empty()
            {
                self.direct_state = DirectState::Failed(why.clone());
                self.start_hosting(false, LinkOwner::Handover);
                return;
            }
        }
        self.direct_hosted_inner(result);
        // Handovers that waited for the network: answered with it, or
        // without it when it could not start (the internet may still do).
        for (id, request, _) in std::mem::take(&mut self.pending_handovers) {
            let answer = self.handover_invitation(request.aware);
            self.answer_handover(id, &request, answer);
        }
        // Offers to devices that asked this one to host: with the network,
        // or without it when it could not start (the internet may do).
        self.send_offers();
    }

    fn direct_hosted_inner(&mut self, result: Result<crate::direct::Hosted, String>) {
        // Stopped while it started, unless something waits on it now (a
        // handover that came meanwhile): that then keeps it, until idle.
        if result.is_ok() && self.direct_stop && self.link_in_use() {
            self.direct_stop = false;
            self.link_owner = Some(LinkOwner::Handover);
            self.handover_hosted = Some(Instant::now());
        }
        match result {
            // Stopped while it started: it ends at once.
            Ok(_) if self.direct_stop || self.direct_state != DirectState::Starting => {
                self.stop_link();
                self.direct_stop = false;
                self.link_owner = None;
                self.direct_state = DirectState::Off;
            }
            Ok(hosted) => {
                self.direct_state = DirectState::Hosting {
                    ssid: hosted.ssid.clone(),
                    band: hosted.band,
                };
                *lock(&self.ctx.hosted) = Some(hosted);
                // Said before the new invitations that carry it.
                self.emit_status();
                if self.carries_link() {
                    self.create_invitation();
                }
                self.refresh_waiting();
                return;
            }
            // The user's own start says why on Receive; one a handover or
            // an offer started says it in the diagnostics and to the
            // device that asked (ADR-020), and Receive shows the link off.
            Err(why) => {
                self.direct_state = if self.link_owner == Some(LinkOwner::User) {
                    DirectState::Failed(why)
                } else {
                    DirectState::Off
                };
                self.link_owner = None;
                lock(&self.ctx.hosting_for).clear();
            }
        }
        self.emit_status();
    }

    /// Whether a new invitation shows the link once up: the user started
    /// it (Receive's button, Send's invitation), or an invitation shows.
    /// A link a handover started answers that device alone.
    fn carries_link(&self) -> bool {
        self.link_owner == Some(LinkOwner::User) || self.shown_invitation.is_some()
    }

    /// Whether something waits on the hosted network: a handover or an
    /// offer to answer with it, a request not yet answered (its sender may
    /// have come over it), or a transfer running over it.
    fn link_in_use(&self) -> bool {
        !self.pending_handovers.is_empty()
            || !self.ble_offers.is_empty()
            || self.transfers.values().any(|t| {
                t.snap.state == TransferState::Requested
                    || (t.running && t.snap.route == Some(Route::PeerToPeer))
            })
    }

    /// Stops hosting once no incoming transfer runs over the network (a
    /// transfer that started keeps it until it ends).
    fn stop_hosting_when_idle(&mut self) {
        match self.direct_state {
            DirectState::Starting => {
                self.direct_stop = true;
                return;
            }
            DirectState::Hosting { .. } => {}
            DirectState::Failed(_) => {
                self.direct_state = DirectState::Off;
                self.link_owner = None;
                self.emit_status();
                return;
            }
            DirectState::Off | DirectState::Unavailable => return,
        }
        // Received, or sent to a device that joined it to take a waiting
        // transfer (phase 5), or a device still to come over it.
        if self.link_in_use() {
            self.direct_stop = true;
            return;
        }
        self.direct_stop = false;
        self.link_owner = None;
        self.handover_hosted = None;
        // No new invitation carries it from now on; the state says Off once
        // the platform has stopped it (`Internal::DirectStopped`).
        lock(&self.ctx.hosted).take();
        if self.shown_invitation.is_some() {
            self.create_invitation();
        }
        self.refresh_waiting();
        self.stop_link();
    }

    /// Stops the platform's network off the engine's thread, then says so.
    fn stop_link(&mut self) {
        lock(&self.ctx.hosting_for).clear();
        let Some(link) = self.ctx.direct.clone() else {
            return;
        };
        self.link_stopping = true;
        let internal = self.ctx.internal.clone();
        tokio::task::spawn_blocking(move || {
            link.stop();
            let _ = internal.send(Internal::DirectStopped);
        });
    }

    // ------------------------------------------------------------ internal

    fn internal(&mut self, message: Internal) {
        match message {
            Internal::ClipArrived(arrived) => self.clip_arrived(*arrived),
            Internal::PairProgress(pairing) => {
                // A failure or the number shown ends nothing else; once
                // added or failed the asking is over.
                if matches!(pairing, Pairing::Failed(_)) {
                    self.pairing_task = None;
                }
                self.set_pairing(pairing);
            }
            Internal::Paired(paired) => {
                self.pairing_task = None;
                let (peer_id, name) = (paired.peer_id, paired.name.clone());
                self.make_mine(*paired);
                self.set_pairing(Pairing::Added { peer_id, name });
            }
            Internal::PairAsked(asked) => self.pair_asked(*asked),
            Internal::PairGone(peer) => {
                if self
                    .pair_asked
                    .as_ref()
                    .is_some_and(|(_, a)| a.peer_id == peer)
                {
                    self.pair_asked = None;
                    self.emit(Event::PairRequest(None));
                }
            }
            Internal::WebStarted(result) => {
                self.web_starting = false;
                match result {
                    Ok(run) => {
                        self.web = Some(run);
                        self.emit_web();
                    }
                    Err(why) => {
                        self.notice(NoticeKind::Error, why);
                        self.emit(Event::WebShare(None));
                    }
                }
            }
            Internal::WebChanged => self.emit_web(),
            Internal::WebIdle => self.stop_web_share(),
            Internal::WebDownload {
                name,
                label,
                files,
                bytes,
                reply,
            } => {
                let id: TransferId = dexdrop_core::random_bytes();
                let mut snap = blank_snapshot(id, Direction::Outgoing);
                snap.peer_name = name;
                snap.peer_platform = "web".into();
                snap.label = label;
                snap.files = files;
                snap.total_bytes = bytes;
                snap.route = Some(Route::LocalBrowser);
                snap.state = TransferState::Transferring;
                self.insert(snap, None);
                if let Some(t) = self.transfers.get_mut(&id) {
                    t.running = true;
                    let _ = reply.send((id, t.live.clone()));
                }
            }
            Internal::WebDownloadEnded { id, complete } => self.web_download_ended(id, complete),
            Internal::Linked { peer, route } => {
                let changed = match route {
                    Some(route) => self.links.insert(peer, route) != Some(route),
                    None => self.links.remove(&peer).is_some(),
                };
                if changed {
                    self.emit_links();
                }
            }
            Internal::ClipDelivered {
                peer,
                item_id,
                outcome,
            } => self.clip_delivered(peer, item_id, outcome),
            Internal::Discovery(event) => self.discovery_event(event),
            Internal::Offer(arrived) => self.offer_arrived(*arrived),
            Internal::PairingUsed { code, by } => {
                // Used up: Receive offers a new one (no new one follows
                // it on its own).
                self.shown_code = None;
                // The code's flag leaves the advertisement at once.
                self.readvertise();
                self.emit(Event::PairingUsed { code, by });
            }
            Internal::RequestGone(id) => {
                if let Some(t) = self.transfers.get_mut(&id)
                    && t.snap.state == TransferState::Requested
                {
                    // Never answered: nothing to keep, nothing for history
                    // (a device sending and withdrawing offers in a loop
                    // must not grow either).
                    self.transfers.remove(&id);
                    self.order.retain(|x| x != &id);
                    self.emit(Event::RequestClosed(id));
                    self.emit(Event::TransferRemoved(id));
                }
                if self.direct_stop {
                    self.stop_hosting_when_idle();
                }
            }
            Internal::IncomingEnded {
                id,
                result,
                journal,
            } => {
                self.incoming_ended(id, result, *journal);
                if self.direct_stop {
                    self.stop_hosting_when_idle();
                }
            }
            Internal::DirectHosted(result) => {
                self.direct_hosted(result);
                // Sharing with a browser shows the network to join.
                self.emit_web();
            }
            Internal::Ble(events) => self.ble_events(events),
            Internal::RadioStarted(result) => match result {
                Ok(()) => {
                    self.radio_failed = None;
                    // Started for a card no longer wanted (hidden meanwhile):
                    // that state stands.
                    if self.radio_card.is_some() {
                        self.radio_is(dexdrop_core::api::RadioState::Looking);
                    }
                }
                Err(why) => {
                    tracing::info!("Bluetooth: {why}");
                    self.radio_card = None;
                    self.radio_failed = Some(Instant::now());
                    self.radio_is(dexdrop_core::api::RadioState::Unavailable(why));
                }
            },
            Internal::RelayKnown => {
                self.waiting_for_relay = false;
                let known = self
                    .ctx
                    .remote
                    .as_ref()
                    .is_some_and(|e| crate::remote::home_relay(e).is_some());
                if self.invitation_lacks_relay && known {
                    self.create_invitation();
                }
                self.refresh_waiting();
            }
            Internal::DirectStopped => {
                self.link_stopping = false;
                self.emit_web();
                if lock(&self.ctx.hosted).is_none()
                    && matches!(self.direct_state, DirectState::Hosting { .. })
                {
                    self.direct_state = DirectState::Off;
                    self.emit_status();
                }
                // Asked for while it stopped: started now.
                if let Some(aware) = self.start_after_stop.take()
                    && self.direct_state == DirectState::Starting
                {
                    self.spawn_host(aware);
                }
            }
            Internal::ManifestReady {
                ids,
                group,
                paths,
                result,
            } => match result {
                Ok(manifest) => {
                    if manifest.skipped > 0 {
                        self.notice(
                            NoticeKind::Info,
                            format!("{} links or special files were left out.", manifest.skipped),
                        );
                    }
                    let manifest = Arc::new(manifest);
                    if let Some(group) = group {
                        let previous =
                            self.group_manifest
                                .replace((group, paths, manifest.clone()));
                        // The group before is closed: its copies go unless
                        // something still reads them.
                        if previous.is_some() {
                            self.tidy();
                        }
                    }
                    for id in ids {
                        self.manifest_ready(id, manifest.clone());
                    }
                }
                Err(err) => {
                    for id in ids {
                        if let Some(t) = self.transfers.get_mut(&id) {
                            t.snap.state =
                                TransferState::Failed(format!("Could not read the files: {err}"));
                            let _ = self.events.send(Event::Transfer(t.snap.clone()));
                        }
                    }
                }
            },
            Internal::OutgoingState { id, state } => {
                if let Some(t) = self.transfers.get_mut(&id) {
                    t.snap.state = state;
                    if t.snap.state != TransferState::Transferring {
                        t.snap.rate = None;
                        t.snap.eta = None;
                    }
                    let _ = self.events.send(Event::Transfer(t.snap.clone()));
                }
            }
            Internal::OutgoingPeer {
                id,
                peer_id,
                name,
                platform,
                sas,
                route,
                key,
                avatar,
            } => {
                if let Some(t) = self.transfers.get_mut(&id) {
                    t.snap.peer_id = Some(peer_id);
                    t.snap.peer_name = name.clone();
                    t.snap.peer_platform = platform.clone();
                    t.snap.peer_avatar = avatar.clone();
                    t.snap.sas = Some(sas);
                    t.snap.route = Some(route);
                    t.peer_key = key;
                    let _ = self.events.send(Event::Transfer(t.snap.clone()));
                }
                // A device this one reached: reachable over the internet later.
                if let Some(key) = key {
                    self.remember(peer_id, name, platform, avatar, key);
                }
            }
            Internal::TakeFailed(why) => self.notice(NoticeKind::Error, why),
            Internal::BleOffer {
                id,
                handle,
                peer,
                key,
                token,
            } => {
                let offer = PendingOffer {
                    handle,
                    peer,
                    key,
                    token,
                    expires: unix_now() + DEFAULT_TTL_SECS,
                    since: Instant::now(),
                };
                self.ble_offer(offer, id);
            }
            Internal::BleOfferFailed { token, why } => {
                tracing::info!("Bluetooth offer: {why}");
                // The wait ends: the send says the device could not be
                // reached, and tries again as any does.
                self.ctx.browsers.forget(&token);
            }
            Internal::Waiting { id, token } => {
                if token.is_none() {
                    self.bluetooth_waits.remove(&id);
                }
                let Some(t) = self.transfers.get_mut(&id) else {
                    return;
                };
                t.waiting = token.map(|token| (token, unix_now() + DEFAULT_TTL_SECS));
                let relay_unknown = self
                    .ctx
                    .remote
                    .as_ref()
                    .is_some_and(|e| crate::remote::home_relay(e).is_none());
                // Shown at once for devices nearby; a browser needs the
                // relay, which a later one carries (`RelayKnown`).
                self.refresh_waiting();
                if token.is_some() && relay_unknown {
                    self.wait_for_relay();
                }
            }
            Internal::Route { id, route } => {
                if let Some(t) = self.transfers.get_mut(&id)
                    && t.snap.route != Some(route)
                {
                    t.snap.route = Some(route);
                    let _ = self.events.send(Event::Transfer(t.snap.clone()));
                }
            }
            Internal::OutgoingEnded { id, state } => {
                let Some(t) = self.transfers.get_mut(&id) else {
                    return;
                };
                t.running = false;
                apply_live(&mut t.snap, &t.live);
                if state.is_finished() {
                    t.snap.average_rate = t.rate.average(t.snap.bytes_done);
                }
                t.snap.state = state;
                t.snap.rate = None;
                t.snap.eta = None;
                t.snap.current = None;
                if t.snap.state == TransferState::Completed {
                    t.snap.bytes_done = t.snap.total_bytes;
                }
                let snap = t.snap.clone();
                self.emit(Event::Transfer(snap.clone()));
                // A transfer sent over the network this device hosts kept
                // it up (phase 5).
                if self.direct_stop {
                    self.stop_hosting_when_idle();
                }
                if snap.state.is_finished() {
                    self.record_history(&snap);
                    if snap.state == TransferState::Completed {
                        self.notice(
                            NoticeKind::Success,
                            format!("Sent {} to {}.", snap.label, snap.peer_name),
                        );
                    }
                    // What it read goes, unless the selection, another
                    // transfer or the open group still reads it (a failed
                    // one keeps it for Retry).
                    let over = matches!(
                        snap.state,
                        TransferState::Completed
                            | TransferState::Cancelled { .. }
                            | TransferState::Declined(_)
                    );
                    let read: Vec<PathBuf> = self
                        .transfers
                        .get(&id)
                        .and_then(|t| t.outgoing.as_ref())
                        .map(|plan| {
                            let mut read = plan.paths.clone();
                            if let Some(m) = &plan.manifest {
                                read.extend(m.entries.iter().filter_map(|e| e.source.clone()));
                            }
                            read
                        })
                        .unwrap_or_default();
                    if over {
                        self.release(read);
                    }
                    self.tidy();
                }
            }
        }
    }

    fn discovery_event(&mut self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Found(mut found) => {
                let mut peers = lock(&self.ctx.peers);
                if let Some(known) = peers.get(&found.peer_id) {
                    merge_addrs(&mut found.addrs, &known.addrs);
                }
                let peer = found.peer_id;
                peers.insert(peer, found);
                drop(peers);
                self.fading.remove(&peer);
                self.discovery_retry = None;
                self.emit_peers();
                // Back in sight: a send to it that stopped for want of a
                // link starts again now, not when someone taps Retry.
                self.nudge(Some(peer));
                // And the latest clipboard item, while it is fresh.
                self.clip_nudge(peer);
            }
            DiscoveryEvent::Lost(id) => {
                if lock(&self.ctx.peers).contains_key(&id) {
                    self.fading.insert(id, Instant::now() + FADE);
                }
            }
            DiscoveryEvent::Unavailable(reason) => {
                // What it found fades as if lost: kept for ever, a device
                // gone meanwhile stayed listed until discovery came back.
                let fade_at = Instant::now() + FADE;
                for id in lock(&self.ctx.peers).keys() {
                    self.fading.entry(*id).or_insert(fade_at);
                }
                self.discovery_status = DiscoveryStatus::Unavailable(reason);
                self.emit_status();
                // Not for good: it starts again after a while (doubling, to
                // a minute), and at once when the app comes back.
                let failures = self.discovery_retry.map_or(0, |(_, n)| n) + 1;
                let wait = Duration::from_secs((2u64 << failures.min(5)).min(60));
                self.discovery = None;
                self.discovery_retry = Some((Instant::now() + wait, failures));
            }
        }
    }

    fn offer_arrived(&mut self, arrived: OfferArrived) {
        let OfferArrived {
            peer_id,
            peer_name,
            peer_platform,
            sas,
            via_invitation,
            offer,
            decide,
            route,
            key,
            avatar,
        } = arrived;
        let id = offer.offer.transfer_id;

        // A transfer this device accepted before: resume without asking.
        if let Ok(Some(journal)) = self.ctx.state.incoming().load_journal(&id) {
            let digest = dexdrop_core::protocol::manifest_digest(
                &id,
                offer.offer.chunk_size,
                &offer.entries,
            );
            if journal.peer_id != peer_id || journal.manifest_digest != digest {
                let _ = decide.send(Decision::Reject(RejectReason::InvalidManifest));
                return;
            }
            if let Some(t) = self.transfers.get_mut(&id)
                && t.running
            {
                // The same sender, the same files, back while the session
                // here still runs: its link died without this side seeing
                // it (a phone walking out of the Wi-Fi). Answering "busy"
                // left it retrying until this side gave up a minute later;
                // instead the old session stops (its progress kept, as a
                // pause keeps it) and the new connection takes over.
                if let Some(earlier) = t.takeover.take() {
                    let _ = earlier.decide.send(Decision::Reject(RejectReason::Busy));
                }
                let _ = t.control.send(Control::Pause);
                t.takeover = Some(OfferArrived {
                    peer_id,
                    peer_name,
                    peer_platform,
                    sas,
                    via_invitation,
                    offer,
                    decide,
                    route,
                    key,
                    avatar,
                });
                return;
            }
            let mut snap = self
                .transfers
                .get(&id)
                .map(|t| t.snap.clone())
                .unwrap_or_else(|| blank_snapshot(id, Direction::Incoming));
            snap.peer_id = Some(peer_id);
            snap.peer_name = peer_name;
            snap.peer_platform = peer_platform;
            snap.peer_avatar = avatar;
            snap.sas = Some(sas);
            snap.route = Some(route);
            fill_from_offer(&mut snap, &offer);
            self.insert(snap, None);
            if let Some(t) = self.transfers.get_mut(&id) {
                t.peer_key = key;
            }
            self.start_incoming(id, journal, decide);
            return;
        }
        // The sender missed the end of a transfer this device finished (the
        // link died with the last message): it offers the same files again.
        // They are already here and identical, so accepting moves nothing
        // and lets the sender finish too, instead of a "busy" it would
        // retry until it gave up.
        let mut finished_here = false;
        if let Some(t) = self.transfers.get(&id) {
            finished_here = t.snap.direction == Direction::Incoming
                && t.snap.peer_id == Some(peer_id)
                && !t.running
                && matches!(
                    t.snap.state,
                    TransferState::Completed | TransferState::CompletedWithIssues
                );
            if !finished_here {
                let _ = decide.send(Decision::Reject(RejectReason::Busy));
                return;
            }
            self.transfers.remove(&id);
            self.order.retain(|o| *o != id);
        }
        // One unanswered request per device, a few in total: a device that
        // floods offers cannot crowd out the others.
        let pending = || {
            self.transfers
                .values()
                .filter(|t| t.snap.state == TransferState::Requested)
        };
        if pending().count() >= MAX_PENDING_REQUESTS
            || pending().any(|t| t.snap.peer_id == Some(peer_id))
        {
            let _ = decide.send(Decision::Reject(RejectReason::Busy));
            return;
        }

        let settings = lock(&self.ctx.settings).clone();
        let destination = settings
            .download_dir
            .clone()
            .unwrap_or_else(|| self.config.default_download_dir.clone());
        let _ = std::fs::create_dir_all(&destination);
        let trusted = self.trust.get(&peer_id).cloned();
        let (items, more) = dexdrop_core::api::RequestItem::list(
            &offer.entries,
            &offer.components,
            &offer.previews,
        );
        let request = IncomingRequest {
            id,
            peer_id,
            peer_name: peer_name.clone(),
            peer_platform: peer_platform.clone(),
            fingerprint: peer_id.fingerprint(),
            sas: sas.clone(),
            label: offer.offer.label.clone(),
            files: offer.offer.files,
            folders: offer.offer.folders,
            total_bytes: offer.offer.total_bytes,
            sample: offer
                .components
                .iter()
                .filter(|c| c.len() == 1)
                .take(5)
                .map(|c| c[0].clone())
                .collect(),
            items,
            more,
            trusted: trusted.is_some(),
            via_invitation,
            destination,
            free_space: self.free_space(
                settings
                    .download_dir
                    .as_deref()
                    .unwrap_or(&self.config.default_download_dir),
            ),
            route,
            peer_avatar: avatar.clone(),
        };
        let mut snap = blank_snapshot(id, Direction::Incoming);
        snap.peer_id = Some(peer_id);
        snap.peer_name = peer_name;
        snap.peer_platform = peer_platform;
        snap.peer_avatar = avatar;
        snap.sas = Some(sas);
        snap.saved_to = Some(request.destination.clone());
        snap.route = Some(route);
        fill_from_offer(&mut snap, &offer);
        snap.state = TransferState::Requested;
        self.insert(snap, None);
        if let Some(t) = self.transfers.get_mut(&id) {
            t.peer_key = key;
        }

        let auto = finished_here
            // My devices' transfers need no answer (ADR-026).
            || (trusted.as_ref().is_some_and(|p| p.mine) && request.enough_space())
            || (settings.auto_accept_trusted
                && trusted.is_some_and(|p| p.auto_accept)
                && request.enough_space());
        if auto {
            let journal = new_journal(&request, &offer, ConflictPolicy::KeepBoth);
            self.start_incoming(id, journal, decide);
            if !finished_here {
                self.notice(
                    NoticeKind::Info,
                    format!("Receiving {} from {}.", request.label, request.peer_name),
                );
            }
            return;
        }
        let t = self.transfers.get_mut(&id).expect("just inserted");
        t.decide = Some(decide);
        t.request = Some((request.clone(), offer));
        self.emit(Event::Request(request));
    }

    fn incoming_ended(
        &mut self,
        id: TransferId,
        result: Result<SessionEnd, String>,
        journal: ReceiveJournal,
    ) {
        let mut remember_after = Vec::new();
        let Some(t) = self.transfers.get_mut(&id) else {
            return;
        };
        t.running = false;
        // A newer connection waits to take over: it resumes from what this
        // session saved, and the pause it ended with is never shown.
        if let Some(takeover) = t.takeover.take() {
            if matches!(result, Ok(SessionEnd::Paused { by_peer: false }) | Err(_)) {
                self.offer_arrived(takeover);
                return;
            }
            // It ended for good meanwhile (cancelled, finished): nothing
            // to take over.
            let _ = takeover.decide.send(Decision::Reject(RejectReason::Busy));
        }
        apply_live(&mut t.snap, &t.live);
        if matches!(result, Ok(SessionEnd::Completed)) {
            t.snap.average_rate = t.rate.average(t.snap.bytes_done);
        }
        t.snap.rate = None;
        t.snap.eta = None;
        t.snap.current = None;
        let records = self.ctx.state.incoming();
        t.snap.state = match result {
            Ok(SessionEnd::Completed) => {
                let _ = records.remove(&id);
                t.snap.bytes_done = t.snap.total_bytes;
                if let (Some(peer), Some(key)) = (t.snap.peer_id, t.peer_key) {
                    remember_after.push((
                        peer,
                        t.snap.peer_name.clone(),
                        t.snap.peer_platform.clone(),
                        t.snap.peer_avatar.clone(),
                        key,
                    ));
                }
                // What was saved, in manifest order, for sharing/exporting.
                t.snap.saved_files = journal
                    .files
                    .values()
                    .filter_map(|f| f.saved.clone())
                    .take(MAX_SAVED_LISTED)
                    .collect();
                t.snap.items = saved_items(&t.snap.saved_files, t.snap.saved_to.as_deref());
                if t.snap.files_failed > 0 || t.snap.files_skipped > 0 {
                    TransferState::CompletedWithIssues
                } else {
                    TransferState::Completed
                }
            }
            Ok(SessionEnd::Paused { by_peer }) => TransferState::Paused { by_peer },
            Ok(SessionEnd::OutOfSpace { .. }) => TransferState::Interrupted {
                reason: format!(
                    "This device ran out of storage space. Free some space, then ask {} to resume.",
                    t.snap.peer_name
                ),
                retrying: false,
            },
            Ok(SessionEnd::Cancelled { by_peer }) => {
                remove_partials(&journal);
                let _ = records.remove(&id);
                TransferState::Cancelled { by_peer }
            }
            Ok(SessionEnd::Rejected(reason)) => TransferState::Declined(reason.explain().into()),
            Err(reason) => TransferState::Interrupted {
                reason: format!("{reason}. Waiting for {} to resume.", t.snap.peer_name),
                retrying: false,
            },
        };
        let snap = t.snap.clone();
        self.emit(Event::Transfer(snap.clone()));
        if snap.state.is_finished() {
            self.record_history(&snap);
            if snap.state == TransferState::Completed {
                self.notice(
                    NoticeKind::Success,
                    format!("Received {} from {}.", snap.label, snap.peer_name),
                );
            }
        }
        for (peer, name, platform, avatar, key) in remember_after {
            self.remember(peer, name, platform, avatar, key);
        }
    }

    // ------------------------------------------------------------ periodic

    fn sample(&mut self) {
        for id in &self.order {
            let Some(t) = self.transfers.get_mut(id) else {
                continue;
            };
            if !t.running {
                continue;
            }
            let before = t.snap.clone();
            apply_live(&mut t.snap, &t.live);
            let active = t.snap.state == TransferState::Transferring;
            let (rate, stable) = t.rate.sample(t.snap.bytes_done, active);
            t.snap.rate = rate;
            t.snap.eta = match rate {
                Some(r) if stable && r > 1.0 => Some(
                    (t.snap.total_bytes.saturating_sub(t.snap.bytes_done) as f64 / r).ceil() as u64,
                ),
                _ => None,
            };
            if t.snap != before {
                let _ = self.events.send(Event::Transfer(t.snap.clone()));
            }
        }
    }

    fn housekeeping(&mut self) {
        // A direct link still starting past the hosting budget: what waits
        // for it is answered without it, in time for the asker (which
        // would otherwise give up with nothing). The link may still come up
        // and serve the asker's next try.
        let budget = self.config.hosting_budget;
        let (late, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending_handovers)
            .into_iter()
            .partition(|(_, _, at)| at.elapsed() >= budget);
        self.pending_handovers = waiting;
        let (late_offers, offers): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ble_offers)
            .into_iter()
            .partition(|o| o.since.elapsed() >= budget);
        self.ble_offers = offers;
        if !late.is_empty() || !late_offers.is_empty() {
            self.ctx
                .direct_failed("the direct link did not start in time; answered without it");
        }
        for (id, request, _) in late {
            let answer = self.handover_invitation(request.aware);
            self.answer_handover(id, &request, answer);
        }
        self.send_these_offers(late_offers);
        // A direct link a handover started, unused for a while: stopped
        // (a transfer over it keeps it until it ends).
        if self
            .handover_hosted
            .is_some_and(|at| at.elapsed() > HANDOVER_HOSTING)
        {
            self.handover_hosted = None;
            // The user's own link stays while Receive shows.
            if self.link_owner != Some(LinkOwner::User) {
                self.stop_hosting_when_idle();
            }
        }
        // Receive's code and QR code are made anew as they run out, while
        // the page shows (ADR-020).
        let now = unix_now();
        if self.shown_code.is_some_and(|expires| now >= expires) {
            self.new_code();
        }
        let before = RENEW_BEFORE_SECS.min(self.config.invitation_ttl / 4);
        if self
            .shown_invitation
            .is_some_and(|expires| now + before >= expires)
        {
            self.create_invitation();
        }
        // Devices lost a while ago and not seen since go from the list.
        let now = Instant::now();
        let gone: Vec<PeerId> = self
            .fading
            .iter()
            .filter(|(_, at)| now >= **at)
            .map(|(id, _)| *id)
            .collect();
        if !gone.is_empty() {
            let mut peers = lock(&self.ctx.peers);
            for id in &gone {
                self.fading.remove(id);
                peers.remove(id);
            }
            drop(peers);
            self.emit_peers();
        }
        let gone: Vec<PeerId> = self
            .radio_fading
            .iter()
            .filter(|(_, at)| now >= **at)
            .map(|(id, _)| *id)
            .collect();
        if !gone.is_empty() {
            let mut peers = lock(&self.ctx.ble_peers);
            for id in &gone {
                self.radio_fading.remove(id);
                peers.remove(id);
                self.proximity.forget(id);
            }
            drop(peers);
            self.emit_peers();
        }
        // Discovery that stopped with an error starts again when its wait
        // is over.
        if let Some((at, _)) = self.discovery_retry
            && Instant::now() >= at
            && self.discovery.is_none()
            && self.config.discovery
            && !self.awaiting_explanation()
        {
            self.start_discovery();
            self.advertised = None;
            self.emit_status();
        }
        // Network changes (FR-013) and code expiry change the advertisement.
        let addrs = local_addrs();
        if addrs != self.addrs {
            self.network_changed(addrs);
            self.advertised = None;
            self.emit_status();
            self.nudge(None);
        }
        self.readvertise();
    }

    /// The device's addresses are now `addrs` (another Wi-Fi, a VPN, a
    /// cable): the internet endpoint looks for its paths again (Android
    /// tells native code nothing of it), and the invitations showing carry
    /// the new addresses.
    fn network_changed(&mut self, addrs: Vec<std::net::IpAddr>) {
        let changed = addrs != self.addrs;
        self.addrs = addrs;
        if let Some(endpoint) = self.ctx.remote.clone() {
            tokio::spawn(async move { endpoint.network_change().await });
        }
        if changed {
            if self.shown_invitation.is_some() {
                self.create_invitation();
            }
            self.refresh_waiting();
        }
    }

    /// Sends that stopped for want of a link (to `peer`, or to any device)
    /// try again now: the device came back in sight, the network changed,
    /// the app returned. Before, they waited for a tap on Retry after their
    /// own retries ran out, and those restored after a restart always did.
    fn nudge(&mut self, peer: Option<PeerId>) {
        let stalled: Vec<TransferId> = self
            .transfers
            .iter()
            .filter(|(_, t)| {
                t.outgoing.is_some()
                    && t.waiting.is_none()
                    && matches!(t.snap.state, TransferState::Interrupted { .. })
                    && peer.is_none_or(|p| t.snap.peer_id == Some(p))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in stalled {
            let Some(t) = self.transfers.get_mut(&id) else {
                continue;
            };
            if t.running {
                let _ = t.control.send(Control::Run);
            } else {
                self.start_outgoing(id);
            }
        }
    }

    fn readvertise(&mut self) {
        self.sync_radio();
        let settings = lock(&self.ctx.settings).clone();
        let wanted = settings.visible.then(|| Advertisement {
            peer_id: self.ctx.identity.peer_id(),
            name: settings.device_name.clone(),
            platform: self.ctx.platform.clone(),
            port: self.port,
            code_open: lock(&self.ctx.invitations).has_open_code(unix_now()),
            avatar: settings.avatar.clone(),
        });
        if wanted == self.advertised {
            return;
        }
        let Some(discovery) = &mut self.discovery else {
            self.advertised = wanted;
            return;
        };
        match &wanted {
            Some(ad) => {
                if let Err(err) = discovery.advertise(ad) {
                    self.discovery_status = DiscoveryStatus::Unavailable(err);
                }
            }
            None => discovery.withdraw(),
        }
        self.advertised = wanted;
    }

    fn emit_status(&self) {
        let settings = lock(&self.ctx.settings).clone();
        self.emit(Event::Status(Status {
            peer_id: self.ctx.identity.peer_id(),
            fingerprint: self.ctx.identity.peer_id().fingerprint(),
            device_name: settings.device_name,
            platform: self.ctx.platform.clone(),
            port: self.port,
            addrs: self.addrs.clone(),
            visible: settings.visible,
            discovery: self.discovery_status.clone(),
            internet: self.ctx.remote.is_some(),
            avatar: settings.avatar,
            direct: self.direct_state.clone(),
            direct_join: self.ctx.direct.as_ref().is_some_and(|d| d.can_join()),
        }));
    }

    fn last_rate(&self, peer: &PeerId) -> Option<f64> {
        self.history
            .entries
            .iter()
            .find(|e| e.peer_id == Some(*peer) && e.average_rate.is_some())
            .and_then(|e| e.average_rate)
    }

    /// Remembers a device this one exchanged files with, with its key.
    fn remember(
        &mut self,
        peer_id: PeerId,
        name: String,
        platform: String,
        avatar: Option<String>,
        key: [u8; 32],
    ) {
        // A trusted device's avatar follows it.
        if let Some(t) = self.trust.peers.iter_mut().find(|t| t.peer_id == peer_id)
            && t.avatar != avatar
        {
            t.avatar = avatar.clone();
            let _ = self.trust.save(&self.ctx.state.trusted());
            self.emit(Event::Trusted(self.trust.peers.clone()));
        }
        let mut known = lock(&self.ctx.known);
        // The relay it was reached through before (an invitation's) stays:
        // without it, reaching it later over the internet depends on a
        // lookup of its address by key.
        let relay = known.get(&peer_id).and_then(|k| k.relay.clone());
        let peer = dexdrop_core::store::KnownPeer {
            peer_id,
            name,
            platform,
            key,
            relay,
            last_seen: unix_now(),
            avatar,
        };
        if known.remember(peer) {
            let _ = known.save(&self.ctx.state.known());
        }
        drop(known);
        self.emit_peers();
    }

    fn emit_peers(&self) {
        let radio = lock(&self.ctx.ble_peers);
        let via_radio = |id: &PeerId| {
            radio
                .get(id)
                .map(|p| (p.bluetooth(), p.aware()))
                .unwrap_or_default()
        };
        let mut peers: Vec<PeerInfo> = lock(&self.ctx.peers)
            .values()
            .map(|d| {
                let (bluetooth, aware) = via_radio(&d.peer_id);
                PeerInfo {
                    peer_id: d.peer_id,
                    name: d.name.clone(),
                    platform: d.platform.clone(),
                    fingerprint: d.peer_id.fingerprint(),
                    trusted: self.trust.get(&d.peer_id).is_some(),
                    code_open: d.code_open,
                    last_rate: self.last_rate(&d.peer_id),
                    nearby: true,
                    avatar: d.avatar.clone(),
                    via: Via {
                        network: true,
                        bluetooth,
                        aware,
                    },
                    proximity: self.proximity.proximity(&d.peer_id),
                    reach: self.proximity.reach(&d.peer_id),
                }
            })
            .collect();
        // Devices in radio range only (Bluetooth, Wi-Fi Aware): nearby too,
        // reached through a handover. One also on the network is listed
        // once, above, with both ways.
        for (id, in_range) in radio.iter() {
            if peers.iter().any(|p| p.peer_id == *id) {
                continue;
            }
            let card = &in_range.card;
            peers.push(PeerInfo {
                peer_id: *id,
                name: card.name.clone(),
                platform: card.platform.clone(),
                fingerprint: id.fingerprint(),
                trusted: self.trust.get(id).is_some(),
                code_open: false,
                last_rate: self.last_rate(id),
                nearby: true,
                avatar: card.avatar.clone(),
                via: Via {
                    network: false,
                    bluetooth: in_range.bluetooth(),
                    aware: in_range.aware(),
                },
                proximity: self.proximity.proximity(id),
                reach: self.proximity.reach(id),
            });
        }
        drop(radio);
        // Known devices not on this network: over the internet.
        if self.ctx.remote.is_some() {
            for k in &lock(&self.ctx.known).peers {
                if peers.iter().any(|p| p.peer_id == k.peer_id) {
                    continue;
                }
                peers.push(PeerInfo {
                    peer_id: k.peer_id,
                    name: k.name.clone(),
                    platform: k.platform.clone(),
                    fingerprint: k.peer_id.fingerprint(),
                    trusted: self.trust.get(&k.peer_id).is_some(),
                    code_open: false,
                    last_rate: self.last_rate(&k.peer_id),
                    nearby: false,
                    avatar: k.avatar.clone(),
                    via: Via::default(),
                    proximity: Proximity::Far,
                    reach: dexdrop_core::api::Reach::Unknown,
                });
            }
        }
        // Held close first (ADR-019), then trusted, then by name.
        peers.sort_by(|a, b| {
            b.proximity
                .cmp(&a.proximity)
                .then_with(|| b.trusted.cmp(&a.trusted))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.emit(Event::Peers(peers));
    }

    fn record_history(&mut self, snap: &TransferSnapshot) {
        if !lock(&self.ctx.settings).keep_history {
            return;
        }
        let outcome = match &snap.state {
            TransferState::Completed => Outcome::Completed,
            TransferState::CompletedWithIssues => Outcome::Partial {
                failed: snap.files_failed,
                skipped: snap.files_skipped,
            },
            TransferState::Declined(_) => Outcome::Declined,
            TransferState::Cancelled { .. } => Outcome::Cancelled,
            TransferState::Failed(reason) => Outcome::Failed(reason.clone()),
            _ => return,
        };
        // One entry per transfer: a transfer finished again (its sender
        // missed the end) replaces its earlier entry.
        let transfer_id = dexdrop_core::hex(&snap.id);
        self.history
            .entries
            .retain(|e| e.transfer_id != transfer_id || e.direction != snap.direction);
        self.history.push(HistoryEntry {
            transfer_id,
            direction: snap.direction,
            peer_name: snap.peer_name.clone(),
            peer_platform: snap.peer_platform.clone(),
            label: snap.label.clone(),
            files: snap.files,
            bytes: snap.total_bytes,
            outcome,
            finished: unix_now(),
            saved_to: snap.saved_to.clone(),
            peer_id: snap.peer_id,
            average_rate: snap.average_rate,
            peer_avatar: snap.peer_avatar.clone(),
            started: Some(snap.started),
            route: snap.route,
            items: snap.items.clone(),
        });
        let _ = self.history.save(&self.ctx.state.history());
        self.emit(Event::History(self.history.entries.clone()));
        // A new measurement may change what nearby devices show.
        self.emit_peers();
    }

    /// An anonymized report: no file names, paths, keys or tokens (FR-075).
    fn diagnostics(&self) -> String {
        let mut by_state: HashMap<String, u64> = HashMap::new();
        for t in self.transfers.values() {
            let key = match &t.snap.state {
                TransferState::Interrupted { .. } => "interrupted".to_owned(),
                TransferState::Declined(_) => "declined".to_owned(),
                TransferState::Failed(_) => "failed".to_owned(),
                other => format!("{other:?}").to_lowercase(),
            };
            *by_state.entry(key).or_default() += 1;
        }
        let outcomes: Vec<String> = self
            .history
            .entries
            .iter()
            .take(50)
            .map(|e| {
                let outcome = match &e.outcome {
                    Outcome::Completed => "completed",
                    Outcome::Partial { .. } => "partial",
                    Outcome::Declined => "declined",
                    Outcome::Cancelled => "cancelled",
                    Outcome::Failed(_) => "failed",
                };
                // How it went: a send to a device in radio range that went
                // over the internet says so here (ADR-019).
                let route = match e.route {
                    None => "unknown",
                    Some(Route::Nearby) => "network",
                    Some(Route::PeerToPeer) => "direct_link",
                    Some(Route::Direct) => "internet",
                    Some(Route::Relayed) => "internet_relayed",
                    Some(Route::LocalBrowser) => "local_browser",
                };
                format!(
                    "{{\"direction\":\"{:?}\",\"peer_platform\":\"{}\",\"files\":{},\"bytes\":{},\"outcome\":\"{}\",\"route\":\"{}\"}}",
                    e.direction, e.peer_platform, e.files, e.bytes, outcome, route
                )
            })
            .collect();
        let discovery = match &self.discovery_status {
            DiscoveryStatus::Active => "active",
            DiscoveryStatus::Disabled => "disabled",
            DiscoveryStatus::Unavailable(_) => "unavailable",
        };
        format!(
            "{{\n  \"app_version\": \"{}\",\n  \"protocol\": {},\n  \"os\": \"{}\",\n  \"arch\": \"{}\",\n  \"platform\": \"{}\",\n  \"transport\": \"tcp+tls1.3\",\n  \"identity_key\": \"{}\",\n  \"discovery\": \"{}\",\n  \"interfaces\": {},\n  \"nearby_devices\": {},\n  \"transfers_by_state\": {:?},\n  \"recent\": [{}],\n  \"direct_link\": {}\n}}\n",
            env!("CARGO_PKG_VERSION"),
            dexdrop_core::protocol::PROTOCOL_VERSION,
            std::env::consts::OS,
            std::env::consts::ARCH,
            self.ctx.platform,
            self.ctx.identity.key_storage().describe(),
            discovery,
            self.addrs.len(),
            lock(&self.ctx.peers).len(),
            by_state,
            outcomes.join(","),
            self.direct_report(),
        )
    }

    /// The direct link's part of the diagnostics: what it does now and why
    /// it was last not used.
    fn direct_report(&self) -> String {
        let state = match &self.direct_state {
            DirectState::Unavailable => "unavailable".to_owned(),
            DirectState::Off => "off".to_owned(),
            DirectState::Starting => "starting".to_owned(),
            DirectState::Hosting { band, .. } => format!("hosting ({band:?})"),
            DirectState::Failed(why) => format!("failed: {why}"),
        };
        let failures: Vec<String> = lock(&self.ctx.direct_failure)
            .iter()
            .map(|(at, why)| format!("{why} ({} s ago)", unix_now().saturating_sub(*at)))
            .collect();
        let last = failures.first().cloned();
        let (host, join, aware, why) = match &self.ctx.direct {
            Some(d) => (d.can_host(), d.can_join(), d.can_aware(), d.unavailable()),
            None => (
                false,
                false,
                false,
                Some("No direct link on this platform.".into()),
            ),
        };
        format!(
            "{{\"state\": {}, \"can_host\": {host}, \"can_join\": {join}, \"can_aware\": {aware}, \"unavailable\": {}, \"last_failure\": {}, \"failures\": {}}}",
            serde_json::Value::String(state),
            why.map_or(serde_json::Value::Null, serde_json::Value::String),
            last.map_or(serde_json::Value::Null, serde_json::Value::String),
            serde_json::Value::from(failures),
        )
    }
}

/// The diagnostics report with the radio's part (ADR-018): what the app
/// was told (`state`) and the platform's own line (`status`: advertising,
/// scanning, devices heard, cards read, the last failure). `report` is the
/// engine's JSON object; the radio's is added as its last field.
fn with_radio(
    report: &str,
    state: Option<&dexdrop_core::api::RadioState>,
    status: Option<&str>,
) -> String {
    use dexdrop_core::api::RadioState;
    let state = match state {
        None => "none".to_owned(),
        Some(RadioState::Looking) => "looking".to_owned(),
        Some(RadioState::Hidden) => "hidden".to_owned(),
        Some(RadioState::Unavailable(why)) => format!("unavailable: {why}"),
    };
    let field = format!(
        "  \"bluetooth\": {{\"state\": {}, \"radio\": {}}}\n",
        serde_json::Value::String(state),
        status.map_or(serde_json::Value::Null, |s| serde_json::Value::String(
            s.to_owned()
        )),
    );
    match report.rfind('}') {
        Some(end) => {
            let body = report[..end].trim_end();
            format!("{body},\n{field}}}\n")
        }
        None => report.to_owned(),
    }
}

pub(crate) fn blank_snapshot(id: TransferId, direction: Direction) -> TransferSnapshot {
    TransferSnapshot {
        id,
        direction,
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
        state: TransferState::Preparing,
        sas: None,
        saved_to: None,
        failures: Vec::new(),
        current: None,
        started: unix_now(),
        average_rate: None,
        saved_files: Vec::new(),
        route: None,
        peer_avatar: None,
        items: Vec::new(),
        group: None,
        browser_invitation: None,
    }
}

fn fill_from_manifest(snap: &mut TransferSnapshot, manifest: &Manifest) {
    snap.label = manifest.label.clone();
    snap.files = manifest.files;
    snap.folders = manifest.folders;
    snap.total_bytes = manifest.total_bytes;
    snap.items = manifest
        .entries
        .iter()
        .filter(|e| e.source.is_some())
        .take(FileItem::LISTED)
        .map(|e| FileItem {
            path: e.wire.path.clone(),
            size: e.wire.size,
            local: e.source.clone(),
        })
        .collect();
}

/// The files saved, as listed: their paths within the destination.
fn saved_items(saved: &[std::path::PathBuf], dir: Option<&std::path::Path>) -> Vec<FileItem> {
    saved
        .iter()
        .map(|p| FileItem {
            path: dir
                .and_then(|d| p.strip_prefix(d).ok())
                .unwrap_or(p)
                .to_string_lossy()
                .replace('\\', "/"),
            size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
            local: Some(p.clone()),
        })
        .collect()
}

fn fill_from_offer(snap: &mut TransferSnapshot, offer: &crate::session::ReceivedOffer) {
    snap.label = offer.offer.label.clone();
    snap.files = offer.offer.files;
    snap.folders = offer.offer.folders;
    snap.total_bytes = offer.offer.total_bytes;
}

fn apply_live(snap: &mut TransferSnapshot, live: &LiveCell) {
    let live = lock(live);
    snap.bytes_done = live.bytes_done.min(snap.total_bytes);
    snap.files_done = live.files_done;
    snap.files_failed = live.files_failed;
    snap.files_skipped = live.files_skipped;
    snap.current = live.current.clone();
    snap.failures = live
        .failures
        .iter()
        .map(|(path, failure)| (path.clone(), failure.explain().to_owned()))
        .collect();
}

fn new_journal(
    request: &IncomingRequest,
    offer: &crate::session::ReceivedOffer,
    conflict: ConflictPolicy,
) -> ReceiveJournal {
    let renames = if conflict == ConflictPolicy::KeepBoth {
        crate::session::plan_renames(offer, &request.destination)
    } else {
        Default::default()
    };
    ReceiveJournal {
        version: 1,
        transfer_id: request.id,
        peer_id: request.peer_id,
        peer_name: request.peer_name.clone(),
        manifest_digest: dexdrop_core::protocol::manifest_digest(
            &request.id,
            offer.offer.chunk_size,
            &offer.entries,
        ),
        destination: request.destination.clone(),
        conflict,
        label: request.label.clone(),
        total_bytes: request.total_bytes,
        created: unix_now(),
        renames,
        files: Default::default(),
        log_generation: 0,
    }
}

/// A user-facing size summary: `"3 files, 1 folder · 12.3 MB"`.
pub fn summary(files: u64, folders: u64, bytes: u64) -> String {
    format!(
        "{} · {}",
        format::item_count(files, folders),
        format::bytes(bytes)
    )
}

/// A copy made of a picked file: in DexDrop's staging, or one of NSH's
/// picker copies (`nsh-picker/…`, `nsh-picked-…`), never a user's file.
fn is_copy(path: &std::path::Path, staging: &std::path::Path) -> bool {
    path.starts_with(staging)
        || path.components().any(|c| c.as_os_str() == "nsh-picker")
        || path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("nsh-picked-"))
}

/// Where NSH's pickers may have left copies: `nsh-picker` in the app's
/// cache (beside its files on Android), found from the state folder.
fn picker_dirs(staging: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut dirs = vec![std::env::temp_dir()];
    for up in staging.ancestors().skip(1).take(4) {
        dirs.push(up.join("cache"));
        dirs.push(up.to_path_buf());
    }
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    for dir in dirs {
        let picker = dir.join("nsh-picker");
        if picker.is_dir() && !found.contains(&picker) {
            found.push(picker);
        }
        // Loose copies (`nsh-picked-…`) beside it.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let p = e.path();
                if e.file_name().to_string_lossy().starts_with("nsh-picked-") && !found.contains(&p)
                {
                    found.push(p);
                }
            }
        }
    }
    found
}

/// How old a copy nothing needs must be to go: older than a pick being
/// copied right now (its file grows, so it stays fresh) and the moment
/// before the app says it is selected.
const FRESH: Duration = Duration::from_secs(60);

/// Removes what under `root` nothing needs: files older than `after`, then
/// the folders left empty.
fn purge_tree(root: &std::path::Path, needed: &[std::path::PathBuf], after: Duration) {
    let age = |p: &std::path::Path| {
        std::fs::symlink_metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .unwrap_or_default()
    };
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return;
    };
    if meta.is_file() {
        if !needed.iter().any(|n| root.starts_with(n) || n == root) && age(root) > after {
            let _ = std::fs::remove_file(root);
        }
        return;
    }
    if !meta.is_dir() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            purge_tree(&e.path(), needed, after);
        }
    }
    // Left empty: gone too (a staging folder of a pick).
    let _ = std::fs::remove_dir(root);
}

#[cfg(test)]
mod listener_tests {
    use super::*;

    /// The listener takes connections over Apple's peer-to-peer Wi-Fi as
    /// well (`SO_RECV_ANYIF`), dual-stack or not: what Bonjour advertises
    /// there must be reachable.
    #[cfg(target_vendor = "apple")]
    #[tokio::test]
    async fn the_listener_accepts_over_peer_to_peer_wifi() {
        let dual = bind_listener(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0).unwrap();
        assert!(crate::link::allows_peer_to_peer(&dual));
        let v4 = bind_listener(IpAddr::V4(Ipv4Addr::LOCALHOST), 0).unwrap();
        assert!(crate::link::allows_peer_to_peer(&v4));
    }

    /// Allowing peer-to-peer Wi-Fi (nothing to do off Apple) leaves the
    /// listener binding everywhere.
    #[tokio::test]
    async fn the_listener_binds() {
        let listener = bind_listener(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0).unwrap();
        assert_ne!(listener.local_addr().unwrap().port(), 0);
    }
}

/// A device's addresses from its newest resolution (`found`), first. Of
/// the earlier ones (`known`), only those of a family it did not bring stay
/// (Android resolves one address at a time): a device that moved to another
/// network leaves no stale IPv4 behind to dial, and an announcement claiming
/// its ID cannot take the place of both its families (the TLS identity is
/// checked at each address anyway). Eight at most.
fn merge_addrs(found: &mut Vec<SocketAddr>, known: &[SocketAddr]) {
    let has_v4 = found.iter().any(SocketAddr::is_ipv4);
    let has_v6 = found.iter().any(SocketAddr::is_ipv6);
    for addr in known {
        let covered = if addr.is_ipv4() { has_v4 } else { has_v6 };
        if !covered && !found.contains(addr) && found.len() < 8 {
            found.push(*addr);
        }
    }
}

#[cfg(test)]
mod merge_tests {
    use super::merge_addrs;
    use std::net::SocketAddr;

    fn a(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// A device that moved to another network is dialed at its new
    /// address only; one resolved a family at a time keeps the other.
    #[test]
    fn the_newest_resolution_replaces_its_family() {
        let mut found = vec![a("192.168.2.7:4000")];
        merge_addrs(
            &mut found,
            &[a("192.168.1.7:4000"), a("[2001:db8::7]:4000")],
        );
        assert_eq!(found, vec![a("192.168.2.7:4000"), a("[2001:db8::7]:4000")]);

        let mut found = vec![a("[2001:db8::8]:4000")];
        merge_addrs(
            &mut found,
            &[a("192.168.1.7:4000"), a("[2001:db8::7]:4000")],
        );
        assert_eq!(found, vec![a("[2001:db8::8]:4000"), a("192.168.1.7:4000")]);
    }
}

#[cfg(test)]
mod name_tests {
    use super::tidy_device_name;

    /// A computer's name is tidied for people; generated ones are not
    /// names anyone knows their device by.
    #[test]
    fn system_names_are_tidied_and_generated_ones_dropped() {
        assert_eq!(
            tidy_device_name("Annas-MacBook-Air.local").as_deref(),
            Some("Annas MacBook Air")
        );
        assert_eq!(tidy_device_name("Pixel 8").as_deref(), Some("Pixel 8"));
        assert_eq!(tidy_device_name("study_pc").as_deref(), Some("study pc"));
        assert_eq!(tidy_device_name("DESKTOP-7F3K2LQ"), None);
        assert_eq!(tidy_device_name("localhost"), None);
        assert_eq!(tidy_device_name("3f9a1c27b4e0"), None);
        assert_eq!(tidy_device_name("  "), None);
    }
}
