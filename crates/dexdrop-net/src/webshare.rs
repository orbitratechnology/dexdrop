//! Sharing with a browser on the local network (docs/ARCHITECTURE.md
//! ADR-029), as Xender Web does: this device serves the page and the files
//! itself at `http://<its address>:<port>`, on the network in common or one
//! it hosts, so a computer's browser needs no internet. The page on the
//! internet (ADR-012) stays the way when there is no network in common.
//!
//! - **Only while sharing** ([`Share`]): the user opened the share screen;
//!   it stops when asked, or after [`IDLE`] with no request.
//! - **Plain HTTP**, as a page opened by its address cannot be HTTPS: files
//!   go as ordinary downloads (the browser's own, to disk, any size,
//!   resumable with `Range`) and uploads (each file's body, streamed to
//!   disk). On the device's own network, its password protects them.
//! - **Consent:** each browser (a random id it keeps) is let in by this
//!   device's user first; what it sends is a request like any other, with
//!   its list, accepted or declined (FR-040). It is never trusted.
//! - **Safety:** only an address as the host (no name a page elsewhere
//!   could point here: DNS rebinding), no CORS, connection limits, paths
//!   checked as a transfer's are, written through a partial file and the
//!   same "keep both".
//! - **Progress and history:** what a browser downloads is one outgoing
//!   transfer, what it sends one incoming transfer, as any other.

use std::{
    collections::HashMap,
    convert::Infallible,
    io::{Read, Seek, SeekFrom},
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use dexdrop_core::{
    api::Route,
    identity::PeerId,
    journal::{FileProgress, FileState, ReceiveJournal, partial_path},
    manifest::Manifest,
    pathsafe,
    protocol::{DEFAULT_CHUNK_SIZE, EntryKind, Offer, TransferId, WireEntry},
};
use dexdrop_webbundle::Asset;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::BoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Frame, Incoming},
    header,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Deserialize, Serialize};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::{oneshot, watch},
};

use crate::{
    engine::{Ctx, Decision, Internal, OfferArrived, lock},
    session::{Control, LiveCell, SessionEnd},
};

/// The ports tried first, so the address stays short to type.
pub const PORTS: std::ops::RangeInclusive<u16> = 8080..=8089;
/// How long sharing waits with no request before it stops.
pub const IDLE: Duration = Duration::from_secs(30 * 60);
/// Browsers one share lets open the page, and how many may wait for an
/// answer at once (a device on the network cannot flood the question).
const MAX_BROWSERS: usize = 16;
const MAX_WAITING: usize = 3;
/// Connections at once, from one address and in all.
const MAX_PER_IP: usize = 16;
const MAX_CONNECTIONS: usize = 64;
/// A download's reads.
const CHUNK: usize = 256 * 1024;
/// An upload offer's list.
const MAX_OFFER_BYTES: usize = 1024 * 1024;
/// How much of a refused upload's body is read before the answer, and for
/// how long (`refuse`).
const REFUSED_BODY_BYTES: usize = 64 * 1024;
const REFUSED_BODY_WAIT: Duration = Duration::from_secs(2);
/// An accepted upload that no file arrives for in this long ends.
const UPLOAD_IDLE: Duration = Duration::from_secs(10 * 60);

type Body = BoxBody<Bytes, std::io::Error>;

/// One file a browser can download.
#[derive(Clone, Debug)]
pub(crate) struct SharedFile {
    /// Its path in the selection (`Trip/plan.txt`).
    pub path: String,
    pub source: PathBuf,
    pub size: u64,
}

/// A browser that opened the page.
#[derive(Clone, Debug)]
pub(crate) struct Browser {
    pub id: String,
    pub addr: IpAddr,
    pub name: String,
    pub allowed: Option<bool>,
}

/// What one browser downloaded: one outgoing transfer.
struct Download {
    id: TransferId,
    live: LiveCell,
    /// Bytes of each file sent from its start (a resumed download adds to
    /// what reaches past them).
    covered: Vec<u64>,
    done: bool,
}

/// What one browser sends, once offered.
struct Upload {
    id: TransferId,
    browser: String,
    entries: Vec<WireEntry>,
    components: Vec<Vec<String>>,
    state: watch::Sender<UploadState>,
    accepted: Option<Accepted>,
    last: Instant,
}

