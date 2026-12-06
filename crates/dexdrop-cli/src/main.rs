//! `dexdrop`: send and receive from a terminal, list nearby devices and
//! measure throughput. It drives the same engine as the app.

use std::{
    io::{BufRead, Write},
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use dexdrop_core::{format, invitation, naming::ConflictPolicy};
use dexdrop_net::{Command, EngineConfig, Event, NoticeKind, Target, TransferState};

#[derive(Parser)]
#[command(
    name = "dexdrop",
    version,
    about = "Fast, private, local file transfer between your devices."
)]
struct Cli {
    /// Where DexDrop keeps its identity and state.
    #[arg(long, global = true, env = "DEXDROP_STATE")]
    state: Option<PathBuf>,
    /// Caps sending and receiving at this many megabytes per second, to
    /// leave bandwidth to others (and for tests).
    #[arg(long, global = true, value_name = "MB/s")]
    max_rate: Option<f64>,
    /// Only the local network: no transfers over the internet.
    #[arg(long, global = true)]
    local_only: bool,
    /// The relay for transfers over the internet (your own `iroh-relay`);
    /// n0's public relays by default.
    #[arg(long, global = true, env = "DEXDROP_RELAY_URL", value_name = "URL")]
    relay: Option<String>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Wait for transfers and ask before accepting each one.
    Receive {
        /// Where received files go.
        #[arg(long, short)]
        dir: Option<PathBuf>,
        /// Accept every transfer without asking (for scripts).
        #[arg(long)]
        yes: bool,
        /// Port to listen on (default: any free port).
        #[arg(long)]
        port: Option<u16>,
        /// The name other devices see.
        #[arg(long)]
        name: Option<String>,
        /// Also show a pairing code and an invitation.
        #[arg(long)]
        invite: bool,
        /// Take what a sending device offers: its invitation (DEXDROP1:…,
        /// its link, or a picture of its QR code), shown by `send browser`
        /// or the app's "Show an invitation". This device dials it (joining
        /// the network it hosts, if need be) and exits once that transfer
        /// is over.
        #[arg(long, value_name = "INVITATION")]
        from: Option<String>,
    },
    /// Send files or folders.
    Send {
        /// A nearby device's name or ID prefix, an invitation (DEXDROP1:…) or
        /// a picture of its QR code (.png/.jpg/.webp), a pairing code
        /// (K7P2-QX9M) or an address (host:port[#peer-id]); `browser`
        /// prints an invitation that DexDrop's web page, or another device
        /// (`receive --from`, the app's Receive), opens to take the files.
        /// Several, separated by commas ("Desk,Laptop"), are sent to at
        /// once.
        to: String,
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Share with a browser on this network, with no internet (ADR-028):
    /// prints the address to open (http://…:8080); the browser downloads
    /// `paths` (none: it only sends here). Each browser is asked about
    /// first, and what it sends is a request, unless --allow-all / --yes.
    Share {
        /// What the browser can download.
        paths: Vec<PathBuf>,
        /// Where what a browser sends goes.
        #[arg(long, short)]
        dir: Option<PathBuf>,
        /// Let every browser in without asking (for scripts).
        #[arg(long)]
        allow_all: bool,
        /// Accept what browsers send without asking (for scripts).
        #[arg(long)]
        yes: bool,
        /// The name the browser sees.
        #[arg(long)]
        name: Option<String>,
    },
    /// List devices nearby.
    Peers {
        /// Seconds to listen.
        #[arg(long, default_value_t = 3)]
        wait: u64,
    },
    /// Show this device's identity.
    Id,
    /// Measure transfer throughput between two local engines.
    Bench {
        /// Size of the test file, in MB.
        #[arg(long, default_value_t = 512)]
        mb: u64,
        /// Chunk size, in KiB.
        #[arg(long, default_value_t = 4096)]
        chunk_kib: u32,
        /// Send a folder of this many small files instead of one file.
        #[arg(long, default_value_t = 0)]
        files: u64,
        /// Size of each small file, in KiB (with --files).
        #[arg(long, default_value_t = 16)]
        file_kib: u64,
        /// Send to this many receivers at once (one send, a transfer each).
        #[arg(long, default_value_t = 1)]
        to: usize,
    },
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        "android" => "android",
        "ios" => "ios",
        _ => "linux",
    }
}

