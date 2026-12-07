//! The sending side: connect (with retries), offer, stream, resume.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use dexdrop_core::{
    PeerId,
    invitation::{Invitation, normalize_code},
    journal::OutgoingRecord,
    manifest::Manifest,
    protocol::{Hello, Message, Offer, Pairing, RejectReason, TransferId, WireEntry},
    unix_now,
};
use tokio::{
    net::TcpStream,
    sync::{oneshot, watch},
};

use crate::{
    engine::{Ctx, Internal, lock},
    pairing::{self, Role},
    session::{self, Answer, Control, LiveCell, SessionEnd},
    tls::{self, PeerSession},
    wire,
};
use dexdrop_core::api::*;

/// Quick reconnection attempts (backing off to 15 s).
const MAX_RETRIES: u32 = 8;
/// Then one a minute, for an hour, before waiting for the user (or for the
/// engine's nudge when the device comes back in sight).
const SLOW_RETRIES: u32 = 60;
const SLOW_RETRY: Duration = Duration::from_secs(60);
/// Nearby devices a typed code is tried with, those showing one first.
const CODE_CANDIDATES: usize = 8;
const CONNECT: Duration = Duration::from_secs(4);
/// Dialing over the internet: address lookup, a relay, hole punching.
const CONNECT_REMOTE: Duration = Duration::from_secs(20);
const HANDSHAKE: Duration = Duration::from_secs(10);
/// Happy Eyeballs: how long one address has before the next starts too.
const STAGGER: Duration = Duration::from_millis(250);
/// How long a direct link just joined is dialed before it is given up.
const DIRECT_DIAL: Duration = Duration::from_secs(8);
/// The pause between dials on it.
const DIRECT_DIAL_GAP: Duration = Duration::from_millis(500);
/// How long the network has before the internet is tried beside it.
const LAN_HEAD_START: Duration = Duration::from_millis(1500);

pub(crate) struct Job {
    pub id: TransferId,
    pub target: Target,
    pub manifest: Arc<Manifest>,
    pub resume: bool,
    pub live: LiveCell,
    pub control: watch::Receiver<Control>,
}

/// How long the pictures of an offer may take to make before it goes
/// without the rest (`dexdrop_core::preview`).
const PREVIEW_BUDGET: std::time::Duration = std::time::Duration::from_millis(1500);

pub(crate) async fn run(ctx: Arc<Ctx>, mut job: Job) {
    let state = drive(&ctx, &mut job).await;
    if state.is_finished() && !matches!(state, TransferState::Failed(_)) {
        let _ = ctx.state.outgoing().remove(&job.id);
    }
    let _ = ctx
        .internal
        .send(Internal::OutgoingEnded { id: job.id, state });
}

enum ConnectError {
    Rejected(RejectReason),
    Unreachable(String),
    WrongPeer,
    /// It cannot go on, and trying again will not help: why.
    Gone(String),
    /// The user cancelled while it waited.
    Cancelled,
    /// The device found over Bluetooth cannot host a network but can join
    /// one (an iPhone, a Mac): this device hosts, sends it an invitation
    /// sealed to `key` over Bluetooth, and waits for it to dial in.
    WillDial {
        handle: String,
        key: [u8; 32],
    },
}

pub(crate) struct Connected {
    pub(crate) stream: crate::browser::BoxIo,
    pub(crate) session: PeerSession,
    pub(crate) hello: Hello,
    /// The local address that answered; `None` over the internet.
    addr: Option<SocketAddr>,
    /// The internet connection, to follow its route.
    pub(crate) internet: Option<iroh::endpoint::Connection>,
    /// It goes over a network one of the two devices hosts (the direct
    /// link).
    direct: bool,
}

impl Connected {
    pub(crate) fn route(&self) -> dexdrop_core::api::Route {
        match (&self.internet, self.addr) {
            _ if self.direct => dexdrop_core::api::Route::PeerToPeer,
            (Some(conn), _) => crate::remote::route(conn),
            (None, Some(addr)) => crate::link::local_route(addr),
            (None, None) => dexdrop_core::api::Route::Nearby,
        }
    }
}

/// How a sender proves it was invited.
#[derive(Clone)]
enum Proof {
    Token([u8; 16]),
    /// A typed code, proven with SPAKE2 (never sent).
    Code(String),
}

pub(crate) struct Route {
    /// The peer ID the other side must have.
    pinned: Option<PeerId>,
    /// Addresses to try when discovery has none.
    known: Vec<SocketAddr>,
    /// Proof of invitation, sent on the first successful connection only.
    pairing: Option<Proof>,
    /// For codes: try every nearby device that shows one.
    code: Option<String>,
    /// The device's internet address (raw Ed25519 key) and relay hint, from
    /// an invitation; for a known device it is looked up when dialing.
    remote: Option<([u8; 32], Option<String>)>,
    /// A network the device hosts for this transfer, from an invitation.
    direct: Option<dexdrop_core::invitation::DirectHint>,
    /// That network, once joined: kept for the transfer, left when it ends.
    joined: Option<Arc<dyn crate::direct::Joined>>,
    /// To a browser: the token its invitation carries, and the wait for it
    /// (taken once a browser came: a browser cannot be reached again).
    browser: Option<BrowserWait>,
    /// `known`, `pairing` and `direct` came from a hand-over (ADR-018): a
    /// failure to reach the device that way forgets them, so the next
    /// attempt asks again (the link it named may be gone).
    handed_over: bool,
    /// `browser` waits for a device this one offered to over Bluetooth
    /// (`ConnectError::WillDial`): an offer that failed is tried again as
    /// any failed attempt, not taken for a browser that never came.
    offered: bool,
}

impl Route {
    /// Forgets what a hand-over gave: its addresses, token and link (left).
    fn forget_handover(&mut self) {
        self.known.clear();
        self.pairing = None;
        self.direct = None;
        self.joined = None;
        self.handed_over = false;
    }
}

type BrowserWait = ([u8; 16], Option<oneshot::Receiver<crate::browser::Arrived>>);

fn route_of(target: &Target) -> Result<Route, String> {
    Ok(match target {
        Target::Peer(id) => Route {
            pinned: Some(*id),
            known: Vec::new(),
            pairing: None,
            code: None,
            remote: None,
            direct: None,
            joined: None,
            browser: None,
            handed_over: false,
            offered: false,
        },
        Target::Invitation(text) => {
            let inv = Invitation::decode(text, unix_now()).map_err(|e| e.to_string())?;
            if inv.for_browser {
                return Err(
                    "That device is sending, not receiving: open its invitation on \
                     Receive to take what it sends."
                        .into(),
                );
            }
            invitation_route(inv)
        }
        Target::Code(code) => Route {
            pinned: None,
            known: Vec::new(),
            pairing: None,
            code: Some(normalize_code(code).ok_or("Codes have 8 letters and digits.")?),
            remote: None,
            direct: None,
            joined: None,
            browser: None,
            handed_over: false,
            offered: false,
        },
        Target::Address { addr, peer_id } => Route {
            pinned: *peer_id,
            known: vec![*addr],
            pairing: None,
            code: None,
            remote: None,
            direct: None,
            joined: None,
            browser: None,
            handed_over: false,
            offered: false,
        },
        Target::Browser => Route {
            pinned: None,
            known: Vec::new(),
            pairing: None,
            code: None,
            remote: None,
            direct: None,
            joined: None,
            browser: Some((dexdrop_core::random_bytes::<16>(), None)),
            handed_over: false,
            offered: false,
        },
    })
}

