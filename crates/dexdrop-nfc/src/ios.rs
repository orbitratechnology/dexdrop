//! iOS's NFC: Core NFC's tag reader session reads the card of an Android
//! phone held to the iPhone (`NFCTagReaderSession`, ISO 14443, then
//! `NFCISO7816Tag` commands). iOS shows its own sheet while it reads and
//! selects DexDrop's application itself, from the identifiers in
//! `Info.plist` (`com.apple.developer.nfc.readersession.iso7816.select-identifiers`,
//! which this crate's `Cargo.toml` adds). iPhones cannot be read: there is
//! no card here.
//!
//! The session calls its delegate and completion handlers on a queue of
//! its own. [`dexdrop_core::nfc::read`] runs on the thread that called
//! [`Backend::read`] and blocks there for each answer, while the commands
//! are sent on the session's queue: nothing waits on that queue.
//!
//! As Core NFC and the HIG ask:
//! - `readingAvailable` is checked before a session is made.
//! - One session at a time (iOS queues others): a second read waits.
//! - The sheet's text is one short sentence for people, revised as the
//!   read goes on ("hold near", never "tap", "NFC" or "tag").
//! - A phone that could not be connected, a card that is not a phone, or
//!   several phones at once: polling restarts, with a word on the sheet.
//! - The session's end is told apart: the user's cancel and the 60 s
//!   timeout are not errors; the rest become a [`Unavailable`] reason.
//!   What iOS said (`NSError`) goes to the log only.
//! - A session that ended is never reused: each read makes its own.

