//! One-tap sharing over NFC (docs/NFC.md, ADR-015): a phone shares the
//! invitation it shows, and another phone held to it reads the invitation,
//! as if it had scanned the QR code. NFC carries the invitation only; the
//! files go as they always do.
//!
//! | | Reads another phone | Is read by another phone |
//! |---|---|---|
//! | Android | Reader mode (`NfcAdapter`, `IsoDep`) | Host card emulation (`HostApduService`) |
//! | iOS | Core NFC (`NFCTagReaderSession`, `NFCISO7816Tag`) | — (iOS lets apps read only) |
//!
//! So two Android phones tap either way, an iPhone reads an Android
//! phone, and two iPhones do not tap (they scan the QR code). Which way the
//! files go does not depend on who reads: a Receive invitation brings the
//! reader's files to the card's phone, a sender's (Send › Show an
//! invitation) brings the card's files to the reader.
//!
//! The exchange itself is [`dexdrop_core::nfc`]'s. This crate is the
//! platforms' part, behind [`Backend`]: Android's through a Java bridge
//! (`android/`, built into `android/nfc.aar` by `scripts/build-aar.sh nfc`),
//! iOS's through `objc2-core-nfc`. Elsewhere, and in headless tests unless
//! they [`set_backend`] a fake, there is none: nothing shows a tap.
//!
//! **What people see.** Every error here says, in plain words, what
//! happened and what to do ([`ReadError`]'s `Display`). What the platform
//! said (a Java exception, an `NSError`) goes to the log (`log`, so logcat
//! and the unified log), never into an error a page shows.

use std::{
    sync::{Arc, RwLock},
    time::Duration,
};

pub use dexdrop_core::nfc::NfcError;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

/// Whether one side of NFC is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Not on this device (no NFC, a computer, a simulator).
    Unavailable,
    /// There, but switched off in the system's settings (Android).
    Off,
    /// Ready to use.
    Ready,
}

/// Why this device cannot read another phone now. Only the kind: what the
/// platform said is logged where it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// This device has no NFC (or no reader).
    NoHardware,
    /// DexDrop is not on screen: Android reads only for the app in front,
    /// and iOS ends a read when the app leaves.
    NotInFront,
    /// Another app, or the system, is reading now (iOS queues one reader
    /// at a time; a payment sheet or Wallet holds the radio).
    Busy,
    /// This copy of DexDrop is not allowed to read (iOS: a package signed
    /// without the Core NFC entitlement).
    NotAllowed,
    /// The system stopped the read before it ended (the radio failed, the
    /// NFC service restarted).
    Interrupted,
}

/// Why a read gave no invitation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The user cancelled (the app's sheet, or iOS's), or the page that
    /// asked went away. Nothing to say.
    Cancelled,
    /// No phone came near in time.
    TimedOut,
    /// NFC is switched off (Android).
    Off,
    /// The device cannot read now, and the kind of reason.
    Unavailable(Unavailable),
    /// A phone was read, but gave no invitation.
    Failed(NfcError),
}

impl ReadError {
    /// Whether to say anything: a cancel is the user's own doing.
    pub fn worth_saying(&self) -> bool {
        !matches!(self, ReadError::Cancelled)
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ReadError::Cancelled => "Cancelled.",
            ReadError::TimedOut => {
                "No phone was found. Hold the backs of the phones together, then try again."
            }
            ReadError::Off => "NFC is off. Switch it on in Settings, then try again.",
            ReadError::Unavailable(Unavailable::NoHardware) => {
                "This phone can't read other phones. Scan the QR code instead."
            }
            ReadError::Unavailable(Unavailable::NotInFront) => {
                "Keep DexDrop open while the phones are held together."
            }
            ReadError::Unavailable(Unavailable::Busy) => {
                "Another app is using the phone's reader. Close it, then try again."
            }
            ReadError::Unavailable(Unavailable::NotAllowed) => {
                "This version of DexDrop can't read other phones. Scan the QR code instead."
            }
            ReadError::Unavailable(Unavailable::Interrupted) => {
                "Reading stopped before it finished. Hold the phones together again."
            }
            ReadError::Failed(err) => return err.fmt(f),
        })
    }
}

impl std::error::Error for ReadError {}

/// Why the system's NFC settings could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSettings;

impl std::fmt::Display for NoSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Open your phone's Settings and switch on NFC.")
    }
}

impl std::error::Error for NoSettings {}

/// How long a read waits for a phone (iOS's own sheet gives up after 60 s).
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// A platform's NFC, or a test's fake.
pub trait Backend: Send + Sync {
    /// Whether this device can read another phone.
    fn reader(&self) -> State;

