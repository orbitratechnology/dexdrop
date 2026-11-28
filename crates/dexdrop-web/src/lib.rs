//! DexDrop in a browser (FR-083, docs/ARCHITECTURE.md ADR-012).
//!
//! A browser cannot discover devices or open TCP connections, but it can
//! reach Iroh's relays over WebSockets. So the page reaches a device the
//! way an internet transfer does: with the Ed25519 key and home relay an
//! invitation carries. Every browser connection goes through that relay,
//! end-to-end encrypted by Iroh's QUIC (TLS 1.3 with both ends' raw keys).
//!
//! The session runs on Iroh's stream without the TLS that devices run
//! inside it (a browser has no device certificate): devices accept such
//! sessions on [`WEB_ALPN`], take the browser's Iroh key as its device ID,
//! and derive the verification number and the pairing binding from Iroh's
//! TLS session, with the same labels as their own.
//!
//! [`connect`] reaches the device of an invitation; [`send_files`] offers
//! files held in memory (a page's picked files) and streams what the
//! device asks for. The crate builds for `wasm32-unknown-unknown` (the
//! app's web build) and natively, where its tests run it against the
//! engine through a local relay.

use dexdrop_core::{
    PeerId,
    identity::sas_digits,
    invitation::Invitation,
    protocol::{
        ChunkHeader, DEFAULT_CHUNK_SIZE, EntryKind, Hello, MANIFEST_PAGE_ENTRIES, ManifestPage,
        Message, Offer, Pairing, RejectReason, TransferId, WireEntry, chunk_hash,
    },
};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The protocol name devices accept browsers' sessions on (the same as
/// `dexdrop_net::remote::WEB_ALPN`).
pub const WEB_ALPN: &[u8] = b"dexdrop-web/1";

/// Keying-material labels: the same as the devices' TLS (`tls.rs`).
const SAS_LABEL: &[u8] = b"EXPORTER-dexdrop-sas";
const BINDING_LABEL: &[u8] = b"EXPORTER-dexdrop-pairing";

/// What can go wrong, in words for the person at the page.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error(
        "This invitation cannot reach the device over the internet. Turn on transfers over the internet on it and show a new code."
    )]
    NoInternetAddress,
    #[error("The device could not be reached: {0}")]
    Unreachable(String),
    #[error("The connection broke: {0}")]
    Io(#[from] std::io::Error),
    #[error("The device answered oddly: {0}")]
    Protocol(String),
}

/// A new key for this browser: its device ID. The page keeps it between
/// visits, so a device that trusted it knows it again.
pub fn new_secret() -> [u8; 32] {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("the browser's random numbers");
    seed
}

/// The device ID a browser's key gives it.
pub fn peer_id_of(secret: &[u8; 32]) -> PeerId {
    PeerId::from_ed25519_key(SecretKey::from_bytes(secret).public().as_bytes())
}

/// A session with a device, on one Iroh stream.
pub struct Session {
    /// The device that answered (its key is the invitation's).
    pub peer_id: PeerId,
    /// The 6-digit number both screens show (FR-023).
    pub sas: String,
    stream: tokio::io::Join<RecvStream, SendStream>,
    // The endpoint and connection live as long as the session.
    _conn: Connection,
    _endpoint: Endpoint,
    token: [u8; 16],
}

/// Reaches the device of `invitation` through its home relay, as the
/// browser with key `secret`.
pub async fn connect(secret: &[u8; 32], invitation: &Invitation) -> Result<Session, WebError> {
    connect_with(secret, invitation, false).await
}

/// [`connect`], trusting a local relay's self-signed certificate (tests).
#[cfg(feature = "test-relay")]
pub async fn connect_insecure(
    secret: &[u8; 32],
    invitation: &Invitation,
) -> Result<Session, WebError> {
    connect_with(secret, invitation, true).await
}

async fn connect_with(
    secret: &[u8; 32],
    invitation: &Invitation,
    insecure: bool,
) -> Result<Session, WebError> {
    let remote = invitation
        .remote
        .as_ref()
        .ok_or(WebError::NoInternetAddress)?;
    let relay: RelayUrl = remote
        .relay
        .as_deref()
        .ok_or(WebError::NoInternetAddress)?
        .parse()
        .map_err(|_| WebError::NoInternetAddress)?;
    let id = EndpointId::from_bytes(&remote.key).map_err(|_| WebError::NoInternetAddress)?;
    let builder = Endpoint::builder(presets::Minimal);
    #[cfg(feature = "test-relay")]
    let builder = if insecure {
        builder.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify())
    } else {
        builder
    };
    #[cfg(not(feature = "test-relay"))]
    let _ = insecure;
    let endpoint = builder
        .secret_key(SecretKey::from_bytes(secret))
        .relay_mode(RelayMode::custom([relay.clone()]))
        .bind()
        .await
        .map_err(|e| WebError::Unreachable(e.to_string()))?;
    let addr = EndpointAddr::new(id).with_relay_url(relay);
    let conn = endpoint
        .connect(addr, WEB_ALPN)
        .await
        .map_err(|e| WebError::Unreachable(e.to_string()))?;
    let peer_id = PeerId::from_ed25519_key(conn.remote_id().as_bytes());
    if peer_id != invitation.peer_id {
        return Err(WebError::Protocol("another device answered".into()));
    }
    let mut material = [0u8; 32];
    conn.export_keying_material(&mut material, SAS_LABEL, b"")
        .map_err(|e| WebError::Protocol(format!("{e:?}")))?;
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, BINDING_LABEL, b"")
        .map_err(|e| WebError::Protocol(format!("{e:?}")))?;
    let (send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| WebError::Unreachable(e.to_string()))?;
    Ok(Session {
        peer_id,
        sas: sas_digits(&material),
        stream: tokio::io::join(recv, send),
        _conn: conn,
        _endpoint: endpoint,
        token: invitation.token,
    })
}

