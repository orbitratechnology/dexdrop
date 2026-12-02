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

use std::sync::{Arc, RwLock};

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

/// Why a read gave no invitation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The user cancelled (the app's sheet, or iOS's).
    Cancelled,
    /// No phone came near in time.
    TimedOut,
    /// NFC is switched off (Android).
    Off,
    /// The device cannot read now, and why.
    Unavailable(String),
    /// A phone was read, but gave no invitation.
    Failed(NfcError),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Cancelled => f.write_str("Cancelled."),
            ReadError::TimedOut => {
                f.write_str("No phone came near. Hold the backs of the phones together.")
            }
            ReadError::Off => f.write_str("NFC is off. Switch it on in the system's settings."),
            ReadError::Unavailable(why) => write!(f, "NFC is not available: {why}"),
            ReadError::Failed(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for ReadError {}

/// How long a read waits for a phone (iOS's own sheet gives up after 60 s).
pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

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
    /// UI thread.
    fn read(&self, keep: &dyn Fn() -> bool) -> Result<String, ReadError>;

    /// Ends a [`Backend::read`] that waits: it answers
    /// [`ReadError::Cancelled`].
    fn cancel(&self);

    /// Shares `invitation` with the phones that read this one, until
    /// another replaces it; `None` shares nothing.
    fn share(&self, invitation: Option<&str>) -> Result<(), String>;

    /// Opens the system's settings where NFC is switched on.
    fn open_settings(&self) {}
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
        Err(ReadError::Unavailable("this device has no NFC.".into()))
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
const POLL: std::time::Duration = std::time::Duration::from_secs(1);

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

/// Opens the system's NFC settings.
pub fn open_settings() {
    backend().open_settings();
}

/// What a platform's bridge answered: `ok` and fields, or `error` and why.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn answer(reply: Result<String, String>) -> Result<Vec<String>, String> {
    let reply = reply?;
    let mut lines = reply.split('\n').map(str::to_owned);
    match lines.next().as_deref() {
        Some("ok") => Ok(lines.collect()),
        Some("error") => Err(lines.next().unwrap_or_else(|| "Android refused.".into())),
        _ => Err(format!("Unexpected answer from Android: {reply}")),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_answers_are_read() {
        assert_eq!(answer(Ok("ok\nAB90".into())), Ok(vec!["AB90".to_owned()]));
        assert_eq!(answer(Ok("ok".into())), Ok(vec![]));
        assert_eq!(answer(Ok("error\noff".into())), Err("off".to_owned()));
        assert!(answer(Ok("what".into())).is_err());
        assert!(answer(Err("no VM".into())).is_err());
        assert_eq!(state("ready"), State::Ready);
        assert_eq!(state("off"), State::Off);
        assert_eq!(state("none"), State::Unavailable);
    }

    /// Here there is no NFC unless a test sets one.
    #[test]
    fn computers_have_no_nfc() {
        assert_eq!(reader(), State::Unavailable);
        assert_eq!(card(), State::Unavailable);
        assert!(matches!(read(), Err(ReadError::Unavailable(_))));
        assert_eq!(share(Some("DEXDROP1:X")), Ok(()));
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(ReadError::Off.to_string().contains("settings"));
        assert!(
            ReadError::Failed(NfcError::NotSharing)
                .to_string()
                .contains("Receive")
        );
    }
}