/// The way to the device of an invitation: its addresses, the network it
/// hosts, its internet address, and its token as the proof.
fn invitation_route(inv: Invitation) -> Route {
    Route {
        pinned: Some(inv.peer_id),
        known: inv.addrs,
        pairing: Some(Proof::Token(inv.token)),
        code: None,
        remote: inv.remote.map(|r| (r.key, r.relay)),
        direct: inv.direct,
        joined: None,
        browser: None,
        handed_over: false,
        offered: false,
    }
}

/// Dials the device of an invitation as a sender would (its network in
/// common, the network it hosts, then the internet), with its token: how a
/// device takes what a sender's invitation offers (`incoming::take`). The
/// route holds the network joined for it: keep it until the transfer ends.
pub(crate) async fn dial_invitation(
    ctx: &Ctx,
    inv: Invitation,
) -> Result<(Connected, Route), String> {
    let mut route = invitation_route(inv);
    match connect(ctx, &mut route).await {
        Ok(c) => Ok((c, route)),
        Err(ConnectError::Rejected(reason)) => Err(reason.explain().into()),
        Err(ConnectError::Unreachable(why) | ConnectError::Gone(why)) => Err(why),
        Err(ConnectError::WrongPeer) => {
            Err("The device that answered is not the one expected.".into())
        }
        Err(ConnectError::Cancelled) => Err("Cancelled.".into()),
        Err(ConnectError::WillDial { .. }) => {
            Err("The device asked to be sent an invitation instead.".into())
        }
    }
}

/// A transfer that waits to be dialed: its wait registered by its token,
/// which the engine puts in the invitation it shows (with this device's
/// addresses, its relay and the network it hosts, as they change).
fn wait_to_be_dialed(ctx: &Ctx, id: TransferId, route: &mut Route) {
    let Some((token, wait)) = route.browser.as_mut() else {
        return;
    };
    *wait = Some(ctx.browsers.wait(*token));
    let _ = ctx.internal.send(Internal::Waiting {
        id,
        token: Some(*token),
    });
}

/// Waits for the browser or device that opens the invitation, until it
/// expires or the user cancels.
async fn browser_arrives(
    ctx: &Ctx,
    id: TransferId,
    route: &mut Route,
    control: &mut watch::Receiver<Control>,
) -> Result<Connected, ConnectError> {
    let offered = route.offered;
    let Some((token, wait)) = route.browser.as_mut() else {
        return Err(ConnectError::Gone("no browser".into()));
    };
    let Some(wait) = wait.take() else {
        return Err(ConnectError::Gone(
            "The other side left. Send again for a new invitation.".into(),
        ));
    };
    let ttl = Duration::from_secs(dexdrop_core::invitation::DEFAULT_TTL_SECS);
    let cancelled = async {
        loop {
            if control.changed().await.is_err() || *control.borrow() == Control::Cancel {
                return;
            }
        }
    };
    let ended = tokio::select! {
        arrived = tokio::time::timeout(ttl, wait) => match arrived {
            Ok(Ok(a)) => Ok(Connected {
                stream: a.stream,
                session: a.session,
                hello: a.hello,
                addr: a.addr,
                internet: a.conn,
                direct: a.direct,
            }),
            // The offer did not reach the device (`Internal::BleOfferFailed`)
            // or it never dialed in: asked again on the next attempt.
            _ if offered => Err(ConnectError::Unreachable(
                "The device did not take the offer over Bluetooth.".into(),
            )),
            _ => Err(ConnectError::Gone(
                "No one opened the invitation in time. Send again for a new one.".into(),
            )),
        },
        _ = cancelled => Err(ConnectError::Cancelled),
    };
    let token = *token;
    ctx.browsers.forget(&token);
    let _ = ctx.internal.send(Internal::Waiting { id, token: None });
    if offered && ended.is_err() {
        route.browser = None;
        route.offered = false;
    }
    ended
}

fn report(ctx: &Ctx, id: TransferId, state: TransferState) {
    let _ = ctx.internal.send(Internal::OutgoingState { id, state });
}

