//! One transfer session over an established, authenticated stream.
//!
//! [`run_sender`] and [`run_receiver`] implement steps 4–6 of the protocol
//! (see [`dexdrop_core::protocol`]): bounded, pipelined file requests, chunked
//! streaming with per-chunk and whole-file BLAKE3 verification, temporary
//! files with atomic commit, and a journal that lets the next session resume
//! from the last verified chunk.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use dexdrop_core::{
    journal::{FileProgress, FileState, JournalWriter, ReceiveJournal, RecordDir, partial_path},
    manifest::Manifest,
    naming::{self, ConflictPolicy},
    pathsafe, preview,
    protocol::{
        self, CancelReason, ChunkHeader, EntryKind, FileFailure, MANIFEST_PAGE_ENTRIES,
        MAX_CHUNK_SIZE, MAX_ENTRIES, MIN_CHUNK_SIZE, ManifestPage, Message, Offer, Preview,
        RejectReason, WireEntry,
    },
};
use tokio::{
    fs::OpenOptions,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{Semaphore, mpsc, watch},
};

use crate::wire::{self, WireError};

/// What the user asked a running session to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Run,
    Pause,
    Cancel,
}

/// Live counters of a session, read by the engine a few times a second.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub bytes_done: u64,
    pub files_done: u64,
    pub files_failed: u64,
    pub files_skipped: u64,
    pub current: Option<String>,
    /// The first few failures, for the user.
    pub failures: Vec<(String, FileFailure)>,
}

impl Live {
    fn fail(&mut self, path: &str, failure: FileFailure) {
        self.files_failed += 1;
        if self.failures.len() < 20 {
            self.failures.push((path.to_owned(), failure));
        }
    }
}

/// Shared live counters.
pub type LiveCell = Arc<Mutex<Live>>;

/// How a session ended without an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    Completed,
    Paused {
        by_peer: bool,
    },
    Cancelled {
        by_peer: bool,
    },
    Rejected(RejectReason),
    /// The receiver ran out of storage space; resumable once it has room.
    OutOfSpace {
        by_peer: bool,
    },
}

/// Why a session failed.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error("the other device broke the protocol: {0}")]
    Protocol(String),
    #[error("the other device is not the one expected")]
    WrongPeer,
    #[error("the destination ran out of space")]
    NoSpace,
    #[error("could not write the destination: {0}")]
    Disk(std::io::Error),
}

impl SessionError {
    /// Whether retrying (reconnecting and resuming) can help.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            SessionError::Wire(WireError::Io(_) | WireError::Closed | WireError::Timeout)
        )
    }
}

fn protocol_err(what: impl Into<String>) -> SessionError {
    SessionError::Protocol(what.into())
}

fn lock(live: &LiveCell) -> std::sync::MutexGuard<'_, Live> {
    live.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- offers

/// Sends the offer and the manifest, in pages.
pub async fn send_offer<W: AsyncWrite + Unpin>(
    w: &mut W,
    offer: &Offer,
    entries: &[WireEntry],
) -> Result<(), SessionError> {
    wire::write_msg(w, &Message::Offer(offer.clone())).await?;
    let mut pages = entries.chunks(MANIFEST_PAGE_ENTRIES).peekable();
    if pages.peek().is_none() {
        wire::write_msg(
            w,
            &Message::ManifestPage(ManifestPage {
                entries: Vec::new(),
                last: true,
            }),
        )
        .await?;
    }
    while let Some(page) = pages.next() {
        let last = pages.peek().is_none();
        wire::write_msg(
            w,
            &Message::ManifestPage(ManifestPage {
                entries: page.to_vec(),
                last,
            }),
        )
        .await?;
    }
    w.flush().await.map_err(WireError::from)?;
    Ok(())
}

/// A validated offer: its manifest and every path's safe components.
#[derive(Clone, Debug)]
pub struct ReceivedOffer {
    pub offer: Offer,
    pub entries: Arc<Vec<WireEntry>>,
    pub components: Arc<Vec<Vec<String>>>,
    /// The pictures that followed the manifest ([`read_previews`]).
    pub previews: Vec<Preview>,
}

/// Sends the pictures that follow the manifest (a sender speaking
/// [`protocol::PREVIEWS_FROM`] to a receiver that does too).
pub async fn send_previews<W: AsyncWrite + Unpin>(
    w: &mut W,
    previews: &[Preview],
) -> Result<(), SessionError> {
    wire::send(w, &Message::Previews(previews.to_vec())).await?;
    Ok(())
}

/// Reads the pictures that follow the manifest; more than
/// [`preview::MAX_COUNT`], or one too large, are an invalid offer.
pub async fn read_previews<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Result<Vec<Preview>, RejectReason>, SessionError> {
    match wire::read_msg_within(r, Duration::from_secs(30)).await? {
        Message::Previews(previews) => {
            if previews.len() > preview::MAX_COUNT
                || previews.iter().any(|p| p.jpeg.len() > preview::MAX_BYTES)
            {
                return Ok(Err(RejectReason::InvalidManifest));
            }
            Ok(Ok(previews))
        }
        Message::Cancel(_) => Err(SessionError::Wire(WireError::Closed)),
        other => Err(protocol_err(format!(
            "expected Previews, got {}",
            other.name()
        ))),
    }
}

/// Reads and validates an offer and its manifest (FR-045, FR-057).
pub async fn read_offer<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Result<ReceivedOffer, RejectReason>, SessionError> {
    let first = wire::read_msg_within(r, Duration::from_secs(30)).await?;
    read_offer_from(r, first).await
}

/// [`read_offer`] once its first message (`first`) was read: the receiver
/// reads it to tell an offer from a clipboard item (ADR-024).
pub async fn read_offer_from<R: AsyncRead + Unpin>(
    r: &mut R,
    first: Message,
) -> Result<Result<ReceivedOffer, RejectReason>, SessionError> {
    // The whole offer must arrive in time, not just each frame: a peer
    // trickling pages cannot hold a connection (and memory) open.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let limit = Duration::from_secs(30);
    let offer = match first {
        Message::Offer(offer) => offer,
        Message::Cancel(_) => return Err(SessionError::Wire(WireError::Closed)),
        other => {
            return Err(protocol_err(format!(
                "expected Offer, got {}",
                other.name()
            )));
        }
    };
    if offer.entries > MAX_ENTRIES || !(MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&offer.chunk_size)
    {
        return Ok(Err(RejectReason::InvalidManifest));
    }
    if offer.label.len() > protocol::MAX_LABEL_BYTES {
        return Ok(Err(RejectReason::InvalidManifest));
    }
    let mut entries = Vec::with_capacity(offer.entries.min(4096) as usize);
    let mut manifest_bytes = 0usize;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return Err(WireError::Timeout.into());
        }
        match wire::read_msg_within(r, left.min(limit)).await? {
            Message::ManifestPage(page) => {
                if entries.len() as u64 + page.entries.len() as u64 > offer.entries
                    || (page.entries.is_empty() && !page.last)
                {
                    return Ok(Err(RejectReason::InvalidManifest));
                }
                // Checked page by page, before anything is kept.
                for entry in &page.entries {
                    if entry.path.len() > protocol::MAX_PATH_BYTES {
                        return Ok(Err(RejectReason::InvalidManifest));
                    }
                    manifest_bytes += entry.path.len() + 32;
                }
                if manifest_bytes > protocol::MAX_MANIFEST_BYTES {
                    return Ok(Err(RejectReason::InvalidManifest));
                }
                entries.extend(page.entries);
                if page.last {
                    break;
                }
            }
            other => {
                return Err(protocol_err(format!(
                    "expected ManifestPage, got {}",
                    other.name()
                )));
            }
        }
    }
    Ok(validate(offer, entries))
}

pub(crate) fn validate(
    offer: Offer,
    entries: Vec<WireEntry>,
) -> Result<ReceivedOffer, RejectReason> {
    if entries.len() as u64 != offer.entries || entries.is_empty() {
        return Err(RejectReason::InvalidManifest);
    }
    let mut files = 0u64;
    let mut folders = 0u64;
    let mut bytes = 0u64;
    let mut components = Vec::with_capacity(entries.len());
    for entry in &entries {
        let comps = pathsafe::sanitize(&entry.path).map_err(|_| RejectReason::InvalidManifest)?;
        match entry.kind {
            EntryKind::File => {
                files += 1;
                bytes = bytes
                    .checked_add(entry.size)
                    .ok_or(RejectReason::InvalidManifest)?;
            }
            EntryKind::Folder => {
                if entry.size != 0 {
                    return Err(RejectReason::InvalidManifest);
                }
                folders += 1;
            }
        }
        components.push(comps);
    }
    if files != offer.files || folders != offer.folders || bytes != offer.total_bytes {
        return Err(RejectReason::InvalidManifest);
    }
    Ok(ReceivedOffer {
        previews: Vec::new(),
        offer,
        entries: Arc::new(entries),
        components: Arc::new(components),
    })
}

/// The receiver's answer as the sender sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Accepted,
    Rejected(RejectReason),
    Cancelled,
}

/// Waits for the receiver to accept, while the user may still cancel.
pub async fn await_answer<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    control: &mut watch::Receiver<Control>,
) -> Result<Answer, SessionError> {
    let limit = Duration::from_secs(10 * 60);
    loop {
        tokio::select! {
            changed = control.changed() => {
                if changed.is_err() || *control.borrow() == Control::Cancel {
                    let _ = wire::send(stream, &Message::Cancel(CancelReason::User)).await;
                    return Ok(Answer::Cancelled);
                }
                // A pause while waiting changes nothing.
            }
            msg = wire::read_msg_within(stream, limit) => {
                return match msg? {
                    Message::Accept => Ok(Answer::Accepted),
                    Message::Reject(reason) => Ok(Answer::Rejected(reason)),
                    Message::Cancel(_) => Ok(Answer::Rejected(RejectReason::Declined)),
                    other => Err(protocol_err(format!("expected an answer, got {}", other.name()))),
                };
            }
        }
    }
}

// ---------------------------------------------------------------- sender