use std::{
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use block2::RcBlock;
use dexdrop_core::nfc::{self, NfcError, Transceive};
use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime};
use objc2::{
    AllocAnyThread, DefinedClass, Message, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_nfc::{
    NFCISO7816APDU, NFCISO7816Tag, NFCPollingOption, NFCReaderError, NFCReaderSession,
    NFCReaderSessionProtocol, NFCTag, NFCTagReaderSession, NFCTagReaderSessionDelegate,
};
use objc2_foundation::{NSArray, NSData, NSError, NSString};

use crate::{Backend, POLL, READ_TIMEOUT, ReadError, State, Unavailable};

/// How long one command may take before the phone counts as gone.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the sheet shows a word before polling starts again (Apple's
/// sample waits as long).
const RESTART_AFTER: Duration = Duration::from_millis(500);

/// What the sheet says (HIG: a complete sentence, sentence case, with its
/// punctuation; "hold near", not "tap"; no "NFC" or "tag").
mod say {
    pub const BEGIN: &str = "Hold the top of your iPhone near the back of the other phone.";
    pub const READING: &str = "Keep the phones together while the invitation is read.";
    pub const AGAIN: &str = "Hold your iPhone near the other phone again.";
    pub const NOT_A_PHONE: &str =
        "That's not a phone with DexDrop. Hold your iPhone near the other phone.";
    pub const SEVERAL: &str = "More than one phone is near. Hold your iPhone near just one.";
    pub const DONE: &str = "Invitation read.";
}

/// An Objective-C object handed between the session's queue and the
/// reading thread, which only sends it back to the queue.
struct Handed<T>(T);

// SAFETY: the objects inside are only messaged on the session's queue
// (Core NFC's objects are made for use from it); the reading thread only
// holds them.
unsafe impl<T> Send for Handed<T> {}

/// What the session tells the reading thread.
enum Event {
    /// A phone answered and is connected.
    Tag(Handed<Retained<ProtocolObject<dyn NFCISO7816Tag>>>),
    /// The session ended: iOS's error code, and its description for the
    /// log.
    Ended(isize, String),
}

struct Ivars {
    events: Mutex<mpsc::Sender<Event>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; the delegate
    // methods take the arguments Core NFC passes them.
    #[unsafe(super(NSObject))]
    #[name = "DexDropNfcReaderDelegate"]
    #[ivars = Ivars]
    struct ReaderDelegate;

    unsafe impl NSObjectProtocol for ReaderDelegate {}

    unsafe impl NFCTagReaderSessionDelegate for ReaderDelegate {
        #[unsafe(method(tagReaderSession:didInvalidateWithError:))]
        fn did_invalidate(&self, _session: &NFCTagReaderSession, error: &NSError) {
            self.send(Event::Ended(
                error.code(),
                format!("{} ({})", error.localizedDescription(), error.code()),
            ));
        }

        #[unsafe(method(tagReaderSession:didDetectTags:))]
        fn did_detect(
            &self,
            session: &NFCTagReaderSession,
            tags: &NSArray<ProtocolObject<dyn NFCTag>>,
        ) {
            if tags.count() > 1 {
                restart(session, say::SEVERAL);
                return;
            }
            let Some(tag) = tags.firstObject() else {
                // SAFETY: the session, on its queue.
                unsafe { session.restartPolling() };
                return;
            };
            // SAFETY: a tag of this session, on its queue.
            let Some(iso) = (unsafe { tag.asNFCISO7816Tag() }) else {
                log::info!("nfc: passed over a card that is not ISO 7816");
                restart(session, say::NOT_A_PHONE);
                return;
            };
            let events = self.ivars().events.lock().map(|tx| tx.clone());
            let Ok(events) = events else {
                return;
            };
            let iso = Handed(iso);
            let again = Handed(session.retain());
            let done = RcBlock::new(move |error: *mut NSError| {
                if error.is_null() {
                    let _ = events.send(Event::Tag(Handed(iso.0.clone())));
                } else {
                    // SAFETY: a non-null NSError Core NFC passes.
                    let error = unsafe { &*error };
                    log::info!(
                        "nfc: could not connect: {} ({})",
                        error.localizedDescription(),
                        error.code()
                    );
                    // Moved away while connecting: look for it again.
                    restart(&again.0, say::AGAIN);
                }
            });
            // SAFETY: the tag the session detected, connected on its queue.
            unsafe { session.connectToTag_completionHandler(&tag, &done) };
        }
    }
);

/// Says `text` on the sheet, then polls again a moment later. On the
/// session's queue.
fn restart(session: &NFCTagReaderSession, text: &str) {
    // SAFETY: a valid session, on its queue.
    unsafe { session.setAlertMessage(&NSString::from_str(text)) };
    let session = Handed(session.retain());
    let at = DispatchTime::try_from(RESTART_AFTER).unwrap_or(DispatchTime::NOW);
    let _ = queue().after(at, move || {
        let session = session;
        // SAFETY: as above; a session already ended ignores it.
        unsafe { session.0.restartPolling() };
    });
}

impl ReaderDelegate {
    fn new(events: mpsc::Sender<Event>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars {
            events: Mutex::new(events),
        });
        // SAFETY: NSObject's designated initializer, on a fresh allocation.
        unsafe { msg_send![super(this), init] }
    }

    fn send(&self, event: Event) {
        if let Ok(tx) = self.ivars().events.lock() {
            let _ = tx.send(event);
        }
    }
}

/// The session reading, with its delegate (a session holds its delegate
/// weakly).
struct Reading {
    session: Retained<NFCTagReaderSession>,
    _delegate: Retained<ReaderDelegate>,
}

/// The connected phone: each command sent on the session's queue, its
/// answer awaited here.
struct Tag<'a> {
    queue: &'a DispatchQueue,
    tag: &'a Handed<Retained<ProtocolObject<dyn NFCISO7816Tag>>>,
}

impl Transceive for Tag<'_> {
    fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError> {
        let (tx, rx) = mpsc::channel();
        let tag = Handed(self.tag.0.clone());
        let apdu = apdu.to_vec();
        self.queue.exec_async(move || {
            let tag = tag;
            let data = NSData::with_bytes(&apdu);
            // SAFETY: a command APDU's bytes; nil when they are not one.
            let command = unsafe { NFCISO7816APDU::initWithData(NFCISO7816APDU::alloc(), &data) };
            let Some(command) = command else {
                let _ = tx.send(Err(NfcError::Corrupt));
                return;
            };
            let done = RcBlock::new(
                move |data: NonNull<NSData>, sw1: u8, sw2: u8, error: *mut NSError| {
                    let result = if error.is_null() {
                        // SAFETY: the response data Core NFC passes.
                        let mut response = unsafe { data.as_ref() }.to_vec();
                        response.extend_from_slice(&[sw1, sw2]);
                        Ok(response)
                    } else {
                        // SAFETY: a non-null NSError Core NFC passes.
                        let error = unsafe { &*error };
                        Err(NfcError::Lost(format!(
                            "{} ({})",
                            error.localizedDescription(),
                            error.code()
                        )))
                    };
                    let _ = tx.send(result);
                },
            );
            // SAFETY: the connected tag, messaged on its session's queue.
            unsafe { tag.0.sendCommandAPDU_completionHandler(&command, &done) };
        });
        rx.recv_timeout(COMMAND_TIMEOUT)
            .unwrap_or_else(|_| Err(NfcError::Lost("the phone stopped answering".into())))
    }
}