fn default_state() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("dexdrop-cli")
}

fn default_downloads() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join("Downloads").join("DexDrop"))
        .unwrap_or_else(|| PathBuf::from("DexDrop"))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let _ = REMOTE.set(
        (!cli.local_only).then(|| dexdrop_net::remote::RemoteConfig {
            relay: match &cli.relay {
                Some(url) if !url.trim().is_empty() => {
                    dexdrop_net::remote::Relay::Own(url.trim().to_owned())
                }
                _ => dexdrop_net::remote::Relay::Public,
            },
            ..Default::default()
        }),
    );
    let _ = MAX_RATE.set(
        cli.max_rate
            .filter(|mb| *mb > 0.0)
            .map(|mb| (mb * 1_000_000.0) as u64),
    );
    let state = cli.state.unwrap_or_else(default_state);
    match cli.command {
        Cmd::Receive {
            dir,
            yes,
            port,
            name,
            invite,
            from,
        } => receive(state, dir, yes, port, name, invite, from).await,
        Cmd::Send { to, paths } => send(state, to, paths).await,
        Cmd::Share {
            paths,
            dir,
            allow_all,
            yes,
            name,
        } => share(state, paths, dir, allow_all, yes, name).await,
        Cmd::Peers { wait } => peers(state, wait).await,
        Cmd::Id => id(state).await,
        Cmd::Bench {
            mb,
            chunk_kib,
            files,
            file_kib,
            to,
        } => bench(mb, chunk_kib, files, file_kib, to.max(1)).await,
    }
}

/// `--max-rate`, in bytes per second.
static MAX_RATE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
/// `--local-only` / `--relay`: how to reach devices over the internet.
static REMOTE: std::sync::OnceLock<Option<dexdrop_net::remote::RemoteConfig>> =
    std::sync::OnceLock::new();

/// Shares with a browser on this network until interrupted (ADR-028).
async fn share(
    state: PathBuf,
    paths: Vec<PathBuf>,
    dir: Option<PathBuf>,
    allow_all: bool,
    yes: bool,
    name: Option<String>,
) -> Result<()> {
    let mut cfg = config(state, dir.unwrap_or_else(default_downloads));
    cfg.discovery = false;
    if let Some(name) = name {
        cfg.default_device_name = name;
    }
    let (engine, mut events, _done) = dexdrop_net::spawn(cfg).await?;
    if !dexdrop_net::webbundle::present() {
        anyhow::bail!("this build has no browser page (build with DEXDROP_WEB_BUNDLE)");
    }
    engine.send(Command::StartWebShare { paths });
    let (answers_tx, mut answers) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if answers_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut told = false;
    let mut answered = std::collections::HashSet::new();
    let ask = |what: String| {
        print!("{what} [y/N] ");
        std::io::stdout().flush().ok();
    };
    while let Some(event) = events.recv().await {
        match event {
            Event::WebShare(None) if told => {
                println!("Sharing stopped.");
                break;
            }
            Event::WebShare(Some(s)) => {
                if !told {
                    told = true;
                    println!("Open this in a browser on the same network:");
                    for url in &s.urls {
                        println!("  {url}");
                    }
                    if s.urls.is_empty() {
                        println!("  http://<this computer's address>:{}", s.port);
                    }
                    if s.files > 0 {
                        println!(
                            "  it can download {}",
                            dexdrop_net::summary(s.files, 0, s.bytes)
                        );
                    }
                }
                for b in s.browsers.iter().filter(|b| b.allowed.is_none()) {
                    if !answered.insert(b.id.clone()) {
                        continue;
                    }
                    let allow = if allow_all {
                        true
                    } else {
                        ask(format!("{} ({}) wants to connect. Allow?", b.name, b.addr));
                        answers
                            .recv()
                            .await
                            .is_some_and(|a| a.trim().eq_ignore_ascii_case("y"))
                    };
                    println!(
                        "{} {}",
                        b.name,
                        if allow { "is let in." } else { "is kept out." }
                    );
                    engine.send(Command::AllowBrowser {
                        id: b.id.clone(),
                        allow,
                    });
                }
            }
            Event::Request(r) => {
                let accept = if yes {
                    true
                } else {
                    ask(format!(
                        "{} wants to send {} — {}. Accept?",
                        r.peer_name,
                        r.label,
                        dexdrop_net::summary(r.files, r.folders, r.total_bytes)
                    ));
                    answers
                        .recv()
                        .await
                        .is_some_and(|a| a.trim().eq_ignore_ascii_case("y"))
                };
                engine.send(Command::Respond {
                    id: r.id,
                    accept,
                    trust: false,
                    conflict: ConflictPolicy::KeepBoth,
                });
            }
            Event::Transfer(t) if t.state.is_finished() => {
                let direction = match t.direction {
                    dexdrop_core::store::Direction::Outgoing => "Sent",
                    dexdrop_core::store::Direction::Incoming => "Received",
                };
                println!("{direction} {} ({}): {:?}", t.label, t.peer_name, t.state);
            }
            Event::Notice {
                kind: dexdrop_net::NoticeKind::Error,
                text,
            } => {
                eprintln!("{text}");
            }
            _ => {}
        }
    }
    Ok(())
}