/// Streams the requested files until the receiver completes, or the user or
/// the peer pauses or cancels.
pub async fn run_sender<S>(
    stream: S,
    manifest: Arc<Manifest>,
    chunk_size: u32,
    live: LiveCell,
    mut control: watch::Receiver<Control>,
    max_rate: Option<u64>,
) -> Result<SessionEnd, SessionError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut pacer = Pacer::new(max_rate);
    // Every session counts from zero: the receiver reports again what an
    // earlier session already saved (as skipped "already received").
    *lock(&live) = Live::default();
    let (rd, mut wr) = tokio::io::split(stream);
    // Bounded: a receiver that floods messages is slowed down by TCP rather
    // than growing this side's memory. A legitimate one has at most a few
    // dozen requests and results in flight.
    let (tx, mut rx) = mpsc::channel::<Result<Message, WireError>>(1024);
    let peer_stopped = Arc::new(Stop::default());
    let reader = {
        let peer_stopped = peer_stopped.clone();
        tokio::spawn(async move {
            let mut rd = BufReader::new(rd);
            loop {
                match wire::read_msg(&mut rd).await {
                    Ok(msg) => {
                        let stop = matches!(
                            msg,
                            Message::Complete
                                | Message::Pause
                                | Message::Cancel(_)
                                | Message::OutOfSpace
                        );
                        if stop {
                            peer_stopped.set();
                        }
                        if tx.send(Ok(msg)).await.is_err() || stop {
                            break;
                        }
                    }
                    Err(err) => {
                        peer_stopped.set();
                        let _ = tx.send(Err(err)).await;
                        break;
                    }
                }
            }
        })
    };
    let reader = AbortOnDrop(reader);

    let mut counted: HashMap<u32, u64> = HashMap::new();
    // Per file: requested by the receiver, resolved (skipped or reported).
    // Each file is resolved at most once; anything else is a violation.
    let mut requested = vec![false; manifest.entries.len()];
    let mut resolved = vec![false; manifest.entries.len()];
    let mut probed = vec![false; manifest.entries.len()];
    loop {
        let next = tokio::select! {
            biased;
            changed = control.changed() => {
                let wanted = if changed.is_err() { Control::Cancel } else { *control.borrow() };
                match wanted {
                    Control::Run => continue,
                    Control::Pause => {
                        let _ = wire::send(&mut wr, &Message::Pause).await;
                        hang_up_when_peer_stops(wr, rx, reader);
                        return Ok(SessionEnd::Paused { by_peer: false });
                    }
                    Control::Cancel => {
                        let _ = wire::send(&mut wr, &Message::Cancel(CancelReason::User)).await;
                        hang_up_when_peer_stops(wr, rx, reader);
                        return Ok(SessionEnd::Cancelled { by_peer: false });
                    }
                }
            }
            next = rx.recv() => next,
        };
        let msg = match next {
            Some(Ok(msg)) => msg,
            Some(Err(err)) => return Err(err.into()),
            None => return Err(WireError::Closed.into()),
        };
        match msg {
            Message::Want { index, offset } => {
                let entry = manifest
                    .entries
                    .get(index as usize)
                    .ok_or_else(|| protocol_err("request for an unknown file"))?;
                if resolved[index as usize] {
                    return Err(protocol_err("request for a file already resolved"));
                }
                requested[index as usize] = true;
                // A file requested again (verification retry) restarts its count.
                if let Some(previous) = counted.remove(&index) {
                    let mut l = lock(&live);
                    l.bytes_done = l.bytes_done.saturating_sub(previous);
                }
                match stream_file(
                    &mut wr,
                    entry,
                    index,
                    offset,
                    chunk_size,
                    &live,
                    &control,
                    &peer_stopped,
                    &mut pacer,
                )
                .await
                {
                    Ok(sent) => {
                        counted.insert(index, sent);
                    }
                    Err(err) => {
                        // A peer that paused or cancelled stops reading; its
                        // message explains the failed write. The reader flags
                        // the stop before it queues that message, so wait
                        // briefly for it rather than only looking.
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                        while let Ok(Some(Ok(msg))) =
                            tokio::time::timeout_at(deadline, rx.recv()).await
                        {
                            match msg {
                                Message::Pause => return Ok(SessionEnd::Paused { by_peer: true }),
                                Message::OutOfSpace => {
                                    return Ok(SessionEnd::OutOfSpace { by_peer: true });
                                }
                                Message::Cancel(_) => {
                                    return Ok(SessionEnd::Cancelled { by_peer: true });
                                }
                                _ => {}
                            }
                        }
                        return Err(err);
                    }
                }
            }
            Message::Probe { index } => {
                let i = index as usize;
                let entry = manifest
                    .entries
                    .get(i)
                    .ok_or_else(|| protocol_err("probe of an unknown file"))?;
                // At most once per file, and only before it is requested:
                // a receiver cannot make this side hash a file again and again.
                if entry.wire.kind != EntryKind::File
                    || requested[i]
                    || resolved[i]
                    || std::mem::replace(&mut probed[i], true)
                {
                    return Err(protocol_err("a probe out of place"));
                }
                let hash = match entry.source.clone() {
                    Some(source) => {
                        let expected = entry.wire.clone();
                        tokio::task::spawn_blocking(move || source_hash(&source, &expected))
                            .await
                            .ok()
                            .flatten()
                    }
                    None => None,
                };
                wire::write_msg(&mut wr, &Message::FileHash { index, hash }).await?;
            }
            Message::Skip {
                index,
                already_received,
            } => {
                let entry = manifest
                    .entries
                    .get(index as usize)
                    .ok_or_else(|| protocol_err("skip of an unknown file"))?;
                if entry.wire.kind != EntryKind::File
                    || requested[index as usize]
                    || std::mem::replace(&mut resolved[index as usize], true)
                {
                    return Err(protocol_err("a skip out of place"));
                }
                let mut l = lock(&live);
                l.bytes_done += entry.wire.size;
                if already_received {
                    l.files_done += 1;
                } else {
                    l.files_skipped += 1;
                }
            }
            Message::FileResult { index, failure } => {
                let i = index as usize;
                if i >= manifest.entries.len()
                    || !requested[i]
                    || std::mem::replace(&mut resolved[i], true)
                {
                    return Err(protocol_err("a result for a file not sent"));
                }
                let path = manifest.entries[i].wire.path.clone();
                let mut l = lock(&live);
                match failure {
                    None => l.files_done += 1,
                    Some(failure) => l.fail(&path, failure),
                }
            }
            Message::Complete => {
                let _ = wr.shutdown().await;
                return Ok(SessionEnd::Completed);
            }
            Message::Pause => return Ok(SessionEnd::Paused { by_peer: true }),
            Message::OutOfSpace => return Ok(SessionEnd::OutOfSpace { by_peer: true }),
            Message::Cancel(_) => return Ok(SessionEnd::Cancelled { by_peer: true }),
            other => return Err(protocol_err(format!("unexpected {}", other.name()))),
        }
        // Nothing more asked for yet: push out what is written before
        // waiting. TLS can hold written bytes when the socket is full (small
        // send buffers, a slow receiver); unflushed, a small file's last
        // bytes waited there while both sides waited for each other.
        if rx.is_empty() {
            wr.flush().await.map_err(WireError::from)?;
        }
    }
}

