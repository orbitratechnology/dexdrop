# Scanning QR codes live

*Scan QR* (the *Enter a code* sheet, Receive's *Take from their QR* sheet) opens the
camera full screen and reads every frame until it sees a DexDrop
invitation, or the web page's link to one (ADR-016). The scanner then
closes by itself and the invitation goes where a typed or pasted one goes:
Send sends what was chosen at once, and Receive takes a sender's files.
Other QR codes (a menu, a Wi-Fi code) are passed over, so the user never
aims twice and never presses a shutter.

NSH 0.7.2 and 0.8.0 have no camera preview or code scanner: `nsh-extra`'s
camera takes one photo with the system's camera. So the scanner is
DexDrop's own (`crates/dexdrop-scan`). Where it is not available
(computers, simulators, a device without a camera), *Scan QR* takes a photo
and reads it as before, and *QR picture* reads a screenshot.

## The platforms

| | Camera | Reads the code |
|---|---|---|
| Android | `ScannerActivity`: Camera2, back camera, upright, a dimmed viewfinder square with marked corners, a line of help, Cancel | DexDrop's decoder (`dexdrop_core::invitation::read_qr_luma`, the `rqrr` one pictures are read with) on each frame's brightness |
| iOS | A full-screen view controller on `AVCaptureSession` with an `AVCaptureVideoPreviewLayer`, a line of help, Cancel | AVFoundation's QR detection (`AVCaptureMetadataOutput`, `AVMetadataObjectTypeQRCode`) |

**Android** (`android/src/dev/dexdrop/scan/`, built into `android/scan.aar`
by `scripts/build-aar.sh scan`):

- `ScanBridge.open()` starts the activity and waits until its camera runs.
  The activity asks for the camera the first time; NSH's manifest declares
  `CAMERA` already, and the aar declares it again with the camera as not
  required.
- Each frame's Y plane, packed and at most 1280 × 960, waits for the Rust
  side, which takes the newest (`nextFrame`).
  - Frames wider than 960 pixels are halved before reading (`halve`): a
    code filling the viewfinder keeps modules several pixels wide, and
    reading takes a quarter of the time.
- Once Rust reads an invitation it closes the activity (`close`).
- Cancel, back or leaving the app close it too, and the scan answers
  "cancelled".
- The Java knows nothing of invitations: one decoder, in Rust, serves
  photos, pictures and frames.

**iOS** (`src/ios.rs`, `objc2-av-foundation` and `objc2-ui-kit`):

- It asks for the camera the first time (`requestAccessForMediaType`).
- It builds the session and presents the scanner over the app's front
  controller, and starts the session off the main thread.
- AVFoundation calls the scanner on the main queue with each QR code. The
  scanning thread checks whether it is an invitation, then stops the
  session and dismisses the scanner.
- The camera's usage text is the app's (`nsh.json`); the crate words it the
  same.

## Errors

- A refused camera says *DexDrop may not use the camera: allow it in the
  system's settings.*
- A camera that cannot start says why.
- Cancelling says nothing.

## Tests

- `cargo test -p dexdrop-core luma`: frames as a camera gives them (an
  invitation, its web link); another QR code and an empty frame say so.
- `cargo test -p dexdrop-scan`: the bridge's answers and frames; a
  1280 × 960 frame halved and still read; no live scanning on computers.
- `cargo test -p dexdrop-app --test scan`: a fake scanner that sees codes
  in turn:
  - A menu's QR code is passed over, and the invitation after it sends at
    once.
  - Cancel leaves the page as it was.
  - A refused camera says how to allow it.
  - Receive takes a sender's invitation.
- `tests/camera.rs` still covers the photo where nothing scans live.
- Type-checks for both phones from any host:
  `cargo clippy -p dexdrop-scan --target aarch64-linux-android` and
  `--target aarch64-apple-ios` (`docs/TESTING.md`). The Java is checked by
  `scripts/build-aar.sh scan` (javac, d8, and aapt2 linking the manifest).

**Not yet checked on hardware**: emulators and simulators have no real
camera to point at a code. On phones, check:

1. Android and iPhone, scanning another device's Receive code and a
   sender's invitation.
2. The first-time camera prompt: allowed, and refused.
3. Cancel, back, and leaving the app while scanning.
4. A screen's glare, a small code at arm's length, and a dark room.