async fn drive(ctx: &Arc<Ctx>, job: &mut Job) -> TransferState {
    let mut route = match route_of(&job.target) {
        Ok(route) => route,
        Err(reason) => return TransferState::Failed(reason),
    };
    let entries: Vec<WireEntry> = job.manifest.wire_entries();
    let mut failures = 0u32;
    // The pictures for the receiver's question, made while connecting (a
    // resume asks nothing: none).
    let mut making = (!job.resume).then(|| {
        let manifest = job.manifest.clone();
        tokio::task::spawn_blocking(move || dexdrop_core::preview::make(&manifest, PREVIEW_BUDGET))
    });
    let mut previews: Option<Vec<dexdrop_core::protocol::Preview>> = None;
    wait_to_be_dialed(ctx, job.id, &mut route);
    loop {
        // Out of quick retries: the link joined for this is left (not held
        // for the hour of slow retries), and what a hand-over gave is asked
        // for again.
        if failures > MAX_RETRIES {
            route.joined = None;
            if route.handed_over {
                route.forget_handover();
            }
        }
        if *job.control.borrow_and_update() == Control::Pause {
            report(ctx, job.id, TransferState::Paused { by_peer: false });
            if wait_for_run(&mut job.control).await == Control::Cancel {
                return TransferState::Cancelled { by_peer: false };
            }
        }
        if *job.control.borrow() == Control::Cancel {
            return TransferState::Cancelled { by_peer: false };
        }
        report(ctx, job.id, TransferState::Connecting);
        let connected = if route.browser.is_some() {
            browser_arrives(ctx, job.id, &mut route, &mut job.control).await
        } else {
            // Cancel stops dialing, joining and asking over the radio at
            // once (a join still under way is left when it ends); a pause
            // is kept for the session (below).
            tokio::select! {
                connected = connect(ctx, &mut route) => connected,
                _ = until_cancelled(&mut job.control) => Err(ConnectError::Cancelled),
            }
        };
        let mut c = match connected {
            Ok(c) => c,
            Err(ConnectError::Rejected(RejectReason::Busy)) => {
                match retry(ctx, job, &mut failures, "The other device is busy.").await {
                    Some(end) => return end,
                    None => continue,
                }
            }
            Err(ConnectError::Rejected(reason)) => {
                return TransferState::Declined(reason.explain().into());
            }
            Err(ConnectError::Gone(why)) => return TransferState::Failed(why),
            Err(ConnectError::Cancelled) => return TransferState::Cancelled { by_peer: false },
            // It dials in: this device hosts, writes it the invitation of a
            // wait over Bluetooth, and waits as for a browser.
            Err(ConnectError::WillDial { handle, key }) => {
                let token = dexdrop_core::random_bytes::<16>();
                let _ = ctx.internal.send(Internal::BleOffer {
                    id: job.id,
                    handle,
                    peer: route.pinned,
                    key,
                    token,
                });
                route.browser = Some((token, None));
                route.offered = true;
                wait_to_be_dialed(ctx, job.id, &mut route);
                continue;
            }
            Err(ConnectError::WrongPeer) => {
                return TransferState::Failed(
                    "The device that answered is not the one expected.".into(),
                );
            }
            // A code that no nearby device shows will not appear by
            // waiting: codes are single-use and expire.
            Err(ConnectError::Unreachable(reason)) if route.code.is_some() => {
                return TransferState::Failed(format!(
                    "{reason} Check the code, or ask for a new one."
                ));
            }
            Err(ConnectError::Unreachable(reason)) => {
                match retry(ctx, job, &mut failures, &reason).await {
                    Some(end) => return end,
                    None => continue,
                }
            }
        };

        // A device that dialed in for its Bluetooth offer must be the one
        // offered to (the offer was sealed to it, so this is a backstop).
        if route.browser.is_some() && route.pinned.is_some_and(|p| p != c.session.peer_id) {
            return TransferState::Failed(
                "The device that answered is not the one expected.".into(),
            );
        }
        // A device that took an offer is a device, not a browser: a later
        // attempt reaches it as any (asking it again over the radio).
        if route.offered {
            route.browser = None;
            route.offered = false;
        }
        // From now on, always talk to this exact device.
        route.pinned = Some(c.session.peer_id);
        route.pairing = None;
        route.code = None;
        if let Some(addr) = c.addr
            && !route.known.contains(&addr)
        {
            route.known.insert(0, addr);
        }
        if route.remote.is_none()
            && let Some(key) = c.session.key
        {
            route.remote = Some((key, None));
        }
        let _ = ctx.internal.send(Internal::OutgoingPeer {
            id: job.id,
            peer_id: c.session.peer_id,
            name: dexdrop_core::protocol::clean_name(&c.hello.device_name),
            platform: c.hello.platform.clone(),
            sas: c.session.sas.clone(),
            route: c.route(),
            // A browser cannot be dialed: it is not kept as a device to
            // reach later (a device that dialed a waiting transfer is).
            key: c.session.key.filter(|_| c.hello.platform != "web"),
            avatar: dexdrop_core::avatar::Avatar::clean(c.hello.avatar.as_deref()),
        });
        if let Some(conn) = c.internet.clone() {
            crate::remote::follow_route(ctx.clone(), job.id, conn);
        }
        let record = OutgoingRecord {
            version: 1,
            transfer_id: job.id,
            peer_id: c.session.peer_id,
            peer_name: dexdrop_core::protocol::clean_name(&c.hello.device_name),
            peer_platform: c.hello.platform.clone(),
            addrs: route.known.clone(),
            chunk_size: ctx.chunk_size,
            manifest: (*job.manifest).clone(),
            created: unix_now(),
        };
        // A browser's transfer cannot resume once it left.
        if route.browser.is_none() {
            let _ = ctx.state.outgoing().save(&job.id, &record);
        }

        let offer = Offer {
            transfer_id: job.id,
            entries: entries.len() as u64,
            files: job.manifest.files,
            folders: job.manifest.folders,
            total_bytes: job.manifest.total_bytes,
            chunk_size: ctx.chunk_size,
            label: job.manifest.label.clone(),
            resume: job.resume,
        };
        if let Err(err) = session::send_offer(&mut c.stream, &offer, &entries).await {
            match retry(ctx, job, &mut failures, &err.to_string()).await {
                Some(end) => return end,
                None => continue,
            }
        }
        if c.hello.takes_previews() {
            if previews.is_none() {
                let made = match making.take() {
                    Some(task) => task.await.unwrap_or_default(),
                    None => Vec::new(),
                };
                previews = Some(made);
            }
            let sent = session::send_previews(&mut c.stream, previews.as_deref().unwrap_or(&[]));
            if let Err(err) = sent.await {
                match retry(ctx, job, &mut failures, &err.to_string()).await {
                    Some(end) => return end,
                    None => continue,
                }
            }
        }
        report(ctx, job.id, TransferState::Waiting);
        match session::await_answer(&mut c.stream, &mut job.control).await {
            Ok(Answer::Accepted) => {}
            Ok(Answer::Rejected(RejectReason::Busy)) => {
                match retry(ctx, job, &mut failures, "The other device is busy.").await {
                    Some(end) => return end,
                    None => continue,
                }
            }
            Ok(Answer::Rejected(reason)) => {
                return TransferState::Declined(reason.explain().into());
            }
            Ok(Answer::Cancelled) => return TransferState::Cancelled { by_peer: false },
            // No one answered in ten minutes: asked again it would be
            // asked again (and again, eight times); it ends here.
            Err(session::SessionError::Wire(crate::wire::WireError::Timeout)) => {
                return TransferState::Declined("The other device did not answer.".into());
            }
            Err(err) => match retry(ctx, job, &mut failures, &err.to_string()).await {
                Some(end) => return end,
                None => continue,
            },
        }

        job.resume = true;
        failures = 0;
        report(ctx, job.id, TransferState::Transferring);
        // A pause asked for while connecting or waiting for the answer is
        // kept: the session sees it at once and pauses as any pause does.
        if *job.control.borrow_and_update() != Control::Run {
            job.control.mark_changed();
        }
        let internet = c.internet.clone();
        let ended = session::run_sender(
            c.stream,
            job.manifest.clone(),
            ctx.chunk_size,
            job.live.clone(),
            job.control.clone(),
            ctx.max_send_rate,
        )
        .await;
        match ended {
            Ok(SessionEnd::Completed) => {
                // The browser said Complete last and waits for this side to
                // close (nothing else would: the route is still followed).
                if route.browser.is_some()
                    && let Some(conn) = internet
                {
                    conn.close(0u32.into(), b"done");
                }
                let live = lock(&job.live);
                return if live.files_failed > 0 || live.files_skipped > 0 {
                    TransferState::CompletedWithIssues
                } else {
                    TransferState::Completed
                };
            }
            Ok(SessionEnd::Paused { by_peer }) => {
                report(ctx, job.id, TransferState::Paused { by_peer });
                if wait_for_run(&mut job.control).await == Control::Cancel {
                    return TransferState::Cancelled { by_peer: false };
                }
            }
            Ok(SessionEnd::OutOfSpace { .. }) => {
                report(
                    ctx,
                    job.id,
                    TransferState::Interrupted {
                        reason:
                            "The other device ran out of storage space. Resume once it has room."
                                .into(),
                        retrying: false,
                    },
                );
                if wait_for_run(&mut job.control).await == Control::Cancel {
                    return TransferState::Cancelled { by_peer: false };
                }
            }
            Ok(SessionEnd::Cancelled { by_peer }) => return TransferState::Cancelled { by_peer },
            Ok(SessionEnd::Rejected(reason)) => {
                return TransferState::Declined(reason.explain().into());
            }
            Err(err) if err.is_retryable() => {
                match retry(ctx, job, &mut failures, "The connection was interrupted.").await {
                    Some(end) => return end,
                    None => continue,
                }
            }
            Err(err) => return TransferState::Failed(err.to_string()),
        }
    }
}