#[derive(Default)]
struct IosNfc {
    /// One read at a time (iOS would queue a second session behind it).
    one: Mutex<()>,
    /// The session reading now, for [`Backend::cancel`].
    reading: Mutex<Option<Handed<Reading>>>,
    /// Bumped by each cancel: a read started before it stops, even one
    /// whose session is not made yet.
    cancels: AtomicU64,
}

fn queue() -> &'static DispatchQueue {
    static QUEUE: OnceLock<Handed<DispatchRetained<DispatchQueue>>> = OnceLock::new();
    &QUEUE
        .get_or_init(|| Handed(DispatchQueue::new("dev.dexdrop.nfc", None)))
        .0
}

pub(crate) fn backend() -> Arc<dyn Backend> {
    static ONE: OnceLock<Arc<IosNfc>> = OnceLock::new();
    ONE.get_or_init(|| Arc::new(IosNfc::default())).clone()
}

/// What the end of a session means. `why` is for the log.
fn ended(code: isize, why: &str) -> ReadError {
    let err = match NFCReaderError(code) {
        NFCReaderError::ReaderSessionInvalidationErrorUserCanceled => ReadError::Cancelled,
        NFCReaderError::ReaderSessionInvalidationErrorSessionTimeout => ReadError::TimedOut,
        NFCReaderError::ReaderSessionInvalidationErrorSystemIsBusy => {
            ReadError::Unavailable(Unavailable::Busy)
        }
        NFCReaderError::ReaderErrorUnsupportedFeature => {
            ReadError::Unavailable(Unavailable::NoHardware)
        }
        // A package signed without the Core NFC entitlement, or a reader
        // the system does not let DexDrop use.
        NFCReaderError::ReaderErrorSecurityViolation
        | NFCReaderError::ReaderErrorIneligible
        | NFCReaderError::ReaderErrorAccessNotAccepted => {
            ReadError::Unavailable(Unavailable::NotAllowed)
        }
        _ => ReadError::Unavailable(Unavailable::Interrupted),
    };
    if err.worth_saying() {
        log::warn!("nfc: the session ended: {why}");
    }
    err
}

impl IosNfc {
    fn cancelled(&self, epoch: u64) -> bool {
        self.cancels.load(Ordering::Acquire) != epoch
    }