/// A file's bytes, shared rather than copied: the picker's own (a page
/// holds each picked file once, up to 512 MiB of it).
pub type Bytes = std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>;

/// A file the page holds, to send.
#[derive(Clone)]
pub struct OutFile {
    pub name: String,
    pub data: Bytes,
    /// Modification time, Unix seconds, when the browser said.
    pub mtime: Option<u64>,
}

impl OutFile {
    pub fn new(
        name: impl Into<String>,
        data: impl AsRef<[u8]> + Send + Sync + 'static,
        mtime: Option<u64>,
    ) -> OutFile {
        OutFile {
            name: name.into(),
            data: std::sync::Arc::new(data),
            mtime,
        }
    }

    /// Its bytes.
    pub fn bytes(&self) -> &[u8] {
        (*self.data).as_ref()
    }
}

impl std::fmt::Debug for OutFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutFile")
            .field("name", &self.name)
            .field("len", &self.bytes().len())
            .field("mtime", &self.mtime)
            .finish()
    }
}

/// How a sending ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Every file was asked for and answered; `failed` of them failed.
    Completed { files: u64, failed: u64 },
    /// The device said no, or does not know the invitation.
    Declined(RejectReason),
    /// The device cancelled or paused (a browser cannot resume).
    Stopped,
}

impl Session {
    /// Offers `files` as `device_name` (proving the invitation) and sends
    /// what the device asks for; `progress` hears the bytes sent so far.
    pub async fn send_files(
        &mut self,
        device_name: &str,
        files: &[OutFile],
        progress: impl FnMut(u64),
    ) -> Result<Sent, WebError> {
        let token = self.token;
        let sent = send_files(&mut self.stream, device_name, token, files, progress).await;
        self.close().await;
        sent
    }

    /// Ends the session: the stream finished, the connection closed and the
    /// endpoint stopped once its last packets went out (dropping them
    /// would cut off what is still on its way).
    async fn close(&mut self) {
        let _ = self.stream.shutdown().await;
        self._conn.close(0u32.into(), b"done");
        self._endpoint.close().await;
    }
}

/// The session protocol of a sender, on any stream: Hello with the
/// invitation's token, the offer and its manifest, then each file the
/// receiver wants, in chunks with their BLAKE3 hashes, and the whole
/// file's.
pub async fn send_files<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    device_name: &str,
    token: [u8; 16],
    files: &[OutFile],
    mut progress: impl FnMut(u64),
) -> Result<Sent, WebError> {
    let ours = Hello::new(device_name, "web", Some(Pairing::Token(token)));
    send(s, &Message::Hello(ours.clone())).await?;
    match read_msg(s).await? {
        Message::Hello(theirs) => {
            if ours.negotiate(&theirs).is_none() {
                return Ok(Sent::Declined(RejectReason::Incompatible));
            }
        }
        Message::Reject(reason) => return Ok(Sent::Declined(reason)),
        other => return Err(unexpected(&other)),
    }

    let entries = manifest(files);
    let total: u64 = files.iter().map(|f| f.bytes().len() as u64).sum();
    let offer = Offer {
        transfer_id: transfer_id(),
        entries: entries.len() as u64,
        files: entries.len() as u64,
        folders: 0,
        total_bytes: total,
        chunk_size: DEFAULT_CHUNK_SIZE,
        label: label(files),
        resume: false,
    };
    write_msg(s, &Message::Offer(offer)).await?;
    let mut pages = entries.chunks(MANIFEST_PAGE_ENTRIES).peekable();
    while let Some(page) = pages.next() {
        let last = pages.peek().is_none();
        write_msg(
            s,
            &Message::ManifestPage(ManifestPage {
                entries: page.to_vec(),
                last,
            }),
        )
        .await?;
    }
    s.flush().await?;

    // The person at the device decides.
    match read_msg(s).await? {
        Message::Accept => {}
        Message::Reject(reason) => return Ok(Sent::Declined(reason)),
        Message::Cancel(_) | Message::Pause => return Ok(Sent::Stopped),
        other => return Err(unexpected(&other)),
    }

    let chunk = DEFAULT_CHUNK_SIZE as usize;
    let (mut sent, mut done, mut failed) = (0u64, 0u64, 0u64);
    loop {
        match read_msg(s).await? {
            Message::Want { index, offset } => {
                let file = files
                    .get(index as usize)
                    .ok_or_else(|| WebError::Protocol(format!("no file {index}")))?;
                let data = file.bytes();
                let mut pos = (offset as usize).min(data.len());
                write_msg(
                    s,
                    &Message::FileStart {
                        index,
                        offset: pos as u64,
                    },
                )
                .await?;
                while pos < data.len() {
                    let end = (pos + chunk).min(data.len());
                    let part = &data[pos..end];
                    let header = ChunkHeader {
                        index,
                        offset: pos as u64,
                        len: part.len() as u32,
                        hash: chunk_hash(part),
                    };
                    write_msg(s, &Message::Chunk(header)).await?;
                    s.write_all(part).await?;
                    sent += part.len() as u64;
                    progress(sent);
                    pos = end;
                }
                let hash = *blake3::hash(data).as_bytes();
                send(s, &Message::FileEnd { index, hash }).await?;
            }
            Message::Skip { .. } => {}
            Message::FileResult { failure, .. } => {
                done += 1;
                if failure.is_some() {
                    failed += 1;
                }
            }
            Message::Complete => {
                let _ = s.shutdown().await;
                return Ok(Sent::Completed {
                    files: done,
                    failed,
                });
            }
            Message::Pause | Message::Cancel(_) | Message::OutOfSpace => return Ok(Sent::Stopped),
            other => return Err(unexpected(&other)),
        }
    }
}