/// Sends one file from `offset`; returns the bytes counted as done.
#[allow(clippy::too_many_arguments)]
async fn stream_file<W: AsyncWrite + Unpin>(
    wr: &mut W,
    entry: &dexdrop_core::manifest::SourceEntry,
    index: u32,
    offset: u64,
    chunk_size: u32,
    live: &LiveCell,
    control: &watch::Receiver<Control>,
    peer_stopped: &Stop,
    pacer: &mut Pacer,
) -> Result<u64, SessionError> {
    let (Some(source), EntryKind::File) = (&entry.source, entry.wire.kind) else {
        return Err(protocol_err("request for a folder"));
    };
    let size = entry.wire.size;
    let chunk = u64::from(chunk_size);
    if offset > size || (!offset.is_multiple_of(chunk) && offset != size) {
        return Err(protocol_err("request from an invalid offset"));
    }
    // The receiver does not answer a FileError with a FileResult, so the
    // sender counts its own source failures here.
    let fail = |failure| {
        lock(live).fail(&entry.wire.path, failure);
        Message::FileError { index, failure }
    };

    // A file that fits in one chunk is read in a single blocking call:
    // per-operation thread hand-offs, not the disk, bound small files.
    if offset == 0 && size <= chunk {
        let source = source.clone();
        let expected = entry.wire.clone();
        let read = tokio::task::spawn_blocking(move || read_small(&source, &expected))
            .await
            .unwrap_or(Err(FileFailure::SourceUnreadable));
        let data = match read {
            Ok(data) => data,
            Err(failure) => {
                wire::send(wr, &fail(failure)).await?;
                return Ok(0);
            }
        };
        wire::write_msg(wr, &Message::FileStart { index, offset: 0 }).await?;
        lock(live).current = Some(entry.wire.path.clone());
        if !data.is_empty() {
            let header = ChunkHeader {
                index,
                offset: 0,
                len: data.len() as u32,
                hash: protocol::chunk_hash(&data),
            };
            wire::write_msg(wr, &Message::Chunk(header)).await?;
            wr.write_all(&data).await.map_err(WireError::from)?;
            lock(live).bytes_done += data.len() as u64;
            pacer.pace(data.len() as u64).await;
        }
        wire::write_msg(
            wr,
            &Message::FileEnd {
                index,
                hash: *blake3::hash(&data).as_bytes(),
            },
        )
        .await?;
        return Ok(data.len() as u64);
    }

    // A file, or a referenced item read where it is (a photo in the
    // library, a document of a provider): dexdrop_core::source.
    let opened = {
        let source = source.clone();
        tokio::task::spawn_blocking(move || dexdrop_core::source::open(&source)).await
    };
    let file = match opened {
        Ok(Ok(file)) => file,
        _ => {
            wire::send(wr, &fail(FileFailure::SourceChanged)).await?;
            return Ok(0);
        }
    };
    if !unchanged(file.stat(), &entry.wire) {
        wire::send(wr, &fail(FileFailure::SourceChanged)).await?;
        return Ok(0);
    }

    // Disk, hashing and the network overlap: a reader thread reads and
    // hashes the next chunks while this task encrypts and sends the last
    // one (they took turns before, using about one core of four). At most
    // READ_AHEAD chunks wait, so memory stays bounded.
    let (chunks, mut ready) = mpsc::channel::<ReadChunk>(READ_AHEAD);
    let reader = {
        let entry = entry.clone();
        tokio::task::spawn_blocking(move || read_chunks(file, &entry, offset, chunk, &chunks))
    };

    wire::write_msg(wr, &Message::FileStart { index, offset }).await?;
    {
        let mut l = lock(live);
        l.current = Some(entry.wire.path.clone());
        l.bytes_done += offset;
    }
    let mut counted = offset;
    let mut pos = offset;
    let mut watch_control = control.clone();
    while pos < size {
        if peer_stopped.is_set() || *control.borrow() != Control::Run {
            // The main loop sends Pause/Cancel or reads the peer's. The
            // reader stops when it finds no one taking its chunks.
            return Ok(counted);
        }
        let Some(ReadChunk::Data { data, hash }) = ready.recv().await else {
            wire::send(wr, &fail(FileFailure::SourceChanged)).await?;
            return Ok(counted);
        };
        let n = data.len();
        let header = ChunkHeader {
            index,
            offset: pos,
            len: n as u32,
            hash,
        };
        // A write blocks while the receiver does not read: give up when
        // nothing moves for a minute, slice by slice (a slow link, a relay,
        // a rate limit still moves; a whole chunk in a minute would need
        // 70 KB/s). When the user pauses or cancels, the chunk being
        // written is finished first: the Pause or Cancel that follows must
        // start on a message boundary, or the receiver reads it as chunk
        // data and fails instead of pausing.
        let mut write = std::pin::pin!(async {
            stalled(wire::write_msg(wr, &Message::Chunk(header))).await??;
            for slice in data.chunks(WRITE_SLICE) {
                stalled(wr.write_all(slice))
                    .await?
                    .map_err(WireError::from)?;
            }
            Ok::<(), WireError>(())
        });
        let stop_after = tokio::select! {
            written = &mut write => {
                written?;
                false
            }
            _ = peer_stopped.wait() => return Ok(counted),
            _ = watch_control.changed() => {
                tokio::select! {
                    written = &mut write => written?,
                    _ = peer_stopped.wait() => return Ok(counted),
                }
                true
            }
        };
        pos += n as u64;
        counted += n as u64;
        lock(live).bytes_done += n as u64;
        if stop_after {
            return Ok(counted);
        }
        pacer.pace(n as u64).await;
    }
    // The reader's last word: the whole-file hash, once it saw the file
    // unchanged to its end.
    let whole = match ready.recv().await {
        Some(ReadChunk::End(hash)) => hash,
        _ => {
            wire::send(wr, &fail(FileFailure::SourceChanged)).await?;
            return Ok(counted);
        }
    };
    drop(reader);
    wire::send(wr, &Message::FileEnd { index, hash: whole }).await?;
    Ok(counted)
}

/// Chunks read ahead of the network, per file being sent.
const READ_AHEAD: usize = 2;

/// What the reader thread hands the sending task.
enum ReadChunk {
    /// The next chunk and its BLAKE3.
    Data { data: Vec<u8>, hash: [u8; 32] },
    /// The file's whole BLAKE3 (the prefix the receiver had included),
    /// after its last chunk, the file unchanged.
    End([u8; 32]),
}

/// The reader thread: hashes the prefix the receiver already has, then
/// reads, hashes and hands over each chunk from `offset`, and finally the
/// whole-file hash. Stops quietly when the sender stops taking chunks; a
/// read error or a changed file ends the channel without `End`.
fn read_chunks(
    mut file: Box<dyn dexdrop_core::asset::SourceReader>,
    entry: &dexdrop_core::manifest::SourceEntry,
    offset: u64,
    chunk: u64,
    out: &mpsc::Sender<ReadChunk>,
) {
    use std::io::Read;
    let size = entry.wire.size;
    let mut whole = blake3::Hasher::new();
    let mut pos = 0u64;
    let mut prefix = vec![0u8; chunk.min(offset.max(1)) as usize];
    while pos < offset {
        let n = chunk.min(offset - pos) as usize;
        if file.read_exact(&mut prefix[..n]).is_err() {
            return;
        }
        whole.update(&prefix[..n]);
        pos += n as u64;
    }
    drop(prefix);
    while pos < size {
        let n = chunk.min(size - pos) as usize;
        let mut data = vec![0u8; n];
        if file.read_exact(&mut data).is_err() {
            return;
        }
        whole.update(&data);
        let hash = protocol::chunk_hash(&data);
        if out.blocking_send(ReadChunk::Data { data, hash }).is_err() {
            return;
        }
        pos += n as u64;
    }
    if unchanged(file.stat(), &entry.wire) {
        let _ = out.blocking_send(ReadChunk::End(*whole.finalize().as_bytes()));
    }
}

/// An optional cap on the sending rate (bytes per second).
struct Pacer {
    max: Option<u64>,
    start: Instant,
    sent: u64,
}

impl Pacer {
    fn new(max: Option<u64>) -> Self {
        Self {
            max: max.filter(|m| *m > 0),
            start: Instant::now(),
            sent: 0,
        }
    }

    async fn pace(&mut self, n: u64) {
        let Some(max) = self.max else { return };
        self.sent += n;
        let due = Duration::from_secs_f64(self.sent as f64 / max as f64);
        let elapsed = self.start.elapsed();
        if due > elapsed {
            tokio::time::sleep(due - elapsed).await;
        }
    }
}

/// How long a write may make no progress before the session is considered
/// lost (each slice of a chunk has it anew).
const WRITE_STALL: Duration = Duration::from_secs(60);

/// How long the receiver waits for the sender's next message. Long: a
/// sender may legitimately say nothing for minutes (re-reading what was
/// already sent to resume a large file, fetching an iCloud original); a
/// link that died is noticed sooner by TCP keepalive (`tls::tcp_link`) or
/// QUIC's own idle timeout, and a sender that went away by its closing.
const RECEIVE_SILENCE: Duration = Duration::from_secs(600);

/// A chunk is written this much at a time, each with [`WRITE_STALL`].
const WRITE_SLICE: usize = 256 * 1024;

/// Reads a chunk's body into `buf`, slice by slice, each within
/// [`WRITE_STALL`]: a link that died in the middle of a chunk ends the
/// session within a minute (sooner with TCP keepalive) instead of leaving
/// the read waiting forever, which also kept a reconnecting sender from
/// taking over (`Engine::offer_arrived`).
async fn read_body<R: AsyncRead + Unpin>(rd: &mut R, buf: &mut [u8]) -> Result<(), WireError> {
    for slice in buf.chunks_mut(WRITE_SLICE) {
        stalled(rd.read_exact(slice))
            .await?
            .map_err(WireError::from)?;
    }
    Ok(())
}

/// `write` within [`WRITE_STALL`], or [`WireError::Timeout`].
async fn stalled<T>(write: impl std::future::Future<Output = T>) -> Result<T, WireError> {
    tokio::time::timeout(WRITE_STALL, write)
        .await
        .map_err(|_| WireError::Timeout)
}

/// Set once the peer paused, cancelled, completed or went away.
#[derive(Default)]
struct Stop {
    flag: AtomicBool,
    notify: tokio::sync::Notify,
}

impl Stop {
    fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    async fn wait(&self) {
        if !self.is_set() {
            self.notify.notified().await;
        }
    }
}

/// Reads a small source whole, checking it still matches the manifest.
fn read_small(source: &Path, expected: &WireEntry) -> Result<Vec<u8>, FileFailure> {
    use std::io::Read;
    let mut file = dexdrop_core::source::open(source).map_err(|_| FileFailure::SourceChanged)?;
    if !unchanged(file.stat(), expected) {
        return Err(FileFailure::SourceChanged);
    }
    let mut data = Vec::with_capacity(expected.size as usize);
    (&mut file)
        .take(expected.size + 1)
        .read_to_end(&mut data)
        .map_err(|_| FileFailure::SourceUnreadable)?;
    if data.len() as u64 != expected.size || !unchanged(file.stat(), expected) {
        return Err(FileFailure::SourceChanged);
    }
    Ok(data)
}

/// The BLAKE3 hash of a source, if it still is as offered.
fn source_hash(source: &Path, expected: &WireEntry) -> Option<[u8; 32]> {
    let mut file = dexdrop_core::source::open(source).ok()?;
    if !unchanged(file.stat(), expected) {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(&mut file).ok()?;
    unchanged(file.stat(), expected).then_some(*hasher.finalize().as_bytes())
}

/// The BLAKE3 hash of an open file's content.
fn file_hash(file: &std::fs::File) -> Option<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(file).ok()?;
    Some(*hasher.finalize().as_bytes())
}

/// The hash of a file already at the destination, if it is a regular file
/// of `size` bytes (not a link).
fn existing_hash(path: &Path, size: u64) -> Option<[u8; 32]> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() != size {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let hash = file_hash(&file)?;
    (file.metadata().ok()?.len() == size).then_some(hash)
}

/// Whether a source is still as the manifest offered it.
fn unchanged(now: std::io::Result<dexdrop_core::asset::Stat>, expected: &WireEntry) -> bool {
    now.is_ok_and(|s| !s.is_dir && s.len == expected.size && s.mtime == expected.mtime)
}

// ---------------------------------------------------------------- receiver

/// File requests outstanding at first, and the fewest: enough to hide a
/// local network's latency between files.
const MIN_OUTSTANDING: usize = 64;
/// The most file requests outstanding: a request is a few bytes and the
/// sender answers them one at a time, so this bounds what it queues.
const MAX_OUTSTANDING: usize = 512;