/// Waits before the next attempt; `Some` when the transfer should end.
async fn retry(
    ctx: &Ctx,
    job: &mut Job,
    failures: &mut u32,
    reason: &str,
) -> Option<TransferState> {
    *failures += 1;
    if *failures > MAX_RETRIES {
        report(
            ctx,
            job.id,
            TransferState::Interrupted {
                reason: reason.to_owned(),
                retrying: false,
            },
        );
        // Out of quick retries: try again every minute for an hour (the
        // other device back in sight, the network changed or the app
        // returning try at once: the engine's nudge), then wait for those
        // or for Retry.
        if *failures <= MAX_RETRIES + SLOW_RETRIES {
            return tokio::select! {
                wanted = wait_for_run(&mut job.control) => match wanted {
                    Control::Cancel => Some(TransferState::Cancelled { by_peer: false }),
                    _ => None,
                },
                _ = tokio::time::sleep(SLOW_RETRY) => None,
            };
        }
        *failures = 0;
        return match wait_for_run(&mut job.control).await {
            Control::Cancel => Some(TransferState::Cancelled { by_peer: false }),
            _ => None,
        };
    }
    report(
        ctx,
        job.id,
        TransferState::Interrupted {
            reason: reason.to_owned(),
            retrying: true,
        },
    );
    let delay = Duration::from_secs((1u64 << (*failures - 1).min(4)).min(15));
    tokio::select! {
        _ = tokio::time::sleep(delay) => None,
        changed = job.control.changed() => {
            match if changed.is_err() { Control::Cancel } else { *job.control.borrow_and_update() } {
                Control::Cancel => Some(TransferState::Cancelled { by_peer: false }),
                Control::Pause => {
                    report(ctx, job.id, TransferState::Paused { by_peer: false });
                    match wait_for_run(&mut job.control).await {
                        Control::Cancel => Some(TransferState::Cancelled { by_peer: false }),
                        _ => None,
                    }
                }
                Control::Run => None,
            }
        }
    }
}