    /// Runs `f` with the session reading, on its queue.
    fn with_session(&self, f: impl FnOnce(&NFCTagReaderSession) + Send + 'static) {
        let session = self
            .reading
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|r| Handed(r.0.session.clone())));
        if let Some(session) = session {
            queue().exec_async(move || {
                let session = session;
                f(&session.0);
            });
        }
    }

    fn message(&self, text: &'static str) {
        self.with_session(move |session| {
            // SAFETY: a valid session, on its queue.
            unsafe { session.setAlertMessage(&NSString::from_str(text)) };
        });
    }

    /// Ends the session: with `error` on the sheet, or quietly.
    fn end(&self, error: Option<String>) {
        self.with_session(move |session| match error {
            // SAFETY: as above.
            Some(why) => unsafe {
                session.invalidateSessionWithErrorMessage(&NSString::from_str(&why))
            },
            // SAFETY: as above.
            None => unsafe { session.invalidateSession() },
        });
        if let Ok(mut reading) = self.reading.lock() {
            *reading = None;
        }
    }

    fn wait(
        &self,
        events: &mpsc::Receiver<Event>,
        keep: &dyn Fn() -> bool,
        epoch: u64,
    ) -> Result<String, ReadError> {
        // iOS ends the session after 60 s and says so; this is in case it
        // does not.
        let deadline = Instant::now() + READ_TIMEOUT + Duration::from_secs(5);
        loop {
            if !keep() || self.cancelled(epoch) {
                return Err(ReadError::Cancelled);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ReadError::TimedOut);
            }
            let event = match events.recv_timeout(left.min(POLL)) {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    log::warn!("nfc: the session's delegate went away");
                    return Err(ReadError::Unavailable(Unavailable::Interrupted));
                }
            };
            match event {
                Event::Tag(tag) => {
                    self.message(say::READING);
                    let mut tag = Tag {
                        queue: queue(),
                        tag: &tag,
                    };
                    match nfc::read_text(&mut tag) {
                        Ok(text) => return Ok(text),
                        Err(NfcError::Lost(why)) => {
                            log::info!("nfc: lost the other phone: {why}");
                            self.with_session(|s| restart(s, say::AGAIN));
                        }
                        Err(err) => return Err(ReadError::Failed(err)),
                    }
                }
                Event::Ended(code, why) => return Err(ended(code, &why)),
            }
        }
    }

    /// Makes and begins a session on its queue.
    fn begin(&self, delegate: &Retained<ReaderDelegate>) -> Option<Retained<NFCTagReaderSession>> {
        let delegate = Handed(delegate.clone());
        let (made_tx, made_rx) = mpsc::channel();
        queue().exec_async(move || {
            let delegate = delegate;
            // SAFETY: Core NFC's initializer with a delegate that conforms
            // and the queue the session calls it on.
            let session = unsafe {
                NFCTagReaderSession::initWithPollingOption_delegate_queue(
                    NFCTagReaderSession::alloc(),
                    NFCPollingOption::ISO14443,
                    ProtocolObject::from_ref(&*delegate.0),
                    Some(queue()),
                )
            };
            // SAFETY: a new session, on its queue; the delegate is set.
            unsafe {
                session.setAlertMessage(&NSString::from_str(say::BEGIN));
                session.beginSession();
            }
            let _ = made_tx.send(Handed(session));
        });
        made_rx.recv_timeout(COMMAND_TIMEOUT).ok().map(|s| s.0)
    }
}

impl Backend for IosNfc {
    fn reader(&self) -> State {
        // SAFETY: a class property, readable from any thread.
        if unsafe { NFCReaderSession::readingAvailable() } {
            State::Ready
        } else {
            State::Unavailable
        }
    }

    fn card(&self) -> State {
        State::Unavailable
    }

    fn system_sheet(&self) -> bool {
        true
    }

    fn read(&self, keep: &dyn Fn() -> bool) -> Result<String, ReadError> {
        let epoch = self.cancels.load(Ordering::Acquire);
        let _one = self.one.lock().unwrap_or_else(|e| e.into_inner());
        if !keep() || self.cancelled(epoch) {
            return Err(ReadError::Cancelled);
        }
        if self.reader() != State::Ready {
            return Err(ReadError::Unavailable(Unavailable::NoHardware));
        }
        let (tx, rx) = mpsc::channel();
        let delegate = ReaderDelegate::new(tx);
        let Some(session) = self.begin(&delegate) else {
            log::warn!("nfc: Core NFC did not start a session in time");
            return Err(ReadError::Unavailable(Unavailable::Interrupted));
        };
        if let Ok(mut reading) = self.reading.lock() {
            *reading = Some(Handed(Reading {
                session,
                _delegate: delegate,
            }));
        }
        let read = self.wait(&rx, keep, epoch);
        match &read {
            Ok(_) => {
                self.message(say::DONE);
                self.end(None);
            }
            // The sheet says what went wrong, in the same words the app
            // uses.
            Err(err @ ReadError::Failed(_)) => self.end(Some(err.to_string())),
            Err(_) => self.end(None),
        }
        read
    }

    fn cancel(&self) {
        self.cancels.fetch_add(1, Ordering::AcqRel);
        self.end(None);
    }

    fn share(&self, _: Option<&str>) -> Result<(), String> {
        // iPhones are not read: nothing to share.
        Ok(())
    }
}