/// How many file requests keep the link busy (PRD "adaptive concurrency"):
/// the files the link carries while a request travels to the sender and its
/// file starts back, twice over, between [`MIN_OUTSTANDING`] and
/// [`MAX_OUTSTANDING`]. Many small files over a relay's round trip need
/// more than a local network's 64; large files need none beyond it.
pub(crate) fn window_for(rate: f64, latency: Duration, average_size: u64) -> usize {
    if !rate.is_finite() || rate <= 0.0 || average_size == 0 {
        return MIN_OUTSTANDING;
    }
    let in_flight = rate * latency.as_secs_f64() / average_size as f64;
    ((in_flight * 2.0).ceil() as usize).clamp(MIN_OUTSTANDING, MAX_OUTSTANDING)
}

/// The receiver's request window: it grows (never shrinks) to
/// [`window_for`] the rate and the shortest request-to-file latency seen.
struct Window {
    size: std::sync::atomic::AtomicUsize,
    /// When each outstanding request went out.
    sent: Mutex<HashMap<u32, Instant>>,
    /// The shortest time from a request to its file's start: the round trip
    /// plus the sender opening a file, without queueing.
    latency: Mutex<Option<Duration>>,
    started: Instant,
    average_size: u64,
}

impl Window {
    fn new(total_bytes: u64, files: u64) -> Window {
        Window {
            size: std::sync::atomic::AtomicUsize::new(MIN_OUTSTANDING),
            sent: Mutex::new(HashMap::new()),
            latency: Mutex::new(None),
            started: Instant::now(),
            average_size: total_bytes / files.max(1),
        }
    }

    fn sent(&self, index: u32) {
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(index, Instant::now());
    }

    fn file_started(&self, index: u32) {
        let Some(at) = self
            .sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&index)
        else {
            return;
        };
        let took = at.elapsed();
        let mut latency = self.latency.lock().unwrap_or_else(|e| e.into_inner());
        if latency.is_none_or(|l| took < l) {
            *latency = Some(took);
        }
    }

    /// Adds permits to `permits` when the link calls for more requests.
    fn grow(&self, permits: &Semaphore, bytes_done: u64) {
        self.grow_after(permits, bytes_done, self.started.elapsed());
    }

    /// [`Self::grow`], `elapsed` into the session.
    fn grow_after(&self, permits: &Semaphore, bytes_done: u64, elapsed: Duration) {
        let Some(latency) = *self.latency.lock().unwrap_or_else(|e| e.into_inner()) else {
            return;
        };
        if elapsed < Duration::from_millis(200) || bytes_done == 0 {
            return;
        }
        let target = window_for(
            bytes_done as f64 / elapsed.as_secs_f64(),
            latency,
            self.average_size,
        );
        let size = self.size.load(Ordering::SeqCst);
        if target > size
            && self
                .size
                .compare_exchange(size, target, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            permits.add_permits(target - size);
        }
    }
}
/// How often verified progress is flushed and journaled.
const JOURNAL_EVERY: Duration = Duration::from_secs(2);

/// Everything a receiving session needs.
pub struct ReceivePlan {
    pub offer: ReceivedOffer,
    pub journal: ReceiveJournal,
    pub records: RecordDir,
    /// Caps the receiving rate, in bytes per second (`None`: no cap). The
    /// sender slows down with it, through TCP's flow control.
    pub max_rate: Option<u64>,
}

#[derive(Clone, Debug)]
struct Planned {
    planned: PathBuf,
    temp: PathBuf,
    offset: u64,
    retried: bool,
}

struct Shared {
    requested: Mutex<HashMap<u32, Planned>>,
    /// Files whose sender hash was asked for, with this side's hash of the
    /// file already at the destination.
    probing: Mutex<HashMap<u32, (Planned, [u8; 32])>>,
    resolved: AtomicU64,
    total_files: u64,
    completed: AtomicBool,
    failed: Mutex<Option<String>>,
    permits: Semaphore,
    window: Window,
    writer: mpsc::UnboundedSender<Message>,
}

impl Shared {
    fn resolve_one(&self) {
        let n = self.resolved.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.total_files {
            self.complete();
        }
    }

    fn complete(&self) {
        if !self.completed.swap(true, Ordering::SeqCst) {
            let _ = self.writer.send(Message::Complete);
        }
    }

    fn requested(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Planned>> {
        self.requested.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn probing(&self) -> std::sync::MutexGuard<'_, HashMap<u32, (Planned, [u8; 32])>> {
        self.probing.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Maps the first component through the journal's top-level renames.
pub(crate) fn mapped(
    components: &[String],
    renames: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let mut out = components.to_vec();
    if let Some(first) = out.first_mut()
        && let Some(renamed) = renames.get(first)
    {
        *first = renamed.clone();
    }
    out
}

/// Chooses "keep both" names for top-level folders that already exist.
pub fn plan_renames(
    offer: &ReceivedOffer,
    destination: &Path,
) -> std::collections::BTreeMap<String, String> {
    let mut renames = std::collections::BTreeMap::new();
    // Names this transfer itself puts at the top level, and names already
    // chosen: a renamed folder must not merge into one of them.
    let mut taken: std::collections::HashSet<String> = offer
        .components
        .iter()
        .filter_map(|c| c.first().map(|n| n.to_lowercase()))
        .collect();
    for (entry, comps) in offer.entries.iter().zip(offer.components.iter()) {
        if entry.kind == EntryKind::Folder
            && comps.len() == 1
            && destination.join(&comps[0]).exists()
        {
            let name = &comps[0];
            let free = (1..)
                .map(|n| naming::numbered(name, n))
                .find(|candidate| {
                    !taken.contains(&candidate.to_lowercase())
                        && std::fs::symlink_metadata(destination.join(candidate)).is_err()
                })
                .expect("a free name");
            taken.insert(free.to_lowercase());
            renames.insert(name.clone(), free);
        }
    }
    renames
}

/// Bytes still needed, for the free-space check (FR-044).
pub fn bytes_needed(offer: &ReceivedOffer, journal: &ReceiveJournal) -> u64 {
    offer
        .offer
        .total_bytes
        .saturating_sub(journal.verified_bytes())
}

/// Receives the files of an accepted offer.
///
/// Returns how the session ended and the journal as it stands; the caller
/// removes the journal of a finished transfer.
pub async fn run_receiver<S>(
    stream: S,
    plan: ReceivePlan,
    live: LiveCell,
    mut control: watch::Receiver<Control>,
) -> (Result<SessionEnd, SessionError>, ReceiveJournal)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let ReceivePlan {
        offer,
        journal,
        records,
        max_rate,
    } = plan;
    let (rd, mut wr) = tokio::io::split(stream);
    let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = writer_rx.recv().await {
            if wire::write_msg(&mut wr, &msg).await.is_err() {
                return;
            }
            if writer_rx.is_empty() && wr.flush().await.is_err() {
                return;
            }
        }
        let _ = wr.flush().await;
        let _ = wr.shutdown().await;
    });

    let total_files = offer
        .entries
        .iter()
        .filter(|e| e.kind == EntryKind::File)
        .count() as u64;
    let shared = Arc::new(Shared {
        requested: Mutex::new(HashMap::new()),
        probing: Mutex::new(HashMap::new()),
        resolved: AtomicU64::new(0),
        total_files,
        completed: AtomicBool::new(false),
        failed: Mutex::new(None),
        permits: Semaphore::new(MIN_OUTSTANDING),
        window: Window::new(offer.offer.total_bytes, total_files),
        writer: writer_tx,
    });

    // Every session counts from zero; the planner counts again what an
    // earlier session saved.
    *lock(&live) = Live::default();
    let planner = tokio::spawn(plan_requests(
        offer.clone(),
        journal.clone(),
        shared.clone(),
        live.clone(),
    ));
    let _planner = AbortOnDrop(planner);