    /// Whether another phone can read this one.
    fn card(&self) -> State;

    /// Whether the system shows its own sheet while reading (iOS), so the
    /// app shows none.
    fn system_sheet(&self) -> bool {
        false
    }

    /// Waits up to [`READ_TIMEOUT`] for a phone and reads the invitation it
    /// shares, while `keep` says so (asked about once a second: a read
    /// started just after its page left stops by itself). A phone moved
    /// away before it was read is waited for again. Blocks: call it off the
    /// UI thread. One read at a time: a second waits for the first.
    fn read(&self, keep: &dyn Fn() -> bool) -> Result<String, ReadError>;

    /// Ends a [`Backend::read`] that waits: it answers
    /// [`ReadError::Cancelled`].
    fn cancel(&self);

    /// Shares `invitation` with the phones that read this one, until
    /// another replaces it; `None` shares nothing. The error is for the
    /// log: sharing happens without the user asking.
    fn share(&self, invitation: Option<&str>) -> Result<(), String>;

    /// Opens the system's settings where NFC is switched on.
    fn open_settings(&self) -> Result<(), NoSettings> {
        Err(NoSettings)
    }

    /// Waits up to `timeout` for NFC to be switched on or off outside the
    /// app (Android's quick settings leave the app in front): `Some(true)`
    /// when it changed, `Some(false)` when it did not, `None` when this
    /// device never says (then stop asking). Blocks: call it off the UI
    /// thread.
    fn wait_for_change(&self, timeout: Duration) -> Option<bool> {
        let _ = timeout;
        None
    }
}

/// No NFC: computers, simulators, headless tests.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct NoNfc;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl Backend for NoNfc {
    fn reader(&self) -> State {
        State::Unavailable
    }

    fn card(&self) -> State {
        State::Unavailable
    }

    fn read(&self, _: &dyn Fn() -> bool) -> Result<String, ReadError> {
        Err(ReadError::Unavailable(Unavailable::NoHardware))
    }

    fn cancel(&self) {}

    fn share(&self, _: Option<&str>) -> Result<(), String> {
        Ok(())
    }
}

static BACKEND: RwLock<Option<Arc<dyn Backend>>> = RwLock::new(None);

/// Replaces the platform's NFC with `backend` (a test's fake) for the
/// whole process; `None` goes back to the platform's.
pub fn set_backend(backend: Option<Arc<dyn Backend>>) {
    *BACKEND.write().unwrap_or_else(|e| e.into_inner()) = backend;
}

/// The NFC in use: the one [`set_backend`] set, else the platform's.
pub fn backend() -> Arc<dyn Backend> {
    if let Some(backend) = BACKEND.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return backend.clone();
    }
    platform()
}

fn platform() -> Arc<dyn Backend> {
    #[cfg(target_os = "android")]
    {
        android::backend()
    }
    #[cfg(target_os = "ios")]
    {
        ios::backend()
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        Arc::new(NoNfc)
    }
}

/// Android: makes the bridge now, from the app's start, so it follows the
/// activity in front before a read needs it. NSH has set `ndk-context`.
#[cfg(target_os = "android")]
pub fn use_android_context() {
    android::prepare();
}

/// Android: the activity that shows the app already, which the bridge has not
/// seen come to the front. Call it on the UI thread, with NSH's
/// `presenting_activity`: this crate does not depend on NSH.
#[cfg(target_os = "android")]
pub fn use_presented_activity(
    find: impl FnOnce(&mut jni::JNIEnv<'_>) -> jni::errors::Result<Option<jni::objects::GlobalRef>>,
) {
    android::presented(find);
}

/// Whether this device can read another phone now.
pub fn reader() -> State {
    backend().reader()
}

/// Whether another phone can read this one now.
pub fn card() -> State {
    backend().card()
}

/// Waits for a phone and reads its invitation ([`Backend::read`]).
pub fn read() -> Result<String, ReadError> {
    backend().read(&|| true)
}

/// Reads as [`read`] does, while `keep` says so.
pub fn read_while(keep: impl Fn() -> bool) -> Result<String, ReadError> {
    backend().read(&keep)
}

/// How often a waiting read asks whether to go on.
#[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
const POLL: Duration = Duration::from_secs(1);

/// Ends a read that waits.
pub fn cancel() {
    backend().cancel();
}

/// Shares `invitation` with phones held to this one, or nothing.
pub fn share(invitation: Option<&str>) -> Result<(), String> {
    backend().share(invitation)
}

/// Whether the system shows its own sheet while reading.
pub fn system_sheet() -> bool {
    backend().system_sheet()
}

/// Opens the system's NFC settings; the error says what to do instead.
pub fn open_settings() -> Result<(), NoSettings> {
    backend().open_settings()
}

/// Waits for NFC to be switched on or off ([`Backend::wait_for_change`]).
pub fn wait_for_change(timeout: Duration) -> Option<bool> {
    backend().wait_for_change(timeout)
}

/// What a platform's bridge answered: `ok` and fields, or `error` and why
/// (a word for the code to match, never shown).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn answer(reply: Result<String, String>) -> Result<Vec<String>, String> {
    let reply = reply?;
    let mut lines = reply.split('\n').map(str::to_owned);
    match lines.next().as_deref() {
        Some("ok") => Ok(lines.collect()),
        Some("error") => Err(lines.next().unwrap_or_else(|| "failed".into())),
        _ => Err(format!("unexpected answer: {reply}")),
    }
}