fn config(state: PathBuf, downloads: PathBuf) -> EngineConfig {
    let mut config = EngineConfig::new(state, downloads, platform());
    let rate = MAX_RATE.get().copied().flatten();
    config.max_send_rate = rate;
    config.max_receive_rate = rate;
    config.remote = REMOTE.get().cloned().flatten();
    config
}

/// A finished transfer's measurement, for comparing networks and devices
/// (docs/CONNECTIVITY.md, 4.1): its size, its time, its average speed and
/// how the data went. "1.00 GB in 21s, 48.3 MB/s, on this network".
fn measured(t: &dexdrop_net::TransferSnapshot) -> Option<String> {
    let rate = t.average_rate?;
    let route = match t.route? {
        dexdrop_core::api::Route::Nearby => "on this network",
        dexdrop_core::api::Route::PeerToPeer => "directly over Wi-Fi",
        dexdrop_core::api::Route::Direct => "over the internet, direct",
        dexdrop_core::api::Route::Relayed => "through a relay",
        dexdrop_core::api::Route::LocalBrowser => "to a browser on this network",
    };
    let secs = if rate > 0.0 {
        (t.bytes_done as f64 / rate).round() as u64
    } else {
        0
    };
    Some(format!(
        "{} in {}, {}, {route}",
        format::bytes(t.bytes_done),
        format::duration(secs.max(1)),
        format::rate(rate)
    ))
}

fn progress_line(t: &dexdrop_net::TransferSnapshot) -> String {
    let mut line = format!(
        "{:>5.1}%  {} of {}",
        t.progress() * 100.0,
        format::bytes(t.bytes_done),
        format::bytes(t.total_bytes)
    );
    if let Some(rate) = t.rate {
        line += &format!("  {}", format::rate(rate));
    }
    if let Some(eta) = t.eta {
        line += &format!("  {} left", format::duration(eta));
    }
    line
}