    let fin = Finisher {
        shared: shared.clone(),
        journal: Arc::new(Mutex::new(JournalWriter::new(records, journal))),
        live: live.clone(),
        entries: offer.entries.clone(),
        commits: Arc::new(Semaphore::new(COMMITS)),
        no_space: Arc::new(AtomicBool::new(false)),
    };
    let mut receiver = Receiver {
        offer: &offer,
        fin: fin.clone(),
        shared: &shared,
        live: &live,
        current: None,
        buf: Vec::new(),
        last_save: Instant::now(),
        pacer: Pacer::new(max_rate),
    };
    let mut result = receiver.read_loop(rd, &mut control).await;
    drop(receiver);
    // Let commits in flight finish before the journal is final.
    let _ = fin.commits.acquire_many(COMMITS as u32).await;
    if fin.no_space.load(Ordering::SeqCst) && !matches!(result, Ok(SessionEnd::Completed)) {
        result = Err(SessionError::NoSpace);
    }
    // Out of space: tell the sender to stop rather than reconnect again and
    // again, and keep everything verified for when there is room.
    if matches!(result, Err(SessionError::NoSpace)) {
        let _ = shared.writer.send(Message::OutOfSpace);
        result = Ok(SessionEnd::OutOfSpace { by_peer: false });
    }
    let journal = {
        let mut writer = fin.journal();
        let _ = writer.save();
        (**writer).clone()
    };
    drop(fin);
    // Let final messages (Complete, Pause, Cancel) reach the sender.
    drop(shared);
    drop(_planner);
    let mut writer = writer;
    if tokio::time::timeout(Duration::from_secs(5), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
    (result, journal)
}

async fn plan_requests(
    offer: ReceivedOffer,
    journal: ReceiveJournal,
    shared: Arc<Shared>,
    live: LiveCell,
) {
    let destination = journal.destination.clone();
    for (i, (entry, comps)) in offer
        .entries
        .iter()
        .zip(offer.components.iter())
        .enumerate()
    {
        let index = i as u32;
        let comps = mapped(comps, &journal.renames);
        let target = match pathsafe::resolve(&destination, &comps) {
            Ok(path) => path,
            Err(err) => {
                // The destination holds a symbolic link where this goes.
                *shared.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(err.to_string());
                let _ = shared.writer.send(Message::Cancel(CancelReason::Error));
                return;
            }
        };
        match entry.kind {
            EntryKind::Folder => {
                if let Err(err) = tokio::fs::create_dir_all(&target).await {
                    *shared.failed.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(err.to_string());
                    let _ = shared.writer.send(Message::Cancel(CancelReason::Error));
                    return;
                }
            }
            EntryKind::File => {
                let progress = journal.files.get(&index).cloned().unwrap_or_default();
                match progress.state {
                    FileState::Done => {
                        let _ = shared.writer.send(Message::Skip {
                            index,
                            already_received: true,
                        });
                        let mut l = lock(&live);
                        l.bytes_done += entry.size;
                        l.files_done += 1;
                        drop(l);
                        shared.resolve_one();
                        continue;
                    }
                    FileState::Skipped => {
                        let _ = shared.writer.send(Message::Skip {
                            index,
                            already_received: false,
                        });
                        let mut l = lock(&live);
                        l.bytes_done += entry.size;
                        l.files_skipped += 1;
                        drop(l);
                        shared.resolve_one();
                        continue;
                    }
                    _ => {}
                }
                if journal.conflict == ConflictPolicy::Skip
                    && tokio::fs::symlink_metadata(&target).await.is_ok()
                {
                    let _ = shared.writer.send(Message::Skip {
                        index,
                        already_received: false,
                    });
                    let mut l = lock(&live);
                    l.bytes_done += entry.size;
                    l.files_skipped += 1;
                    drop(l);
                    shared.resolve_one();
                    continue;
                }
                let temp = progress
                    .temp
                    .clone()
                    .unwrap_or_else(|| partial_path(&target, &journal.transfer_id, index));
                let mut offset = 0;
                if progress.state == FileState::Partial
                    && let Ok(meta) = tokio::fs::metadata(&temp).await
                    && meta.len() >= progress.verified
                {
                    offset = progress.verified;
                }
                // A file of this name and size is already there: if it is
                // the same, there is nothing to send (FR-059).
                let existing = if offset == 0 {
                    let (path, size) = (target.clone(), entry.size);
                    tokio::task::spawn_blocking(move || existing_hash(&path, size))
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                let Ok(permit) = shared.permits.acquire().await else {
                    return;
                };
                permit.forget();
                let planned = Planned {
                    planned: target,
                    temp,
                    offset,
                    retried: false,
                };
                let msg = match existing {
                    Some(ours) => {
                        shared.probing().insert(index, (planned, ours));
                        Message::Probe { index }
                    }
                    None => {
                        shared.requested().insert(index, planned);
                        shared.window.sent(index);
                        Message::Want { index, offset }
                    }
                };
                if shared.writer.send(msg).is_err() {
                    return;
                }
            }
        }
    }
    if shared.total_files == 0 {
        shared.complete();
    }
}

/// Where a file's verified bytes go while it is received.
enum Sink {
    /// A temporary file on disk (large files, resumable), written by its
    /// own thread.
    Disk(DiskWriter),
    /// Memory, for a file that fits in one chunk: written, synced and
    /// committed in one blocking call when it ends.
    Memory(Vec<u8>),
    /// Nowhere: this one file cannot be written here (too large for the
    /// disk's format, a name too long, no permission, a file where a
    /// folder must go). Its chunks are read and dropped, it ends as not
    /// saved, and the transfer goes on with the next file instead of
    /// ending, which had the sender reconnect again and again.
    Discard,
}

/// Whether a write error ends the session (the disk is full: nothing more
/// fits) rather than only the file it hit.
fn ends_session(err: &std::io::Error) -> bool {
    is_no_space(err)
}

/// Chunks waiting for the disk writer, per file being received.
const WRITE_AHEAD: usize = 2;

/// What the receiving task asks of a file's writer thread.
enum WriteCmd {
    /// Verify `data` against its BLAKE3 and append it.
    Chunk { data: Vec<u8>, hash: [u8; 32] },
    /// Flush and sync what was appended; answers how far the file is
    /// verified and on disk (`None`: the sync failed).
    Sync(tokio::sync::oneshot::Sender<Option<u64>>),
    /// Sync and close; answers the whole-file hash and whether a chunk
    /// failed its hash.
    Finish(tokio::sync::oneshot::Sender<std::io::Result<([u8; 32], bool)>>),
}

/// A file being received, written by its own thread: the receiving task
/// reads the network while the writer verifies, hashes and writes, with at
/// most [`WRITE_AHEAD`] chunks between them. Buffers come back for reuse.
struct DiskWriter {
    commands: mpsc::Sender<WriteCmd>,
    /// Buffers the writer is done with.
    spare: Arc<Mutex<Vec<Vec<u8>>>>,
    /// The first write error, raised at the next chunk.
    failed: Arc<Mutex<Option<std::io::Error>>>,
}

impl DiskWriter {
    /// Starts the writer for `file`, positioned anywhere: it hashes the
    /// `prefix` bytes already there, then appends after them.
    fn start(file: std::fs::File, prefix: u64) -> Self {
        let (commands, mut incoming) = mpsc::channel::<WriteCmd>(WRITE_AHEAD);
        let spare = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let give_back = spare.clone();
        let failed = Arc::new(Mutex::new(None::<std::io::Error>));
        let failure = failed.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Seek, SeekFrom, Write};
            let mut file = file;
            let mut whole = blake3::Hasher::new();
            let mut corrupt = false;
            let mut error: Option<std::io::Error> = None;
            // Verified bytes appended: what a resume can keep, even after a
            // write fails (the disk filled up).
            let mut written = prefix;
            let hashed = (|| -> std::io::Result<()> {
                file.seek(SeekFrom::Start(0))?;
                let mut left = (&mut file).take(prefix);
                let mut buf = vec![0u8; 1024 * 1024];
                loop {
                    let n = left.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    whole.update(&buf[..n]);
                }
                file.seek(SeekFrom::Start(prefix))?;
                Ok(())
            })();
            if let Err(err) = hashed {
                error = Some(err);
            }
            while let Some(command) = incoming.blocking_recv() {
                match command {
                    WriteCmd::Chunk { data, hash } => {
                        if error.is_none() && !corrupt {
                            if protocol::chunk_hash(&data) != hash {
                                // Keep taking this file's chunks, write
                                // nothing more: it is requested again.
                                corrupt = true;
                            } else if let Err(err) = file.write_all(&data) {
                                *failure.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(std::io::Error::new(err.kind(), err.to_string()));
                                error = Some(err);
                            } else {
                                whole.update(&data);
                                written += data.len() as u64;
                            }
                        }
                        let mut pool = give_back.lock().unwrap_or_else(|e| e.into_inner());
                        if pool.len() < WRITE_AHEAD + 1 {
                            pool.push(data);
                        }
                    }
                    WriteCmd::Sync(answer) => {
                        let ok = file.flush().is_ok() && file.sync_data().is_ok();
                        let _ = answer.send(ok.then_some(written));
                    }
                    WriteCmd::Finish(answer) => {
                        let result = match error.take() {
                            Some(err) => Err(err),
                            None => file
                                .flush()
                                .and_then(|()| file.sync_all())
                                .map(|()| (*whole.finalize().as_bytes(), corrupt)),
                        };
                        // Closed before answering: the receiver renames or
                        // links the file next, which Windows refuses or
                        // defers while a handle is open.
                        drop(file);
                        let _ = answer.send(result);
                        return;
                    }
                }
            }
        });
        Self {
            commands,
            spare,
            failed,
        }
    }

    /// A buffer for the next chunk: one the writer is done with, or new.
    fn buffer(&self, capacity: usize) -> Vec<u8> {
        let mut buf = self
            .spare
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .unwrap_or_else(|| Vec::with_capacity(capacity));
        buf.clear();
        buf
    }

    /// Hands a chunk to the writer; waits while it is [`WRITE_AHEAD`]
    /// behind. Fails with the writer's first error.
    async fn write(&self, data: Vec<u8>, hash: [u8; 32]) -> Result<(), SessionError> {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(err) = failed {
            return Err(if is_no_space(&err) {
                SessionError::NoSpace
            } else {
                SessionError::Disk(err)
            });
        }
        self.commands
            .send(WriteCmd::Chunk { data, hash })
            .await
            .map_err(|_| SessionError::Disk(std::io::Error::other("the file writer stopped")))
    }

    /// Syncs what was written: how far the file is verified and on disk.
    async fn sync(&self) -> Option<u64> {
        let (answer, done) = tokio::sync::oneshot::channel();
        self.commands.send(WriteCmd::Sync(answer)).await.ok()?;
        done.await.ok().flatten()
    }

    /// Syncs and closes the file: its whole hash and whether a chunk was
    /// corrupt.
    async fn finish(&self) -> std::io::Result<([u8; 32], bool)> {
        let (answer, done) = tokio::sync::oneshot::channel();
        if self.commands.send(WriteCmd::Finish(answer)).await.is_err() {
            return Err(std::io::Error::other("the file writer stopped"));
        }
        done.await
            .unwrap_or_else(|_| Err(std::io::Error::other("the file writer stopped")))
    }
}

struct Current {
    index: u32,
    file: Sink,
    offset: u64,
    size: u64,
    whole: blake3::Hasher,
    corrupt: bool,
    counted: u64,
}

/// Concurrent commits: syncing to disk dominates small files, so several
/// are flushed and moved into place while the next ones arrive.
const COMMITS: usize = 8;

/// What resolving a file needs; shared with the commit tasks.
#[derive(Clone)]
struct Finisher {
    shared: Arc<Shared>,
    journal: Arc<Mutex<JournalWriter>>,
    live: LiveCell,
    entries: Arc<Vec<WireEntry>>,
    commits: Arc<Semaphore>,
    no_space: Arc<AtomicBool>,
}

impl Finisher {
    fn journal(&self) -> std::sync::MutexGuard<'_, JournalWriter> {
        self.journal.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reports a file's result to the sender and resolves it.
    fn finish(&self, index: u32, result: Result<PathBuf, FileFailure>, uncount: u64) {
        {
            let mut l = lock(&self.live);
            l.bytes_done = l.bytes_done.saturating_sub(uncount);
        }
        let failure = result.as_ref().err().copied();
        let _ = self
            .shared
            .writer
            .send(Message::FileResult { index, failure });
        self.resolve(index, result);
    }