struct Accepted {
    journal: ReceiveJournal,
    live: LiveCell,
    control: watch::Receiver<Control>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UploadState {
    Waiting,
    Accepted,
    Declined,
    Ended,
}

impl UploadState {
    fn word(&self) -> &'static str {
        match self {
            UploadState::Waiting => "waiting",
            UploadState::Accepted => "accepted",
            UploadState::Declined => "declined",
            UploadState::Ended => "ended",
        }
    }
}

/// Sharing with a browser, while it lasts.
pub(crate) struct Share {
    pub files: Vec<SharedFile>,
    pub label: String,
    pub port: u16,
    pub assets: &'static [Asset],
    browsers: Mutex<Vec<Browser>>,
    downloads: tokio::sync::Mutex<HashMap<String, Download>>,
    uploads: Mutex<HashMap<String, Upload>>,
    last: Mutex<Instant>,
    connections: Mutex<HashMap<IpAddr, usize>>,
}

impl Share {
    pub fn new(manifest: Option<&Manifest>, port: u16, assets: &'static [Asset]) -> Self {
        let files = manifest
            .map(|m| {
                m.entries
                    .iter()
                    .filter(|e| e.wire.kind == EntryKind::File)
                    .filter_map(|e| {
                        Some(SharedFile {
                            path: e.wire.path.clone(),
                            source: e.source.clone()?,
                            size: e.wire.size,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Share {
            files,
            label: manifest.map(|m| m.label.clone()).unwrap_or_default(),
            port,
            assets,
            browsers: Mutex::new(Vec::new()),
            downloads: tokio::sync::Mutex::new(HashMap::new()),
            uploads: Mutex::new(HashMap::new()),
            last: Mutex::new(Instant::now()),
            connections: Mutex::new(HashMap::new()),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    pub fn browsers(&self) -> Vec<Browser> {
        lock(&self.browsers).clone()
    }

    /// The user's answer for browser `id`; whether it changed anything.
    pub fn allow(&self, id: &str, allow: bool) -> bool {
        let mut browsers = lock(&self.browsers);
        match browsers.iter_mut().find(|b| b.id == id) {
            Some(b) if b.allowed != Some(allow) => {
                b.allowed = Some(allow);
                true
            }
            _ => false,
        }
    }

    fn allowed(&self, id: &str) -> bool {
        lock(&self.browsers)
            .iter()
            .any(|b| b.id == id && b.allowed == Some(true))
    }

    fn touch(&self) {
        *lock(&self.last) = Instant::now();
    }

    pub fn idle(&self) -> Duration {
        lock(&self.last).elapsed()
    }

    /// What is unfinished when sharing stops: the downloads (and how far
    /// each got) and the uploads, ended by the caller.
    pub fn take_unfinished(&self) -> (Vec<(TransferId, LiveCell, bool)>, Vec<Ended>) {
        let downloads = match self.downloads.try_lock() {
            Ok(mut d) => d
                .drain()
                .filter(|(_, d)| !d.done)
                .map(|(_, d)| {
                    let any = d.covered.iter().any(|c| *c > 0);
                    (d.id, d.live, any)
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        let uploads = lock(&self.uploads)
            .drain()
            .filter_map(|(_, u)| {
                let _ = u.state.send_replace(UploadState::Ended);
                u.accepted.map(|a| Ended {
                    id: u.id,
                    journal: a.journal,
                })
            })
            .collect();
        (downloads, uploads)
    }
}

/// An upload sharing stopped before it finished.
pub(crate) struct Ended {
    pub id: TransferId,
    pub journal: ReceiveJournal,
}

/// Binds the share's port: [`PORTS`] first, then any free one.
pub(crate) fn bind() -> std::io::Result<TcpListener> {
    for port in PORTS.chain([0]) {
        if let Ok(listener) = crate::engine::bind_any(port) {
            return Ok(listener);
        }
    }
    Err(std::io::Error::other("no port to share on"))
}

/// Serves the share until the task is aborted or it is idle for [`IDLE`].
pub(crate) async fn serve(ctx: Arc<Ctx>, share: Arc<Share>, listener: TcpListener) {
    let mut idle = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, from)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let ip = canonical(from.ip());
                {
                    let mut conns = lock(&share.connections);
                    let total: usize = conns.values().sum();
                    let mine = conns.entry(ip).or_default();
                    if *mine >= MAX_PER_IP || total >= MAX_CONNECTIONS {
                        continue;
                    }
                    *mine += 1;
                }
                let (ctx, share) = (ctx.clone(), share.clone());
                tokio::spawn(async move {
                    let _ = tcp.set_nodelay(true);
                    let service = {
                        let (ctx, share) = (ctx.clone(), share.clone());
                        service_fn(move |req| handle(ctx.clone(), share.clone(), ip, req))
                    };
                    let _ = hyper::server::conn::http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(20))
                        .max_buf_size(64 * 1024)
                        .serve_connection(TokioIo::new(tcp), service)
                        .await;
                    let mut conns = lock(&share.connections);
                    if let Some(n) = conns.get_mut(&ip) {
                        *n = n.saturating_sub(1);
                        if *n == 0 {
                            conns.remove(&ip);
                        }
                    }
                });
            }
            _ = idle.tick() => {
                if share.idle() >= IDLE {
                    let _ = ctx.internal.send(Internal::WebIdle);
                    return;
                }
            }
        }
    }
}

/// An IPv4 address seen through the dual-stack socket as IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn respond(status: StatusCode, body: impl Into<Bytes>, mime: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(Full::new(body.into()).map_err(|e| match e {}).boxed())
        .expect("a response")
}

fn text(status: StatusCode, words: &'static str) -> Response<Body> {
    respond(status, words, "text/plain; charset=utf-8")
}

fn json(value: &impl Serialize) -> Response<Body> {
    respond(
        StatusCode::OK,
        serde_json::to_vec(value).unwrap_or_default(),
        "application/json",
    )
}

/// The host a request names must be an address (or localhost): a page on
/// another site cannot point a name of its own here (DNS rebinding).
fn host_ok(req: &Request<Incoming>) -> bool {
    let Some(host) = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
    else {
        return false;
    };
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok()
}

/// The browser's id (`?b=`): letters, digits, `-` and `_`, 8 to 64 long.
fn browser_id(req: &Request<Incoming>) -> Option<String> {
    let query = req.uri().query()?;
    let id = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("b="))?
        .to_string();
    let ok = (8..=64).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then_some(id)
}

/// "Chrome on Windows", from a browser's user agent.
pub(crate) fn browser_name(agent: &str) -> String {
    let browser = if agent.contains("Edg/") {
        "Edge"
    } else if agent.contains("OPR/") {
        "Opera"
    } else if agent.contains("Firefox/") || agent.contains("FxiOS/") {
        "Firefox"
    } else if agent.contains("Chrome/") || agent.contains("CriOS/") {
        "Chrome"
    } else if agent.contains("Safari/") {
        "Safari"
    } else {
        "A browser"
    };
    let os = if agent.contains("Windows") {
        Some("Windows")
    } else if agent.contains("iPhone") {
        Some("iPhone")
    } else if agent.contains("iPad") {
        Some("iPad")
    } else if agent.contains("Android") {
        Some("Android")
    } else if agent.contains("Mac OS X") || agent.contains("Macintosh") {
        Some("Mac")
    } else if agent.contains("CrOS") {
        Some("ChromeOS")
    } else if agent.contains("Linux") {
        Some("Linux")
    } else {
        None
    };
    match os {
        Some(os) => format!("{browser} on {os}"),
        None => browser.to_string(),
    }
}

async fn handle(
    ctx: Arc<Ctx>,
    share: Arc<Share>,
    from: IpAddr,
    req: Request<Incoming>,
) -> Result<Response<Body>, Infallible> {
    if !host_ok(&req) {
        return Ok(text(
            StatusCode::MISDIRECTED_REQUEST,
            "Open this device by its address.",
        ));
    }
    share.touch();
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let response = match (&method, path.as_str()) {
        (&Method::GET, "/dexdrop/hello") => hello(&ctx, &share, from, &req),
        (&Method::GET, "/dexdrop/files") => files(&share, &req),
        (&Method::GET, p) if p.starts_with("/dexdrop/f/") => download(&ctx, &share, req).await,
        (&Method::POST, "/dexdrop/offer") => offer(&ctx, &share, req).await,
        (&Method::GET, p) if p.starts_with("/dexdrop/offer/") => offer_state(&share, req).await,
        (&Method::PUT, p) if p.starts_with("/dexdrop/up/") => upload(&ctx, &share, req).await,
        (&Method::GET | &Method::HEAD, p) if !p.starts_with("/dexdrop/") => page(&share, p),
        _ => text(StatusCode::NOT_FOUND, "Not here."),
    };
    Ok(response)
}

/// The page: its files as built, gzipped.
fn page(share: &Share, path: &str) -> Response<Body> {
    let path = if path == "/" { "/index.html" } else { path };
    match share.assets.iter().find(|a| a.path == path) {
        Some(asset) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, asset.mime)
            .header(header::CONTENT_ENCODING, "gzip")
            .header(header::CACHE_CONTROL, "no-cache")
            .header("X-Content-Type-Options", "nosniff")
            .body(
                Full::new(Bytes::from_static(asset.gz))
                    .map_err(|e| match e {})
                    .boxed(),
            )
            .expect("a response"),
        None => text(StatusCode::NOT_FOUND, "Not here."),
    }
}

#[derive(Serialize)]
struct Hello {
    name: String,
    platform: String,
    avatar: Option<String>,
    /// `null` until this device's user answers.
    allowed: Option<bool>,
    files: usize,
    bytes: u64,
}

/// Who this device is, and whether the browser is let in: a browser not
/// seen before is put to this device's user.
fn hello(ctx: &Ctx, share: &Share, from: IpAddr, req: &Request<Incoming>) -> Response<Body> {
    let Some(id) = browser_id(req) else {
        return text(StatusCode::BAD_REQUEST, "Which browser?");
    };
    let agent = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let allowed = {
        let mut browsers = lock(&share.browsers);
        match browsers.iter().find(|b| b.id == id) {
            Some(b) => b.allowed,
            None => {
                let waiting = browsers.iter().filter(|b| b.allowed.is_none()).count();
                if browsers.len() >= MAX_BROWSERS || waiting >= MAX_WAITING {
                    return text(StatusCode::TOO_MANY_REQUESTS, "Too many browsers.");
                }
                browsers.push(Browser {
                    id: id.clone(),
                    addr: from,
                    name: browser_name(agent),
                    allowed: None,
                });
                let _ = ctx.internal.send(Internal::WebChanged);
                None
            }
        }
    };
    json(&Hello {
        name: ctx.device_name(),
        platform: ctx.platform.clone(),
        avatar: ctx.avatar(),
        allowed,
        files: share.files.len(),
        bytes: share.bytes(),
    })
}

#[derive(Serialize)]
struct Listed<'a> {
    path: &'a str,
    size: u64,
}

fn files(share: &Share, req: &Request<Incoming>) -> Response<Body> {
    match browser_id(req) {
        Some(id) if share.allowed(&id) => json(
            &share
                .files
                .iter()
                .map(|f| Listed {
                    path: &f.path,
                    size: f.size,
                })
                .collect::<Vec<_>>(),
        ),
        _ => text(StatusCode::FORBIDDEN, "Not allowed."),
    }
}

/// `Range: bytes=START-` or `bytes=START-END`, within `size`.
fn range(req: &Request<Incoming>, size: u64) -> Option<(u64, u64)> {
    let spec = req.headers().get(header::RANGE)?.to_str().ok()?;
    let spec = spec.strip_prefix("bytes=")?;
    let (start, end) = spec.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = match end.trim() {
        "" => size.checked_sub(1)?,
        e => e.parse::<u64>().ok()?.min(size.checked_sub(1)?),
    };
    (start <= end).then_some((start, end + 1))
}

/// `filename*=UTF-8''…` for a name with any characters.
fn disposition(name: &str) -> String {
    let mut out = String::from("attachment; filename*=UTF-8''");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One file, as an ordinary download: from its start or a `Range`.
async fn download(ctx: &Arc<Ctx>, share: &Arc<Share>, req: Request<Incoming>) -> Response<Body> {
    let Some(id) = browser_id(&req).filter(|id| share.allowed(id)) else {
        return text(StatusCode::FORBIDDEN, "Not allowed.");
    };
    let index: Option<usize> = req
        .uri()
        .path()
        .strip_prefix("/dexdrop/f/")
        .and_then(|rest| rest.split('/').next())
        .and_then(|n| n.parse().ok());
    let Some((index, file)) = index.and_then(|i| share.files.get(i).map(|f| (i, f.clone()))) else {
        return text(StatusCode::NOT_FOUND, "No such file.");
    };
    let (start, end, partial) = match range(&req, file.size) {
        Some((s, e)) => (s, e, true),
        None if req.headers().contains_key(header::RANGE) && file.size > 0 => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{}", file.size))
                .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
                .expect("a response");
        }
        None => (0, file.size, false),
    };
    let live = match tracked(ctx, share, &id).await {
        Some(live) => live,
        None => return text(StatusCode::GONE, "Sharing stopped."),
    };
    let name = file
        .path
        .rsplit('/')
        .next()
        .unwrap_or(&file.path)
        .to_string();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, std::io::Error>>(4);
    let (share2, id2, ctx2) = (share.clone(), id.clone(), ctx.clone());
    tokio::task::spawn_blocking(move || {
        let sent = stream(&file, start, end, &tx, &live, &name);
        // What reached the browser counts towards its download.
        let at = start + sent;
        let rt = tokio::runtime::Handle::current();
        rt.block_on(progress(&ctx2, &share2, &id2, index, start, at));
    });
    let body = StreamBody::new(tokio_stream_of(rx));
    let mut res = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, end - start)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_DISPOSITION,
            disposition(&share_name(share, index)),
        )
        .header(header::CACHE_CONTROL, "no-store");
    if partial {
        res = res.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{}", end - 1, share.files[index].size),
        );
    }
    res.body(BodyExt::boxed(body)).expect("a response")
}

