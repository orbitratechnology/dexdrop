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

use std::{
    ptr::NonNull,
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};

use block2::RcBlock;
use dexdrop_core::nfc::{self, NfcError, Transceive};
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_nfc::{
    NFCISO7816APDU, NFCISO7816Tag, NFCPollingOption, NFCReaderError, NFCReaderSession,
    NFCReaderSessionProtocol, NFCTag, NFCTagReaderSession, NFCTagReaderSessionDelegate,
};
use objc2_foundation::{NSArray, NSData, NSError, NSString};

use crate::{Backend, POLL, READ_TIMEOUT, ReadError, State};

/// How long one command may take before the phone counts as gone.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// A phone came near but could not be connected.
    Lost(String),
    /// The session ended: iOS's error code and its description.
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
                error.localizedDescription().to_string(),
            ));
        }

        #[unsafe(method(tagReaderSession:didDetectTags:))]
        fn did_detect(
            &self,
            session: &NFCTagReaderSession,
            tags: &NSArray<ProtocolObject<dyn NFCTag>>,
        ) {
            let Some(tag) = tags.firstObject() else {
                return;
            };
            // SAFETY: a tag of this session, on its queue.
            let Some(iso) = (unsafe { tag.asNFCISO7816Tag() }) else {
                self.send(Event::Lost("not an ISO 7816 tag".into()));
                // SAFETY: as above.
                unsafe { session.restartPolling() };
                return;
            };
            let events = self.ivars().events.lock().map(|tx| tx.clone());
            let Ok(events) = events else {
                return;
            };
            let iso = Handed(iso);
            let done = RcBlock::new(move |error: *mut NSError| {
                let event = if error.is_null() {
                    Event::Tag(Handed(iso.0.clone()))
                } else {
                    // SAFETY: a non-null NSError Core NFC passes.
                    Event::Lost(unsafe { &*error }.localizedDescription().to_string())
                };
                let _ = events.send(event);
            });
            // SAFETY: the tag the session detected, connected on its queue.
            unsafe { session.connectToTag_completionHandler(&tag, &done) };
        }
    }
);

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

/// The session reading, with its queue and delegate (a session holds its
/// delegate weakly).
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
                        let why = unsafe { &*error }.localizedDescription().to_string();
                        Err(NfcError::Lost(why))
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
    /// The session reading now, for [`Backend::cancel`].
    reading: Mutex<Option<Handed<Reading>>>,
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

impl IosNfc {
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
    ) -> Result<String, ReadError> {
        let deadline = Instant::now() + READ_TIMEOUT + Duration::from_secs(5);
        loop {
            if !keep() {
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
                    return Err(ReadError::Unavailable("Core NFC stopped.".into()));
                }
            };
            match event {
                Event::Tag(tag) => {
                    self.message("Reading the invitation…");
                    let mut tag = Tag {
                        queue: queue(),
                        tag: &tag,
                    };
                    match nfc::read_text(&mut tag) {
                        Ok(text) => return Ok(text),
                        Err(NfcError::Lost(why)) => {
                            log::info!("nfc: lost the other phone: {why}");
                            self.message("Hold the phones together until it is read.");
                            // SAFETY: a valid session, on its queue.
                            self.with_session(|s| unsafe { s.restartPolling() });
                        }
                        Err(err) => return Err(ReadError::Failed(err)),
                    }
                }
                Event::Lost(why) => log::info!("nfc: {why}"),
                Event::Ended(code, why) => {
                    return Err(match NFCReaderError(code) {
                        NFCReaderError::ReaderSessionInvalidationErrorUserCanceled => {
                            ReadError::Cancelled
                        }
                        NFCReaderError::ReaderSessionInvalidationErrorSessionTimeout => {
                            ReadError::TimedOut
                        }
                        _ => ReadError::Unavailable(why),
                    });
                }
            }
        }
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
        if self.reader() != State::Ready {
            return Err(ReadError::Unavailable(
                "this iPhone cannot read NFC.".into(),
            ));
        }
        let (tx, rx) = mpsc::channel();
        let delegate = ReaderDelegate::new(tx);
        let begun = {
            let delegate = Handed(delegate.clone());
            let (made_tx, made_rx) = mpsc::channel();
            queue().exec_async(move || {
                let delegate = delegate;
                // SAFETY: Core NFC's initializer with a delegate that
                // conforms and the queue the session calls it on.
                let session = unsafe {
                    NFCTagReaderSession::initWithPollingOption_delegate_queue(
                        NFCTagReaderSession::alloc(),
                        NFCPollingOption::ISO14443,
                        ProtocolObject::from_ref(&*delegate.0),
                        Some(queue()),
                    )
                };
                // SAFETY: a new session, on its queue.
                unsafe {
                    session.setAlertMessage(&NSString::from_str(
                        "Hold the top of your iPhone to the back of the other phone.",
                    ));
                    session.beginSession();
                }
                let _ = made_tx.send(Handed(session));
            });
            made_rx.recv_timeout(COMMAND_TIMEOUT)
        };
        let Ok(session) = begun else {
            return Err(ReadError::Unavailable("Core NFC did not start.".into()));
        };
        if let Ok(mut reading) = self.reading.lock() {
            *reading = Some(Handed(Reading {
                session: session.0,
                _delegate: delegate,
            }));
        }
        let read = self.wait(&rx, keep);
        match &read {
            Ok(_) => {
                self.message("Invitation read.");
                self.end(None);
            }
            Err(ReadError::Failed(err)) => self.end(Some(err.to_string())),
            Err(_) => self.end(None),
        }
        read
    }

    fn cancel(&self) {
        self.end(None);
    }

    fn share(&self, _: Option<&str>) -> Result<(), String> {
        // iPhones are not read: nothing to share.
        Ok(())
    }
}