/// The manifest of picked files: their names (no folders: a page picks
/// files), made safe for a path and unique.
fn manifest(files: &[OutFile]) -> Vec<WireEntry> {
    let mut seen: Vec<String> = Vec::new();
    files
        .iter()
        .map(|f| {
            let base: String = f
                .name
                .chars()
                .map(|c| {
                    if matches!(c, '/' | '\\') || c.is_control() {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let base = if base.trim().is_empty() || base == "." || base == ".." {
                "file".to_owned()
            } else {
                base
            };
            let mut name = base.clone();
            let mut n = 2;
            while seen.contains(&name) {
                name = match base.rsplit_once('.') {
                    Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
                    _ => format!("{base} ({n})"),
                };
                n += 1;
            }
            seen.push(name.clone());
            WireEntry {
                path: name,
                kind: EntryKind::File,
                size: f.bytes().len() as u64,
                mtime: f.mtime,
            }
        })
        .collect()
}

/// What the offer is called: the single file's name, or the first and how
/// many more.
fn label(files: &[OutFile]) -> String {
    match files {
        [] => String::new(),
        [one] => one.name.clone(),
        [first, rest @ ..] => format!("{} and {} more", first.name, rest.len()),
    }
}

fn transfer_id() -> TransferId {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).expect("the browser's random numbers");
    id
}

fn unexpected(msg: &Message) -> WebError {
    WebError::Protocol(format!("unexpected {}", msg.name()))
}

async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, msg: &Message) -> Result<(), WebError> {
    let frame = msg
        .encode_frame()
        .map_err(|e| WebError::Protocol(e.to_string()))?;
    w.write_all(&frame).await?;
    Ok(())
}

async fn send<W: AsyncWrite + Unpin>(w: &mut W, msg: &Message) -> Result<(), WebError> {
    write_msg(w, msg).await?;
    w.flush().await?;
    Ok(())
}

async fn read_msg<R: AsyncRead + Unpin>(r: &mut R) -> Result<Message, WebError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = Message::check_frame_len(u32::from_be_bytes(len))
        .map_err(|e| WebError::Protocol(e.to_string()))?;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    Message::decode(&body).map_err(|e| WebError::Protocol(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> OutFile {
        OutFile::new(name, vec![1u8, 2, 3], None)
    }

    /// Picked files' names become safe, unique manifest paths.
    #[test]
    fn names_are_safe_and_unique() {
        let entries = manifest(&[
            file("photo.jpg"),
            file("photo.jpg"),
            file("../etc/passwd"),
            file(".."),
            file("notes"),
            file("notes"),
        ]);
        let paths: Vec<_> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "photo.jpg",
                "photo (2).jpg",
                ".._etc_passwd",
                "file",
                "notes",
                "notes (2)"
            ]
        );
        assert!(
            entries
                .iter()
                .all(|e| e.size == 3 && e.kind == EntryKind::File)
        );
        assert_eq!(label(&[file("a.txt")]), "a.txt");
        assert_eq!(
            label(&[file("a.txt"), file("b"), file("c")]),
            "a.txt and 2 more"
        );
    }

    /// A browser's key is its device ID, as a device's Iroh key is.
    #[test]
    fn a_browser_key_is_its_device_id() {
        let secret = new_secret();
        assert_eq!(peer_id_of(&secret), peer_id_of(&secret));
        assert_ne!(peer_id_of(&secret), peer_id_of(&new_secret()));
    }
}