fn share_name(share: &Share, index: usize) -> String {
    let path = &share.files[index].path;
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn tokio_stream_of(
    rx: tokio::sync::mpsc::Receiver<Result<Frame<Bytes>, std::io::Error>>,
) -> impl futures_util::Stream<Item = Result<Frame<Bytes>, std::io::Error>> {
    futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|f| (f, rx)) })
}

/// Reads `file` from `start` to `end` into the body; the bytes sent.
fn stream(
    file: &SharedFile,
    start: u64,
    end: u64,
    tx: &tokio::sync::mpsc::Sender<Result<Frame<Bytes>, std::io::Error>>,
    live: &LiveCell,
    name: &str,
) -> u64 {
    let mut reader: Box<dyn Read + Send> =
        if dexdrop_core::asset::AssetPath::parse(&file.source).is_none() {
            match std::fs::File::open(&file.source) {
                Ok(mut f) => {
                    if f.seek(SeekFrom::Start(start)).is_err() {
                        return 0;
                    }
                    Box::new(f)
                }
                Err(_) => return 0,
            }
        } else {
            // A reference (a phone's photo): read forward to the start.
            match dexdrop_core::source::open(&file.source) {
                Ok(mut r) => {
                    if std::io::copy(&mut (&mut r).take(start), &mut std::io::sink()).ok()
                        != Some(start)
                    {
                        return 0;
                    }
                    Box::new(r)
                }
                Err(_) => return 0,
            }
        };
    lock(live).current = Some(name.to_string());
    let mut left = end - start;
    let mut sent = 0u64;
    let mut buf = vec![0u8; CHUNK];
    while left > 0 {
        let want = (left as usize).min(CHUNK);
        let n = match reader.read(&mut buf[..want]) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if tx
            .blocking_send(Ok(Frame::data(Bytes::copy_from_slice(&buf[..n]))))
            .is_err()
        {
            break;
        }
        left -= n as u64;
        sent += n as u64;
        lock(live).bytes_done += n as u64;
    }
    sent
}