/// Returns once the user cancels (or the transfer is dropped).
async fn until_cancelled(control: &mut watch::Receiver<Control>) {
    loop {
        if *control.borrow() == Control::Cancel || control.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_for_run(control: &mut watch::Receiver<Control>) -> Control {
    loop {
        if control.changed().await.is_err() {
            return Control::Cancel;
        }
        let wanted = *control.borrow_and_update();
        if wanted != Control::Pause {
            return wanted;
        }
    }
}

/// A trusted device's authenticated connection for something small (a
/// clipboard item, ADR-024) on the network in common: where discovery
/// lists it, and where it answered last. Never a Bluetooth hand-over or a direct link, which are for
/// transfers.
pub(crate) async fn connect_lan(ctx: &Ctx, id: PeerId) -> Result<Connected, String> {
    let mut addrs = lock(&ctx.peers)
        .get(&id)
        .map(|p| p.addrs.clone())
        .unwrap_or_default();
    // Where it answered last, when discovery does not list it there.
    if let Some(addr) = lock(&ctx.reached).get(&id).copied()
        && !addrs.contains(&addr)
    {
        addrs.push(addr);
    }
    if addrs.is_empty() {
        return Err("The device is not on this network.".into());
    }
    connect_raced(ctx, addrs, Some(id), None)
        .await
        .map_err(|err| describe(&err))
}

/// A light connection to a trusted device over the internet (its key from
/// when it was last seen), for Universal Clipboard (ADR-024).
pub(crate) async fn connect_internet(ctx: &Ctx, id: PeerId) -> Result<Connected, String> {
    let remote = lock(&ctx.known).get(&id).map(|k| (k.key, k.relay.clone()));
    let (Some(endpoint), Some((key, relay))) = (ctx.remote.as_ref(), remote) else {
        return Err("The device cannot be reached over the internet.".into());
    };
    let route = route_of(&Target::Peer(id))?;
    connect_remote(ctx, endpoint, &key, relay.as_deref(), &route)
        .await
        .map_err(|err| describe(&err))
}

/// Reaches the device `target` names every way a transfer would (the
/// network in common, a Bluetooth hand-over and the network it gives, a
/// code shown nearby, the internet), trying a few times: for adding one of
/// my devices (ADR-026).
pub(crate) async fn connect_target(ctx: &Ctx, target: &Target) -> Result<Connected, String> {
    let mut route = route_of(target)?;
    let mut last = String::from("The device could not be reached.");
    for attempt in 0..3u64 {
        match connect(ctx, &mut route).await {
            Ok(c) => return Ok(c),
            Err(ConnectError::Unreachable(why)) if route.code.is_none() => {
                last = why;
                tokio::time::sleep(Duration::from_secs(1 + attempt)).await;
            }
            Err(ConnectError::Rejected(reason)) => return Err(reason.explain().into()),
            Err(err) => return Err(describe(&err)),
        }
    }
    Err(last)
}

/// What went wrong reaching a device, in a few words (no contents).
fn describe(err: &ConnectError) -> String {
    match err {
        ConnectError::Rejected(reason) => format!("refused ({reason:?})"),
        ConnectError::Unreachable(why) | ConnectError::Gone(why) => why.clone(),
        ConnectError::WrongPeer => "another device answered".into(),
        ConnectError::Cancelled => "cancelled".into(),
        ConnectError::WillDial { .. } => "it would dial in".into(),
    }
}

async fn connect(ctx: &Ctx, route: &mut Route) -> Result<Connected, ConnectError> {
    let result = connect_once(ctx, route).await;
    // What a hand-over gave did not reach the device (its link stopped, its
    // addresses changed): the next attempt asks it again.
    if route.handed_over
        && matches!(
            result,
            Err(ConnectError::Unreachable(_) | ConnectError::Gone(_))
        )
    {
        route.forget_handover();
    }
    result
}

async fn connect_once(ctx: &Ctx, route: &mut Route) -> Result<Connected, ConnectError> {
    if let Some(code) = &route.code {
        // Devices that say they show a code first, then the others nearby:
        // the flag can be stale (Android reads a device's announcement once
        // and misses Bonjour's change of it on an iPhone or a Mac), and a
        // device that shows none refuses before any key work, so asking it
        // costs a handshake. Discovery that has found no one yet (the app
        // just opened) has a few seconds.
        // Only those that say so while any does: each attempt counts against
        // the code of the device asked (`MAX_CODE_FAILURES` per sender), so
        // asking every device in a room where two people pair would use up
        // the other's tries.
        let nearby = || {
            let mut peers: Vec<_> = lock(&ctx.peers).values().cloned().collect();
            if peers.iter().any(|p| p.code_open) {
                peers.retain(|p| p.code_open);
            }
            peers.truncate(CODE_CANDIDATES);
            peers
        };
        let mut candidates = nearby();
        for _ in 0..10 {
            if !candidates.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            candidates = nearby();
        }
        if candidates.is_empty() {
            return Err(ConnectError::Unreachable(
                "No nearby device is showing a code.".into(),
            ));
        }
        let mut last = ConnectError::Rejected(RejectReason::InvitationInvalid);
        for peer in candidates {
            match connect_raced(
                ctx,
                peer.addrs.clone(),
                Some(peer.peer_id),
                Some(Proof::Code(code.clone())),
            )
            .await
            {
                Ok(c) => return Ok(c),
                // Not this device's code: the next one showing a code.
                Err(ConnectError::Rejected(RejectReason::InvitationInvalid)) => {}
                Err(err) => last = err,
            }
        }
        return Err(match last {
            ConnectError::Rejected(RejectReason::InvitationInvalid) => {
                ConnectError::Rejected(RejectReason::InvitationInvalid)
            }
            other => other,
        });
    }

    // A device in Bluetooth range, reached nowhere else this device knows
    // of: it hands over an invitation (its addresses, a network it hosts
    // for this, its internet address), which is dialed as a scanned one is.
    // A device listed on this network is dialed there first; one listed but
    // not answering (gone from it, fading, or on a network that keeps
    // devices apart) is asked over the radio before the internet.
    let mut tried: Vec<SocketAddr> = Vec::new();
    if route.pairing.is_none() && route.direct.is_none() && route.known.is_empty() {
        let can_aware = ctx.direct.as_ref().is_some_and(|d| d.can_aware());
        let in_range = route.pinned.and_then(|id| {
            lock(&ctx.ble_peers)
                .get(&id)
                .and_then(|p| p.handle(can_aware).map(str::to_owned))
        });
        if let (Some(handle), Some(radio)) = (in_range, ctx.radio.clone()) {
            let lan: Vec<SocketAddr> = route
                .pinned
                .and_then(|id| lock(&ctx.peers).get(&id).map(|p| p.addrs.clone()))
                .unwrap_or_default();
            if !lan.is_empty() {
                match connect_raced(ctx, lan.clone(), route.pinned, None).await {
                    Ok(c) => return Ok(c),
                    Err(err @ ConnectError::Rejected(_)) => return Err(err),
                    Err(_) => tried = lan,
                }
            }
            match handover(ctx, radio, handle.clone(), route).await {
                Ok(Some(key)) => return Err(ConnectError::WillDial { handle, key }),
                Ok(None) => route.handed_over = true,
                Err(err @ (ConnectError::Rejected(_) | ConnectError::WrongPeer)) => {
                    return Err(err);
                }
                // The radio did not answer: the internet is still a way.
                Err(_) => {}
            }
        }
    }

    let mut addrs: Vec<SocketAddr> = route
        .pinned
        .and_then(|id| lock(&ctx.peers).get(&id).map(|p| p.addrs.clone()))
        .unwrap_or_default();
    for addr in &route.known {
        if !addrs.contains(addr) {
            addrs.push(*addr);
        }
    }
    // Not again what just failed.
    addrs.retain(|a| !tried.contains(a));
    // The internet, when this device can and the other's internet address
    // is known (an invitation, or a device it exchanged files with before).
    let remote = route.remote.clone().or_else(|| {
        let id = route.pinned?;
        lock(&ctx.known).get(&id).map(|k| (k.key, k.relay.clone()))
    });
    let internet = match (ctx.remote.as_ref(), remote) {
        (Some(endpoint), Some((key, relay))) => Some((endpoint, key, relay)),
        _ => None,
    };
    // A network the device hosts for this transfer (the direct link): the
    // network in common first, as there may be one after all, then the
    // direct link, then the internet. One at a time, so an invitation's
    // proof goes on one connection only.
    if let Some(hint) = route
        .direct
        .clone()
        .filter(|_| ctx.direct.as_ref().is_some_and(|d| d.can_join()))
    {
        // After a hand-over, the addresses its answer brought are of a
        // network this device was not seen on: dialed after the direct
        // link, not 4 s before it. Those this device lists now go first.
        let (first, later): (Vec<SocketAddr>, Vec<SocketAddr>) = if route.handed_over {
            let listed = route
                .pinned
                .and_then(|id| lock(&ctx.peers).get(&id).map(|p| p.addrs.clone()))
                .unwrap_or_default();
            addrs.into_iter().partition(|a| listed.contains(a))
        } else {
            (addrs, Vec::new())
        };
        if !first.is_empty() {
            match connect_raced(ctx, first, route.pinned, route.pairing.clone()).await {
                Ok(c) => return Ok(c),
                Err(err @ ConnectError::Rejected(_)) => return Err(err),
                // The direct link's error says more than this network's.
                Err(_) => {}
            }
        }
        let last = match connect_direct(ctx, route, &hint).await {
            Ok(c) => return Ok(c),
            Err(err @ ConnectError::Rejected(_)) => return Err(err),
            Err(err) => {
                let band = if hint.band == dexdrop_core::invitation::Band::Aware {
                    "Wi-Fi Aware"
                } else {
                    "Wi-Fi Direct"
                };
                let why = match &err {
                    ConnectError::Unreachable(why) | ConnectError::Gone(why) => why.clone(),
                    ConnectError::WrongPeer => "another device answered".into(),
                    _ => "it stopped".into(),
                };
                ctx.direct_failed(format!("{band}: {why}"));
                err
            }
        };
        if !later.is_empty() {
            match connect_raced(ctx, later, route.pinned, route.pairing.clone()).await {
                Ok(c) => return Ok(c),
                Err(err @ ConnectError::Rejected(_)) => return Err(err),
                Err(_) => {}
            }
        }
        return match internet {
            Some((endpoint, key, relay)) => pick(
                last,
                connect_remote(ctx, endpoint, &key, relay.as_deref(), route).await,
            ),
            None => Err(last),
        };
    }
    let lan = connect_raced(ctx, addrs.clone(), route.pinned, route.pairing.clone());
    let Some((endpoint, key, relay)) = internet else {
        return lan.await;
    };
    let internet = connect_remote(ctx, endpoint, &key, relay.as_deref(), route);
    // A pairing proof goes on one connection only: the internet is tried
    // after the network has failed, as before. Without one, the internet
    // starts once the network has had a head start, so a device that
    // cannot be reached here costs LAN_HEAD_START, not every address's
    // timeout, and the first connection made wins.
    if route.pairing.is_some() || addrs.is_empty() {
        let last = if addrs.is_empty() {
            ConnectError::Unreachable("The device is not visible nearby.".into())
        } else {
            match lan.await {
                Ok(c) => return Ok(c),
                Err(err @ ConnectError::Rejected(_)) => return Err(err),
                Err(err) => err,
            }
        };
        return pick(last, internet.await);
    }
    tokio::pin!(lan);
    let internet = async {
        tokio::time::sleep(LAN_HEAD_START).await;
        internet.await
    };
    tokio::pin!(internet);
    tokio::select! {
        biased;
        lan_result = &mut lan => match lan_result {
            Ok(c) => Ok(c),
            Err(err @ ConnectError::Rejected(_)) => Err(err),
            Err(err) => pick(err, internet.await),
        },
        internet_result = &mut internet => match internet_result {
            Ok(c) => Ok(c),
            Err(err @ (ConnectError::Rejected(_) | ConnectError::WrongPeer)) => Err(err),
            // The internet failed: the network still has its chance.
            Err(err) => match lan.await {
                Ok(c) => Ok(c),
                Err(lan_err @ (ConnectError::Rejected(_) | ConnectError::WrongPeer)) => Err(lan_err),
                Err(_) => Err(err),
            },
        },
    }
}

/// Asks the device over Bluetooth how to reach it (ADR-018): its answer is
/// a single-use invitation, whose way to it the route takes. A network it
/// hosts is asked for when this device can join one. A device that cannot
/// host asks this one to, when it can: its key comes back for the offer
/// (`ConnectError::WillDial`).
async fn handover(
    ctx: &Ctx,
    radio: Arc<dyn crate::ble::Radio>,
    handle: String,
    route: &mut Route,
) -> Result<Option<[u8; 32]>, ConnectError> {
    let from = ctx.identity.peer_id();
    let need_direct = ctx.direct.as_ref().is_some_and(|d| d.can_join());
    let aware = ctx.direct.as_ref().is_some_and(|d| d.can_aware());
    let hosts = ctx.direct.as_ref().is_some_and(|d| d.can_host());
    let peer = route.pinned;
    // Asking: a request from that device meanwhile is tie-broken. Marked
    // before reading what this device hosts, so that a request handled in
    // between is seen by one check or the other.
    struct Asking<'a>(&'a Ctx, Option<PeerId>);
    impl Drop for Asking<'_> {
        fn drop(&mut self) {
            if let Some(p) = self.1 {
                lock(&self.0.asking).remove(&p);
            }
        }
    }
    if let Some(p) = peer {
        lock(&ctx.asking).insert(p);
    }
    let _asking = Asking(ctx, peer);
    // Already hosting a group for that device's own handover: it joins
    // that one (ADR-020).
    let hosting = hosts && peer.is_some_and(|p| lock(&ctx.hosting_for).contains(&p));
    // The fresh key's secret stays on the thread that waits for the answer
    // it opens.
    let text = tokio::task::spawn_blocking(move || {
        let (secret, key) =
            crate::ble::fresh_key().ok_or("Bluetooth: no fresh key could be made.")?;
        let request = crate::ble::Request {
            from,
            need_direct,
            aware,
            hosts,
            hosting,
            key,
        };
        let answer = radio.exchange(&handle, &request.encode())?;
        crate::ble::open_answer(secret, &key, peer, &answer)
    })
    .await
    .map_err(|_| ConnectError::Unreachable("Bluetooth stopped.".into()))?
    .map_err(|why: String| {
        if why.starts_with("Another device") {
            ConnectError::WrongPeer
        } else {
            ConnectError::Unreachable(why)
        }
    })?;
    if let Some(key) = crate::ble::wants_host(&text) {
        return Ok(Some(key));
    }
    let inv = Invitation::decode(&text, unix_now())
        .map_err(|e| ConnectError::Unreachable(e.to_string()))?;
    if route.pinned.is_some_and(|id| id != inv.peer_id) {
        return Err(ConnectError::WrongPeer);
    }
    let fresh = invitation_route(inv);
    if let (Some(p), Some(hint)) = (peer, &fresh.direct)
        && hint.band != dexdrop_core::invitation::Band::Aware
    {
        let mut joining = lock(&ctx.joining);
        joining.retain(|_, at| at.elapsed() < crate::engine::JOINING_FOR);
        joining.insert(p, std::time::Instant::now());
    }
    if need_direct && fresh.direct.is_none() {
        ctx.direct_failed("the device answered over the radio without a network of its own");
    }
    route.known = fresh.known;
    route.pairing = fresh.pairing;
    route.direct = fresh.direct;
    if fresh.remote.is_some() {
        route.remote = fresh.remote;
    }
    Ok(None)
}