/// A bridge's state word.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn state(word: &str) -> State {
    match word.trim() {
        "ready" => State::Ready,
        "off" => State::Off,
        _ => State::Unavailable,
    }
}

/// What a bridge's refusal word means for a read. Words it does not know
/// are logged by the caller and count as an interrupted read.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn refusal(word: &str) -> ReadError {
    match word.trim() {
        "off" => ReadError::Off,
        "none" => ReadError::Unavailable(Unavailable::NoHardware),
        "no-activity" => ReadError::Unavailable(Unavailable::NotInFront),
        "cancelled" => ReadError::Cancelled,
        _ => ReadError::Unavailable(Unavailable::Interrupted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_answers_are_read() {
        assert_eq!(answer(Ok("ok\nAB90".into())), Ok(vec!["AB90".to_owned()]));
        assert_eq!(answer(Ok("ok".into())), Ok(vec![]));
        assert_eq!(answer(Ok("error\noff".into())), Err("off".to_owned()));
        assert_eq!(answer(Ok("error".into())), Err("failed".to_owned()));
        assert!(answer(Ok("what".into())).is_err());
        assert!(answer(Err("no VM".into())).is_err());
        assert_eq!(state("ready"), State::Ready);
        assert_eq!(state("off"), State::Off);
        assert_eq!(state("none"), State::Unavailable);
        assert_eq!(refusal("off"), ReadError::Off);
        assert_eq!(
            refusal("none"),
            ReadError::Unavailable(Unavailable::NoHardware)
        );
        assert_eq!(
            refusal("no-activity"),
            ReadError::Unavailable(Unavailable::NotInFront)
        );
        assert_eq!(refusal("cancelled"), ReadError::Cancelled);
        assert_eq!(
            refusal("java.lang.IllegalStateException: boom"),
            ReadError::Unavailable(Unavailable::Interrupted)
        );
    }

    /// Here there is no NFC unless a test sets one.
    #[test]
    fn computers_have_no_nfc() {
        assert_eq!(reader(), State::Unavailable);
        assert_eq!(card(), State::Unavailable);
        assert_eq!(read(), Err(ReadError::Unavailable(Unavailable::NoHardware)));
        assert_eq!(share(Some("DEXDROP1:X")), Ok(()));
        assert_eq!(open_settings(), Err(NoSettings));
        assert_eq!(wait_for_change(Duration::from_secs(5)), None);
    }

    /// Every message is a sentence for people: no platform words, no
    /// codes, and it says what to do.
    #[test]
    fn errors_say_what_to_do_in_plain_words() {
        let all = [
            ReadError::TimedOut,
            ReadError::Off,
            ReadError::Unavailable(Unavailable::NoHardware),
            ReadError::Unavailable(Unavailable::NotInFront),
            ReadError::Unavailable(Unavailable::Busy),
            ReadError::Unavailable(Unavailable::NotAllowed),
            ReadError::Unavailable(Unavailable::Interrupted),
            ReadError::Failed(NfcError::NotSharing),
            ReadError::Failed(NfcError::Version(2)),
            ReadError::Failed(NfcError::Lost(
                "android.nfc.TagLostException: Tag was lost.".into(),
            )),
            ReadError::Failed(NfcError::Corrupt),
            ReadError::Failed(NfcError::TooLong),
        ];
        for err in all {
            let text = err.to_string();
            assert!(err.worth_saying());
            assert!(text.ends_with('.'), "{text}");
            assert!(text.starts_with(char::is_uppercase), "{text}");
            for word in [
                "Exception",
                "error",
                "Error",
                "::",
                "0x",
                "APDU",
                "tag",
                "Tag",
            ] {
                assert!(!text.contains(word), "{text} says {word}");
            }
        }
        assert!(!ReadError::Cancelled.worth_saying());
        assert!(ReadError::Off.to_string().contains("Settings"));
        assert!(NoSettings.to_string().contains("Settings"));
    }
}