async fn receive(
    state: PathBuf,
    dir: Option<PathBuf>,
    yes: bool,
    port: Option<u16>,
    name: Option<String>,
    invite: bool,
    from: Option<String>,
) -> Result<()> {
    // A sender's invitation, as text, a link or a picture of its QR code.
    let from = match from {
        Some(from) => Some(invitation_text(&from)?),
        None => None,
    };
    let mut cfg = config(state, dir.unwrap_or_else(default_downloads));
    cfg.port = port;
    if let Some(name) = name {
        cfg.default_device_name = name;
    }
    let (engine, mut events, _done) = dexdrop_net::spawn(cfg).await?;
    if invite {
        engine.send(Command::CreateCode);
        engine.send(Command::CreateInvitation);
    }
    let taking = from.is_some();
    if let Some(text) = from {
        engine.send(Command::Take(text));
    }
    let (answers_tx, mut answers) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if answers_tx.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        let Some(event) = events.recv().await else {
            break;
        };
        match event {
            Event::Status(s) => {
                let addrs: Vec<String> = s
                    .addrs
                    .iter()
                    .map(|a| SocketAddr::new(*a, s.port).to_string())
                    .collect();
                println!("{} ({}) is ready to receive.", s.device_name, s.fingerprint);
                println!(
                    "  listening on {}",
                    if addrs.is_empty() {
                        format!("port {}", s.port)
                    } else {
                        addrs.join(", ")
                    }
                );
                println!("  peer ID {}", s.peer_id);
                if let dexdrop_net::DiscoveryStatus::Unavailable(why) = s.discovery {
                    println!("  nearby discovery is unavailable: {why}");
                }
            }
            Event::Code { code, .. } => {
                println!("Pairing code: {}", invitation::display_code(&code))
            }
            Event::Invitation(inv) => {
                println!("Invitation (valid 10 minutes):\n  {}", inv.text);
                // With its relay, a browser can use it too (ADR-012); one
                // made before the relay was known is followed by one that
                // has it.
                if invitation::Invitation::decode(&inv.text, 0)
                    .is_ok_and(|i| i.remote.is_some_and(|r| r.relay.is_some()))
                {
                    println!("  A browser can use it too.");
                    println!("  Browser link: {}", invitation::link(&inv.text));
                }
            }
            Event::Request(r) => {
                println!(
                    "\n{} ({}) wants to send {} — {}{}",
                    r.peer_name,
                    r.fingerprint,
                    r.label,
                    dexdrop_net::summary(r.files, r.folders, r.total_bytes),
                    if r.trusted { " [trusted]" } else { "" }
                );
                println!(
                    "  verification number: {}  → saving to {}",
                    r.sas,
                    r.destination.display()
                );
                if !r.enough_space() {
                    println!("  warning: not enough free space");
                }
                let accept = if yes {
                    true
                } else {
                    print!("Accept? [y/N] ");
                    std::io::stdout().flush().ok();
                    answers
                        .recv()
                        .await
                        .is_some_and(|a| a.trim().eq_ignore_ascii_case("y"))
                };
                engine.send(Command::Respond {
                    id: r.id,
                    accept,
                    trust: false,
                    conflict: ConflictPolicy::KeepBoth,
                });
            }
            Event::Transfer(t) => match &t.state {
                TransferState::Transferring => eprint!("\r{}        ", progress_line(&t)),
                s if s.is_finished() => {
                    eprintln!();
                    println!("{}: {} from {}", s.label(), t.label, t.peer_name);
                    if let Some(m) = measured(&t) {
                        println!("  {m}");
                    }
                    for (path, why) in &t.failures {
                        println!("  {path}: {why}");
                    }
                    // Taking one sender's offer: done once it is over.
                    if taking && t.direction == dexdrop_core::store::Direction::Incoming {
                        if *s == TransferState::Completed {
                            return Ok(());
                        }
                        anyhow::bail!("{}", s.label());
                    }
                }
                _ => {}
            },
            Event::Notice {
                kind: NoticeKind::Error,
                text,
            } if taking => anyhow::bail!(text),
            Event::Notice {
                kind: NoticeKind::Error,
                text,
            } => eprintln!("error: {text}"),
            _ => {}
        }
    }
    Ok(())
}

/// The invitation in a picture of a QR code (a screenshot or a photo), if
/// `arg` names one.
fn qr_picture(arg: &str) -> Result<Option<String>> {
    let as_path = std::path::Path::new(arg);
    if as_path.is_file()
        && let Some(ext) = as_path.extension().and_then(|e| e.to_str())
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp"
        )
    {
        let bytes = std::fs::read(as_path).with_context(|| format!("reading {arg}"))?;
        let text = invitation::read_qr_image(&bytes).map_err(|e| anyhow::anyhow!(e))?;
        return Ok(Some(text));
    }
    Ok(None)
}

