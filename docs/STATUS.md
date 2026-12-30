# Status against the PRD

Legend: **Done** (implemented and tested), **Partial**, **Open**.
"Verified" means exercised in this repository's tests, by running the app on
Linux, or by the end-to-end checks that drive the packaged apps on GitHub's
Windows, macOS and Linux runners and the iOS Simulator in CI. Since 11
December 2026 CI builds and checks macOS and iOS only when a run asks for
them (docs/TESTING.md, "CI"): what this page says of them was verified
before, and is not checked again on every run.

## Platforms (PRD 8.1, Phase 0 exit criteria)

| Target | Build | Run / validate | Notes |
|---|---|---|---|
| Linux x86_64 | Done (`nsh package --target linux`, 15 MB tarball) | Verified: two app instances discover each other and transfer; CLI ⇄ app; 300 MB byte-identical. In CI (under Xvfb), the packaged app is started on every CI run by `scripts/desktop-check.py`: the CLI on the same machine discovers it, sends a file and a folder (4 files, 5.3 MB, nested, with an empty file) that the app accepts and receives byte-identical, and the app records the transfer as completed (screenshots in `docs/screenshots/desktop/`) | Needs GTK 4.14+ (Ubuntu 24.04+) |
| Android | Done, here and in CI (APK, and for Google Play an App Bundle signed with the upload key: docs/PLAY.md; arm64-v8a + armeabi-v7a + x86_64, targetSdk 36, no backups, versionCode = the CI run, adaptive and themed icon; signed with the release keystore once its secrets are set, else a debug key per run: `docs/PACKAGING.md`) | Checked end to end in an Android 14 emulator on every CI run by agent-device (`scripts/android-emu-check.sh`, screenshots in `docs/screenshots/android/`): launch and tabs; discovery both ways through the system's NsdManager against the CLI running inside the emulator; 3 MB sent with the pairing code (read through its screen-reader label) and 200 KB with the invitation read from the sheet's QR code, both accepted in the app and verified; the identity key in the Android Keystore (identity.json holds only the certificate); a 24 MB file picked in the system's file picker, sent under the foreground `dataSync` service with its progress notification, paused and resumed from the app, received byte-identical; the Apps page and an app sent as its APK (CI runs 89 to 91); the media browser: the granular `READ_MEDIA_*` permissions granted, the check's own photo listed, chosen and sent in place with no copy in the app's storage (ADR-009, CI run 103). Not yet run on a phone | Discovery uses the system's `NsdManager` through a Java bridge (`crates/dexdrop-net/android/`, packaged as an Android library from the crate's `Cargo.toml`), reached with the Java VM NSH 0.7.0 sets in `ndk-context`, on every Android version NSH supports (8+); no multicast lock, so no battery cost while browsing (ADR-006). Manifest entries, the adaptive icon and the launch screen come from `nsh.json` and the crates' metadata; nothing rewrites the APK. The emulator is behind its own NAT, so phone ⇄ computer discovery needs a real phone. |
| Web | Done (static site) | CI: headless Chrome sends text to the CLI over the internet through its Iroh relay, and takes a file the CLI sends (`app/e2e/web.test.ts` with NSH 0.10's web test runner; Playwright stood in for it until 0.10) | One page (FR-083, ADR-012) laid out as the apps' Home, built from the same `ui` layer: the radar with this browser in its middle and the device orbiting it, Send and Receive as hero buttons at the bottom, and bottom sheets for what to send (Files, Text) and for the invitation (Paste inside the field); with a device's invitation it sends files or written text, or takes what the device sends to a browser and saves it; the verification number, a progress ring, the outcome's illustration. Responsive from 320 pt phones to desktops (one centered column at most 520 pt wide, the sheets as cards on wide windows), 44 pt targets on touch, safe areas. Installable and full height (standalone manifest with a maskable icon and narrow and wide screenshots, `viewport-fit=cover` with safe-area padding, the browser's bars in the page's background in light and dark, no service worker, nothing cached); description, canonical address, Open Graph and Twitter cards with a 1200 × 630 image, favicons (192 px and `favicon.ico`), one JSON-LD graph (publisher, site, page, `WebApplication`), the app's name and purpose as crawlable text on the loading screen, semantic markup from the app (`h1`/`h2`, `main`, `p`, `footer`, links), the tab titled as the page, robots.txt and a sitemap (`deploy/web/finish.py`, ADR-012) |
| Windows | Done in CI (`nsh package --target windows`) | Verified in CI: engine tests and throughput bench pass; the packaged app is started on every CI run by `scripts/desktop-check.py`: the CLI on the same machine discovers it, sends a file and a folder (4 files, 5.3 MB, nested, with an empty file) that the app accepts and receives byte-identical, and the app records the transfer as completed (screenshots in `docs/screenshots/desktop/`) | Not yet tried by hand on a Windows PC |
| macOS | CI on `macos-15` (free for this public repository) | Verified in CI: the packaged app is started on every CI run by `scripts/desktop-check.py`: the CLI on the same machine discovers it, sends a file and a folder (4 files, 5.3 MB, nested, with an empty file) that the app accepts and receives byte-identical, and the app records the transfer as completed (screenshots in `docs/screenshots/desktop/`); the app also lists the CLI as a trusted nearby device | Unsigned, local use only. Uses the system's Bonjour service; macOS 15 asks before an app uses the local network, and the prompt shows `NSLocalNetworkUsageDescription` from `nsh.json` (the CI check answers Allow) |
| iOS | CI on `macos-15` (`ios-simulator`) | Verified in the iOS Simulator by agent-device on every CI run (`scripts/ios-sim-check.sh`, screenshots in `docs/screenshots/ios/`): launch and tabs; the app and the CLI on the Mac discover each other; a 3 MB file sent with the pairing code (read through its screen-reader label) and a 200 KB file sent with the invitation link, both accepted in the app and received byte-identical; the photo library browsed in the app with full access allowed, the check's photo added (ADR-009, CI run 105), and a document picked in place from Files (one copy only, CI run 110). Not yet run on a device | Devices discover through the system's Bonjour service (`dns_sd`), declared in `NSBonjourServices` with `NSLocalNetworkUsageDescription`; the simulator build uses the mdns-sd responder, because the Mac's mDNSResponder refuses simulator apps on CI (local-network trust check) |

## App design

The app is built for people who are not technical: few words, an icon on
every action, and the platform's own controls where NSH has them.

- **Navigation:** three tabs, *Share*, *History* and *Settings*, each a
  native navigation stack (`nav_stack`, back by swipe or the system's back
  button). The tab bar is the system's (`UITabBar`, Liquid Glass on iOS 26,
  SF Symbols filled while selected; Material 3 Expressive on Android, in the
  pages' background with the app's own SVG icons, both from NSH 0.9 without
  a bridge of DexDrop's, 2026-12-09); desktops and the web get a sidebar
  with the same tabs. Under NSH 0.8.0 the pages beneath Android's bar took every press
  on a tab, and no tab switched on phones (worked around 2026-12-03 with a
  view of the bar's size; NSH 0.8.1 fixed it, #4056, and the bar sits on
  the pages again; ADR-006). Pressing the tab already
  shown goes back to its root, and at the root scrolls it to the top. The
  bar shows on the tab roots only: on phones every page pushed above them
  (Send, Receive, a transfer, a History entry, the media browser, …) has
  the whole height, the bar leaving with the push (NSH's
  `hides_bottom_bar_when_pushed`, 2026-12-03). Switches are the system's on phones (`UISwitch`, Material), and the
  file-conflict choice, the History filter and the media browser's
  categories (each with its icon elsewhere) use iOS's segmented control;
  NSH has no native one on Android or the desktops. On a wide desktop
  window the app's logo and name are in the sidebar and Home has no
  header, so the radar has the height.
- **Share (home):** two large *Send* and *Receive* buttons, nearby devices as
  avatars (tap one to send to it), what is moving now, and recent
  transfers.
- **Theme:** one indigo accent on cool neutrals (`app/theme.json`), with a
  near-black dark mode; every page paints the theme's background, so light
  and dark look the same everywhere. iOS keeps the system's large,
  transparent header; Android's header follows the theme and never covers
  the page.
- **Send:** Photos, Videos or Files on phones (Files or Folder on
  desktops, plus drag and drop onto a drop zone), picked photos and
  videos as a grid of previews (a video's frame with the play mark: the
  library's thumbnail, or the system's thumbnailer for a file — Android's
  `ThumbnailUtils`, Windows' shell thumbnails, Quick Look on the Mac,
  `ffmpegthumbnailer` or Totem's on Linux where installed) and other
  files with their kind and size, then *Choose
  device*: a radar with the nearby devices, or *Use a code*. While the
  system hands over picked files, a card says so ("Getting your photos…",
  "Preparing 12 files…").
- **Receive:** one screen without scrolling (2026-12-04): this device's
  pass card (its avatar on the card's edge, its name, *Ready to receive*,
  the QR code and the code under it), three round icon buttons under it
  (Copy invitation, Copy browser link, *Take from their QR*, whose choices
  open in a sheet; no words to overflow), and one group for a
  device not on this Wi-Fi (the direct link; NFC when it is off). A shown
  invitation (Send › Show an invitation) uses the same pass card. *Enter a
  code* is a bottom sheet over the page, its field focused and Paste
  inside it (`tests/passes.rs`). Opening Receive is not needed
  to receive (the device listens and is visible all the time). Leaving it
  closes only what it showed: a token handed over Bluetooth and a direct
  link a handover started stay until used or idle, and its code and QR
  code renew themselves while it shows (ADR-020, 2026-12-03).
- **Incoming request:** a bottom sheet with the sender, what it sends, the
  verification number to compare and *Accept* / *Decline*; trust and
  what to do with existing files are under *Options*.
- **Transfer:** a progress ring with speed and time left, *Pause* /
  *Resume* (*Retry* after a failure), *Cancel* (confirmed with the system's
  alert), *Reconnecting* while a dropped connection is retried, and a check
  mark when done, with *Share or save* on phones and *Show in folder* on
  desktops; its files are listed with previews.
- **History details:** each past transfer opens a screen with its photos,
  outcome, the other device, when, how long, average speed, route,
  encryption, issues, the folder it went to and every file (up to 100,
  previews for the first 24), each opening on a tap.
- **Apps (Android):** a fourth Send tile lists the installed apps with
  their icon, name, version, size and last update (system apps behind a
  switch) and APK files from the phone's files; chosen apps are copied as
  `"Name 1.2.apk"` (apps installed as split APKs go as a folder of APKs).
  APKs anywhere in the app show the app they install. DexDrop does not
  install apps: a received APK opens in the share sheet, as other files do
  on phones (ADR-025: no `REQUEST_INSTALL_PACKAGES`, so no Play
  declaration), and the user installs it from their Files app. Seeing
  other apps needs a `<queries>` entry (declared by dexdrop-net's
  `Cargo.toml`); CI reads it back from the packaged APK, and fails if the
  manifest asks to install apps.
- **Media browser (ADR-009, docs/FILE_SELECTION.md):** phones browse
  their photos, videos, audio and large files in the app (Android's
  MediaStore, iOS's PhotoKit), several at once, and send them in place:
  nothing is copied. Files uses the system's document picker in place on
  both phones. Before a Play Store release, Google Play must accept the
  photo and video permission declaration (ADR-009). CI runs the browser on the
  Android emulator and the iOS simulator (list, thumbnails, add without a
  copy; runs 103 and 105); not yet on a phone. Files on iPhone opens
  documents in place too (bookmarks, security scope; checked on the
  simulator, CI run 110: picked, added, no copy).
- **No media Recent on phones (ADR-008, superseded by ADR-009's
  browser):** showing a phone's newest
  photos and videos takes a broad photo permission (Android's
  `READ_MEDIA_IMAGES`/`READ_MEDIA_VIDEO`, which Google Play restricts to
  apps whose core use needs them; iOS's full photo library). Phones send
  photos, videos and files through the system's pickers, which need none;
  computers keep Recent files (their folders need no permission). CI fails
  an APK that asks for a photo, video or storage permission, and the
  simulator check fails an app that declares photo library access.
- **Lists and images, as NSH recommends:** every list that can grow
  (History, this session's transfers, a transfer's files, the Send
  selection's photo grid and files, Apps, trusted devices) is a
  `virtual_list` in the page's scroll view (`ListViewport::Parent`),
  keyed by id, with separators and estimated row sizes, so only rows near
  the screen exist; rows read their data through the row's position, as
  recycled cells must. Bounded content (settings groups, the avatar
  picker, nearby devices) stays plain. Icons are SVG assets
  (`asset!("icons/…")`, shipped with `registry.assets(assets!())`,
  checked at build time) tinted to the theme; photos decode at the size
  they are shown, with the file's icon underneath until (or unless) they
  draw. `cargo run` lays the assets out for the desktop runner
  (`dev_assets`).
- **Performance, against NSH's guide:** measured headless by
  `app/tests/perf.rs`, which counts the mount items each step sends. Idle
  screens send nothing (animations are native keyframes; no signal is
  written per frame; no scroll listeners). A history of 2,000 costs about
  what one of 20 does to open (virtualized). Tabs stay mounted, invisible
  while another shows, so coming back to one sends 3 mount items, where
  it rebuilt the page (≈1,300) before; a video pauses while its tab is
  away. History has a signal of its own, so transfer progress does not
  re-filter it; the Send selection reads file sizes off the engine thread
  and removing a file updates the list in place; app rows rebind on
  recycle instead of being rebuilt. To watch a device: `NSH_FPS=1` (frame
  rate, frame and commit cost) on any build, `--release` for numbers.
- **Player:** videos play, and photos show, inside the app (NSH's
  `video`, with the platform's own controls: AVPlayer, MediaPlayer,
  GStreamer through GTK, Media Foundation), from the Send selection, a
  transfer, History or its details, with length, resolution and size,
  and Share or save (phones) / Show in folder and Open in another app
  (computers). On Linux GTK ends the app when GStreamer's `playbin` is
  missing, so the player checks for the plugin first and says what to
  install. Windows builds enable NSH's `media` feature. Songs and
  recordings (mp3, m4a, aac, wav, flac, ogg, opus, aiff) play too, with
  NSH's audio player: Play and Pause, the position to drag, its length
  (ADR-023, `tests/viewer.rs`); a song chosen to send plays from its row.
- **Sounds:** a short chime when a request comes in and another when a
  transfer finishes, while DexDrop is in front; in the background the
  notification plays the same sound (Settings › Receiving › Sounds, on by
  default; ADR-023, `tests/sounds.rs`). Android's background
  notifications keep the system's sound.
- **History side by side:** on a wide window (iPad landscape, a computer
  960 pt and wider) History is NSH's split view, its list beside the
  details of the transfer chosen (ADR-023, `tests/split.rs`).
- **iOS bar buttons:** Transfer has Pause/Resume and More (Stop) as
  UIKit's own navigation-bar buttons, History More (Clear History), a
  past transfer More (Remove from History) (ADR-023, `tests/header.rs`).
- **My Devices** (ADR-026): the user's own devices, added once (a nearby
  device pressed, or the code its Receive shows; both screens show the same
  number and the other confirms), then always connected (one connection
  kept to each, pinged, remade by itself; Home and Settings show how), the
  clipboard shared and files accepted without asking, with no file ever
  sent first (`tests/mydevices.rs` in dexdrop-net and the app). Not yet:
  remembering where a device answered across restarts; a lasting link over
  Bluetooth.
- **Universal Clipboard** (ADR-024): copy on a trusted device, paste on
  another with the normal paste. Opt-in (Settings › Universal Clipboard,
  Images too, each trusted device's Share clipboard). Computers notice
  copies themselves (Windows' and macOS's change counters, Linux's text),
  window open or closed; Android while DexDrop is open; iPhones with one
  tap on Home. Text, text with formatting, images (not Android); the best
  way per item: the network in common, Bluetooth for short text with no
  network, the internet. A link that arrives opens from its toast in one
  tap (Open). No echo, newest wins, stale items refused,
  nothing kept (`tests/clipboard.rs` in dexdrop-net and the app,
  `tests/clipboard_phone.rs`). Not yet: files, rich text read from the
  clipboard (NSH reads plain text and images), Android in the background
  (Android forbids it), and a check on real devices of each system's
  counter and Bluetooth path.
- **App icon:** the project's artwork (a blue rounded square, two white
  arrows) per platform as NSH's packaging guide asks: transparent on
  Windows, Linux, Android and the web, on Apple's 824 px grid on macOS,
  opaque on white for iOS (with a launch screen), and an adaptive, themed
  icon on Android 8+ (`docs/PACKAGING.md`).
- **Icons:** devices carry their system's mark (Apple, Windows, Android,
  Linux, the browser's globe); files an icon per kind with their format on
  a colored tag (PDF, XLSX, CSV, HTML, SVG, GIF, APK, DMG, EXE, DEB, …).
- **Avatars:** each device chooses an emoji on one of eight colors in
  Settings; others see it (mDNS TXT `a`, and the handshake's hello, whose
  new last field older builds ignore and read as none), on requests,
  transfers, trusted devices and history.
- **Icons:** 36 original 24 × 24 line icons (`app/assets/icons/`), embedded
  as SVG; file types and settings rows have their own colors; devices get
  an avatar with a platform badge.

## Functional requirements (PRD 6), audited 2026-11-23

Every requirement was checked against the code, the tests and the running
app: CI's device checks (Android emulator, iOS Simulator, macOS, Windows and
Linux desktops) and a live iOS 26 Simulator session (native-sim). Evidence
names the test or check; "Gap" is what is still missing.

| ID | P | Status | Evidence | Gap |
|---|---|---|---|---|
| FR-001 No account | P0 | Done | Starts on the home screen; no sign-in exists | |
| FR-002 Cryptographic identity | P0 | Done | Ed25519, OS credential store on Windows, Linux, iOS and Android (core unit tests, CI Windows keystore; Android Keystore through `android-native-keyring-store` with the context NSH sets, checked on CI's emulator) | macOS Keychain needs signed builds. The move of an older Android install's key (in its file) into the Keystore runs in CI's emulator: the app restarts on such an identity and keeps it, the key gone from the file |
| FR-003 Device name | P0 | Done | The system's name where people know it (a computer's name tidied, an Android phone's model), else kind and ID (`iPhone DSO6`); generated host names skipped (engine unit test); rename in Settings (UI test) | |
| FR-004 Local-network explanation | P0 | Done | iOS/macOS: one screen before discovery starts, then the system prompt (UI test `explains_the_local_network_once`, engine test, seen in the iOS Simulator); plist strings set | Android 17's permission (target API 37) when the target moves |
| FR-005 Empty states | P0 | Done | Home: looking; on a blocked network or after 8 s with nobody, *Show my code* and *Enter a code* buttons (`home_without_devices_offers_codes_and_remembers_one`); History, Trusted devices, browser preview | |
| FR-010 Discover on LAN | P0 | Done | Bonjour (`dns_sd`) on Apple devices, NsdManager on Android (an advertisement Android accepts but never publishes is registered again after 4 s), mdns-sd elsewhere; CI: both directions on Android, iOS, macOS; desktop CLI→app. Apple devices also find and reach each other over peer-to-peer Wi-Fi (AWDL) with no network in common, shown as "Directly over Wi-Fi" (docs/CONNECTIVITY.md 4.2) | Real cross-device pairs (phone ⇄ computer) not run; AWDL not yet run on two devices (CI's Macs have no Wi-Fi) |
| Bluetooth discovery and handover | — | Partial | Devices with no network in common find each other over Bluetooth LE and show in Nearby; sending to one asks it over Bluetooth for a single-use invitation, which carries a direct link it starts for the transfer when it can host, and the file goes over that (ADR-018, `tests/ble.rs` with loopback radios) | Every platform has its radio: Android (`BleBridge`), iPhones and Macs (CoreBluetooth, `ble/apple.rs`), Windows (WinRT, `ble/win.rs`), Linux (BlueZ, `ble/linux.rs`). Two Android phones with Wi-Fi Aware hand over to an Aware data path (no prompt, Wi-Fi kept; CONNECTIVITY 4.4a); an iPhone or Mac found over Bluetooth asks a sender that can host to, and takes the files over its network (`a_device_that_cannot_host_is_hosted_for_by_the_sender`). Run between two Android phones (2026-12-01): it worked only once Bluetooth and Wi-Fi were on, and each transfer waited 20 s and more for the system's "Connect" dialog; Android now asks once to turn Bluetooth on, opens the Wi-Fi switch when a transfer needs it and goes on, and joins another Android phone's group with no dialog (ADR-011 Android), to be checked again on the phones. Run again between two Android phones (2026-12-03), with Bluetooth on and Wi-Fi off: neither found the other; the 12-01 run had found each other over Wi-Fi. Reading cards, advertising and scanning now try again after a failure, and Settings and the diagnostics say what Bluetooth does (ADR-018); to be run again on the phones, with Settings › Export diagnostics from both if they still do not appear. Each device is listed once, saying how it was found (network, Bluetooth, Wi-Fi Aware), and Android phones also find each other over Wi-Fi Aware (CONNECTIVITY 4.4b, ADR-019). Run again (2026-12-03, later): Bluetooth and Wi-Fi Aware both found the other phone, but a send to a device found over Wi-Fi Aware went over the internet, and Settings said "looking" with both radios off. The receiver now hosts a Wi-Fi Direct group when Aware will not publish, a dead Aware session is replaced, the radios' state follows when all turn off, and the diagnostics say each transfer's route and why the direct link was last not used (ADR-018); to be run again on the phones, with Export diagnostics from both if a send still goes over the internet. Third run (2026-12-03): hosting a Wi-Fi Direct group failed with "Wi-Fi Direct is busy" on both phones, and Windows' Bluetooth list went stale until the app restarted; Android now waits for Wi-Fi Direct to be on, gives it the radio from Wi-Fi Aware when busy and tries again, and Windows (and BlueZ) start scanning and advertising again when the system stopped them (ADR-018, the third run); a PC with no Wi-Fi adapter has no direct link, which the diagnostics now say. Conflicts fixed (ADR-020, connecting): a device listed on the network but not answering is asked over the radio before the internet; a failed handover is asked again on the next try; two phones sending to each other share one Wi-Fi Direct group; a link slow to start is answered without after 60 s; Cancel stops connecting at once and a pause while connecting is kept; a lost Bluetooth offer is made again; an idle Aware link gives way to a group for a device without Aware; the Wi-Fi Direct address stays out of QR codes. Tested with loopback radios and links; to be run on the phones. Fourth run (2026-12-05): a device found over Wi-Fi Aware stayed "Reconnecting" for ever, and one found over Bluetooth took long to start; the Aware data path is now asked for in Android's order (the host's side first, then "ready", then the sender's), a new direct link is dialed again for 8 s rather than made again, and the Wi-Fi Direct and Bluetooth waits are shorter (ADR-018, the fourth run; `a_link_that_refuses_at_first_is_dialed_again`); to be run again on the phones |
| Bluetooth and Wi-Fi turned on when needed (beyond the PRD) | — | Partial | What the device has and what is on is checked first (`dexdrop_net::radios`: Android, Windows, Linux, the Mac's Wi-Fi); what it lacks is never asked for. What is off is asked for when the app comes to the front, when Receive opens and from Home's *Turn on …*: Android with its own prompts one at a time (Bluetooth's dialog, the location settings on Android 11 and earlier, the Wi-Fi panel), computers with one system alert and then directly; iPhones and Macs get CoreBluetooth's own alert. Said no to, it is asked again only after the background or on *Turn on …* (ADR-021, `app/tests/radios.rs`) | The prompts and the Windows, Linux and Mac switches to be checked on the devices |
| Bring close to send (beyond the PRD) | — | Partial | Every radio reports signal strength; a device held close is marked "Close by" and listed first (Home, Send), and with files chosen the clearly closest one is sent to after 3 s with Cancel; a moment away (400 ms) does not call it off (ADR-019, `dexdrop_core::proximity`, `tests/ble.rs`, `app/tests/close.rs`); Settings › "Send to a device held close", on by default | Thresholds and per-pair offsets not yet tuned on devices: a phone held to a Mac, a Windows and a Linux laptop, two laptops together; two Android phones with Bluetooth off over Wi-Fi Aware |
| FR-011 Device info | P0 | Done | Avatar, name, platform badge; no IP or port in the UI | |
| FR-012 Deduplicate | P0 | Done | Keyed by peer ID (engine) | |
| FR-013 Network changes | P0 | Done | Re-advertises on address change (5 s poll), refreshes the invitation showing and Iroh's paths, and retries interrupted sends at once; after returning from the background or waking from sleep (NSH `lifecycle`, `wake_count`) the same, and discovery restarts if it stopped; failed discovery retries by itself (2 s to 60 s), and what it had found fades meanwhile; a device's addresses come from its newest resolution, and Android re-resolves a changed TXT record (ADR-020); a send resumes when its device is seen again (ADR-014) | |
| FR-014 Denied permission | P0 | Done | Discovery failure says the network blocks it and points to the code; no prompt loop (the app never asks itself) | Done since NSH 0.7.1's `open_app_settings`: on iOS and Android, Home's blocked-network message and the media browser after a refusal offer Open Settings, and Settings › System settings opens DexDrop's page (`tests/device.rs`) |
| FR-015 Trusted devices | P1 | Done | Trust on accept (the request's switch, on by default), list, forget; trusted devices' transfers accepted without asking unless Settings turns it off (engine test `trusted_devices_can_auto_accept`) | |
| FR-016 Connection quality | P1 | Done | Measured MB/s only, after a transfer | |
| FR-020 QR invitation | P0 | Done | Receive page: QR + code, single-use tokens (CI iOS/Android: invitation read from the QR) | |
| FR-021 Join by invitation/code | P0 | Done | Code entry (sends on its eighth character), paste, QR from a camera or a picture (sends at once); a code entered before choosing files is kept for Send's button; SPAKE2 for codes, tried against up to 8 nearby devices (engine tests, `app/tests/camera.rs`, CI on iOS, Android, macOS) | |
| FR-022 Expiry | P0 | Done | 10 min, 5 attempts, replay rejected (engine tests `invitations_are_single_use`, `code_guesses_are_limited…`) | |
| FR-023 Confirm peer | P0 | Done | Name, platform and the 6-digit verification number on both screens | |
| FR-024 Camera QR | P1 | Done | Phones scan live (ADR-016, docs/SCANNING.md): "Scan QR" (the *Enter a code* sheet, Receive's *Their QR* sheet) opens the camera full screen until it sees an invitation or its web link, passing other codes over, and the invitation goes at once with nothing to press: Android's own scanner activity (Camera2, frames read by DexDrop's `rqrr` decoder in Rust), iOS's AVFoundation (`AVCaptureMetadataOutput`), in `crates/dexdrop-scan`; where nothing scans live, the system camera's photo is read (`nsh-extra`'s `camera`). Tested headless with a fake scanner (`app/tests/scan.rs`) and the photo's fake (`tests/camera.rs`); frames decoded in `dexdrop_core` and `dexdrop-scan` tests; both phones' code type-checked and linted | Not yet tried on a phone (the simulator and emulator have no real camera); NSH (0.7.2 to 0.8.1) has no camera preview of its own, hence DexDrop's |
| FR-025 QR from image | P1 | Done | App and CLI (tests) | |
| NFC tap (beyond the PRD) | — | Partial | Send › choose files › touch phones, with no device to choose: the invitation read names the device (ADR-015, docs/NFC.md). Android is readable on any page while DexDrop is in front (host card emulation, `crates/dexdrop-nfc`) and reads by itself on Send; an iPhone sends with one button (*Scan an Android phone*, Core NFC) and takes an Android phone's files on Receive (*Scan their phone*) (*Sending to an iPhone?* on the Android phone). The APDU exchange tested in `dexdrop_core::nfc`; the flows headless with a fake backend speaking it, a tap delivering a file byte-identical to an engine in the test (`app/tests/nfc.rs`); the Android and iOS code type-checked and linted for both targets; `nfc.aar`'s manifest and resources linked by aapt2. The lifecycle follows Android's and Apple's guidance (preferred service while in front, NFC switched on or off followed, reader mode never left on, Core NFC polling restarted, one session at a time); every failure is a typed reason shown in one plain sentence for sending or receiving, platform detail only in the log, and the same plain-words rule covers the app's other errors (`app/src/errors.rs`); the failure paths are tested headless | Not yet run on phones (emulators and simulators have no NFC); the Core NFC entitlement waits for the device signing (docs/PACKAGING.md); iPhone ⇄ iPhone cannot tap (iOS reads only) |
| FR-030 Select files | P0 | Done | Desktop dialogs (CI macOS Open panel); iOS Photos/Files pickers (iOS Simulator); Android picker (CI) | |
| FR-031 Folders | P0 | Partial | Desktop: folder dialog and drop, nested, empty folders (CI desktop check) | Phones cannot pick a folder (NSH pickers are files only) |
| FR-032 Streaming | P0 | Done | Bounded pipeline; 300 MB byte-identical; memory flat | 20 GB test not run |
| FR-033 Pre-send summary | P0 | Done | Selection with count and size; "Send to <device>" | |
| Several devices at once | — | Done | On Home, a long press on a nearby device (Shift-, Ctrl- or Cmd-click on a computer) starts choosing: taps add and take out devices (a ring and a check), Send and Receive become Cancel and Send as round icon buttons with *N chosen* between them (Send named "Send to N devices"), which sends at once with files chosen or after choosing them, one group (`tests/choose.rs`, nearby devices standing in as loopback radios); after files, tap each device (the list stays, each row shows its transfer), "Send to all nearby", group progress on a radar (each device on the ring with its own progress, all of them along the edge, Devices / Size / Speed) with Pause all (`tests/radar.rs`); one reading of the selection for all (ADR-003); devices reached over direct links each device hosts take turns on this device's Wi-Fi, one network at a time (ADR-020, `direct::Turns`); CLI `send "A,B"`; `tests/multi.rs`, `sends_to_several_devices_at_once`, `bench --to N` | Swarm relaying between recipients not done (ADR-003) |
| FR-034 Any file type | P0 | Done | Opaque bytes, no compression | |
| FR-035 Share-sheet entry | P1 | Partial | Android: DexDrop is in the share sheet for one file or several of any type, through its own activity (`ShareActivity`, dexdrop-net's Android bridges): the shared files are read where they are, whatever their size (NSH's own receiver copied each one and left out files over 256 MB, so a 3 GB video shared to the app did nothing), and join Send's selection, at launch or while running; CI checks the APK's only share target is that activity, for `*/*`, and on the emulator that the system offers DexDrop, a photo shared from another app reaches Send, and a 300 MB file does too without a copy (`scripts/android-emu-check.sh`). Windows: Explorer's Send to menu (installer). Linux: drop on the window (no Open With: NSH builds it from the MIME types that would also bring back its size-limited Android receiver). macOS: Open With and drops on the Dock icon; iOS: "Open in" | iOS's share sheet proper ("Share to DexDrop") and macOS's Share menu need an app extension (`ios.extensions` takes a prebuilt `.appex`: Swift, beyond NSH); files opened in place from the Files app may not be readable (NSH hands over the path only) |
| FR-036 Drag and drop | P1 | Done | Files dropped anywhere in the window go to Send (one target around the whole window: Windows refused drops on Send, finding no target above the view under the pointer); the drop hint on other pages, Send's drop zone lights up (`tests/multi.rs` `files_dropped_anywhere_go_to_send`); path parsing tests on every OS | |
| FR-037 Clipboard text | P2 | Done | Send › Text (a third choice on computers, a link under Send's heading on phones): text typed or pasted goes as a `.txt` file named by its first line, which any DexDrop, older ones included, and any other app opens; a finished incoming transfer of one text file up to 1 MiB offers "Copy text" (`app/tests/text.rs`, unit tests) Files and images on the clipboard paste into Send with Cmd/Ctrl+V (ADR-022). | The receiver copies on request, never on its own |
| FR-040 Consent | P0 | Done | Request sheet; nothing saved before Accept (engine tests) | |
| FR-041 Details before accepting | P0 | Done | Sender, files, size, verification number, where it is saved. What comes is shown (ADR-028): one item as a card with its name in full, several as a list with each name and size (a folder with its file count), and each item's picture (the sender's small JPEG of a photo, protocol 2, re-encoded on the receiver before it is drawn) or its kind's icon (`app/tests/request.rs`, dexdrop-net `transfers.rs`, `dexdrop_core::preview`) | HEIC photos and videos show their kind, not a picture |
| FR-042 Destination | P0 | Done | The system's Downloads by default: `~/Downloads` on computers, Android's shared Download (app storage on Android 10 and older), the app's Documents on iOS (Files › On My iPhone › DexDrop). Settings › Receiving › Save to shows it everywhere; computers choose another folder or go back to Downloads; plus "Share or save" | Phones cannot choose another folder (NSH's pickers choose files) |
| FR-043 No silent overwrite | P0 | Done | Keep both / Skip / Replace (confirmed) / Decline (engine tests) | |
| FR-044 Free space | P0 | Done | Checked before and during (RAM-disk test); measured again when the user answers, less what accepted transfers still have to write (`accepted_transfers_reserve_their_space`, 2026-12-03) | |
| FR-045 Path safety | P0 | Done | Traversal, absolute, reserved names, symlinks (adversarial tests) | One local race noted under Security |
| FR-046 Verified commit | P0 | Done | Temp file → BLAKE3 → atomic rename | |
| FR-047 Per-device policy | P1 | Done | "Accept without asking" per trusted device | |
| FR-050 Queue states | P0 | Done (adapted) | Preparing, connecting, waiting for an answer, transferring, paused, reconnecting, done, declined, cancelled, failed (History "This session", home "Now") | No separate "Verifying": chunks and files are verified as they arrive |
| FR-051 Progress | P0 | Done | Bytes, MB/s, time left after a stable sample; ≤ 4 updates/s | |
| FR-052 Pause/resume | P0 | Done | From the app in CI (Android, macOS): receiver holds still, file arrives intact | |
| FR-053 Recover after a drop | P0 | Done | Journals every 2 s; reconnect and request what is missing (engine test through a dropping link); TCP keepalive notices a dead link in about 30 s; a sender back while the receiver still holds the old session takes it over (`a_new_connection_takes_over_a_session_whose_link_went_silent`); retries once a minute for an hour after the quick ones | |
| FR-054 Cancel | P0 | Done | Confirmed with the system alert; temp files removed | |
| FR-055 Retry | P0 | Done | Retry with a plain reason; permanent failures not retried; a file that cannot be written fails alone and the rest completes (`a_file_that_cannot_be_written_fails_alone`) | |
| FR-056 Integrity | P0 | Done | Per-chunk and whole-file BLAKE3 (corruption tests) | |
| FR-057 Many files | P0 | Done | 250k cap, paged manifest; 20,000 files at 40 MB peak | |
| FR-058 Concurrency | P1 | Done (adapted) | 64 to 512 pipelined requests on one stream, as the link calls for | |
| FR-059 Duplicates | P1 | Done | Name and size, then hash, receiver side; browsers answer the hash too (`dexdrop-web` test); a finished transfer offered again moves nothing | |
| FR-060 History | P1 | Done | Local, capped, Clear, Keep-history switch; hold or right-click one to remove it, after asking (`tests/keys.rs`) | |
| FR-070 Device name | P0 | Done | | |
| FR-071 Visibility | P0 | Done | Switch; hidden devices still receive by code | |
| FR-072 Network data policy | P0 | Done | Local transfers never use a relay; internet transfers have their own switch (on by default); on a link the system calls expensive (mobile data, a hotspot, metered Wi-Fi) or constrained (Low Data Mode, Data Saver), sending to a device that is not nearby asks first (NSH 0.7.0's `network()`; `mobile_data_asks_before_sending_over_the_internet`) | Receiving over the internet on mobile data is not asked about; Windows and Linux do not report the link (never asked there) |
| FR-073 Privacy and storage | P0 | Done | Settings says what stays on the device and where files go. Phones' copies of picked files (DexDrop's staging and NSH's `nsh-picker` copies) go as soon as nothing needs them: the app tells the engine what is selected (`KeepPicked`) whenever that changes, so a file taken out of the selection, a selection left behind and a finished transfer's copies go at once (a send group to several devices closes when its selection is cleared; a failed transfer keeps its copies for Retry); at start, every copy nothing needs goes. Copies written in the last minute stay (a pick being copied). History's previews of sent photos are no longer kept. Received files are in Downloads, not the app's storage; earlier versions' are moved there once | |
| FR-074 Trusted devices | P1 | Done | | |
| FR-075 Diagnostics export | P1 | Done | No names, paths, contents or keys | |
| FR-080 Remote connection | P1 | Done | Iroh 1.5: direct path with hole punching, the route shown (direct / through a relay) and followed live; engine test over a local relay | Real NATs and carrier networks not measured |
| FR-081 Relay fallback | P1 | Partial | Relay carries only encrypted data (two layers: Iroh and DexDrop's TLS); configurable (`DEXDROP_RELAY_URL`, `--relay`) | Uses n0's public relays until the project runs its own `iroh-relay` (PRD 9.5) |
| FR-082 Remote consent | P1 | Done | Same consent, trust and verification number as local; invitations carry the key and relay; known devices from any network | Codes stay local (no rendezvous service) |
| FR-083 – FR-084 Browser | P2 | Done | On the local network with no internet (ADR-029): the app serves the page and the files at `http://<address>:8080` (Send's and Receive's "A browser on this network"), each browser let in first, files as ordinary downloads and uploads as requests (plain HTTP, as Xender Web; protected by the password on DexDrop's own network); `dexdrop share` too. Over the internet, both ways. Sending: devices accept browsers over Iroh's relay (`dexdrop-web/1`, ADR-012); the web build is one page that sends files (up to 512 MB each, NSH's picker) or written text to a device with its invitation (pasted, or after `#` in the page's address), shows the verification number and the progress, and keeps its key in the browser's storage, so a device that trusted it knows it again. A device makes a new invitation once it reaches its relay, so the one it shows works from a browser. The page is live at https://dexdrop.vercel.app/ (`invitation::WEB_PAGE`, `DEXDROP_WEB_URL` at build time): Receive has Copy browser link, a transfer to a browser leads with Copy link, and both QR codes are the link, so a phone's camera opens the page while the apps read the invitation in it (links read as invitations everywhere, CLI included). Receiving: a device sends to "A browser" (Send's devices, or `dexdrop send browser`), shows an invitation for it (copy or QR), and the browser that opens it dials the device and is sent the files as any device would be, then saves them (downloads; up to 1 GiB held in the page). Tested headless (`tests/web.rs`, `tests/browser.rs` end to end on a local relay), against the engine (`crates/dexdrop-web/tests/browser.rs`) and in headless Chrome against the CLI over n0's relays both ways (CI) | A hosted site for the page is to choose; a browser keeps no history and cannot resume |

## UX and platform requirements (PRD 7, 8, 10)

| Requirement | Status | Evidence / gap |
|---|---|---|
| 7.1 Structure | Done | Share (home), History, Settings; native stacks; desktop sidebar |
| 7.2 Mobile home | Done | Device name and visibility, nearby devices, Send / Receive as two 64 pt buttons floating at the bottom within a thumb's reach (`tests/design.rs`), activity badge on History; code fallback under Send › Choose device |
| 7.3 Desktop home | Done Cmd/Ctrl+V pastes files copied in Finder or Explorer, or a screenshot, into Send; ⌥⇧⌘D / Ctrl+Alt+Shift+D opens Send from any app (a setting: Off or another key; ADR-022, `tests/paste.rs`, `tests/desktop.rs`). | Sidebar, drop target, application menu (File, Edit, View; macOS app and Window menus), Cmd/Ctrl shortcuts and single keys for the common actions (README "Keyboard": S / ↑ Send and R / ↓ Receive on Home, ← / → back and forward everywhere with the platform's own Cmd+[ / Cmd+] or Alt+← / Alt+→, arrows and Return through devices, Return / Esc on a request, Space and O on a transfer), notifications |
| 7.4 Transfer card | Done | Peer and platform, name, size, state, MB/s, time left, Pause/Resume/Retry/Cancel, plain errors |
| 7.5 States | Done | Pressed, hover, keyboard focus ring (every control), disabled, loading, success, error; toasts on NSH's `ToastManager` / `ToastStack` / `Toast` (alert role read as shown, swipe away, paused while expanded, Escape and Android back dismiss the newest; top on phones, bottom right on computers; `tests/toasts.rs`) |
| 7.6 Visual design | Done | Follows NSH's Design Guides; the standards are in `app/DESIGN.md`. They cover the targets; the tokens (every color comes from `theme.json`, with radius, type and motion scales in `ui::tokens`); the `ui` layer (`app/src/ui/`), each control on its `nsh_base` counterpart; the interaction states; and a motion inventory for every screen. In light, an off-white page with white cards on soft shadows; in dark, a calm near-black (`#0A0A0C`) with cards raised by lightness and a hairline edge, soft off-white text and the blue kept for actions (ADR-027). The main action is the app icon's blue gradient. Color is used only where it means something: file kinds, sources, avatars, OS marks, states. Every pressable has a hover wash, a press scale on the soft settle (none with reduced motion), a focus ring, and a disabled look. Fields ring their border on focus. The segmented control slides one selection. The incoming request is a sheet, Diagnostics a dialog and the local-network explanation a cover, on NSH's `Sheet` and `Dialog`. Each holds the focus and takes Escape and back. On iOS the tab bar is the system's; Android and narrow windows draw their own, and wide windows have a sidebar. Illustrations come from `app/assets/art`, icons from `app/assets/icons` (one SVG family). Loading shows skeletons, a spinner or a progress bar. Context menus carry Forget and Remove (a long press, a right click, Shift+F10). One selection slides on Android's tab bar, the sidebar and the segmented control. The desktops draw their own title bar. Screenshots come in light and dark: headless (`docs/screenshots/headless`) and from each platform's e2e run |
| 7.7 Accessibility | Done | Labels and roles (UI tests), focus rings, text follows Dynamic Type / font size (NSH); with large text Home's actions and the transfer controls stack (`tests/device.rs`), 44 pt iOS / 48 dp Android targets (UI test), reduced motion, state announcements; times on the user's 12- or 24-hour clock |
| 8.3 iOS Bonjour without multicast entitlement | Done | Fixed service type, plist keys |
| 8.4 Android local network | Partial | NSD; API 37 permission/picker not needed at target 35 |
| 8.5 / 10.2 Android background transfers | Done | DexDrop keeps working with its screen closed (ADR-017, docs/BACKGROUND.md): the engine is kept for the process (`dexdrop_net::keep`) and a screen made again attaches to it, its state replayed (`hub`); a background driver beside the engine (`background`, `android_service`) runs the foreground service, `connectedDevice` (reachable) plus `dataSync` while a transfer connects or moves files, with Wi-Fi locks (not while it waits or retries): the progress with Pause or Resume and Stop, *Ready to receive* with Turn off while Settings › This phone › Receive when DexDrop is closed is on (the default), a request with its verification number and Accept and Decline, and a notice when a transfer ends, the last two only while the app is not in front; buttons through a receiver of DexDrop's own (`TransferActions`). Asks for `POST_NOTIFICATIONS` (Android 13+) when a transfer or request first appears. Tested headless: a transfer finishing after the screen closed, byte-identical, and the screen opened again showing it (`app/tests/background.rs`); the hub, the kept engine and the notifications' wording and buttons in `dexdrop-net` | Not yet tried on a phone; a process the system or the user stopped has no engine until DexDrop opens again; Doze defers network for a phone left still with its screen off |
| 8.5 / 10.1 iOS background | Done | Transfers go on after the user leaves DexDrop (ADR-017, docs/BACKGROUND.md): on iOS 26 a continued processing task (`BGContinuedProcessingTask`), submitted as a transfer starts, with iOS's own progress and Stop, until the last transfer ends; earlier, UIKit's half-minute background task; a transfer iOS stops is journaled and resumes on return. iOS lets no app listen in the background, so an iPhone receives only while DexDrop is open | Not yet tried on an iPhone (type-checked and linted for iOS) |
| 10.1 iOS files | Done | Photos and Files pickers, app storage, share sheet export |
| 10.3 macOS | Done A press on the icon opens the menu-bar panel under it (status, what moves, nearby devices, Open, Send Files…, Receive; Linux opens the window), Open at login (the system's login item), and logging out or shutting down while a transfer runs asks first (ADR-022, `tests/tray.rs`, `tests/desktop.rs`); not yet seen on a real Mac. | Open panels, Finder drop, menus, Show in folder; the menu-bar extra (Settings › This computer › Keep in the menu bar, also the notification area on Windows and the panel on Linux): DexDrop's mark with the progress of what moves beside it, a menu (Open DexDrop, Send Files…, Receive, Quit), and the app kept running, receiving, when its window closes; a request reopens the window (`tests/tray.rs`). Not yet seen in a real menu bar |
| 10.4 Windows | Done The panel opens above the notification-area icon; Open at login uses the `Run` key; a logoff or shutdown while a transfer runs asks first (ADR-022); not yet seen on a real PC. | Dialogs, Explorer drop, notifications, per-user installer, taskbar progress (NSH `WindowProgress`; the Dock on macOS), icon badge for waiting requests, the notification-area icon (Settings › This computer), and DexDrop in Explorer's Send to menu: the installer adds the shortcut and its uninstaller removes it (CI installs, checks and uninstalls), and the files it hands over join Send at launch or in the running app. Not yet seen on a real Windows desktop |
| 10.5 Linux | Partial | GTK 4.14+ documented, dialogs; CI runs the e2e tests under X11 (Xvfb) and on Wayland (a headless Weston compositor, GTK's Wayland backend, no X server); not yet seen in GNOME or KDE themselves |

## Against the recommended architecture (Discovery → Connection → Transfer → Verification)

Audited 2026-11-23 against the PRD's technology stack.

| Layer | Recommended | DexDrop | Status |
|---|---|---|---|
| UI | NSH.dev | NSH 0.10.0, Rust-only (the system's switch and segmented control from `nsh-system-controls`, its 0.3.0 raised to NSH 0.10 in `third_party/` until a release does; the share sheet from `nsh-extra`); native tab bar, headers, pickers, video | Done |
| Core | Rust + Tokio, UI-independent | `dexdrop-core` (protocol, identity, manifest, journal; no I/O) and `dexdrop-net` (engine on Tokio); the app only sends commands and renders events | Done |
| Separate modules | discovery / connection / orchestration / streaming | `discovery/`, `tls.rs` + `remote.rs` (connection), `engine.rs` (orchestration), `session.rs` (streaming); sessions run over any `AsyncRead + AsyncWrite` (`BoxLink`), so a transport is swappable | Done |
| Discovery | mDNS + DNS-SD, Bonjour, Android NSD | Bonjour on Apple, NSD on Android, mdns-sd on Windows and Linux (not Avahi's API; it shares the port) | Done |
| QR / short codes | QR + codes | QR invitations (shown, copied, imported from an image or a photo taken with the camera) and 8-character codes proven with SPAKE2 | Done |
| Direct link (no network in common) | — | The engine's side built (ADR-011): the receiver hosts a network for one transfer, the invitation carries it, the sender joins it, the route says "Directly over Wi-Fi"; tested with a loopback stand-in. Android hosts a Wi-Fi Direct group (5 GHz, then 2.4 GHz) and joins with `WifiNetworkSpecifier`, sockets bound to the network; CI checks its permissions and hosts it in the Android 14 emulator (2.4 GHz there). Linux hosts an access point and joins through NetworkManager; Windows hosts with the Wi-Fi Direct publisher (legacy mode) and joins with the WLAN API. Macs join with `networksetup` and iPhones with `NEHotspotConfiguration` (they do not host). The sender can host too (phase 5): Send › Show an invitation carries the network it hosts, and the receiver takes it on Receive (`Command::Take`, `dexdrop receive --from`), so an iPhone receives from an Android phone | Not yet run on two phones, on computers with Wi-Fi, or on a Mac and an iPhone (docs/CONNECTIVITY.md 4.3) |
| NFC tap | — | Send › files › touch, no device to choose (ADR-015): Android is readable whenever DexDrop is in front and reads on Send; iPhones read with one button; the files then go as after a scan | Built; not yet run on phones |
| BLE | optional | Discovery, closeness and the handover for a direct link, never the data (ADR-018, ADR-019; CONNECTIVITY 4.4); Wi-Fi Aware finds Android phones too (4.4b) | Built; closeness not yet tuned on devices |
| Identity | public-key | Ed25519 device key in the OS keystore, pinned certificates, verification number, trust list | Done |
| Encryption | TLS 1.3 | rustls, TLS 1.3 only, mutual | Done |
| Transport (same network) | Iroh / QUIC preferred, TCP + TLS fallback | **TCP + TLS 1.3** (ADR-001): 3.4× QUIC's throughput at a quarter of its CPU on loopback | Deviation, by benchmark; the lossy-Wi-Fi comparison on real devices is still owed |
| Transport (other networks) | Iroh, NAT traversal, relay fallback | Iroh 1.5 with the same key; LAN first, then direct (hole punching), then relay; the route is shown | Done; production relay of our own still to deploy |
| Manifest | before transfer | paginated, bounded, digest-pinned | Done |
| Chunked streaming, bounded memory | yes | 4 MiB chunks streamed from disk; frames ≤ 256 KiB; 17–40 MB peak for 2,000–20,000 files | Done |
| Backpressure | yes | 64 to 512 requests outstanding (semaphore, below), TCP/QUIC flow control, ≤ 8 commits in flight | Done |
| Concurrent / multiplexed | multiple streams in one QUIC connection | one connection per transfer with pipelined requests; disk, BLAKE3 and TLS run on separate threads (≈2×: 0.93–1.19 GB/s, 5.37 GB at 51 MB peak); several transfers run at once on separate connections | Partial: no parallel connections per file yet (see \"Large files\" in ARCHITECTURE.md: to be measured on real Wi-Fi first) |
| Adaptive concurrency | yes | the receiver's request window grows with the link: twice the files the link carries in the shortest request-to-file time it saw (rate × latency ÷ the average file's size), from 64 to 512, never shrinking (`session::window_for`): many small files through a relay's round trip keep the link busy, a local network keeps 64 | Done (unit tests; not yet measured on a real relay with many small files) |
| Zero-copy / reduced-copy | where supported | reduced-copy: each chunk is read once into a reused buffer, hashed and encrypted in place, with no copy per file and no garbage collector; no `sendfile`/`TransmitFile`, because TLS encrypts in the process (ARCHITECTURE.md, "Zero-copy") | Done as far as encryption allows: true zero-copy would need kernel TLS, on Linux only, which rustls does not offer here; not planned |
| Resume | chunk-level | verified, chunk-aligned prefix per file, journaled every 2 s; the sender sends only what is missing | Done (files are received in order, so a prefix is the chunk set) |
| Integrity | BLAKE3 | per chunk and per file; a failed file is requested again once | Done |
| Phones' files | Media browser; system pickers in open mode | Photos, videos and audio are browsed in the app and sent in place: Android through MediaStore with the granular `READ_MEDIA_*` permissions, iOS through PhotoKit. Documents come through Android's `ACTION_OPEN_DOCUMENT` with a persistable grant, and iOS's document picker with a bookmark and security scope. Selections hold reference paths (`dexdrop_core::asset`), read through `dexdrop_core::source` and never copied (ADR-009, `docs/FILE_SELECTION.md`) | Done, checked on the emulator and the simulator (CI runs 103, 105, 110). Not yet: iCloud placeholders not downloaded to the iPhone |
| iOS background | not guaranteed | iOS 26's continued processing task finishes transfers after leaving (progress shown by iOS); earlier iOS, half a minute; journaled and resumed on return | Done |
| Android background | — | the engine kept for the process; a foreground service (`connectedDevice`, `dataSync` while files move) keeps DexDrop reachable and transfers going with the app closed, its notifications with Pause, Resume, Stop, Accept and Decline (docs/BACKGROUND.md) | Done |
| Browser | WebRTC, optional | Iroh in the browser through its relay (not WebRTC): the same keys and invitations as internet transfers (ADR-012) | Done: a browser sends and receives (CI checks both in headless Chrome) |
| Benchmarks | real devices | loopback benches in CI (throughput, files/s, memory, TCP vs QUIC); no real-device numbers yet | Open |

## Quality, acceptance and release gates (PRD 11, 13, 16)

| Area | Status | Gap |
|---|---|---|
| Google Play (ADR-025) | Ready in the repository | `docs/PLAY.md`: the owner's one-time steps (app, keystore, service account, App content, screenshots, closed test for a personal account) |
| Other Android stores (ADR-025) | Ready in the repository | CI's `dexdrop-android-stores` APK (arm64-v8a, armeabi-v7a) for Galaxy Store, AppGallery, vivo and Uptodown, uploaded by hand; `upload.jks` is Play's app signing key too, given to Play with PEPK at the first release (`docs/STORES.md`) |
| Release blockers (16) | None open | Corruption, unauthenticated transfers, overwrite, traversal, unbounded memory, no resume, relay leaks: each covered by tests |
| Discovery ≤ 3 s, setup ≤ 2 s (11.1) | Not measured | Needs real devices on a LAN |
| Goodput vs reference (11.1) | Loopback only | `dexdrop-bench` on real Wi-Fi/Ethernet |
| 20 GB file (11.1, 11.3) | Not run | Needs a machine with the space |
| Interop matrix (13.1) | Partial | In CI (run 45180003839, all green on the redesigned UI): Android emulator and macOS app receive by code and invitation, then send from the app with Pause and Resume to a CLI; the iOS Simulator receives by code and invitation; Windows and Linux apps receive from the CLI. Real cross-device pairs (Android ⇄ Windows, macOS ⇄ Android, …) need hardware |
| Network matrix (13.2) | Partial | Isolation, VPN, network switches: engine tests and docs only |
| Security tests (13.4) | Done | Adversarial and engine tests; relay review waits for remote mode |
| Windows engine tests | Watch | Twice a transfer test timed out on Windows CI waiting for the receiver to complete (different tests; never on Linux or macOS): a suspected Windows-only stall. The test harness now prints the last engine events on a timeout to locate it |

## Tests

- `dexdrop-core`: 36 unit tests (protocol bounds, path traversal and reserved
  names including `CONIN$` and `COM¹`, invitations and codes, journals (log replay, stale and torn lines),
  bounded "keep both" naming, manifests, identity).
- `dexdrop-net`: 23 end-to-end tests over real TLS on loopback (consent,
  decline, no silent overwrite, skip policy, identical files already
  there not sent again, "keep both" never merging into a
  folder of the same transfer, pause/resume from the verified offset, cancel
  cleanup, wrong-peer pinning, trusted auto-accept, invalid invitations, code
  pairing by SPAKE2 including a fake device over real mDNS, 500 small files
  byte-for-byte, a source edited or deleted mid-transfer, automatic resume
  through a link that drops mid-transfer, and a destination disk that fills
  up on a real RAM disk), 12 adversarial tests (malicious manifests and
  names, oversized frames, offer floods, out-of-place chunks, results, probes and hashes,
  symbolic links planted at temporary names, corruption retried once and
  never saved) and 2 pairing unit tests.
- `dexdrop-app`: 9 headless UI tests on NSH's engine (phone layout): the first-launch local-network explanation (once), home, tabs, re-selecting a tab, the Receive page with its code and QR code, the Send page, keyboard shortcuts, identity reset through the system alert, and a 44 pt minimum hit-target check.

## Security review follow-up

All findings of the internal review are fixed and covered by tests. The
receive journal is a snapshot plus an append-only log of changed files: for
200,000 files a periodic save takes about 3 ms instead of rewriting 32 MB
(`cargo run --release -p dexdrop-core --example journal_cost`). Open:

- A local user who can swap folders inside the destination between the
  symbolic-link check and the final rename could redirect one file. Temporary
  files are created with `O_EXCL | O_NOFOLLOW`; a full fix needs `openat`-style
  directory handles on every platform.

## What's next, in order

1. **Real devices.** Run on an Android phone and an iPhone (free Personal
   Team) against a Windows, macOS and Linux computer on one Wi-Fi: the PRD
   13.1 matrix, discovery and setup times (11.1), goodput against `iperf3`.
2. **Google Play** (docs/PLAY.md, ADR-025): the App Bundle, the upload
   job, the listing, the privacy policy and the Data safety answers are
   in the repository; the account owner creates the app, the upload
   keystore and the service account, and fills in App content, then
   rolls out the first (draft) release. Phone screenshots are still to
   take.
3. **Phones: folders and the iOS share extension** (FR-031 on phones,
   FR-035 on iOS): need an NSH folder picker and a share extension
   (`ios.extensions` takes a prebuilt `.appex`). Android's share sheet is
   done; try it on a phone.
4. **On a phone**: the camera scan (FR-024), the foreground service in
   real background use, the Keystore migration from an older install.
5. **Desktop polish**: GNOME/KDE themselves (CI covers Wayland with Weston), a 20 GB transfer.
6. **Identity keys**: macOS Keychain with signed builds.
7. **Internet transfers in production:** run the project's own `iroh-relay` and point the apps at it; measure real NATs. (The web page is hosted: https://dexdrop.vercel.app/.)
8. **Releases** (ADR-013, ADR-025, the owner's accounts and decisions): Google Play is set up (2 above); still open: Apple and Windows signing, App Store export compliance and its listing (`store.ios`), desktop self-updates (`nsh-updater` with a signing key, after signed builds), AppImage; the app's id is `app.dexdrop` (an app's id cannot change once in a store).
