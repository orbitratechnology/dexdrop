# Release notes

## 0.1.0 — first store release (unreleased)

The first DexDrop for Google Play and on GitHub Releases: file transfer
between your own devices, direct and encrypted end to end, with no
account and no cloud. Google Play's text is
`deploy/play/store/en-US/release_notes.txt`.

### What works

- **Finding devices:** on the same network (Bonjour, Android's NsdManager,
  mDNS), over Bluetooth with no network in common, by holding two phones
  close, by an 8-character code, a QR code (scanned live or from a
  picture), an invitation link, or by tapping two Android phones (NFC).
- **Trust:** mutual TLS 1.3 between devices, a 6-digit verification number
  on both screens, and a request the receiver accepts, unless it trusts
  the sender and allowed it.
- **Over the internet:** Iroh, a direct path where NAT allows it, else an
  encrypted relay; the route is always shown. Browsers send and receive at
  dexdrop.vercel.app.
- **Transfers:** any file type and size, folders on computers, many files
  at once; BLAKE3 checks on every chunk and file; nothing overwritten
  unless you choose *Replace*; free space checked; pause, resume,
  reconnect after a dropped connection, resume after restarting.
- **Android:** the media browser (photos, videos, music) sends items in place
  with the granular media permissions; the system picker for documents; the
  share sheet; installed apps sent as APKs; transfers and reachability with
  the app closed (a foreground service and its notification); the device key
  in the Android Keystore; Android 16 (API 36), no backups of the app's
  data.
- **Computers:** native dialogs, drag and drop, keyboard shortcuts, a
  menu-bar or tray panel, a global shortcut, notifications, *Show in
  folder*; Universal Clipboard between trusted devices (off by default).
- **Command line:** `dexdrop` sends, receives and benchmarks.

### Tested

Every CI run builds every platform and checks it: engine, protocol and
adversarial tests on Linux, Windows and macOS; headless UI tests; the
packaged apps on Linux, Windows and macOS receiving from the CLI; the
Android emulator and the iOS Simulator driven through their UI (discovery,
code and QR pairing, sending with pause and resume, the media browser, the
foreground service); a browser over the internet relay. docs/STATUS.md has
the details and docs/TESTING.md the commands.

### Known limitations

- **Not yet run on physical phones**: the Android emulator and the iOS
  Simulator only. Discovery and setup times and real Wi-Fi throughput are
  not measured yet (STATUS, What's next 1).
- **iPhone and iPad**: no App Store or TestFlight release yet (needs the
  Apple Developer Program and the Hotspot and NFC entitlements).
- **macOS and Windows** builds are not signed with a Developer ID or a
  code-signing certificate: macOS needs *right-click › Open* the first
  time, Windows SmartScreen warns. The macOS key stays in a file until
  signed builds allow the Keychain.
- **Phones cannot pick folders**, and iOS has no share extension yet.
- **Internet transfers** use n0's free public relays, without an SLA, until
  the project runs its own.
- **No self-updates** on computers: download new versions from Releases.
- A 20 GB transfer has not been run.