/// An invitation given as text, a link or a picture of its QR code.
fn invitation_text(arg: &str) -> Result<String> {
    if let Some(text) = qr_picture(arg)? {
        return Ok(text);
    }
    anyhow::ensure!(
        invitation::is_invitation(arg),
        "not an invitation (DEXDROP1:…), its link or a picture of its QR code: {arg}"
    );
    Ok(arg.trim().to_owned())
}

async fn resolve_target(
    to: &str,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
) -> Result<Target> {
    if let Some(text) = qr_picture(to)? {
        return Ok(Target::Invitation(text));
    }
    if invitation::is_invitation(to) {
        return Ok(Target::Invitation(to.to_owned()));
    }
    if to.eq_ignore_ascii_case("browser") {
        return Ok(Target::Browser);
    }
    let (addr_part, id_part) = match to.split_once('#') {
        Some((a, i)) => (a, Some(i)),
        None => (to, None),
    };
    if let Ok(addr) = addr_part.parse::<SocketAddr>() {
        let peer_id = id_part
            .map(|i| i.parse())
            .transpose()
            .context("invalid peer ID after #")?;
        return Ok(Target::Address { addr, peer_id });
    }
    if let Ok(mut addrs) = tokio::net::lookup_host(addr_part).await
        && let Some(addr) = addrs.next()
    {
        let peer_id = id_part
            .map(|i| i.parse())
            .transpose()
            .context("invalid peer ID after #")?;
        return Ok(Target::Address { addr, peer_id });
    }
    // A nearby device by name or ID prefix.
    let wanted = to.to_lowercase();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        if let Event::Peers(peers) = event {
            if let Some(p) = peers.iter().find(|p| {
                p.name.to_lowercase() == wanted
                    || p.peer_id.to_string().starts_with(&wanted)
                    || p.fingerprint == wanted
            }) {
                return Ok(Target::Peer(p.peer_id));
            }
            seen = peers;
        }
    }
    if invitation::normalize_code(to).is_some() {
        return Ok(Target::Code(to.to_owned()));
    }
    let names: Vec<_> = seen.iter().map(|p| p.name.clone()).collect();
    bail!(
        "no nearby device called {to:?} (found: {})",
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    )
}

async fn send(state: PathBuf, to: String, paths: Vec<PathBuf>) -> Result<()> {
    let (engine, mut events, _done) =
        dexdrop_net::spawn(config(state, default_downloads())).await?;
    let mut targets = Vec::new();
    for one in to.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        targets.push(resolve_target(one, &mut events).await?);
    }
    let count = targets.len();
    if count == 0 {
        bail!("no device to send to");
    }
    // One send, a transfer for each device, all at once.
    let group = dexdrop_core::random_id();
    engine.send(Command::Send {
        targets,
        paths,
        group: Some(group),
    });
    let mut announced = std::collections::HashSet::new();
    // The invitation each waiting transfer showed last: a new one when this
    // device reached its relay or started a direct link.
    let mut invited: std::collections::HashMap<_, String> = Default::default();
    let mut live: std::collections::HashMap<_, dexdrop_net::TransferSnapshot> = Default::default();
    let mut failed = false;
    while let Some(event) = events.recv().await {
        match event {
            // Transfers restored from earlier sessions also report; follow
            // only this command's.
            Event::Transfer(t) if t.group == Some(group) => {
                if let Some(text) = &t.browser_invitation
                    && invited.get(&t.id) != Some(text)
                {
                    invited.insert(t.id, text.clone());
                    println!(
                        "Open this invitation on another device's Receive (valid 10 minutes, \
                         once):\n  {text}"
                    );
                    // With its relay, a browser can open it too.
                    if invitation::Invitation::decode(text, 0)
                        .is_ok_and(|i| i.remote.is_some_and(|r| r.relay.is_some()))
                    {
                        println!("  A browser can open it too: {}", invitation::link(text));
                    }
                }
                if let Some(sas) = &t.sas
                    && announced.insert(t.id)
                {
                    eprintln!();
                    println!("Connected to {} — verification number {sas}", t.peer_name);
                }
                match &t.state {
                    TransferState::Waiting if count == 1 => {
                        eprint!("\rWaiting for {} to accept…", t.peer_name)
                    }
                    TransferState::Transferring if count == 1 => {
                        eprint!("\r{}        ", progress_line(&t))
                    }
                    TransferState::Interrupted { reason, .. } => {
                        eprint!("\r{}: {reason}        ", t.peer_name)
                    }
                    s if s.is_finished() => {
                        eprintln!();
                        let to = if count > 1 {
                            format!(" to {}", t.peer_name)
                        } else {
                            String::new()
                        };
                        println!("{}: {}{to}", s.label(), t.label);
                        if let Some(m) = measured(&t) {
                            println!("  {m}");
                        }
                        for (path, why) in &t.failures {
                            println!("  {path}: {why}");
                        }
                        failed |= *s != TransferState::Completed;
                    }
                    _ => {}
                }
                live.insert(t.id, t);
                if count > 1 {
                    let moving: Vec<_> = live.values().filter(|t| !t.state.is_finished()).collect();
                    if moving
                        .iter()
                        .any(|t| t.state == TransferState::Transferring)
                    {
                        let done: u64 = live.values().map(|t| t.bytes_done).sum();
                        let total: u64 = live.values().map(|t| t.total_bytes).sum();
                        eprint!(
                            "\r{} of {} devices · {} of {}        ",
                            live.len() - moving.len(),
                            count,
                            format::bytes(done),
                            format::bytes(total)
                        );
                    }
                }
                if live.len() == count && live.values().all(|t| t.state.is_finished()) {
                    if failed {
                        bail!("not every transfer completed");
                    }
                    return Ok(());
                }
            }
            Event::Notice {
                kind: NoticeKind::Error,
                text,
            } => bail!(text),
            _ => {}
        }
    }
    Ok(())
}