    fn resolve(&self, index: u32, result: Result<PathBuf, FileFailure>) {
        self.shared.requested().remove(&index);
        let path = self.entries[index as usize].path.clone();
        {
            let mut l = lock(&self.live);
            if l.current.as_deref() == Some(path.as_str()) {
                l.current = None;
            }
            match &result {
                Ok(_) => l.files_done += 1,
                Err(failure) => l.fail(&path, *failure),
            }
        }
        {
            let mut journal = self.journal();
            let progress = journal.file_mut(index);
            progress.temp = None;
            match result {
                Ok(saved) => {
                    progress.state = FileState::Done;
                    progress.verified = self.entries[index as usize].size;
                    progress.saved = Some(saved);
                }
                Err(_) => {
                    progress.state = FileState::Failed;
                    progress.verified = 0;
                }
            }
        }
        self.shared.permits.add_permits(1);
        let done = lock(&self.live).bytes_done;
        self.shared.window.grow(&self.shared.permits, done);
        self.shared.resolve_one();
    }
}

struct Receiver<'a> {
    offer: &'a ReceivedOffer,
    fin: Finisher,
    shared: &'a Arc<Shared>,
    live: &'a LiveCell,
    current: Option<Current>,
    buf: Vec<u8>,
    last_save: Instant,
    pacer: Pacer,
}

fn is_no_space(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::StorageFull
        || matches!(err.raw_os_error(), Some(28) | Some(112) | Some(39))
}

/// How long a side that paused or cancelled waits for the other to hang
/// up.
const DRAIN: Duration = Duration::from_secs(3);

/// After telling the sender to stop: keep reading (and dropping) what it
/// still had in flight until it closes, or [`DRAIN`]. Closing with unread
/// data makes TCP reset the connection, and Windows then discards what the
/// sender had not read yet, our Pause or Cancel with it: the sender saw a
/// dropped link and reconnected instead of stopping.
async fn drain_until_closed<R: AsyncRead + Unpin>(rd: &mut R) {
    let mut sink = vec![0u8; 64 * 1024];
    let _ = tokio::time::timeout(DRAIN, async {
        while let Ok(n) = rd.read(&mut sink).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
}

/// The sender's side of [`drain_until_closed`], once it told the receiver
/// to stop: closes its writing side, then keeps taking (and dropping) what
/// the receiver still sends, its requests for the next files above all,
/// until it hangs up or stops itself, or [`DRAIN`], and only then lets the
/// connection go. Dropping it at once would close the socket with those
/// requests unread: TCP resets it, and on Windows the receiver then loses
/// the Pause or Cancel it had not read yet and sees the link dropped (os
/// error 10053) instead. In the background: the session ends (and the
/// transfer shows paused, ready to resume) at once.
fn hang_up_when_peer_stops<W>(
    mut wr: W,
    mut rx: mpsc::Receiver<Result<Message, WireError>>,
    reader: AbortOnDrop<()>,
) where
    W: AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let _ = wr.shutdown().await;
        let _ =
            tokio::time::timeout(DRAIN, async { while let Some(Ok(_)) = rx.recv().await {} }).await;
        drop(reader);
        drop(wr);
    });
}