/// How long a send waits for the Wi-Fi network another transfer joined.
const NETWORK_TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Joins the network the device hosts (once for the transfer: later
/// connections reuse it) and connects to the device there.
async fn connect_direct(
    ctx: &Ctx,
    route: &mut Route,
    hint: &dexdrop_core::invitation::DirectHint,
) -> Result<Connected, ConnectError> {
    let joined = match &route.joined {
        Some(joined) => joined.clone(),
        None => {
            let link = ctx.direct.clone().ok_or_else(|| {
                ConnectError::Unreachable("This device cannot join a direct link.".into())
            })?;
            // One Wi-Fi network at a time: a send to another device's
            // network waits for the transfers on this one (a minute at
            // most, then its other routes), rather than take it from them.
            let turn = if hint.band == dexdrop_core::invitation::Band::Aware {
                None
            } else {
                Some(
                    ctx.network_turns
                        .take(&hint.ssid, NETWORK_TURN_WAIT)
                        .await
                        .ok_or_else(|| {
                            ConnectError::Unreachable(
                                "Another transfer is using this device's Wi-Fi for its direct link."
                                    .into(),
                            )
                        })?,
                )
            };
            let wanted = hint.clone();
            let joined = tokio::task::spawn_blocking(move || link.join(&wanted))
                .await
                .map_err(|e| ConnectError::Unreachable(e.to_string()))?;
            let joined = match joined {
                Ok(joined) => joined,
                Err(why) => {
                    // Refused at the system's prompt, or the network is
                    // gone: not asked again on every retry (the prompt came
                    // back up to eight times); the retries go on over the
                    // network in common and the internet.
                    route.direct = None;
                    return Err(ConnectError::Unreachable(format!(
                        "The direct link could not be joined: {why}"
                    )));
                }
            };
            let joined: Arc<dyn crate::direct::Joined> =
                Arc::new(crate::direct::TurnJoined { joined, turn });
            route.joined = Some(joined.clone());
            joined
        }
    };
    // A Wi-Fi Aware host's address is known once its data path is up.
    let host = joined.host(hint.host.port()).unwrap_or(hint.host);
    // A link just made can refuse for a moment (its address still being
    // checked, the host's routes not there yet): dialed again for a few
    // seconds rather than given up, which would make it again from the
    // start.
    let deadline = tokio::time::Instant::now() + DIRECT_DIAL;
    let tcp = loop {
        match tcp_through(host, joined.as_ref()).await {
            Ok(tcp) => break tcp,
            Err(e) if tokio::time::Instant::now() + DIRECT_DIAL_GAP < deadline => {
                tracing::debug!("direct link: dial {host}: {e}; again");
                tokio::time::sleep(DIRECT_DIAL_GAP).await;
            }
            Err(e) => {
                return Err(ConnectError::Unreachable(format!(
                    "The device could not be reached on the direct link ({e})."
                )));
            }
        }
    };
    let mut c = handshake(ctx, tls::tcp_link(tcp), route.pinned, route.pairing.clone()).await?;
    c.direct = true;
    Ok(c)
}

/// A TCP connection to `addr` from a socket the joined network prepared
/// (bound to it where the system keeps it apart).
async fn tcp_through(
    addr: SocketAddr,
    joined: &dyn crate::direct::Joined,
) -> std::io::Result<TcpStream> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    joined.prepare(&socket)?;
    socket.set_nonblocking(true)?;
    let socket = tokio::net::TcpSocket::from_std_stream(socket.into());
    tokio::time::timeout(CONNECT, socket.connect(addr))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"))?
}