async fn peers(state: PathBuf, wait: u64) -> Result<()> {
    let (_engine, mut events, _done) =
        dexdrop_net::spawn(config(state, default_downloads())).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
    let mut last = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        match event {
            Event::Peers(peers) => last = peers,
            Event::Status(s) => {
                if let dexdrop_net::DiscoveryStatus::Unavailable(why) = s.discovery {
                    bail!("nearby discovery is unavailable: {why}");
                }
            }
            _ => {}
        }
    }
    if last.is_empty() {
        println!("No devices found nearby.");
    }
    for p in last {
        println!(
            "{:<28} {:<8} {}{}",
            p.name,
            p.platform,
            p.fingerprint,
            if p.trusted { "  trusted" } else { "" }
        );
    }
    Ok(())
}

async fn id(state: PathBuf) -> Result<()> {
    let mut cfg = config(state, default_downloads());
    cfg.discovery = false;
    let (_engine, mut events, _done) = dexdrop_net::spawn(cfg).await?;
    while let Some(event) = events.recv().await {
        if let Event::Status(s) = event {
            println!(
                "{}\n  fingerprint {}\n  peer ID {}",
                s.device_name, s.fingerprint, s.peer_id
            );
            break;
        }
    }
    Ok(())
}

/// Two engines in one process over loopback TLS: the end-to-end ceiling of
/// the protocol on this machine (disk, hashing, encryption included).
async fn bench(mb: u64, chunk_kib: u32, files: u64, file_kib: u64, to: usize) -> Result<()> {
    let dir = tempfile_dir()?;
    let block: Vec<u8> = (0..1024 * 1024)
        .map(|i| ((i * 2654435761u64 as usize) >> 13) as u8)
        .collect();
    let (src, bytes) = if files > 0 {
        // A folder of many small files, 100 per subfolder.
        let root = dir.join("many");
        let size = (file_kib * 1024) as usize;
        for i in 0..files {
            let sub = root.join(format!("d{:04}", i / 100));
            if i % 100 == 0 {
                std::fs::create_dir_all(&sub)?;
            }
            // Distinct contents per file, any size: the block, rotated.
            let shift = (i as usize * 7919) % block.len();
            let data: Vec<u8> = block
                .iter()
                .cycle()
                .skip(shift)
                .take(size)
                .copied()
                .collect();
            std::fs::write(sub.join(format!("f{i:06}.bin")), &data)?;
        }
        (root, files * size as u64)
    } else {
        let src = dir.join("bench.bin");
        let mut f = std::io::BufWriter::new(std::fs::File::create(&src)?);
        for _ in 0..mb {
            f.write_all(&block)?;
        }
        (src, mb * 1024 * 1024)
    };
    let make = |name: &str| {
        let mut c = config(dir.join(name).join("state"), dir.join(name).join("dl"));
        c.discovery = false;
        c.remote = None; // loopback throughput only
        c.listen = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        c.chunk_size = chunk_kib * 1024;
        c
    };
    let (a, mut a_events, _a) = dexdrop_net::spawn(make("a")).await?;
    // The receivers, each answering its request; their events merged.
    let (answers, mut requests) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut targets = Vec::new();
    let mut receivers = Vec::new();
    for i in 0..to {
        let (b, mut b_events, b_done) = dexdrop_net::spawn(make(&format!("b{i}"))).await?;
        let b_status = loop {
            if let Some(Event::Status(s)) = b_events.recv().await {
                break s;
            }
        };
        targets.push(Target::Address {
            addr: SocketAddr::from(([127, 0, 0, 1], b_status.port)),
            peer_id: Some(b_status.peer_id),
        });
        let answers = answers.clone();
        receivers.push((
            b_done,
            tokio::spawn(async move {
                while let Some(e) = b_events.recv().await {
                    if let Event::Request(r) = e {
                        let _ = answers.send(());
                        b.send(Command::Respond {
                            id: r.id,
                            accept: true,
                            trust: false,
                            conflict: ConflictPolicy::KeepBoth,
                        });
                    }
                }
            }),
        ));
    }
    let started = Instant::now();
    a.send(Command::Send {
        targets,
        paths: vec![src.clone()],
        group: None,
    });
    let mut accepted_at = None;
    let mut finished = Vec::new();
    while finished.len() < to {
        tokio::select! {
            Some(()) = requests.recv() => {
                accepted_at.get_or_insert_with(Instant::now);
            },
            Some(e) = a_events.recv() => if let Event::Transfer(t) = e && t.state.is_finished() {
                let elapsed = accepted_at.map(|t| t.elapsed()).unwrap_or_else(|| started.elapsed());
                finished.push((t, elapsed));
            },
        }
    }
    let (t, elapsed) = finished.last().expect("one at least").clone();
    if files > 0 {
        println!(
            "{}: {} files of {} KiB to {to} in {:.2} s = {:.0} files/s, {} (peak memory {})",
            t.state.label(),
            files,
            file_kib,
            elapsed.as_secs_f64(),
            (files * to as u64) as f64 / elapsed.as_secs_f64(),
            format::rate((bytes * to as u64) as f64 / elapsed.as_secs_f64()),
            peak_memory()
        );
    } else if to == 1 {
        println!(
            "{}: {} in {:.2} s = {} (chunk {} KiB, TCP + TLS 1.3, BLAKE3 per chunk and per file)",
            t.state.label(),
            format::bytes(bytes),
            elapsed.as_secs_f64(),
            format::rate(bytes as f64 / elapsed.as_secs_f64()),
            chunk_kib
        );
    } else {
        // Several at once: each device's own speed, and all together.
        let each: Vec<String> = finished
            .iter()
            .map(|(_, e)| format::rate(bytes as f64 / e.as_secs_f64()))
            .collect();
        println!(
            "{}: {} to {to} devices at once in {:.2} s = {} in all (each: {}; peak memory {})",
            t.state.label(),
            format::bytes(bytes),
            elapsed.as_secs_f64(),
            format::rate((bytes * to as u64) as f64 / elapsed.as_secs_f64()),
            each.join(", "),
            peak_memory()
        );
    }
    drop(receivers);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// Peak resident memory of this process (both engines), where the OS says.
fn peak_memory() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map(|kib| format::bytes(kib * 1024))
        .unwrap_or_else(|| "unknown".into())
}

fn tempfile_dir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!(
        "dexdrop-bench-{}",
        dexdrop_core::hex(&dexdrop_core::random_bytes::<4>())
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