impl Receiver<'_> {
    async fn read_loop<R: AsyncRead + Unpin>(
        &mut self,
        rd: R,
        control: &mut watch::Receiver<Control>,
    ) -> Result<SessionEnd, SessionError> {
        let mut rd = BufReader::with_capacity(256 * 1024, rd);
        loop {
            let limit = if self.shared.completed.load(Ordering::SeqCst) {
                Duration::from_secs(5)
            } else {
                RECEIVE_SILENCE
            };
            let msg = tokio::select! {
                biased;
                changed = control.changed() => {
                    let wanted = if changed.is_err() { Control::Cancel } else { *control.borrow() };
                    match wanted {
                        Control::Run => continue,
                        Control::Pause => {
                            self.save_progress().await;
                            let _ = self.shared.writer.send(Message::Pause);
                            drain_until_closed(&mut rd).await;
                            return Ok(SessionEnd::Paused { by_peer: false });
                        }
                        Control::Cancel => {
                            let _ = self.shared.writer.send(Message::Cancel(CancelReason::User));
                            drain_until_closed(&mut rd).await;
                            return Ok(SessionEnd::Cancelled { by_peer: false });
                        }
                    }
                }
                msg = wire::read_msg_within(&mut rd, limit) => msg,
            };
            let msg = match msg {
                Ok(msg) => msg,
                Err(err) => {
                    if self.shared.completed.load(Ordering::SeqCst) {
                        return Ok(SessionEnd::Completed);
                    }
                    self.save_progress().await;
                    if let Some(failed) = self
                        .shared
                        .failed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                    {
                        return Err(SessionError::Disk(std::io::Error::other(failed)));
                    }
                    return Err(err.into());
                }
            };
            let handled = match msg {
                Message::FileStart { index, offset } => self.start_file(index, offset).await,
                // A link that drops mid-chunk fails here, not in read_msg.
                Message::Chunk(header) => {
                    let len = u64::from(header.len);
                    // A pause or cancel stops a chunk whose bytes stopped
                    // coming (a link gone silent), not only between
                    // messages; the session ends either way, and what is
                    // verified stays.
                    let handled = {
                        let chunk = self.chunk(&mut rd, header);
                        tokio::pin!(chunk);
                        loop {
                            tokio::select! {
                                biased;
                                changed = control.changed() => {
                                    if changed.is_err() || *control.borrow() != Control::Run {
                                        control.mark_changed();
                                        break None;
                                    }
                                }
                                handled = &mut chunk => break Some(handled),
                            }
                        }
                    };
                    let Some(handled) = handled else {
                        continue;
                    };
                    self.pacer.pace(len).await;
                    handled
                }
                Message::FileEnd { index, hash } => self.end_file(index, hash).await,
                Message::FileError { index, failure } => self.file_error(index, failure).await,
                Message::FileHash { index, hash } => self.file_hash(index, hash),
                Message::Pause => {
                    self.save_progress().await;
                    return Ok(SessionEnd::Paused { by_peer: true });
                }
                Message::Cancel(_) => return Ok(SessionEnd::Cancelled { by_peer: true }),
                other => Err(protocol_err(format!("unexpected {}", other.name()))),
            };
            if let Err(err) = handled {
                // Keep what is verified, whatever ended the session.
                self.save_progress().await;
                return Err(err);
            }
        }
    }

    /// The sender's hash of a file this side already has a copy of.
    fn file_hash(&mut self, index: u32, hash: Option<[u8; 32]>) -> Result<(), SessionError> {
        let (planned, ours) = self
            .shared
            .probing()
            .remove(&index)
            .ok_or_else(|| protocol_err("a hash not asked for"))?;
        if hash != Some(ours) {
            self.shared.requested().insert(index, planned);
            let _ = self.shared.writer.send(Message::Want { index, offset: 0 });
            return Ok(());
        }
        // The same file is already there: keep it, write nothing.
        let size = self.entry(index)?.size;
        let _ = self.shared.writer.send(Message::Skip {
            index,
            already_received: true,
        });
        {
            let mut l = lock(self.live);
            l.bytes_done += size;
            l.files_done += 1;
        }
        self.fin.journal().set_file(
            index,
            FileProgress {
                verified: size,
                state: FileState::Done,
                temp: None,
                saved: Some(planned.planned),
            },
        );
        self.shared.permits.add_permits(1);
        let done = lock(self.live).bytes_done;
        self.shared.window.grow(&self.shared.permits, done);
        self.shared.resolve_one();
        Ok(())
    }

    fn entry(&self, index: u32) -> Result<&WireEntry, SessionError> {
        self.offer
            .entries
            .get(index as usize)
            .filter(|e| e.kind == EntryKind::File)
            .ok_or_else(|| protocol_err("data for an unknown file"))
    }

    async fn start_file(&mut self, index: u32, offset: u64) -> Result<(), SessionError> {
        if self.current.is_some() {
            return Err(protocol_err("a file started before the last one ended"));
        }
        let size = self.entry(index)?.size;
        let planned = self
            .shared
            .requested()
            .get(&index)
            .cloned()
            .ok_or_else(|| protocol_err("data for a file not requested"))?;
        if planned.offset != offset {
            return Err(protocol_err("data from an offset not requested"));
        }
        self.shared.window.file_started(index);
        if offset == 0 && size <= u64::from(self.offer.offer.chunk_size) {
            self.fin.journal().set_file(
                index,
                FileProgress {
                    verified: 0,
                    state: FileState::Partial,
                    temp: None,
                    saved: None,
                },
            );
            lock(self.live).current = Some(self.offer.entries[index as usize].path.clone());
            self.current = Some(Current {
                index,
                file: Sink::Memory(Vec::with_capacity(size as usize)),
                offset: 0,
                size,
                whole: blake3::Hasher::new(),
                corrupt: false,
                counted: 0,
            });
            return Ok(());
        }
        let root = self.fin.journal().destination.clone();
        let opened = self.open_temp(&root, &planned.temp, offset).await;
        let file = match opened {
            Ok(file) => file,
            Err(err) if ends_session(&err) => return Err(SessionError::NoSpace),
            Err(err) => {
                tracing::warn!("file {index} cannot be written here: {err}");
                lock(self.live).current = Some(self.offer.entries[index as usize].path.clone());
                self.current = Some(Current {
                    index,
                    file: Sink::Discard,
                    offset,
                    size,
                    whole: blake3::Hasher::new(),
                    corrupt: true,
                    counted: 0,
                });
                return Ok(());
            }
        };
        let writer = DiskWriter::start(file.into_std().await, offset);
        self.start_disk_file(index, offset, size, &planned.temp, writer);
        Ok(())
    }

    /// Opens (creates) a large file's temporary file, its folders made and
    /// checked first, and cuts it to its verified prefix.
    async fn open_temp(
        &self,
        root: &std::path::Path,
        temp: &std::path::Path,
        offset: u64,
    ) -> std::io::Result<tokio::fs::File> {
        if let Some(parent) = temp.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Checked again now, not only when planned: a link planted since
        // must not redirect the write (local attackers, FR-045).
        // (The folders: a link at the temporary name itself is removed or
        // refused by the exclusive, non-following open below.)
        pathsafe::ensure_no_symlinks(root, temp.parent().unwrap_or(root))
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        if offset == 0 {
            // A fresh file: whatever has that name (a stale temp, a planted
            // link) is removed and the file created exclusively.
            let _ = tokio::fs::remove_file(temp).await;
            options.create_new(true);
        }
        #[cfg(unix)]
        options.custom_flags(libc_nofollow());
        let file = options.open(temp).await?;
        // Drop anything past the verified prefix; the writer hashes the
        // prefix, then appends.
        file.set_len(offset).await?;
        Ok(file)
    }

    /// A large file's writer started: journaled, counted, current.
    fn start_disk_file(
        &mut self,
        index: u32,
        offset: u64,
        size: u64,
        temp: &std::path::Path,
        writer: DiskWriter,
    ) {
        self.fin.journal().set_file(
            index,
            FileProgress {
                verified: offset,
                state: FileState::Partial,
                temp: Some(temp.to_path_buf()),
                saved: None,
            },
        );
        {
            let mut l = lock(self.live);
            l.current = Some(self.offer.entries[index as usize].path.clone());
            l.bytes_done += offset;
        }
        self.current = Some(Current {
            index,
            file: Sink::Disk(writer),
            offset,
            size,
            whole: blake3::Hasher::new(),
            corrupt: false,
            counted: offset,
        });
    }

    async fn chunk<R: AsyncRead + Unpin>(
        &mut self,
        rd: &mut R,
        header: ChunkHeader,
    ) -> Result<(), SessionError> {
        let chunk_size = self.offer.offer.chunk_size;
        let Some(cur) = self.current.as_mut() else {
            return Err(protocol_err("a chunk outside a file"));
        };
        if header.index != cur.index
            || header.offset != cur.offset
            || header.len == 0
            || header.len > chunk_size
            || cur.offset + u64::from(header.len) > cur.size
        {
            return Err(protocol_err("a chunk out of place"));
        }
        let len = header.len as usize;
        if matches!(cur.file, Sink::Discard) {
            if self.buf.len() < len {
                self.buf.resize(chunk_size as usize, 0);
            }
            read_body(rd, &mut self.buf[..len]).await?;
            cur.offset += len as u64;
            return Ok(());
        }
        if let Sink::Disk(writer) = &mut cur.file {
            // Read off the network here; verify, hash and write on the
            // writer's thread while the next chunk arrives.
            let mut data = writer.buffer(chunk_size as usize);
            data.resize(len, 0);
            read_body(rd, &mut data).await?;
            match writer.write(data, header.hash).await {
                Ok(()) => {}
                // This file only (past 4 GiB on a FAT32 card, a write the
                // disk refused): the rest of it is dropped, the session
                // goes on.
                Err(SessionError::Disk(err)) => {
                    tracing::warn!("file {} cannot be written here: {err}", cur.index);
                    cur.file = Sink::Discard;
                    cur.offset += len as u64;
                    return Ok(());
                }
                Err(err) => return Err(err),
            }
        } else {
            if self.buf.len() < len {
                self.buf.resize(chunk_size as usize, 0);
            }
            read_body(rd, &mut self.buf[..len]).await?;
            let data = &self.buf[..len];
            if cur.corrupt || protocol::chunk_hash(data) != header.hash {
                // Keep reading this file's chunks, but keep nothing more.
                cur.corrupt = true;
                return Ok(());
            }
            if let Sink::Memory(bytes) = &mut cur.file {
                bytes.extend_from_slice(data);
            }
            cur.whole.update(data);
        }
        cur.offset += len as u64;
        cur.counted += len as u64;
        lock(self.live).bytes_done += len as u64;
        if self.last_save.elapsed() >= JOURNAL_EVERY {
            self.save_progress().await;
        }
        Ok(())
    }

    /// Flushes the current file and journals its verified prefix.
    async fn save_progress(&mut self) {
        if let Some(cur) = self.current.as_mut()
            && let Sink::Disk(writer) = &mut cur.file
        {
            // What the writer verified and has on disk now (it may be behind
            // what was handed to it, or stopped at a full disk).
            if let Some(done) = writer.sync().await {
                // Only whole chunks count: resume restarts at a chunk boundary.
                let chunk = u64::from(self.offer.offer.chunk_size);
                let verified = if done == cur.size {
                    done
                } else {
                    done / chunk * chunk
                };
                self.fin.journal().file_mut(cur.index).verified = verified;
            }
        }
        let _ = self.fin.journal().save();
        self.last_save = Instant::now();
    }

    async fn end_file(&mut self, index: u32, hash: [u8; 32]) -> Result<(), SessionError> {
        let Some(cur) = self.current.take() else {
            return Err(protocol_err("a file ended that did not start"));
        };
        if cur.index != index {
            return Err(protocol_err("the wrong file ended"));
        }
        let mut cur = cur;
        let finished = match &mut cur.file {
            Sink::Discard => None,
            Sink::Disk(writer) => match writer.finish().await {
                Ok(done) => Some(done),
                Err(err) if ends_session(&err) => return Err(SessionError::NoSpace),
                Err(err) => {
                    tracing::warn!("file {index} could not be finished here: {err}");
                    None
                }
            },
            Sink::Memory(_) => Some((*cur.whole.finalize().as_bytes(), cur.corrupt)),
        };
        // This one file could not be written: not saved, the next goes on.
        let Some((whole, corrupt)) = finished else {
            let temp = self.shared.requested().get(&index).map(|p| p.temp.clone());
            if let Some(temp) = temp {
                let _ = tokio::fs::remove_file(&temp).await;
            }
            self.fin
                .finish(index, Err(FileFailure::WriteFailed), cur.counted);
            return Ok(());
        };
        let verified = !corrupt && cur.offset == cur.size && whole == hash;
        let planned = self.shared.requested().get(&index).cloned();
        let Some(planned) = planned else {
            return Err(protocol_err("a file ended that was not requested"));
        };
        if !verified {
            {
                let mut l = lock(self.live);
                l.bytes_done = l.bytes_done.saturating_sub(cur.counted);
            }
            if !planned.retried {
                // Ask for the whole file once more (FR-056).
                let _ = tokio::fs::remove_file(&planned.temp).await;
                self.shared.requested().insert(
                    index,
                    Planned {
                        offset: 0,
                        retried: true,
                        ..planned
                    },
                );
                self.fin.journal().file_mut(index).verified = 0;
                let _ = self.shared.writer.send(Message::Want { index, offset: 0 });
                return Ok(());
            }
            let _ = tokio::fs::remove_file(&planned.temp).await;
            self.fin
                .finish(index, Err(FileFailure::IntegrityMismatch), cur.counted);
            return Ok(());
        }
        let conflict = self.fin.journal().conflict;
        let (temp, target) = (planned.temp.clone(), planned.planned.clone());
        // A file on disk was synced by its writer when it finished.
        let small = match cur.file {
            Sink::Disk(_) | Sink::Discard => None,
            Sink::Memory(bytes) => Some(bytes),
        };
        // Write (small files), sync and commit in one blocking call, while
        // the next files keep arriving; at most COMMITS at once.
        let permit = self
            .fin
            .commits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| protocol_err("the session is closing"))?;
        let fin = self.fin.clone();
        let counted = cur.counted;
        let root = self.fin.journal().destination.clone();
        tokio::spawn(async move {
            let cleanup = temp.clone();
            let committed = tokio::task::spawn_blocking(move || {
                if let Some(bytes) = small {
                    write_synced(&root, &temp, &bytes)?;
                }
                commit(&temp, &target, conflict)
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            match committed {
                Ok(saved) => fin.finish(index, Ok(saved), 0),
                Err(err) => {
                    let _ = std::fs::remove_file(&cleanup);
                    if is_no_space(&err) {
                        // The session stops; the file is requested again on resume.
                        fin.no_space.store(true, Ordering::SeqCst);
                    } else {
                        fin.finish(index, Err(FileFailure::WriteFailed), counted);
                    }
                }
            }
            drop(permit);
        });
        if self.fin.no_space.load(Ordering::SeqCst) {
            return Err(SessionError::NoSpace);
        }
        if self.last_save.elapsed() >= JOURNAL_EVERY {
            self.save_progress().await;
        }
        Ok(())
    }

    async fn file_error(&mut self, index: u32, failure: FileFailure) -> Result<(), SessionError> {
        // Only a file that was requested and is not being received as
        // another can fail; anything else is a protocol violation.
        let Some(planned) = self.shared.requested().get(&index).cloned() else {
            return Err(protocol_err("an error for a file not requested"));
        };
        let counted = match self.current.take() {
            Some(cur) if cur.index == index => cur.counted,
            Some(_) => return Err(protocol_err("an error for a file while another is open")),
            None => 0,
        };
        let _ = tokio::fs::remove_file(&planned.temp).await;
        {
            let mut l = lock(self.live);
            l.bytes_done = l.bytes_done.saturating_sub(counted);
        }
        // The sender knows; the file is resolved without a FileResult.
        self.fin.resolve(index, Err(failure));
        Ok(())
    }
}

/// Writes `bytes` to the temporary file `temp` and flushes it to disk.
fn write_synced(root: &Path, temp: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = temp.parent()
        && !parent.is_dir()
    {
        std::fs::create_dir_all(parent)?;
    }
    pathsafe::ensure_no_symlinks(root, temp.parent().unwrap_or(root))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let _ = std::fs::remove_file(temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc_nofollow());
    }
    let mut file = options.open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// `O_NOFOLLOW`: opening fails if the last component is a symbolic link.