/// The browser's download transfer, made at its first file.
async fn tracked(ctx: &Ctx, share: &Share, browser: &str) -> Option<LiveCell> {
    let mut downloads = share.downloads.lock().await;
    if let Some(d) = downloads.get(browser) {
        return Some(d.live.clone());
    }
    let name = lock(&share.browsers)
        .iter()
        .find(|b| b.id == browser)
        .map(|b| b.name.clone())?;
    let (reply, answer) = oneshot::channel();
    ctx.internal
        .send(Internal::WebDownload {
            name,
            label: share.label.clone(),
            files: share.files.len() as u64,
            bytes: share.bytes(),
            reply,
        })
        .ok()?;
    let (id, live) = answer.await.ok()?;
    downloads.insert(
        browser.to_string(),
        Download {
            id,
            live: live.clone(),
            covered: vec![0; share.files.len()],
            done: false,
        },
    );
    Some(live)
}

/// A download of file `index` from `start` reached `at`: counted from
/// each file's start once (the live counter counts what was sent, and is
/// set to what is covered here), and the transfer is complete when every
/// file was.
async fn progress(ctx: &Ctx, share: &Share, browser: &str, index: usize, start: u64, at: u64) {
    let mut downloads = share.downloads.lock().await;
    let Some(d) = downloads.get_mut(browser) else {
        return;
    };
    if start <= d.covered[index] {
        d.covered[index] = d.covered[index].max(at);
    }
    let covered: u64 = d.covered.iter().sum();
    let complete: u64 = d
        .covered
        .iter()
        .zip(&share.files)
        .filter(|(c, f)| **c >= f.size)
        .count() as u64;
    {
        let mut live = lock(&d.live);
        live.bytes_done = covered;
        live.files_done = complete;
        live.current = None;
    }
    if !d.done && complete == share.files.len() as u64 {
        d.done = true;
        let _ = ctx.internal.send(Internal::WebDownloadEnded {
            id: d.id,
            complete: true,
        });
    }
}