/// The error to report when the network failed with `lan` and the internet
/// answered `internet`: a refusal or a wrong device is said as it is; a
/// wrong device seen here beats an internet path that did not answer.
fn pick(
    lan: ConnectError,
    internet: Result<Connected, ConnectError>,
) -> Result<Connected, ConnectError> {
    match internet {
        Ok(c) => Ok(c),
        Err(err @ (ConnectError::Rejected(_) | ConnectError::WrongPeer)) => Err(err),
        Err(ConnectError::Unreachable(_)) if matches!(lan, ConnectError::WrongPeer) => Err(lan),
        Err(err) => Err(err),
    }
}

/// Connects to one of a device's addresses on this network: their TCP
/// connections raced ([`race_tcp`]), then the TLS handshake on the one that
/// answered first. A handshake that finds another device, or fails, goes on
/// with the addresses left; a refusal ends it. The handshake (which carries
/// a pairing proof) runs on one connection at a time, so a proof is never
/// spent on a connection that is then dropped.
async fn connect_raced(
    ctx: &Ctx,
    mut addrs: Vec<SocketAddr>,
    pinned: Option<PeerId>,
    proof: Option<Proof>,
) -> Result<Connected, ConnectError> {
    order(&mut addrs, &crate::discovery::local_addrs());
    let mut last = ConnectError::Unreachable("The device is not visible nearby.".into());
    while !addrs.is_empty() {
        let (addr, tcp) = match race_tcp(addrs.clone(), STAGGER).await {
            Ok(won) => won,
            Err(why) => {
                // Every address failed to connect: a handshake failure seen
                // before says more than the last timeout.
                return Err(match last {
                    ConnectError::Unreachable(_) => ConnectError::Unreachable(format!(
                        "The device could not be reached ({why})."
                    )),
                    other => other,
                });
            }
        };
        addrs.retain(|a| *a != addr);
        match handshake(ctx, tls::tcp_link(tcp), pinned, proof.clone()).await {
            Ok(mut c) => {
                c.addr = Some(addr);
                lock(&ctx.reached).insert(c.session.peer_id, addr);
                return Ok(c);
            }
            Err(err @ ConnectError::Rejected(_)) => return Err(err),
            // Another device at an address any phone's link may have (a
            // Wi-Fi Direct group's 192.168.49.x, a link-local address): it
            // says nothing of the device asked for, which may be back
            // elsewhere, so the transfer tries again rather than failing.
            Err(ConnectError::WrongPeer) if shared_address(addr.ip()) => {
                last = ConnectError::Unreachable(
                    "Another device answered at its link's address.".into(),
                );
            }
            // Another device answered at this address (a stale or spoofed
            // announcement): the expected one may be at the next address.
            Err(err) => last = err,
        }
    }
    Err(last)
}

/// An address many devices may have in turn: a link-local one, or one in
/// the network Android gives every Wi-Fi Direct group (192.168.49.0/24).
fn shared_address(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_link_local() || (v4.octets()[0..3] == [192, 168, 49]),
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Puts the addresses most likely to answer first: those on one of this
/// device's own networks (the same IPv4 /24 or IPv6 /64), then IPv4, then
/// IPv6, link-local last. Stable, so discovery's order breaks ties.
fn order(addrs: &mut [SocketAddr], local: &[std::net::IpAddr]) {
    use std::net::IpAddr;
    let same_network = |ip: &IpAddr| {
        local.iter().any(|l| match (ip, l) {
            (IpAddr::V4(a), IpAddr::V4(b)) => a.octets()[..3] == b.octets()[..3],
            (IpAddr::V6(a), IpAddr::V6(b)) => a.segments()[..4] == b.segments()[..4],
            _ => false,
        })
    };
    let link_local = |ip: &IpAddr| match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    };
    addrs.sort_by_key(|a| {
        let ip = a.ip();
        (!same_network(&ip), link_local(&ip), ip.is_ipv6())
    });
}

/// Dials `addrs` the Happy Eyeballs way (RFC 8305): the first at once, each
/// next one `stagger` later or as soon as one before it fails, all running
/// together; the first TCP connection made wins and the others are dropped.
/// A dead address (a VPN's, a container bridge's, a stale IPv6 one) no
/// longer costs its whole timeout before the next is tried. Each attempt
/// gives up after `CONNECT`.
async fn race_tcp(
    addrs: Vec<SocketAddr>,
    stagger: Duration,
) -> Result<(SocketAddr, TcpStream), String> {
    let mut pending = addrs.into_iter();
    let mut running = tokio::task::JoinSet::new();
    let mut last = "no address".to_owned();
    let mut start_next = true;
    loop {
        if start_next && let Some(addr) = pending.next() {
            running.spawn(async move {
                (
                    addr,
                    tokio::time::timeout(CONNECT, TcpStream::connect(addr)).await,
                )
            });
        }
        if running.is_empty() {
            return Err(last);
        }
        let finished = if pending.len() > 0 {
            match tokio::time::timeout(stagger, running.join_next()).await {
                Ok(done) => done,
                // The stagger passed with no answer: start the next one.
                Err(_) => {
                    start_next = true;
                    continue;
                }
            }
        } else {
            running.join_next().await
        };
        start_next = true;
        match finished {
            Some(Ok((addr, Ok(Ok(tcp))))) => {
                running.abort_all();
                return Ok((addr, tcp));
            }
            Some(Ok((_, Ok(Err(e))))) => last = e.kind().to_string(),
            Some(Ok((_, Err(_)))) => last = "timed out".to_owned(),
            Some(Err(_)) | None => {}
        }
    }
}