/// (Its value differs between architectures, so it comes from libc.)
#[cfg(unix)]
fn libc_nofollow() -> i32 {
    libc::O_NOFOLLOW
}

/// Serializes the rename fallback of "keep both": where hard links are not
/// supported (FAT, some Android storage) a free name is checked and then
/// renamed to, which must not race with another commit in this process.
static RENAME_FALLBACK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Moves a verified temporary file to its final place (FR-046). Blocking.
pub(crate) fn commit(
    temp: &Path,
    planned: &Path,
    conflict: ConflictPolicy,
) -> std::io::Result<PathBuf> {
    match conflict {
        ConflictPolicy::Replace => {
            if std::fs::metadata(planned).is_ok_and(|m| m.is_dir()) {
                return Err(std::io::Error::other("a folder has that name"));
            }
            std::fs::rename(temp, planned)?;
            Ok(planned.to_path_buf())
        }
        ConflictPolicy::KeepBoth | ConflictPolicy::Skip => {
            let parent = planned.parent().unwrap_or(Path::new("."));
            let name = planned
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for _ in 0..8 {
                let target = naming::first_free(parent, &name);
                // A hard link never replaces an existing file; fall back to a
                // rename where links are unsupported (FAT, some Android storage).
                match std::fs::hard_link(temp, &target) {
                    Ok(()) => {
                        let _ = std::fs::remove_file(temp);
                        return Ok(target);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        let _guard = RENAME_FALLBACK.lock().unwrap_or_else(|e| e.into_inner());
                        if std::fs::symlink_metadata(&target).is_err() {
                            std::fs::rename(temp, &target)?;
                            return Ok(target);
                        }
                    }
                }
            }
            Err(std::io::Error::other("no free name"))
        }
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::{MAX_OUTSTANDING, MIN_OUTSTANDING, Semaphore, Window, window_for};
    use std::time::Duration;

    /// A local network needs no more than the first window; a relay's
    /// round trip with small files needs more, up to the most allowed.
    #[test]
    fn the_request_window_follows_the_link() {
        let ms = Duration::from_millis;
        // 100 MB/s, 1 ms, 100 KB files: 1 file in flight.
        assert_eq!(window_for(100e6, ms(1), 100_000), MIN_OUTSTANDING);
        // 5 MB/s through a relay, 150 ms, 4 KB files: 188 in flight.
        assert_eq!(window_for(5e6, ms(150), 4_000), 375);
        // 50 MB/s, 300 ms, 1 KB files: far more than allowed.
        assert_eq!(window_for(50e6, ms(300), 1_000), MAX_OUTSTANDING);
        // Nothing measured yet.
        assert_eq!(window_for(0.0, ms(150), 4_000), MIN_OUTSTANDING);
        assert_eq!(window_for(f64::NAN, ms(150), 4_000), MIN_OUTSTANDING);
        assert_eq!(window_for(5e6, ms(150), 0), MIN_OUTSTANDING);
    }

    /// The window grows by permits when the link calls for it, once a
    /// latency is known, and never shrinks.
    #[test]
    fn the_window_grows_its_permits() {
        let permits = Semaphore::new(MIN_OUTSTANDING);
        // 4,000 files of 4 KB.
        let window = Window::new(16_000_000, 4_000);
        // No latency yet: nothing changes.
        window.grow_after(&permits, 5_000_000, Duration::from_secs(1));
        assert_eq!(permits.available_permits(), MIN_OUTSTANDING);
        *window.latency.lock().unwrap() = Some(Duration::from_millis(150));
        // Too early to tell.
        window.grow_after(&permits, 5_000_000, Duration::from_millis(100));
        assert_eq!(permits.available_permits(), MIN_OUTSTANDING);
        // 5 MB/s over 150 ms of 4 KB files.
        window.grow_after(&permits, 5_000_000, Duration::from_secs(1));
        assert_eq!(permits.available_permits(), 375);
        // A slower second: no shrinking.
        window.grow_after(&permits, 5_000_000, Duration::from_secs(10));
        assert_eq!(permits.available_permits(), 375);
    }

    /// The shortest request-to-file time is kept, a file not requested
    /// changes nothing.
    #[test]
    fn the_window_keeps_the_shortest_latency() {
        let window = Window::new(1, 1);
        window.file_started(7);
        assert_eq!(*window.latency.lock().unwrap(), None);
        window.sent(1);
        window.file_started(1);
        let first = window.latency.lock().unwrap().expect("measured");
        *window.latency.lock().unwrap() = Some(first + Duration::from_secs(1));
        window.sent(2);
        window.file_started(2);
        assert!(window.latency.lock().unwrap().unwrap() < first + Duration::from_secs(1));
    }

    use super::*;

    /// A pause while a chunk is half-written must not leave half a chunk
    /// on the wire: the Pause that follows would be read as chunk data.
    #[tokio::test]
    async fn a_pause_mid_chunk_leaves_whole_messages_on_the_wire() {
        const CHUNK: u32 = 64 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        std::fs::write(&path, vec![7u8; 4 * CHUNK as usize]).unwrap();
        let manifest = Manifest::build(std::slice::from_ref(&path)).unwrap();
        let entry = manifest.entries[0].clone();
        // A pipe far smaller than a chunk: each chunk write blocks until read.
        let (mut wr, mut rd) = tokio::io::duplex(4096);
        let (pause, control) = watch::channel(Control::Run);
        let live = LiveCell::default();
        let stopped = Stop::default();
        let (entry, live, control, stopped) = (&entry, &live, &control, &stopped);
        let sender = async move {
            let mut pacer = Pacer::new(None);
            let sent = stream_file(
                &mut wr, entry, 0, 0, CHUNK, live, control, stopped, &mut pacer,
            )
            .await
            .unwrap();
            drop(wr); // the end of the stream for the reader
            sent
        };
        let receiver = async move {
            // The first chunk is mid-write (blocked on the pipe) when the
            // user pauses.
            tokio::time::sleep(Duration::from_millis(100)).await;
            pause.send(Control::Pause).unwrap();
            let mut chunks = 0u64;
            loop {
                match wire::read_msg(&mut rd).await {
                    Ok(Message::FileStart { .. }) => {}
                    Ok(Message::Chunk(header)) => {
                        let mut data = vec![0; header.len as usize];
                        rd.read_exact(&mut data)
                            .await
                            .expect("the chunk was cut short");
                        assert_eq!(protocol::chunk_hash(&data), header.hash);
                        chunks += 1;
                    }
                    Ok(other) => panic!("unexpected {}", other.name()),
                    Err(_) => break, // the sender stopped
                }
            }
            chunks
        };
        let (sent, chunks) = tokio::join!(sender, receiver);
        assert!(chunks >= 1, "no chunk arrived");
        assert!(chunks < 4, "the pause did not stop the file");
        assert_eq!(sent, chunks * u64::from(CHUNK));
    }

    /// A sender that pauses keeps the connection until the receiver hangs
    /// up: what the receiver still sends is read, not left unread for TCP
    /// to reset the link with (Windows then drops the Pause it carried).
    /// The session itself ends at once.
    #[tokio::test]
    async fn a_sender_that_pauses_lets_the_receiver_hang_up_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, vec![7u8; 1024]).unwrap();
        let manifest = Arc::new(Manifest::build(std::slice::from_ref(&path)).unwrap());
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (pause, control) = watch::channel(Control::Run);
        let session = tokio::spawn(run_sender(
            ours,
            manifest,
            64 * 1024,
            LiveCell::default(),
            control,
            None,
        ));
        pause.send(Control::Pause).unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(1), session)
            .await
            .expect("the session ends at once")
            .unwrap()
            .unwrap();
        assert_eq!(ended, SessionEnd::Paused { by_peer: false });
        let (mut rd, mut wr) = tokio::io::split(theirs);
        assert!(matches!(wire::read_msg(&mut rd).await, Ok(Message::Pause)));
        // A request sent before the receiver read the Pause still lands.
        wire::send(
            &mut wr,
            &Message::Want {
                index: 0,
                offset: 0,
            },
        )
        .await
        .expect("the sender is still there");
        // And the sender has finished writing.
        assert!(wire::read_msg(&mut rd).await.is_err());
    }

    /// Bytes written but not flushed must not wait while the sender waits
    /// for the next request. A writer that keeps everything until flushed
    /// stands in for TLS over a full socket (CI's Windows runners: a small
    /// last file never arrived, and both sides waited for each other).
    #[tokio::test]
    async fn the_last_file_sent_is_flushed_before_waiting() {
        const CHUNK: u32 = 64 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("small.txt");
        std::fs::write(&path, b"the last, small file").unwrap();
        let manifest = Arc::new(Manifest::build(std::slice::from_ref(&path)).unwrap());
        let (ours, mut theirs) = tokio::io::duplex(1 << 20);
        let held = tokio::io::BufWriter::with_capacity(1 << 20, ours);
        let (_control, control) = watch::channel(Control::Run);
        let sender = tokio::spawn(run_sender(
            held,
            manifest,
            CHUNK,
            LiveCell::default(),
            control,
            None,
        ));
        wire::send(
            &mut theirs,
            &Message::Want {
                index: 0,
                offset: 0,
            },
        )
        .await
        .unwrap();
        let file = async {
            assert!(matches!(
                wire::read_msg(&mut theirs).await,
                Ok(Message::FileStart { index: 0, .. })
            ));
            let Ok(Message::Chunk(header)) = wire::read_msg(&mut theirs).await else {
                panic!("no chunk");
            };
            let mut data = vec![0; header.len as usize];
            theirs.read_exact(&mut data).await.unwrap();
            assert!(matches!(
                wire::read_msg(&mut theirs).await,
                Ok(Message::FileEnd { index: 0, .. })
            ));
            data
        };
        let data = tokio::time::timeout(Duration::from_secs(5), file)
            .await
            .expect("the file's bytes stayed unflushed with the sender");
        assert_eq!(data, b"the last, small file");
        wire::send(&mut theirs, &Message::Complete).await.unwrap();
        assert!(matches!(sender.await.unwrap(), Ok(SessionEnd::Completed)));
    }
}