// ---------------------------------------------------------------- uploads

#[derive(Deserialize)]
struct OfferedFile {
    path: String,
    size: u64,
}

#[derive(Deserialize)]
struct OfferBody {
    files: Vec<OfferedFile>,
}

fn hex(id: &TransferId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// A browser offers files: a request on this device, as any transfer's.
async fn offer(ctx: &Arc<Ctx>, share: &Arc<Share>, req: Request<Incoming>) -> Response<Body> {
    let Some(browser) = browser_id(&req).filter(|id| share.allowed(id)) else {
        return text(StatusCode::FORBIDDEN, "Not allowed.");
    };
    let busy = lock(&share.uploads)
        .values()
        .any(|u| u.browser == browser && matches!(*u.state.borrow(), UploadState::Waiting));
    if busy {
        return text(StatusCode::CONFLICT, "Already asking.");
    }
    let Ok(body) = Limited::new(req.into_body(), MAX_OFFER_BYTES)
        .collect()
        .await
    else {
        return text(StatusCode::PAYLOAD_TOO_LARGE, "Too long a list.");
    };
    let Ok(listed) = serde_json::from_slice::<OfferBody>(&body.to_bytes()) else {
        return text(StatusCode::BAD_REQUEST, "Not a list of files.");
    };
    let entries: Vec<WireEntry> = listed
        .files
        .into_iter()
        .map(|f| WireEntry {
            path: f.path,
            kind: EntryKind::File,
            size: f.size,
            mtime: None,
        })
        .collect();
    let id: TransferId = dexdrop_core::random_bytes();
    let total = entries.iter().map(|e| e.size).sum::<u64>();
    let label = match entries.as_slice() {
        [one] => one.path.rsplit('/').next().unwrap_or(&one.path).to_string(),
        many => format!("{} files", many.len()),
    };
    let offer = Offer {
        transfer_id: id,
        entries: entries.len() as u64,
        files: entries.len() as u64,
        folders: 0,
        total_bytes: total,
        chunk_size: DEFAULT_CHUNK_SIZE,
        label: dexdrop_core::protocol::clean_name(&label),
        resume: false,
    };
    let Ok(received) = crate::session::validate(offer, entries) else {
        return text(StatusCode::BAD_REQUEST, "Those names cannot be saved.");
    };
    let Some(name) = lock(&share.browsers)
        .iter()
        .find(|b| b.id == browser)
        .map(|b| b.name.clone())
    else {
        return text(StatusCode::FORBIDDEN, "Not allowed.");
    };
    let (decide, decision) = oneshot::channel();
    let (state, _) = watch::channel(UploadState::Waiting);
    lock(&share.uploads).insert(
        hex(&id),
        Upload {
            id,
            browser: browser.clone(),
            entries: received.entries.to_vec(),
            components: received.components.to_vec(),
            state,
            accepted: None,
            last: Instant::now(),
        },
    );
    // A browser has no device key: its own id stands in, never trusted.
    let peer_id = PeerId(*blake3::hash(format!("browser:{browser}").as_bytes()).as_bytes());
    let arrived = OfferArrived {
        peer_id,
        peer_name: name,
        peer_platform: "web".into(),
        sas: String::new(),
        via_invitation: false,
        offer: received,
        decide,
        route: Route::LocalBrowser,
        avatar: None,
        key: None,
    };
    if ctx
        .internal
        .send(Internal::Offer(Box::new(arrived)))
        .is_err()
    {
        return text(StatusCode::GONE, "Sharing stopped.");
    }
    tokio::spawn(answered(ctx.clone(), share.clone(), hex(&id), decision));
    json(&serde_json::json!({ "offer": hex(&id) }))
}

/// The user's answer to an upload offer, and its end if no file comes.
async fn answered(
    ctx: Arc<Ctx>,
    share: Arc<Share>,
    key: String,
    decision: oneshot::Receiver<Decision>,
) {
    let decided = decision.await;
    let mut control = {
        let mut uploads = lock(&share.uploads);
        let Some(u) = uploads.get_mut(&key) else {
            return;
        };
        match decided {
            Ok(Decision::Accept {
                journal,
                live,
                control,
            }) => {
                let watch = control.clone();
                u.accepted = Some(Accepted {
                    journal: *journal,
                    live,
                    control,
                });
                u.last = Instant::now();
                let _ = u.state.send_replace(UploadState::Accepted);
                watch
            }
            _ => {
                let _ = u.state.send_replace(UploadState::Declined);
                return;
            }
        }
    };
    // Cancelled here, or no file for a long while: it ends.
    loop {
        let quiet = {
            let uploads = lock(&share.uploads);
            match uploads.get(&key) {
                Some(u) if u.accepted.is_some() => u.last.elapsed(),
                _ => return,
            }
        };
        let left = UPLOAD_IDLE.saturating_sub(quiet);
        let by_peer = tokio::select! {
            changed = control.changed() => {
                if changed.is_err() || *control.borrow() != Control::Cancel {
                    if changed.is_err() { return; }
                    continue;
                }
                false
            }
            _ = tokio::time::sleep(left.max(Duration::from_secs(1))) => {
                let still = lock(&share.uploads).get(&key).map(|u| u.last.elapsed());
                if still.is_some_and(|q| q < UPLOAD_IDLE) {
                    continue;
                }
                true
            }
        };
        end_upload(&ctx, &share, &key, Ok(SessionEnd::Cancelled { by_peer }));
        return;
    }
}

/// Ends upload `key` with `result`.
fn end_upload(ctx: &Ctx, share: &Share, key: &str, result: Result<SessionEnd, String>) {
    let Some(u) = lock(&share.uploads).remove(key) else {
        return;
    };
    let _ = u.state.send_replace(UploadState::Ended);
    if let Some(a) = u.accepted {
        let _ = ctx.internal.send(Internal::IncomingEnded {
            id: u.id,
            result,
            journal: Box::new(a.journal),
        });
    }
}

/// Where an upload offer stands; waits a while for it to change.
async fn offer_state(share: &Share, req: Request<Incoming>) -> Response<Body> {
    let Some(browser) = browser_id(&req) else {
        return text(StatusCode::BAD_REQUEST, "Which browser?");
    };
    let key = req
        .uri()
        .path()
        .trim_start_matches("/dexdrop/offer/")
        .to_string();
    let mut watching = {
        let uploads = lock(&share.uploads);
        match uploads.get(&key) {
            Some(u) if u.browser == browser => u.state.subscribe(),
            _ => return json(&serde_json::json!({ "state": "ended" })),
        }
    };
    if *watching.borrow() == UploadState::Waiting {
        let _ = tokio::time::timeout(Duration::from_secs(20), watching.changed()).await;
    }
    let state = watching.borrow().word();
    json(&serde_json::json!({ "state": state }))
}

/// One file of an accepted offer: its body, streamed to a partial file,
/// then saved as a transfer's files are.
async fn upload(ctx: &Arc<Ctx>, share: &Arc<Share>, req: Request<Incoming>) -> Response<Body> {
    let Some(browser) = browser_id(&req) else {
        return refuse(req, text(StatusCode::BAD_REQUEST, "Which browser?")).await;
    };
    let mut parts = req
        .uri()
        .path()
        .trim_start_matches("/dexdrop/up/")
        .split('/');
    let key = parts.next().unwrap_or("").to_string();
    let Some(index) = parts.next().and_then(|i| i.parse::<u32>().ok()) else {
        return refuse(req, text(StatusCode::NOT_FOUND, "No such file.")).await;
    };
    // Where it goes, as a transfer's file would.
    let plan = 'plan: {
        let mut uploads = lock(&share.uploads);
        let Some(u) = uploads.get_mut(&key).filter(|u| u.browser == browser) else {
            break 'plan Err(text(StatusCode::GONE, "Not expected."));
        };
        let Some(a) = &u.accepted else {
            break 'plan Err(text(StatusCode::FORBIDDEN, "Not accepted."));
        };
        let Some(entry) = u.entries.get(index as usize) else {
            break 'plan Err(text(StatusCode::NOT_FOUND, "No such file."));
        };
        if a.journal
            .files
            .get(&index)
            .is_some_and(|f| f.state == FileState::Done)
        {
            break 'plan Err(text(StatusCode::OK, "Already saved."));
        }
        u.last = Instant::now();
        let comps = crate::session::mapped(&u.components[index as usize], &a.journal.renames);
        let root = a.journal.destination.clone();
        let planned = comps.iter().fold(root.clone(), |p, c| p.join(c));
        let temp = partial_path(&planned, &u.id, index);
        Ok((
            u.id,
            root,
            planned,
            temp,
            entry.size,
            a.journal.conflict,
            a.live.clone(),
            a.control.clone(),
        ))
    };
    let (id, root, planned, temp, size, conflict, live, control) = match plan {
        Ok(plan) => plan,
        Err(answer) => return refuse(req, answer).await,
    };
    let written = receive_body(req.into_body(), &root, &temp, size, &live, &control).await;
    match written {
        Ok(()) => {}
        Err(why) => {
            let _ = std::fs::remove_file(&temp);
            return text(StatusCode::BAD_REQUEST, why);
        }
    }
    let saved =
        tokio::task::spawn_blocking(move || crate::session::commit(&temp, &planned, conflict))
            .await
            .ok()
            .and_then(|r| r.ok());
    let Some(saved) = saved else {
        return text(StatusCode::INTERNAL_SERVER_ERROR, "It could not be saved.");
    };
    let finished = {
        let mut uploads = lock(&share.uploads);
        let Some(u) = uploads.get_mut(&key) else {
            return text(StatusCode::GONE, "Not expected.");
        };
        let total = u.entries.len();
        let Some(a) = &mut u.accepted else {
            return text(StatusCode::GONE, "Not expected.");
        };
        a.journal.files.insert(
            index,
            FileProgress {
                verified: size,
                state: FileState::Done,
                temp: None,
                saved: Some(saved),
            },
        );
        let done = a
            .journal
            .files
            .values()
            .filter(|f| f.state == FileState::Done)
            .count();
        lock(&a.live).files_done = done as u64;
        done == total
    };
    if finished {
        end_upload(ctx, share, &key, Ok(SessionEnd::Completed));
    }
    let _ = id;
    text(StatusCode::OK, "Saved.")
}