/// Dials the device over the internet (Iroh) and runs the same TLS
/// handshake inside the connection's stream.
async fn connect_remote(
    ctx: &Ctx,
    endpoint: &iroh::Endpoint,
    key: &[u8; 32],
    relay: Option<&str>,
    route: &Route,
) -> Result<Connected, ConnectError> {
    let unreachable = |what: &str| {
        ConnectError::Unreachable(format!(
            "The device could not be reached over the internet ({what})."
        ))
    };
    // The key must be the device meant: the TLS identity is checked again
    // inside, but a wrong key is refused before dialing anything.
    if route
        .pinned
        .is_some_and(|expected| PeerId::from_ed25519_key(key) != expected)
    {
        return Err(ConnectError::WrongPeer);
    }
    // Without a relay hint, this device's own home relay: the other device
    // often uses the same, and address lookup finds it otherwise.
    let home = crate::remote::home_relay(endpoint);
    let relay = relay.or(home.as_deref());
    let addr = crate::remote::addr_of(key, relay, &[]).ok_or_else(|| unreachable("bad address"))?;
    let (link, conn) = tokio::time::timeout(CONNECT_REMOTE, crate::remote::open(endpoint, addr))
        .await
        .map_err(|_| unreachable("timed out"))?
        .map_err(|e| unreachable(&e))?;
    let mut c = handshake(ctx, link, route.pinned, route.pairing.clone()).await?;
    c.internet = Some(conn);
    Ok(c)
}

/// TLS, the peer check, Hello and any pairing proof, over any link.
async fn handshake(
    ctx: &Ctx,
    link: tls::BoxLink,
    pinned: Option<PeerId>,
    proof: Option<Proof>,
) -> Result<Connected, ConnectError> {
    let unreachable = |what: &str| {
        ConnectError::Unreachable(format!("The device could not be reached ({what})."))
    };
    let (mut stream, session) = tokio::time::timeout(HANDSHAKE, tls::connect(&ctx.tls, link))
        .await
        .map_err(|_| unreachable("handshake timed out"))?
        .map_err(|_| unreachable("secure handshake failed"))?;
    if pinned.is_some_and(|expected| expected != session.peer_id) {
        return Err(ConnectError::WrongPeer);
    }
    // A code is never sent: a SPAKE2 message stands in for it, and the
    // answer must prove the device knows the same code.
    let (pairing, exchange) = match proof {
        None => (None, None),
        Some(Proof::Token(token)) => (Some(Pairing::Token(token)), None),
        Some(Proof::Code(code)) => {
            let (exchange, msg) = pairing::start(&code);
            (Some(Pairing::Pake(msg)), Some(exchange))
        }
    };
    let ours =
        Hello::new(&ctx.device_name(), &ctx.platform, pairing).with_avatar(ctx.avatar().as_deref());
    wire::send(&mut stream, &Message::Hello(ours.clone()))
        .await
        .map_err(|e| ConnectError::Unreachable(e.to_string()))?;
    match wire::read_msg_within(&mut stream, HANDSHAKE).await {
        Ok(Message::Hello(hello)) => {
            if ours.negotiate(&hello).is_none() {
                return Err(ConnectError::Rejected(RejectReason::Incompatible));
            }
            if let Some(exchange) = exchange {
                // A device that cannot prove the code is not the one meant:
                // nothing is offered to it (review #1).
                let refused = ConnectError::Rejected(RejectReason::InvitationInvalid);
                let Some(Pairing::PakeReply { msg, confirm }) = &hello.pairing else {
                    return Err(refused);
                };
                let key = exchange.finish(msg).ok_or(refused)?;
                if !pairing::matches(
                    confirm,
                    &pairing::proof(&key, Role::Receiver, &session.binding),
                ) {
                    return Err(ConnectError::Rejected(RejectReason::InvitationInvalid));
                }
                let ours = pairing::proof(&key, Role::Sender, &session.binding);
                wire::send(&mut stream, &Message::PairingConfirm(ours))
                    .await
                    .map_err(|e| ConnectError::Unreachable(e.to_string()))?;
            }
            Ok(Connected {
                stream: Box::new(stream),
                session,
                hello,
                addr: None,
                internet: None,
                direct: false,
            })
        }
        Ok(Message::Reject(reason)) => Err(ConnectError::Rejected(reason)),
        Ok(other) => Err(ConnectError::Unreachable(format!(
            "unexpected {}",
            other.name()
        ))),
        Err(err) => Err(ConnectError::Unreachable(err.to_string())),
    }
}

#[cfg(test)]
mod racing {
    use std::{
        net::{IpAddr, Ipv4Addr, SocketAddr},
        time::{Duration, Instant},
    };

    use super::{order, race_tcp, shared_address};

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn links_addresses_are_shared_by_devices_in_turn() {
        for ip in ["192.168.49.1", "169.254.3.4", "fe80::1"] {
            assert!(shared_address(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["192.168.1.20", "10.0.0.2", "2001:db8::1"] {
            assert!(!shared_address(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn addresses_on_this_devices_networks_go_first_link_local_last() {
        let local = [IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))];
        let mut addrs = vec![
            addr("[fe80::1]:7000"),
            addr("10.8.0.5:7000"),
            addr("[2001:db8::5]:7000"),
            addr("192.168.1.31:7000"),
        ];
        order(&mut addrs, &local);
        assert_eq!(
            addrs,
            vec![
                addr("192.168.1.31:7000"),
                addr("10.8.0.5:7000"),
                addr("[2001:db8::5]:7000"),
                addr("[fe80::1]:7000"),
            ]
        );
    }

    /// A dead address before the live one costs the stagger, not its
    /// whole timeout (it used to cost 4 s an address).
    #[tokio::test]
    async fn a_dead_address_does_not_hold_up_the_live_one() {
        let live = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = live.local_addr().unwrap();
        // TEST-NET-1: never answers (dropped or unreachable).
        let dead = addr("192.0.2.1:7000");
        let started = Instant::now();
        let (won, _tcp) = race_tcp(vec![dead, live_addr], Duration::from_millis(250))
            .await
            .unwrap();
        assert_eq!(won, live_addr);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
    }

    /// Nothing answers: an error, after the attempts' timeout at most.
    #[tokio::test]
    async fn no_address_answers() {
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        assert!(
            race_tcp(vec![closed], Duration::from_millis(250))
                .await
                .is_err()
        );
        assert!(
            race_tcp(Vec::new(), Duration::from_millis(250))
                .await
                .is_err()
        );
    }
}
