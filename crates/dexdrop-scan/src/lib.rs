//! Live QR scanning (docs/SCANNING.md, ADR-016): the camera full screen,
//! reading every frame, until it sees a DexDrop invitation (or a link to
//! one); the scanner then closes by itself and hands the invitation over.
//! Other QR codes are passed over, so the user never has to aim twice.
//!
//! | | Camera | Reads the code |
//! |---|---|---|
//! | Android | `ScannerActivity` (Camera2, upright, a viewfinder) | DexDrop's decoder, `dexdrop_core::invitation::read_qr_luma`, on the frames' brightness |
//! | iOS | A view controller on `AVCaptureSession` | AVFoundation's own QR detection (`AVCaptureMetadataOutput`) |
//!
//! Elsewhere (computers, simulators, headless tests unless they
//! [`set_backend`] a fake) there is none, and the app takes a photo of the
//! code or reads a picture of it instead.

use std::sync::{Arc, RwLock};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;

/// Why a scan gave no invitation (a cancel is `Ok(None)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanError {
    /// The user does not let DexDrop use the camera.
    Denied,
    /// No camera, or it could not start, and why.
    Unavailable(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::Denied => {
                f.write_str("DexDrop may not use the camera: allow it in the system's settings.")
            }
            ScanError::Unavailable(why) => write!(f, "The camera could not start: {why}"),
        }
    }
}

impl std::error::Error for ScanError {}

/// A platform's scanner, or a test's fake.
pub trait Backend: Send + Sync {
    /// Whether this device can scan live.
    fn available(&self) -> bool;

    /// Shows the scanner until it sees a code `wanted` takes (an
    /// invitation), and gives that code; `None` when the user cancels.
    /// Blocks: call it off the UI thread.
    fn scan(&self, wanted: &(dyn Fn(&str) -> bool + Sync)) -> Result<Option<String>, ScanError>;
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct NoScanner;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl Backend for NoScanner {
    fn available(&self) -> bool {
        false
    }

    fn scan(&self, _: &(dyn Fn(&str) -> bool + Sync)) -> Result<Option<String>, ScanError> {
        Err(ScanError::Unavailable(
            "this device has no camera to scan with.".into(),
        ))
    }
}

static BACKEND: RwLock<Option<Arc<dyn Backend>>> = RwLock::new(None);

/// Replaces the platform's scanner with `backend` (a test's fake) for the
/// whole process; `None` goes back to the platform's.
pub fn set_backend(backend: Option<Arc<dyn Backend>>) {
    *BACKEND.write().unwrap_or_else(|e| e.into_inner()) = backend;
}

fn backend() -> Arc<dyn Backend> {
    if let Some(backend) = BACKEND.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return backend.clone();
    }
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
        Arc::new(NoScanner)
    }
}

/// Whether this device can scan live.
pub fn available() -> bool {
    backend().available()
}

/// Scans until a DexDrop invitation (or a link to one) shows: its text, or
/// `None` when the user cancels.
pub fn scan_invitation() -> Result<Option<String>, ScanError> {
    backend()
        .scan(&dexdrop_core::invitation::is_invitation)
        .map(|code| code.map(|text| text.trim().to_owned()))
}

/// What a bridge answered: `ok`, `cancelled`, or `error` and why.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn opened(reply: &str) -> Result<bool, ScanError> {
    let mut lines = reply.split('\n');
    match lines.next() {
        Some("ok") => Ok(true),
        Some("cancelled") => Ok(false),
        Some("error") => Err(match lines.next() {
            Some("denied") => ScanError::Denied,
            Some("no-camera") => ScanError::Unavailable("this device has no camera.".into()),
            Some(why) => ScanError::Unavailable(why.to_owned()),
            None => ScanError::Unavailable("the camera refused.".into()),
        }),
        _ => Err(ScanError::Unavailable(format!(
            "unexpected answer: {reply}"
        ))),
    }
}

/// A frame from Android's bridge: width and height (4 bytes each,
/// big-endian), then the brightness of each pixel.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn frame(bytes: &[u8]) -> Option<(usize, usize, &[u8])> {
    let (head, luma) = bytes.split_at_checked(8)?;
    let w = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
    let h = u32::from_be_bytes(head[4..].try_into().ok()?) as usize;
    (w > 0 && h > 0 && luma.len() >= w.checked_mul(h)?).then_some((w, h, luma))
}

/// A frame wider than 960 pixels at half its size (each pixel the mean of
/// four): a QR code filling the viewfinder keeps modules several pixels
/// wide, and reading it takes a quarter of the time.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn halve(w: usize, h: usize, luma: &[u8]) -> (usize, usize, std::borrow::Cow<'_, [u8]>) {
    if w <= 960 {
        return (w, h, std::borrow::Cow::Borrowed(luma));
    }
    let (hw, hh) = (w / 2, h / 2);
    let mut out = Vec::with_capacity(hw * hh);
    for y in 0..hh {
        let (a, b) = (&luma[2 * y * w..], &luma[(2 * y + 1) * w..]);
        for x in 0..hw {
            let sum = a[2 * x] as u16 + a[2 * x + 1] as u16 + b[2 * x] as u16 + b[2 * x + 1] as u16;
            out.push((sum / 4) as u8);
        }
    }
    (hw, hh, std::borrow::Cow::Owned(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_answers_are_read() {
        assert_eq!(opened("ok"), Ok(true));
        assert_eq!(opened("cancelled"), Ok(false));
        assert_eq!(opened("error\ndenied"), Err(ScanError::Denied));
        assert!(matches!(
            opened("error\nno-camera"),
            Err(ScanError::Unavailable(_))
        ));
        assert!(opened("what").is_err());
    }

    #[test]
    fn frames_are_read() {
        let mut bytes = vec![0, 0, 0, 2, 0, 0, 0, 3];
        bytes.extend_from_slice(&[9; 6]);
        assert_eq!(frame(&bytes), Some((2, 3, &[9u8; 6][..])));
        assert_eq!(frame(&bytes[..10]), None);
        assert_eq!(frame(&[0; 8]), None);
        assert_eq!(frame(&[1, 2]), None);
    }

    #[test]
    fn large_frames_are_halved_and_still_read() {
        let small = [1u8, 3, 5, 7];
        assert_eq!(&*halve(2, 2, &small).2, &small);
        let (w, h, out) = halve(1280, 2, &[100u8; 1280 * 2]);
        assert_eq!((w, h, out.len()), (640, 1, 640));
        // A frame as a phone's camera gives it: still read after halving.
        let text = "DEXDROP1:ABCDEFGHIJKLMNOP";
        let (side, modules) = dexdrop_core::invitation::qr_matrix(text).unwrap();
        let (fw, fh, scale) = (1280, 960, 12);
        let mut luma = vec![230u8; fw * fh];
        let (x0, y0) = (fw / 2 - side * scale / 2, fh / 2 - side * scale / 2);
        for y in 0..side * scale {
            for x in 0..side * scale {
                if modules[(y / scale) * side + x / scale] {
                    luma[(y0 + y) * fw + x0 + x] = 25;
                }
            }
        }
        let (w, h, half) = halve(fw, fh, &luma);
        assert_eq!(
            dexdrop_core::invitation::read_qr_luma(w, h, &half).unwrap(),
            text
        );
    }

    #[test]
    fn computers_scan_nothing_live() {
        assert!(!available());
        assert!(scan_invitation().is_err());
    }
}