/// Writes a request's body to `temp` (under `root`, no link followed),
/// exactly `size` bytes, counting them as they come.
/// Answers an upload without taking it, after reading its body when the
/// body is small. Closing a connection with data still arriving makes the
/// system send a reset, which can reach the browser before the answer and
/// discard it, so the page would see a network error instead of the
/// refusal (a 403 before the user accepts, a 410 once the request is
/// gone). A large body is not read: the connection then closes after the
/// answer, as before.
async fn refuse(req: Request<Incoming>, answer: Response<Body>) -> Response<Body> {
    let body = Limited::new(req.into_body(), REFUSED_BODY_BYTES);
    let _ = tokio::time::timeout(REFUSED_BODY_WAIT, body.collect()).await;
    answer
}

async fn receive_body(
    mut body: Incoming,
    root: &std::path::Path,
    temp: &std::path::Path,
    size: u64,
    live: &LiveCell,
    control: &watch::Receiver<Control>,
) -> Result<(), &'static str> {
    if let Some(parent) = temp.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|_| "The folder could not be made.")?;
        pathsafe::ensure_no_symlinks(root, parent).map_err(|_| "Not a place to save in.")?;
    }
    let _ = tokio::fs::remove_file(temp).await;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .await
        .map_err(|_| "It could not be saved.")?;
    let mut got = 0u64;
    while let Some(frame) = body.frame().await {
        if *control.borrow() == Control::Cancel {
            return Err("Cancelled.");
        }
        let Ok(frame) = frame else {
            return Err("The upload stopped.");
        };
        if let Ok(data) = frame.into_data() {
            got += data.len() as u64;
            if got > size {
                return Err("Longer than offered.");
            }
            file.write_all(&data)
                .await
                .map_err(|_| "It could not be saved.")?;
            lock(live).bytes_done += data.len() as u64;
        }
    }
    if got != size {
        lock(live).bytes_done = lock(live).bytes_done.saturating_sub(got);
        return Err("Shorter than offered.");
    }
    file.sync_all()
        .await
        .map_err(|_| "It could not be saved.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_named_as_people_say_them() {
        let chrome_win = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
        assert_eq!(browser_name(chrome_win), "Chrome on Windows");
        let edge =
            "Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/131.0 Safari/537.36 Edg/131.0";
        assert_eq!(browser_name(edge), "Edge on Windows");
        let safari_mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_6) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
        assert_eq!(browser_name(safari_mac), "Safari on Mac");
        let firefox_linux =
            "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0";
        assert_eq!(browser_name(firefox_linux), "Firefox on Linux");
        assert_eq!(browser_name(""), "A browser");
    }

    #[test]
    fn names_of_any_kind_download_as_themselves() {
        assert_eq!(
            disposition("Résumé 2026.pdf"),
            "attachment; filename*=UTF-8''R%C3%A9sum%C3%A9%202026.pdf"
        );
    }
}
