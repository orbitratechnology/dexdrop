# Architecture

```text
┌──────────────────────────── app/ (NSH, Rust only) ───────────────────────────┐
│ shell (sidebar ⇄ tab bar) · pages (home, send, receive, transfer, …) · ui     │
│ state: global signals  ◀── events ──  bridge  ── commands ──▶                 │
└──────────────────────────────────────────────┬───────────────────────────────┘
                                               │ dexdrop_core::api (Command/Event)
┌──────────────── crates/dexdrop-net (own thread + Tokio runtime) ─────────────┐
│ engine actor: transfers, consent, trust, history, progress sampling (4 Hz)   │
│ discovery (mDNS)   listener → incoming   outgoing (connect/retry/resume)      │
│ session: pipelined requests, chunk streaming, verification, journal          │
│ tls: mutual TLS 1.3, self-signed Ed25519 certs, peer ID pinning, SAS         │
└──────────────────────────────────────────────┬───────────────────────────────┘
┌──────────────── crates/dexdrop-core (no I/O runtime, no UI) ─────────────────┐
│ identity · protocol · pathsafe · manifest · naming · journal · invitation    │
│ store · format · api                                                          │
└───────────────────────────────────────────────────────────────────────────────┘
```

Dependencies only point down. The core compiles to `wasm32-unknown-unknown`
(native-only pieces are `cfg`-gated) so the same app crate builds the web
preview, where the engine is absent.

## ADR-001: Transport for the MVP — TCP + TLS 1.3

**Status:** accepted for the local-network MVP; revisit with the remote mode.

The PRD lists Iroh/QUIC as the leading candidate subject to benchmarks. For
the local-only MVP we chose Tokio TCP + rustls TLS 1.3:

- It builds on every target NSH supports today, including Android, iOS and
  Intel Macs, with no extra platform matrix to validate.
- Same-LAN transfers need no NAT traversal or relays, which is Iroh's main
  advantage; the local-only policy forbids relays anyway.
- Measured: 400–500 MB/s end to end on loopback (TLS + BLAKE3 + disk writes),
  far above 1 GbE and Wi-Fi rates, so the transport is not the bottleneck.

The engine keeps transport behind `tls::connect` / `tls::accept` and generic
`AsyncRead + AsyncWrite` sessions; the session code is transport-agnostic (its
adversarial tests run over in-memory pipes). Adding Iroh for remote mode means
providing another stream source plus its peer identity, not changing sessions.

### Benchmark: TCP + TLS 1.3 against QUIC (P0-012)

`cargo run --release -p dexdrop-bench -- 1024 5` sends 1 GiB one way, five
interleaved rounds, over each transport with the same Ed25519 identities,
rustls (ring) and TLS 1.3, one stream, no hashing or disk:

| Transport | Median throughput | CPU per GB, both ends |
|---|---|---|
| TCP + TLS 1.3 (tokio-rustls) | 1,747 MB/s | 0.99 s |
| QUIC (quinn 0.11, the QUIC stack under Iroh) | 519 MB/s | 4.48 s |

On this machine TCP + TLS moves data about 3.4x faster at about a quarter of
the CPU per GB, which also matters for battery on phones. Caveats:
loopback has no loss or latency, where QUIC's loss recovery and lack of
head-of-line blocking help; QUIC can use UDP segmentation offload on real
network cards, which loopback in this container does not exercise; and
QUIC's real advantage, NAT traversal and connection migration for remote
mode, is out of scope for local transfers. The container has no `netem`,
so the lossy Wi-Fi comparison still has to be run on real hardware with
the same bench. The decision stands for the local-network MVP.

## ADR-002: Transfers over the internet — Iroh beside TCP

**Status:** accepted (Phase 6, PRD 6.8 and 9.5).

Same-network transfers keep TCP + TLS 1.3 (ADR-001). Devices on different
networks connect through [Iroh](https://www.iroh.computer) 1.5: QUIC
connections dialed by public key, with address lookup, NAT traversal (hole
punching, port mapping) and a relay fallback when no direct path exists.

- **One key.** Iroh's key is the device's own Ed25519 key (its seed, read
  from the identity's PKCS#8), so a device's internet address is the public
  key in its certificate (`ed25519_key_of_cert`). `PeerId::from_ed25519_key`
  maps it back: a dialed key is checked against the expected peer before
  dialing, and an incoming Iroh key must match the TLS certificate.
- **Same protocol.** DexDrop's mutual TLS runs inside one Iroh
  bidirectional stream exactly as over TCP (`tls::BoxLink` takes either), so
  pinning, the verification number, SPAKE2 code proofs, consent, resume and
  verification are unchanged. Iroh's own encryption is a second layer; at
  internet speeds the extra CPU does not matter.
- **Order.** Outgoing transfers try the local network first (discovered
  addresses, invitation addresses, raced the Happy Eyeballs way: see
  docs/CONNECTIVITY.md 4.1; on Apple devices Bonjour also resolves
  addresses on peer-to-peer Wi-Fi, tried after the shared network's,
  4.2), then the internet when the other device's
  key is known. Without a pairing proof the internet starts beside the
  network after a 1.5 s head start, and the first connection made wins.
  The key comes from an invitation (which now carries the key and
  home relay) or from `known-devices.json`, the devices this one exchanged
  files with. Codes stay local: a typed code has no room for a key, and
  looking codes up remotely would need a rendezvous service.
- **Route.** Each transfer reports `Nearby`, `PeerToPeer` (Apple's
  peer-to-peer Wi-Fi: the address is scoped to `awdl0`), `Direct` or
  `Relayed`, and
  follows Iroh moving from the relay to a direct path; the UI always says
  when a relay carries the data (PRD 9.5).
- **Relays.** n0's public relays by default, which are rate-limited and have
  no SLA (development); `DEXDROP_RELAY_URL` or the CLI's `--relay` points at
  the project's own `iroh-relay` for production. Address lookup publishes
  and resolves endpoint addresses through n0's DNS (pkarr).
- **Off switch.** Settings › "Send over the internet" (on by default) and the
  CLI's `--local-only`; local transfers never use a relay either way.
- **Tests.** `tests/internet.rs` (feature `test-relay`, on in CI) runs two
  engines with local discovery off against a local relay: an invitation,
  then a known device by ID alone.

## ADR-003: Sending to several devices — parallel unicast, one reading

**Decision.** The same selection goes to several devices as one
independent transfer per device, all started at once: each its own TLS 1.3
session (or Iroh connection), its own consent and verification number,
journal, pause, resume and retry. The selection is read once (one
`Manifest`, shared as `Arc`) for every device of a group
(`Command::Send { targets, paths, group }`); devices tapped later in the
same group reuse that reading. Receiving from several devices at once
already worked (up to 32 incoming connections).

**Why not something else.**

| Option | Verdict |
|---|---|
| Wi-Fi multicast / broadcast | Rejected. 802.11 sends multicast at the lowest basic rate, without acknowledgements or retransmission, so it is slower than unicast and lossy (needs FEC); many access points and phones filter or rate-limit it; iOS needs the multicast entitlement; no per-device TLS or consent. |
| Recipients relaying to each other (swarm, as BitTorrent or iroh-blobs) | Later, if measured. It helps only when the sender's own link is the bottleneck and the recipients have spare capacity, needs protocol v2, and has recipients trust each other's chunks (BLAKE3 per chunk makes that verifiable). |
| One after another | Rejected: N times as long, and the last device waits for every other. |
| Parallel unicast | Chosen: no protocol change, the existing pipeline per device, each device as fast as its link allows, one slow or declining device holding up no other. |

**Costs, measured.** The sender reads each file once per device (the page
cache serves the repeats while transfers run in step) and hashes and
encrypts per device. `dexdrop bench --to N` sends 512 MB from one engine to
N engines, all on one 4-core machine (the receivers share its CPU and disk,
so each device's figure is lower than on its own hardware):

| Receivers | Each | All together |
|---|---|---|
| 1 | 534 MB/s | 534 MB/s |
| 2 | 266–294 MB/s | 532–587 MB/s |
| 4 | 167–174 MB/s | 670–678 MB/s |

CI's runners, `bench --mb 512` to one device then `--mb 256 --to 3` (run 71):

| Runner | To one | To three at once, in all |
|---|---|---|
| Linux (4 vCPU) | 161 MB/s | 198 MB/s |
| macOS 15 (arm64) | 345 MB/s | 473 MB/s |
| Windows (slow shared disk) | 52 MB/s | 75 MB/s |

Total throughput grows with receivers: the sender is not the limit at
these rates, let alone at Wi-Fi's (tens of MB/s). On one Wi-Fi network the
devices share its airtime, so N devices each get about 1/N of what one
would; wired or separate bands do not.

**Experience.** Tap a device and it is sent to at once; the list stays and
each row shows its transfer (waiting, percent, sent, declined); tap another
to send to it too; "Send to all N nearby" sends to every nearby device in
one tap. "See progress" shows all of them with an overall bar and Pause
all / Resume all. One tap per device, no selection mode (the AirDrop and
Quick Share pattern). The CLI takes several recipients: `dexdrop send
"Desk,Laptop" file`.

## Measured performance

`dexdrop bench` runs two engines in one process over loopback TLS, including
hashing and disk writes (build container, release build):

| Workload | Result |
|---|---|
| One 1 GiB file | 340–480 MB/s |
| 300 files of 3 MB (photos) | 624 MB/s |
| 2,000 files of 16 KiB | 3,100–3,500 files/s, 17 MB peak memory |
| 20,000 files of 16 KiB | 3,700 files/s, 40 MB peak memory |

Large files are pipelined: on the sender a reader thread reads and hashes
the next chunks (at most 2 ahead) while the session encrypts and sends;
on the receiver a writer thread per file verifies, hashes and writes
while the session reads the next chunk off the network (at most 2
behind), and journals only what it has verified on disk. Disk, BLAKE3 and
TLS used to take turns on about one core of four. Measured on a RAM disk
(storage out of the way): 0.34–0.55 → 0.93–1.19 GB/s; a 5.37 GB file in
4.5 s with 51 MB peak memory for both engines. On this container's disk
both run at its ~500 MB/s. The wire protocol is unchanged. Chunk sizes of
1, 4 and 16 MiB measure the same; 4 MiB keeps resume losses small.

Small files were first limited by thread hand-offs (each async file
operation hops to a blocking thread) and then by one fsync per file. Files
that fit in one chunk are now read whole on the sender and written, synced
and committed in one blocking call on the receiver, with up to 8 commits in
flight while the next files arrive: 1,400 → 3,700 files/s.

## Large files (5 GB+)

What the usual advice for large transfers over TCP + TLS asks, and where
DexDrop stands:

| Advice | DexDrop | Why |
|---|---|---|
| Fixed chunks of 4–16 MB | 4 MiB (1–16 MiB negotiable) | 1, 4 and 16 MiB measure the same; 4 MiB keeps what a drop loses small |
| Never hold whole files in memory | Chunks are streamed from and to disk; at most 2 chunks wait per side; 51 MB peak for a 5.37 GB file (both engines). Phones pick through `pick_paths`, which copies to storage instead of memory | |
| Overlap disk, hashing and the network | Reader and writer threads beside the TLS session | Measured 2× |
| Chunk-level resume and hashing | BLAKE3 per chunk and per file; the verified prefix is journaled every 2 s; the sender sends only what is missing | BLAKE3 is fast enough (several GB/s per core with SIMD) and, unlike XXH3, cryptographic |
| Zero-copy (mmap, `sendfile`, `TransmitFile`) | Not used | TLS encrypts in the process, so the kernel cannot send file pages directly (kernel TLS exists on Linux only); Rust has no garbage collector, so reading into reused buffers costs no pauses; `mmap` turns a file truncated while sending into a crash (`SIGBUS`) |
| `SO_SNDBUF` / `SO_RCVBUF` of 4–8 MB | Left to the system | Setting them turns Linux's and Android's automatic tuning off and is capped by `rmem_max` (often 208 KB): slower, not faster. macOS and Windows tune up to 4–16 MB on their own, and a LAN's bandwidth × delay is ~250 KB at 1 Gbit/s and 2 ms |
| 4–8 parallel TLS connections | One connection per transfer | One TCP flow fills a LAN when its window is not starved; parallel flows help on lossy or long links and when one core cannot encrypt fast enough. Planned behind a measurement on real Wi-Fi 6/6E/7: chunks striped over N connections need a chunk bitmap for resume and writes at offsets (protocol v2), a large change to take only for a measured gain |

## Identity and authentication

Each install generates an Ed25519 key and a self-signed certificate. Peer ID =
BLAKE3 (derive-key mode) of the certificate's SubjectPublicKeyInfo. Both sides
present certificates (mutual TLS); signatures are verified normally, so a peer
must hold the private key of the ID it claims. Callers pin the expected ID
(from discovery, an invitation or a stored record) and fail closed on mismatch.
Both UIs show a 6-digit verification number derived from TLS exporter keying
material, which differs if anyone is in the middle.

The private key goes to the system's credential store where one works
without prompts (Windows Credential Manager, Linux Secret Service, iOS
Keychain) and otherwise stays in the app-private identity file; where it is,
why, and the threat model: [SECURITY.md](SECURITY.md).

## Code pairing (SPAKE2)

A typed code is 40 bits, too short to send to whoever claims to show one or
to expose to offline guessing. The sender never sends it: both sides run
SPAKE2 (`spake2` crate, Ed25519 group) with the code, and each proves it
derived the same key with a BLAKE3 MAC over TLS exporter material of that
session (`pairing.rs`). The sender only offers files to a device whose proof
verifies; the receiver only counts the sender as invited after the sender's
proof. Every attempt counts against the code from the moment it starts
(5 in total, including ones that hang up), and a proven code is used up.

## Protocol

See `crates/dexdrop-core/src/protocol.rs`. Length-prefixed postcard frames
(≤ 256 KiB, checked before allocation), version negotiation in `Hello`, a
paginated manifest of relative paths, then receiver-driven `Want`/`Skip`
requests with at most 64 outstanding, chunk headers carrying BLAKE3 followed by
raw bytes, and `FileEnd` with the whole-file hash. The receiver acknowledges
each file and sends `Complete`.

Duplicate detection (FR-059) costs nothing unless it can pay off. Only when
the destination already holds a regular file of the same name and size does
the receiver hash its copy and send `Probe`. The sender answers with
`FileHash`, the hash of its source, and the receiver decides: the same, and
the file is kept as it is (`Skip`, counted as received); different, and it
asks with `Want` as usual. The receiver compares, so a sender learns only
whether the receiver took the file, never the hash of the receiver's copy.
Each file can be probed once and only before it is requested. With "keep
both", a folder that already exists is renamed as a whole, so this applies
to files at the top level and to "replace".

## Receiving and resume

Each file is written to a hidden `.<name>.<id>-<n>.dexdrop-part` sibling, so
the final rename is on one filesystem. Every two seconds the receiver flushes
data to disk and then journals the verified, chunk-aligned prefix — never the
other way round. On reconnect, a sender with the same transfer ID and an
identical manifest digest is accepted without asking again, and each file is
requested from its verified offset; the sender re-hashes the prefix so the
whole-file hash still covers it. Verified files are committed with a
no-clobber hard link (rename fallback) for "keep both" and "skip", or a
replacing rename for "replace".

The journal is stored as a snapshot plus an append-only log of the files
that changed since, so a save costs what changed rather than the whole
manifest. Log lines carry the snapshot's generation: lines older than the
snapshot, or cut short by a crash, are ignored on load. The log is folded
into a new snapshot once it has as many lines as the journal has files.

## Discovery

`_dexdrop._tcp` with TXT `v`, `id`, `n`, `p`, `c` (code open) and `a`
(avatar). No file names or account names are advertised. Each platform
uses its own service behind one `DiscoveryEvent` contract
(`crates/dexdrop-net/src/discovery/`):

- **Apple** (iOS, macOS): the system's Bonjour (`dns_sd`), so iOS asks for
  local-network permission once and needs no multicast entitlement
  (`bonjour.rs`). The iOS Simulator uses mdns-sd.
- **Android:** the system's `NsdManager` through a Java bridge (`nsd.rs`),
  packaged as an Android library from dexdrop-net's `Cargo.toml` and
  reached with the Java VM NSH puts in `ndk-context` (ADR-006). A process
  without it (the CLI from a shell) uses mdns-sd. A changed advertisement
  (a code opened, a new name) replaces the registration. Android can
  accept the replacement and never publish it: seen on Android 14 after
  its mDNS sockets restarted while the app relaunched, which leaves the
  device on no network. So the bridge registers it again when the system
  has not confirmed it within 4 s (`NsdBridge.reassert`): it withdraws the
  registration, pauses 1.5 s, and registers again, the wait doubling up
  to a minute.
- **Windows, Linux:** mdns-sd, a Rust responder that shares port 5353
  with Avahi or Windows' own (`mdns.rs`).

Devices on other networks are not discovered: they are reached by key
(ADR-002), from an invitation or a previous exchange.

## ADR-004: Copies of picked files — the app's selection decides

**Context.** Phones' pickers hand over copies (NSH's `nsh-picker` in the
app's cache), which the app moves into its `staging` folder. A 1 GB video
picked is 1 GB more in the app's storage. The engine used to delete a copy
when its transfer ended, but kept everything the last send group read until
another group replaced it, kept small photos a week for History, and
cleaned up strays only at the next start, an hour later. A user saw the
app's storage grow with every share.

**Decision.** The app tells the engine what is selected to send
(`Command::KeepPicked`) each time the selection changes. The engine keeps a
copy only while the selection, an unfinished (or failed, retryable)
transfer, or the open send group reads it; a send group with another
selection is over. A copy taken out of the selection, and a finished
transfer's copies, go at once; any other copy nothing needs goes when the
selection changes, when a transfer ends and at start, unless it was
written in the last minute (a pick still being copied, or not yet in the
selection). Only DexDrop's `staging` and NSH's picker folders are touched,
never the user's files; a computer's shared temporary folder keeps its
one-hour rule.

**Consequences.** Storage returns to its size once a share is over, and
after a restart at the latest when the app was closed mid-pick. History no
longer shows previews of sent photos (their copies are gone). Tests:
`a_groups_copies_go_when_the_selection_is_cleared`,
`copies_nothing_selects_go`, `copies_of_picked_files_go_once_sent`
(engine), `a_picked_copy_goes_when_taken_out_of_the_selection` (app).

## ADR-005: Send's Recent — the system's media library, sent in place

**Status.** The phones' part below (Android's `MediaStore`, iOS's
PhotoKit) was removed: it needed a broad photo permission (ADR-008). The
computers' Recent files stand.

**Context.** Picking a photo through the system's picker on a phone takes
several taps, and the picker hands over a copy (ADR-004). A user asked for
the latest photos, videos and files right on Send.

**Decision.** Android: a Java bridge (`MediaBridge`, in the same dex as the
discovery and apps bridges) asks `MediaStore` for the newest
photos and videos and writes small JPEG thumbnails (256 px, kept only for
the items listed). Reading them needs `READ_MEDIA_IMAGES`/`READ_MEDIA_VIDEO`
(Android 13+; Android 14's "limited access" works too, with a button to
choose more) or `READ_EXTERNAL_STORAGE` before; dexdrop-net's `Cargo.toml`
declares them (`[package.metadata.nsh.android]`), and Send asks only when the user taps "Show recent photos". Items are
sent from their own files (`MediaStore`'s path, readable with that
permission): nothing is copied, nothing is cleaned up. Computers list the
newest files directly in Downloads, Pictures and Movies (plus Desktop and
Documents on Windows and Linux; not on macOS, which asks before an app
reads them).

iOS: the photo library through PhotoKit (`crates/dexdrop-photos`, objc2):
the newest photos and videos (`PHAsset`), 256 px JPEG thumbnails
(`PHImageManager`), and on a tap the original file exported with
`PHAssetResourceManager` into `staging` (the edited version of an edited
photo, as Photos shows it; downloaded from iCloud when needed), which the
selection then holds and ADR-004's cleanup removes once nothing needs it.
NSH 0.7.0's `nsh-extra` `photos` was not used: it hands over JPEGs
prepared as picked images, not the originals, and no videos. The items show
under paths of their own (`photo-library:<id>/<name>`, `pages/library.rs`)
until exported. The crate declares `NSPhotoLibraryUsageDescription`
(`[package.metadata.nsh.ios.infoPlist]`). With Limited Access, "Choose more
photos" shows the system's sheet (`presentLimitedLibraryPicker`).

**Consequences.** One tap to send a recent photo on Android, with no copy;
on iOS one tap and an export of the original. Permissions are asked from
Rust with an answer: on Android NSH 0.7.0's `nsh::permissions`
(`nsh-platform-android`) with the version's permissions
(`media::android_permissions`), on iOS PhotoKit's
`requestAuthorizationForAccessLevel:`; a user who refused for good is sent
to the system's settings. The Java bridge no longer finds the activity in
front by reflection. Tests: `media` unit tests (the bridge's lines, folder
listing, thumbnails kept, the permissions per Android version),
`app/tests/recent.rs` (an iPhone's library stood in for by a folder: pick,
export, take out), the emulator check's `13-recent` (the system's prompt,
then a photo added to the camera folder shows) and the simulator check's
`08-recent` (Photos granted, a photo added to the library shows and is
exported when picked).

## ADR-006: Native Shell 0.7.0 — what replaced DexDrop's own workarounds

**Context.** NSH 0.6.1 could not declare Android manifest entries, did not
set `ndk-context`, packaged one flat Android icon and had no way for other
apps to hand files to DexDrop or to tell a metered network. DexDrop worked
around each (an apktool pass over the APK, a Java VM found through
`JNI_GetCreatedJavaVMs` and the `Context` by reflection, a dex loaded from
memory). 0.7.0 (https://github.com/longbridge/nsh/releases/tag/v0.7.0)
covers them.

**Decision.**

- **Android manifest from the code that needs it.** dexdrop-net's
  `Cargo.toml` declares, under `[package.metadata.nsh.android]`, the Java
  bridges (`libraries = ["android/nsd.dex"]`), the `<queries>` entry for
  launcher apps and the media-reading permissions (removed since,
  ADR-008); `nsh` adds them to every
  package of an app that links the crate, and to `nsh test`'s Android
  host. The app's own `nsh.json` declares the
  adaptive icon (`icon.android`: foreground, white background, monochrome
  layer) and `android.launchScreen`. `scripts/patch-android-manifest.sh`
  and `app/android/res` are gone; `nsh package` signs the APK itself.
- **`ndk-context` is NSH's.** NSH sets it (the VM and the application
  `Context`) before app code runs and panics if it is set again, so the
  engine never sets it: the app calls `dexdrop_net::use_android_context()`
  and the engine reads the VM from it. The bridges' classes load through
  the application's class loader. The Android 12 floor that
  `JNI_GetCreatedJavaVMs` imposed on `NsdManager` discovery is gone.
- **Windows are declared.** A Rust root on the desktops declares its
  window (`window().id("main").content(…)`, as NSH's own Rust examples
  do); off the desktops the same call fills the app's one surface. The
  main-window ref is now the invisible app host, so the Dock and taskbar
  progress go to `current_window()`. `application.quitMode` is
  `lastWindowClosed`: closing the window quits on every platform, as with
  0.6.1. NSH's default keeps a macOS app in the Dock with no window; that
  would leave incoming requests with nowhere to show. The menu-bar extra
  (Settings › This computer, `app/src/tray.rs`) is that receive flow:
  while it is on, the quit mode is `Explicit` at run time, the window is
  declared with `open(..)` so it can close and open again, and the tray's
  icon and menu, the system's reopen (`on_reopen`) and an incoming request
  open it. Off, `LastWindowClosed` again.
- **Files other apps hand over** (FR-035): `fileTypes` declares one type
  of any file (`mimeTypes: ["*/*"]`, `contentTypes: ["public.data"]`).
  Android lists DexDrop in the share sheet (`SEND`/`SEND_MULTIPLE`; NSH
  copies each stream into the cache), macOS in Open With and for drops on
  its Dock icon, iOS in "Open in". The files come to
  `next_open_files()`, join Send's selection, and Send shows them. Windows
  registers no type without extensions, so nothing changes there; on Linux
  the desktop entry lists `*/*`, which file managers may or may not offer.
- **Mobile data** (FR-072): `network()` says whether the link is
  expensive (cellular, a hotspot, metered Wi-Fi) or constrained (Low Data
  Mode, Data Saver). Sending to a device that is not nearby on such a link
  asks first; nearby devices never use the internet.
- **Clipboard answers:** copying says it failed where the system says so
  (Windows, macOS, the web).

**Consequences.** No APK rewriting in CI, one discovery path on every
Android version NSH supports (8+), and the share-sheet entry on Android.
Not covered by 0.7.0, still open: keeping a phone awake during a transfer,
battery state, free space. What 0.7.0 unblocked followed (ADR-007): the
Android Keystore, Camera QR, the foreground service, permissions from
Rust. Tests:
`app/tests/opened.rs` (shared files, at launch and while running),
`mobile_data_asks_before_sending_over_the_internet` (`multi.rs`); CI reads
the packaged APK's manifest back (permissions, queries, the share-sheet
filters, the icon, the bridges' classes).

### 0.12.0 (from 0.10.0, over 0.11)

NSH 0.12.0 (https://github.com/longbridge/nsh/releases/tag/v0.12.0), by its
upgrade page's Breaking Changes of 0.11 and 0.12
(https://nsh.dev/releases/upgrade). The pins (`=0.12.0`), `nsh.json`'s range
(`>=0.12.0, <0.13`), CI's and `native-sim.yml`'s `NSH_VERSION` and the agent
skills moved together. Rust stays at 1.97+.

- **Replaced: the file dialogs.** `pick_paths(OpenDialog)` is gone:
  `file_dialog()` opens with `.open_file()`, `.open_files()`,
  `.open_folder()` or `.open_folders()`. Several answer an empty list when
  the user cancels, where `pick_paths` answered nothing, so an empty list
  chooses nothing and takes the "Getting your files…" card away
  (`a_cancelled_open_dialog_chooses_nothing` in `tests/design.rs`,
  `a_cancelled_pick_leaves_nothing_behind` in `tests/android.rs`).
- **Workarounds that go.**
  - `app/src/entropy.rs`: NSH's web backend now defines getrandom's custom
    backend for a Rust app too (ADR-012).
  - `MAIN_WIDTH`: GTK lays a new window's root out at the size it opens
    with, so the main window is a plain 1040 pt wide on Linux.
  - CI's `CARGO_PROFILE_RELEASE_*` for Android: `nsh package` builds
    Android's library in the `runner` profile like the others
    (docs/PACKAGING.md, "Size").
  - NFC's reflection into `Permissions.front()`: the app hands the bridge
    NSH's own `presenting_activity` (ADR-015).
  - `ui::fit`, the thin space after words in a box as wide as they
    measure: NSH's Android text layout now takes a width that comes back a
    rounding short as the whole pixel it was (`TextLayouts.toPixels`), so
    the line fits; and one-line text that ends in a space misses 0.12's
    faster plain lines.
  - `ui::window_bar`'s view for its padding: a title bar adds the app's
    padding to the room it keeps for the window controls.
- **A patch stays, moved on.** `nsh-system-controls` 0.3.0, its newest
  release, requires NSH 0.9, so `third_party/` holds 0.3.0 with that
  requirement raised to 0.12 (third_party/README.md). `nsh package` still
  reads patches from the app's `Cargo.toml` and `.cargo/config.toml`, not
  from the workspace's root, so the patch stays in the latter.
- **Taken as NSH now has it.** Desktop pages change at once, without a
  slide, as the Design Guides have desktop pages (`app/DESIGN.md`, "Motion
  inventory"); the phones' stacks keep the system's transitions.
- **Set, because a default changed.** The device name's field turns
  corrections off, which Windows now makes by default.
- **Written where it happens.** NSH now warns, in debug builds, of a signal
  written in a component's body or in an effect. None is left at launch:
  the engine starts out starting, the commands sent before it runs wait in
  a plain queue rather than a signal (`bridge::Starting`), and a browser
  share the engine ends closes its sheet from the event
  (`webshare::ended`).
- **Unchanged, so these stay.** Phones' document pickers copy what they
  pick (`ShareActivity`, `PickerActivity`, ADR-009); no live QR scanner
  (ADR-016); the clipboard is not watched; the web has no save dialog
  (`web::download`); an asset's source is known only where the app was
  built (`dev_assets`).
- **Now possible, not taken up.** Buttons on notifications
  (`Notification::action`; docs/BACKGROUND_REQUESTS.md), "now playing" and
  media keys (`MediaSession`; docs/REMOTE_CONTROL.md) and a recorder for the
  global shortcut (`ShortcutInput`).

### 0.10.0 (from 0.9.0)

NSH 0.10.0 (https://github.com/longbridge/nsh/releases/tag/v0.10.0): 854
pull requests since 0.9.0, the first release under the compatibility
record, with a short list of breaking changes (mostly TSX's and the
packaging crates'). Its upgrade steps: the CLI (`nsh upgrade`, or the
install script with `NSH_VERSION=v0.10.0`); the pins (`=0.10.0`),
`nsh.json`'s range (`>=0.10.0, <0.11`), CI's `NSH_VERSION` and
`native-sim.yml`'s moved together; the agent skills follow NSH's `main`
(`skills-lock.json`, `npx skills update`). Rust stays at 1.97+. Every
workaround DexDrop keeps for NSH was checked against 0.10.0's source
(the tag, 138a434). What it changed for DexDrop:

- **One compile fix.** `AccessibilityValue` gained two hidden fields for
  the editors' text boxes; the progress ring and the countdown fill them
  with `..Default::default()`, as the release notes say for struct
  literals. Nothing else in DexDrop's Rust broke.
- **A workaround goes: shared transitions on the web.** 0.10.0's web
  runtime queues each disappearing view with its own `delete` phase and
  queues none without one (`detach`, `endLayoutAnimation`), so the
  crossfade that threw on 0.9.0 ("Cannot read properties of null",
  then "RefCell already borrowed") cannot. The browser's page keys its
  picture from step to step again (radar, progress ring, outcome: one
  shared pair, as before 6ace2bb), with its headless test
  (`the_radar_gives_way_to_the_progress_ring_in_place`); the draft bug
  report is gone. CI's browser job, which runs the page in Chrome, is
  what shows it on the real backend.
- **A workaround goes: Playwright for the browser check.** NSH's web
  test runner works for a Rust app again (it saw nothing on 0.8; on 0.9
  crates.io's `nsh-testing` did not build for wasm32). `e2e/web.test.ts`
  ran locally against the development page, live network and clipboard
  included, so CI's browser job runs it with `nsh test --target web`
  and `e2e/web-browser.cjs` is gone. The offline check (ADR-029) stays
  in Playwright: its page is served by the CLI from an IP address, which
  the runner, opening `nsh.json`'s development build, cannot be.
- **macOS packages are signed only when asked.** `nsh package --target
  macos` leaves the app unsigned without `--sign`; CI passes `--sign -`,
  so the release's app stays ad hoc signed, with its entitlements, as it
  was (macOS posts notifications only from a signed app).
- **The Design Guides' new rules, applied.** "Transparency and
  materials": a see-through surface that content lies under is frosted,
  so the hint files dragged over the window show (`shell::drop_hint`, a
  92% card) blurs the page behind it (`backdrop_blur`, 20 pt). "Scroll
  edges": a scroll view's edge with no line beside it fades its content
  (`fadingEdgeLength`) rather than cutting it; a page's body fades over
  12 pt (`ui::SCROLL_FADE`) under the app's own header on the desktops
  and the web, only while there is more above. iOS and Android keep
  their system headers' own scroll-edge look; no page fades at its foot,
  where the tab bar or a foot bar floats over it. Both are read from the
  mounted batches in `tests/design.rs`.
- **Theme tokens win over Tailwind's steps.** `theme.json` sets
  `radius-xs` to `radius-2xl`, which now also round `nsh-base`'s own
  controls (DexDrop's Rust uses `ui::radius`, already the theme's).
- **The module patch moves up.** `nsh-system-controls` 0.3.0 is the
  release of the source DexDrop patched for 0.9 (the same files) and
  requires NSH 0.9; with 0.10 that would bring a second `nsh-core`.
  `third_party/nsh-system-controls-0.3.0` raises it to 0.10 (it compiles
  unchanged), patched in `.cargo/config.toml`; it goes once a release
  requires 0.10.
- **Unchanged, so these stayed** (0.12.0, above, ends the GTK, getrandom
  and `Permissions.front()` ones). The GTK backend's
  `core_laid_out_at_content_size` is the same function as 0.9.0's, so
  Linux keeps its main window 1040.25 pt wide (`MAIN_WIDTH`). NSH still
  defines getrandom's custom backend only in its JavaScript engine
  (`nsh-js`; `app/src/entropy.rs`). `pick_save_path` is new for the
  desktops, but the web still has no save dialog (`web::download`).
  `nsh-extra`'s camera still has no live preview (ADR-016).
  `Permissions.front()` is still package-private (NFC's reflection,
  ADR-015). An asset's source is still known only where it was built
  (`dev_assets`).
- **Not taken up yet.** Android's shared text (`next_open_text`,
  `Application.on("openText")`) reaches NSH's own activity only for the
  MIME types `nsh.json` lists, while DexDrop's share-sheet entry is its
  own `ShareActivity` (files read in place, ADR-009): taking text would
  mean forwarding `EXTRA_TEXT` from it and declaring `text/plain`, which
  also adds NSH's copying entry, a Java change worth a device to check.
  Also `linkedSignal`, async `computed` and `<Loading>`, right-to-left
  layout, `accentColor()`, `headerBackgroundOnScroll`, the tab bar's
  `labelVisibility`: nothing in DexDrop asks for them now. Predictive
  back for modal sheets is NSH's own and needs nothing of the app.

### 0.9.0 (the API freeze)

NSH 0.9.0 (https://github.com/longbridge/nsh/releases/tag/v0.9.0): the
API freeze, the remaining Rust names aligned with TSX, and from now on a
compatibility record (`longbridge/nsh-compat`) that every later release
keeps. Its upgrade steps: `nsh update` once from 0.8.x (from 0.9 on,
`nsh upgrade` upgrades NSH and `nsh update` the app's nshm), or the
install script with `NSH_VERSION=v0.9.0`; the pins (`=0.9.0`),
`nsh.json`'s range (`>=0.9.0, <0.10`), CI's `NSH_VERSION` and
`native-sim.yml`'s (which was still 0.7.1) moved together; the agent
skills follow NSH's `main` (`skills-lock.json`). Rust stays at 1.97+.
What it changed for DexDrop:

- **Renamed, applied.** `virtual_list` is `list` (`List`): DexDrop's own
  `files::list` became `files::group` and the Apps section's `list`
  parameter `apps`, which hid it. The clipboard's `set_clipboard`,
  `clipboard_string` and `clipboard_has_string` are `set_clipboard_text`,
  `clipboard_text` and `clipboard_has_text`. `Screen`, `Stack`, `Modal`,
  `If::new`, `Each::new` and `MobilePlatform` were already gone from
  DexDrop.
- **A workaround goes: Android's tab bar color.** The bar is Material 3
  Expressive's short bar (64 dp, taller for a larger font size), and NSH
  paints it in the element's background color, else the theme's
  `background`, the pages' own, again when light and dark change.
  `dexdrop_net::system_bars` and `BarPaint.java` (which found the bar's
  view by its class name and NSH's front activity by reflection, and set
  its background before every frame) are gone, and `nsd.dex` with them.
  `ui::ANDROID_TAB_BAR` is 64.
- **Tab icons the app's own.** `TabBarItem::icon` takes a `TabIcon`, an SVG
  or a symbol, and `selected_icon` the selected form. Android's tabs show
  the app's icons (`assets/icons`, `TabIcon::svg`) instead of Android's
  Holo-era menu drawables (`android:ic_menu_send`, …), so the bar matches
  every other screen; iOS keeps SF Symbols, their filled forms while
  selected, as the system's apps show them. A headless test reads the
  bar's mounted `items` and `background`.
- **Regenerable files in the cache.** `nsh_core::cache_dir()` is the
  app's cache folder (Android's `cacheDir/nsh/<id>`, iOS's Caches, the
  desktops' cache folder). The media thumbnails, video posters and app
  icons go there instead of the state folder, where the system counted
  them as the app's data and kept them forever; the old folders are
  deleted once (`bridge::native::drop_old_caches`). The state folder is
  `data_dir()`, unchanged on every platform (Android's
  `filesDir/nsh/<id>`, as before), so an update keeps the identity,
  trust and history.
- **Work counts in the performance test.** `Headless::work_counts` gives
  the views laid out and the texts measured anew, the same on every
  machine: `tests/perf.rs` holds idle screens to none (they did 0) and
  a long history to what a short one costs. Opening Settings' rename
  field sends 48 mount items (42 on 0.8.1), most of them the rows below
  moving; the bound is 50.
- **WebP named.** With `default-features = false`, Linux's and Windows'
  runtimes decode WebP only with their `webp` feature: the app names it,
  as received and picked WebP pictures are shown.
- **A patch comes, for a module.** `nsh-system-controls` (the system's
  switch and segmented control, ADR-010) has no release for NSH 0.9 yet:
  its 0.2.0 requires NSH 0.8, which would bring a second `nsh-core`.
  `third_party/nsh-system-controls-0.2.0` is the same source with its
  requirement raised to 0.9 (it compiles unchanged), patched in
  `.cargo/config.toml`; it goes once a release requires 0.9.
- **A patch goes, beside it.** The upgrade moved getrandom to 0.4.4,
  which fixes the `cfg` DexDrop patched in 0.4.3 for NSH's web builds
  (ADR-012), so that copy is gone.
- **A workaround comes: Linux on Wayland.** CI's e2e on Wayland (a
  headless Weston) found the main window 1040 x 720 but its root laid out
  at the runner's phone-sized viewport, 390 x 844: one narrow column, Send
  and Receive below the window's edge (X11 passed). NSH 0.9.0's GTK
  backend skips laying a new window's root out at its size when it
  believes the core already did (`core_laid_out_at_content_size`: a
  whole-point default size, no restored placement), and on Wayland the
  first allocation is exactly that size, so nothing corrects it; on X11
  DexDrop's hidden title bar makes the first allocation differ and the
  resize happens. It is NSH's: a minimal app (`nsh init --template rust`,
  a 900 x 600 window with the system's title bar) keeps its root 390 pt
  wide on X11, where its first allocation is exactly 900 x 600, and fills
  the window on Wayland, where the title bar makes it smaller; NSH's
  `main` (86e6868) leaves the check as it is. DexDrop's main window is
  1040.25 pt wide on Linux (`MAIN_WIDTH`), a size GTK must round, which
  takes the backend's explicit resize on both. It goes once NSH lays the
  root out at the size it opens with.
- **Unchanged, so these stay.** NSH still defines getrandom's custom
  backend only with its JavaScript engine (`app/src/entropy.rs`); the
  web has no save dialog (`web::download`, a link to a Blob); an asset's
  source is known only where the app was built (`dev_assets`); the
  camera has no live preview or scanner (ADR-016); `Permissions.front()`
  is still not public (NFC reaches it by reflection, ADR-015); a sheet's
  `grabber` is for detents, which DexDrop's sheets have none of, so
  their handle stays a drawn one. The browser checks stay in Playwright:
  `nsh test --target web` could not be tried on 0.9.0, as crates.io's
  `nsh-testing` 0.9.0 was published one commit before the tag and does
  not build for wasm32 (`Screen::chain`, "testing: Build Screen::chain
  for wasm32", 24aaed6, the tag's own commit); the next release carries
  it.
- **Not taken up yet.** Named key actions and a JSON keymap (shortcuts a
  user could rebind), container queries, shared-element transitions,
  size classes (the layouts keep their own breakpoints), `MarkdownStream`:
  nothing in DexDrop asks for them now.
- **The stricter tests found a cover.** A press through an interactive
  cover now fails a headless test (`ERR_NSH_TEST_COVERED`), and a panic on
  the engine thread does too. `tests/nfc.rs` pressed Home's Send under
  two toasts: on phones toasts sat right above the tab bar, where Home's
  Send and Receive are, so for their 4 s a tap there was the toast's. The
  bars at a page's foot (Home's actions, Send's dock, Next and progress,
  the media browser's and Apps' Add) now report their height
  (`ui::foot_bar`), and toasts float above the shown page's, as the
  Design Guides put a phone's toast, "above the bottom toolbar"
  (`tests/toasts.rs`). It found a second: a browser's upload asked while
  "Share with a browser" showed, and the request's sheet came up under
  that sheet, Accept out of reach until it was closed
  (`tests/webshare.rs`). The requests' overlay is now mounted after every
  page's sheet, so a device or a browser asking is always on top.

### 0.8.1 (patch release)

NSH 0.8.1 (https://github.com/longbridge/nsh/releases/tag/v0.8.1): 108
performance and bug fixes, no new public API, nothing breaking. Its
upgrade steps are the CLI (`nsh update`, or the install script with
`NSH_VERSION=v0.8.1`) and the pins. What it changed for DexDrop:

- **A workaround goes.** Android's runtime now counts a native
  component's own views when it picks the child a touch lands on, also
  under `box-none` (#4056, `TouchTracker`), so a press on the system's
  tab bar is the bar's, not the page's under it. The bar sits on the
  pages as NSH's guide shows; the view DexDrop wrapped it in
  (`shell::android_tab_bar`, 0.8.0) is gone. Its test id
  `native-tab-bar` is the bar's own. CI's emulator check, which presses
  each tab and waits for words on its page, is what proves it.
- **Unchanged, so these stay.** The release lists no fix for the web
  test runner's empty screen (its runner's changes are import paths), so
  the browser check stays in Playwright; `nsh test --target web` has not
  been tried again on 0.8.1. Android's tab bar still takes only a
  tint (no new API), so `dexdrop_net::system_bars` paints it.
- **Taken as is.** Lists, layout and idle collections faster; memory on
  Windows, Linux and Android; the keyboard inset of a scroll view only as
  tall as the part the keyboard covers (none for a page already lifted
  above it); `whitespace_nowrap` with `overflow_hidden` and
  `text_ellipsis` ending in an ellipsis; local videos on iOS and Android
  under declared capabilities (DexDrop declares none); select, menu and
  tree typeahead taking Space between letters; and the platforms' fixes.
- **The agent skills stay.** `skills-lock.json` pins a later `main`
  than v0.8.1's skills (which still show the deprecated `Screen`).

Pins (`=0.8.1`), `nsh.json`'s range (`>=0.8.1, <0.9`: 0.8.0's tab bar
needs the wrapper) and CI's `NSH_VERSION` moved together; the camera
preview DexDrop draws itself (ADR-016) and NFC's reach into
`Permissions.front()` stay, both unchanged in 0.8.1. Rust stays at
1.97+.

### 0.8.0

NSH 0.8.0 (https://github.com/longbridge/nsh/releases/tag/v0.8.0, the last
minor release before the API freeze planned for 0.9.0). What it changed
for DexDrop:

- **Moved out of `nsh-core`.** The system's switch and segmented control
  left `nsh_core::mobile` for the `nsh-system-controls` module (0.2, the
  same API: `switch()`, `segmented_control()`, `SegmentedControlItem`);
  the share sheet left `nsh_core::share` for `nsh-extra`'s `share`
  feature (`nsh_extra::share::show`, async, the same `ShareRequest`). Both
  come in as Cargo dependencies, as nshm modules do. `TabBar` stays in
  `nsh_core::mobile`.
- **Renamed to match TSX.** `Screen` is `NavPage` (also `Stack` →
  `NavStack`, `Modal` → `Dialog`); the old names are deprecated, which
  CI's `-D warnings` refuses.
- **Assets.** `assets!()`'s `source` is an `Option` (known only where it
  was built): `dev_assets` skips the others.
- **Unchanged, so the workarounds stay.** Android's native tab bar still
  paints its own Material background and takes only a tint
  (`dexdrop_net::system_bars`, `BarPaint.java`, which finds the bar and
  NSH's front activity as before). Text sized to its content keeps its
  thin space (`ui::fit`). Windows now registers file drop targets on the
  app's own windows (#3409), the cause of the refused drops; the
  window-wide drop target stays, as it suits every page.
- **Taken as is.** Smaller release builds (prebuilt objects, LTO,
  compressed APK libraries), macOS scrolling and text performance,
  Android fixes (presses between sibling views, keyboard and safe area on
  rotation), dialogs focusing their first control, focus rings that a
  clipping ancestor would cut drawn inside. The quit change (an app
  without window scenes quits when its window closes) does not apply:
  `application.quitMode` is `lastWindowClosed` (ADR-006).
- **The web test runner sees nothing.** `nsh test --target web` reports
  an empty screen for every app's page, the app `nsh init --template rust`
  makes included (`waitFor("id:count")` times out, "on screen: []"), while
  the packaged and the development page render and work in headless
  Chromium. The browser check (`e2e/web.test.ts`) runs its same two steps
  in Playwright instead (`e2e/web-browser.cjs`, docs/TESTING.md); the
  `nsh test` file stays for when the runner works again.

Pins (`=0.8.0`), `nsh.json`'s range (`>=0.8.0, <0.9`), CI's
`NSH_VERSION` and the agent skills (`skills-lock.json`) moved together.
Rust stays at 1.97+.

### 0.7.2 (patch release)

NSH 0.7.2 changes only how TSX places text written straight in a
component's children (`<Button>Open</Button>`); `nsh-base`, `nsh-engine`,
`nsh-testing` and `nsh-extra` are unchanged. DexDrop is Rust only, so it
takes the release as is: the pins, CI's `NSH_VERSION` and the agent skills
(`skills-lock.json`) move to 0.7.2 together.

### 0.7.1 (patch release)

NSH 0.7.1 (https://github.com/longbridge/nsh/releases/tag/v0.7.1) changes
no API DexDrop uses. Taken as is: the Windows title bar's accent color no
longer shows in the window's content; canvases and shaders inside
`<Window>` draw again on Linux (DexDrop's root declares its window, ADR-006,
and its icons are images); canvas panning and image sprites cost less on
macOS and Linux; smaller web bundles. Applied: the Linux backend loads
GStreamer at run time, so building and testing the app needs only GTK 4
and clang; CI's app UI tests, web and Android jobs no longer install
GStreamer's development packages. Linux packaging keeps them: `nsh` links
GStreamer into the runner of an app that plays video (the viewer's
`<Video>`), as it links Media Foundation on Windows (`nsh-platform-windows`'s
`media`).

## ADR-007: After 0.7.0 — the Keystore, the camera, a foreground service

**Context.** With `ndk-context` set by NSH, crates' manifest entries and
`nsh-extra`, four gaps could close: the identity key on Android stayed in
a file, codes from another screen had to be photographed and imported,
Android stopped a transfer the user left, and the photo permission was
asked through reflection.

**Decision.**

- **Identity key in the Android Keystore**: `android-native-keyring-store`
  (keyring-core, as on Windows, Linux and iOS), store `dexdrop`. It reads
  `ndk-context`, which panics when unset, so the keystore uses it only once
  `dexdrop_net::use_android_context()` said the context is there (the CLI
  from a shell keeps its file). An existing key moves on the next start
  through the migration every platform has (`Identity::load_or_create_with`:
  the file loses its copy only after the store returns the key).
- **Camera QR** (FR-024): `nsh-extra` with its `camera` feature, through the
  app crate's `Cargo.toml` (an app with a crate of its own needs no
  `nsh.json` `dependencies`). "Scan QR" shows where
  `camera::available()`; the photo is read by the QR import (FR-025). No
  live viewfinder: NSH has no camera preview view.
- **A foreground service while files move** (PRD 8.5): `TransferService`
  (Java, in dexdrop-net's dex), type `dataSync`, declared with
  `FOREGROUND_SERVICE` and `FOREGROUND_SERVICE_DATA_SYNC` in dexdrop-net's
  `[package.metadata.nsh.android]`. The app starts it as soon as something
  moves (`device::service_status`), updates its notification with the
  progress, and stops it when nothing does. Chosen over a user-initiated
  data transfer job (Android 14+): one mechanism for every version from 8,
  and the transfer stays in the engine's process. Android 12+ refuses to
  start it from the background: such a transfer keeps the older notice.
  The bridges now receive the application `Context` from Rust instead of
  finding it by reflection.

**Consequences.** Verified in CI, not yet on phones: the emulator check
reads `identity.json` (no key, `key_in_system_store`) and the Keystore
store's preferences, finds `TransferService` in the foreground while
sending, and went through the system's photo prompt; the simulator check
picked a library photo (both until ADR-008 took the phones' Recent out). Camera scanning is tested headless with a fake
camera; the simulator and emulator have no camera to photograph a code.

## ADR-008: No broad photo permission — no media Recent on phones (superseded by ADR-009)

**Context.** Send's Recent on phones (ADR-005) showed the newest photos and
videos, which takes a broad photo permission: on Android
`READ_MEDIA_IMAGES`/`READ_MEDIA_VIDEO` (with
`READ_MEDIA_VISUAL_USER_SELECTED`, and `READ_EXTERNAL_STORAGE` before
Android 13), on iOS full access to the photo library. Google Play's photo
and video permissions policy allows those permissions only where broad
access to photos is the app's core use; an app with a one-time or
occasional need must use the system's photo picker. A file-transfer app's
convenience strip is the case it rejects. iOS's App Store accepts library
access with a stated purpose, but it is still the broad permission, where
the system's picker needs none.

**Decision.** Recent is on the computers only (`recent::offered`: the
newest files of a few folders, which need no permission). Phones send
photos, videos and files through the system's pickers (Android's photo
picker and document picker, iOS's PHPicker and document picker). Removed:
Android's `MediaBridge`, the media permissions in dexdrop-net's
`Cargo.toml`, the app's `nsh::permissions` module (and its
`nsh-platform-android` dependency); on iOS the `dexdrop-photos` crate
(PhotoKit) with its `NSPhotoLibraryUsageDescription`, and the
`photo-library:` items with their export to `staging`. Send › Apps stays,
with its launcher `<queries>` (sending apps is core to the app; installing
received APKs was dropped by ADR-025).

**Consequences.** Sending a recent photo from a phone takes the system's
picker (a few taps, and a copy, ADR-004) instead of one tap. CI fails an
APK whose manifest asks for a photo, video or storage permission; the
emulator check reads the installed app's requested permissions back
(`dumpsys package`) and that Send shows no media Recent; the simulator
check fails an app whose `Info.plist` declares
`NSPhotoLibraryUsageDescription`. Tests:
`phones_show_no_recent_and_ask_for_no_photos` (`app/tests/recent.rs`).

## ADR-009: Media browsed in the app, sent in place

Status: **accepted**, built on branch `claude/file-selection-architecture`
and merged into `main`. It supersedes ADR-008's picker-only flow on
phones. Open: Google Play's photo and video permission declaration (below)
must be accepted before a Play Store release.

**Context.** The system's pickers copy what they hand over on phones
(ADR-004, docs/FILE_SELECTION.md §1): a 3 GB video is read and written once
before it is sent, and storage fills while it is selected. Transfer apps
that browse the device's media in the app (photos, videos, audio, large
files, several at once) avoid both, at the price of the broad media
permissions ADR-008 dropped.

**Decision.** Selections hold **reference paths**
(`dexdrop-asset:<scheme>/<token>/<name>`) that an `AssetProvider` resolves:
metadata for the manifest without reading, the original opened only when
a transfer starts and streamed through the engine's bounded reader. Android:
`android-media` (MediaStore, `READ_MEDIA_IMAGES`/`VIDEO`/`AUDIO`, Android 14's
`READ_MEDIA_VISUAL_USER_SELECTED`, `READ_EXTERNAL_STORAGE` before 13) and
`android-doc` (the document picker, no permission, grants kept); never
`MANAGE_EXTERNAL_STORAGE`. iOS: `ios-photos` (PhotoKit, read access with
`NSPhotoLibraryUsageDescription`; limited access works). The browser is
`app/src/pages/library.rs`. A single-APK app is sent in place too
(`LocalFiles`).

**Consequences.** Nothing is copied for media or Android documents; the
first byte of a large video leaves as soon as the receiver accepts.
Google Play: `READ_MEDIA_IMAGES`/`READ_MEDIA_VIDEO` need the Photo and
Video Permissions declaration in Play Console, accepted only where broad
access is the app's core use; sending one's photos and videos to one's own
devices is arguably that for a transfer app (the category Google names as
an example of apps that may qualify is file managers and similar), but it
is Google's call at review: ship it only after the declaration is accepted,
or keep `main`'s picker-only flow (ADR-008). App Store: photo library access
with a purpose string is ordinary. iOS documents are picked in place too
(`ios-doc`: `UIDocumentPicker` in open mode, kept as bookmarks, read inside
their security scope), which needs no permission. CI
requires the media permissions and the bridge classes in the APK and still
fails `MANAGE_EXTERNAL_STORAGE`; the emulator and simulator checks browse,
choose and add a photo, and the emulator check fails if it was copied into
the app. Tests: `app/tests/library.rs`, `crates/dexdrop-net/tests/assets.rs`.

## ADR-010: NSH's guides — the design system, the `ui` layer, NSH's overlays

Status: accepted.

NSH's agent skills (`.agents/skills/nsh`, `.agents/skills/nsh-design-guides`,
pinned in `skills-lock.json`) hold its Coding Guides and Design Guides.
DexDrop was audited against them; the decisions:

- **Design standards live in `app/DESIGN.md`.** It holds the targets, the
  tokens, the `ui` layer, the states and a motion inventory per screen.
  A screen's motion is written there before its code.
- **Every color is a token.** `theme.json` defines the app's roles
  beyond shadcn's: the main action's gradient, file kinds, sources, OS
  marks, scrims, colors over media, and the QR code. Code reads them
  through `ui::tokens`. Avatar gradients are data that peers exchange by
  index, so they stay in code as a documented exception. Radius (`radius-*`
  in `theme.json`), type and motion are scales in `ui::tokens`.
- **The `ui` layer is a module tree (`app/src/ui/`)** of controls that
  each wrap their `nsh_base` counterpart. They take variants, sizes and
  states, never colors or radii. Pages import no `nsh_base` controls.
  `ui::progress` styles `nsh_base::progress`, which draws nothing until
  its parts are styled; before this, the transfer bars were invisible.
- **Overlays are NSH's.** The incoming request is `nsh_base::sheet`,
  Diagnostics `nsh_base::dialog`, and the first-launch explanation a
  full-screen dialog. They move the focus in and out, hold the screen
  reader, and take Escape and back. Escape has one owner: the app's
  binding (`shell::escape_goes_back`) exists only while nothing is over
  the page. While a sheet or dialog shows, the request sheet's Escape
  declines and a dialog's closes. A press on the request sheet's scrim
  does nothing, so a stray tap never declines.
- **The engine starts and stops off the UI thread** (`bridge::native::{start,
  stop}` through `blocking`). Commands sent while it starts wait for it.
- **On phones, a page pushed in a tab has the whole height.** The tab
  roots (Home, History, Settings) show the system's tab bar. Every page
  pushed above them (Send, Receive, a transfer, a History entry, the
  media browser, the viewer and the rest) sets NSH's
  `hides_bottom_bar_when_pushed` (`shell::tab_stack`). That is UIKit's own
  `hidesBottomBarWhenPushed`, and NSH's equivalent on Android: the bar
  leaves with the push and comes back with the pop, and on iOS it follows
  the swipe back. Each tab keeps its own stack, as NSH's navigation guide
  lays tabs out. Read through NSH's MCP docs (`elements/nav-stack`,
  `modules/nsh-mobile`) before choosing; this replaced the idea of moving
  pushed routes into one root stack above the tabs (Expo's `(tabs)`
  layout), which stays the fallback should a platform not honour it.
  - Pages leave room for the bar by what they are
    (`ui::page_bottom(root)`): a root clears the bar, a pushed page only
    the home indicator or the navigation. Toasts and the close banner
    follow whether a bar shows now (`ui::floating_bottom`).
  - Android's bar sits in a view that takes its touches (see the second
    phone run below). While a page is pushed, that view takes none, so
    the strip at the foot is the page's.
- **One instance on the desktops** (`nsh.json` `singleInstance`): a
  second launch hands its files to the running app. The main window
  opens at 1040 × 720 and then where the user left it (`restore_bounds`).
- **Done since** (the items first left open):
  - Context menus (`ui::context_menu`) carry what a long press or a right
    click does (Forget, Remove), so the keyboard reaches them (Shift+F10,
    the Menu key) and screen readers get "show menu".
  - One sliding selection (`ui::sliding_selection`) for Android's tab bar
    and the sidebar, as the segmented control has.
  - The engine's state is one signal per concern (`state::engine`):
    status, settings, peers, transfers, requests, the invitation, the
    code, trusted devices, offline. A transfer's progress wakes only what
    reads transfers.
  - The desktops draw their own title bar (`TitleBarStyle::Hidden`,
    `ui::window_bar` on `nsh_base::title_bar`), with a least window size.
  - Screenshots in light and dark: the headless pictures of the media
    browser in both (`docs/screenshots/headless`, `dark/`), and Home on
    each real platform in both, from the e2e test into CI's artifacts.
  - Smaller items: a tooltip on Look again, swatches named by their color,
    a confirmation before Clear History and before forgetting a trusted
    device, Settings' switches that move at once, the toast clock running
    only while toasts show, one listing per category change in the media
    browser, layout values read in bindings, History's times on the app's
    clock, and the e2e test type-checked by `nsh check` (`app/tsconfig.json`).
- **Left as they are, on purpose:**
  - Send's selection lies in the page (the first 120 files and 60 photos,
    the rest counted): a list virtualized inside the page took the swipe on
    a phone and did not scroll (STATUS 7.6).
  - Desktop "Open With" by file type: Windows and Linux match by extension,
    and DexDrop takes any file, so it lists none (docs/PACKAGING.md).
  - No updater yet: it matters once desktop builds are distributed.
- **Shared transitions** (2026-12-12, NSH 0.9's `sharedBounds`,
  docs/animation "Shared elements"): where a page gives way to its next
  state in place, the two are one shared pair (`ui::shared_bounds`, on
  `motion::shared`): the transfer page's percentage and its result, and
  the browser page's picture from step to step (radar, progress ring,
  outcome; NSH 0.9.0's web backend threw on it, fixed since). Not
  between pages: views a stack pushes never pair with the page below,
  and every route of the app is a push (iOS's zoom transition aside,
  with iOS builds off). Not on Home's actions: Send and Receive and the
  choice's actions are drawn in the same frame, and NSH moves a pair only
  when its frames differ; a morph of the Send button into the round one
  would need both restyled around a clipping view, not tried without a
  device to see it (docs/TESTING.md, "Shared transitions").

## ADR-011: The direct link — the receiver hosts, the invitation carries it

Status: accepted (phase 1 built; platforms follow, docs/CONNECTIVITY.md 4.3).

- **One mechanism.** One device hosts a WPA2 network with credentials made
  for one transfer and the other joins it, whatever the platforms
  (`direct::DirectLink`, one module per platform, owned by the engine).
- **The receiver hosts, when asked.** The device showing the QR code is
  the one the sender must reach, so it hosts and its invitation carries
  the network. On Receive, hosting is the user's choice: a phone that
  hosts may leave its own Wi-Fi. Since ADR-018 a handover over Bluetooth
  also starts it, for that device alone. ADR-020 says who owns each link
  and when it stops.
- **The credentials go only in the invitation.** They are random,
  short-lived, used for one transfer, and the device that joins still
  proves itself with TLS and the invitation's token.
- **Order:** the network in common, then the direct link, then the
  internet; one at a time, so an invitation's proof goes on one
  connection only.
- **Lifetime:** hosting ends when the user stops it or leaves Receive,
  but never under a transfer that uses it.
- **Route:** `PeerToPeer` ("Directly over Wi-Fi"), as for AWDL.
- **Android** (phase 2): a Wi-Fi Direct group the phone owns, which any
  device joins as an ordinary WPA2 network, so one host serves every
  platform; `WifiNetworkSpecifier` to join, with the engine's sockets
  bound to the joined network. Another Android phone's group (its name
  ends in `-Android`) is joined as a Wi-Fi Direct client with its name
  and passphrase (`WifiP2pConfig.Builder`, Android 10+): no system dialog
  and no scan for a network to pick, which on real phones took 20 s and
  more before the "Connect" dialog came up, at every transfer;
  `WifiNetworkSpecifier` remains the fallback and the way to join other
  platforms' networks. Wi-Fi off: Android's Wi-Fi panel (apps cannot
  switch it on), with a line saying why, and the transfer goes on as soon
  as it is on. Hosting and joining log how long they took (`DexDropDirect`). Its runtime permission is asked only when
  the user starts a direct link. The permissions that need manifest
  attributes come from a small `.aar` (`android/direct-link.aar`),
  because NSH's manifest keys take names only.
- **Linux** (phase 3): NetworkManager over D-Bus (`zbus`, which the
  keyring already builds), not `nmcli`: an access point with shared IPv4,
  or a client connection, each added for the transfer and deleted after.
- **Windows** (phase 3): the Wi-Fi Direct advertisement publisher in
  legacy mode, a soft access point any device joins, rather than Mobile
  Hotspot (which shares the internet connection and needs one); the WLAN
  API with a profile made for the transfer to join, deleted after.
- **Apple** (phase 4): Macs and iPhones join and do not host (Apple gives
  apps no way to host a network, and AWDL already links Apple devices).
  A Mac joins with the system's `networksetup` rather than CoreWLAN,
  which since macOS 14 needs the Location permission to see networks'
  names; leaving forgets the network and turns Wi-Fi off and on, so the
  Mac rejoins its own. An iPhone joins with `NEHotspotConfiguration`
  (join once, removed after), which asks the user and needs the Hotspot
  Configuration entitlement, added to device packages only (the simulator
  refuses an ad hoc app with it; docs/PACKAGING.md).

- **The sender hosts too** (phase 5): a device that cannot host (an
  iPhone, a Mac) still receives from one that can. The sender shows an
  invitation for whoever takes its files (the transfer that waits to be
  dialed, ADR-012's for browsers), which carries the network it hosts; the
  receiver takes it (`Command::Take`), joins the network and dials the
  sender with the invitation's token, and the waiting transfer takes the
  connection. One invitation serves browsers and devices; the engine shows
  a new one when this device's relay, addresses or hosted network change.

## ADR-012: Browsers send and receive through Iroh's relay, without the inner TLS

Status: accepted (phases 7a to 7c: devices accept browsers, the web
build's page sends to them, and they send to it).

- **The route.** A browser cannot discover devices or open TCP
  connections, but Iroh 1.5 builds for `wasm32-unknown-unknown` and
  reaches its relays over WebSockets. So a page reaches a device the way
  an internet transfer does, with the Ed25519 key and home relay an
  invitation carries; every browser connection goes through that relay,
  end-to-end encrypted. n0's public relays accept browsers.
- **No TLS inside the Iroh stream for browsers.** Devices run their own
  TLS 1.3 inside Iroh's, with their device certificate; a browser has no
  certificate (its generation is native-only). Iroh's handshake is TLS 1.3
  with both ends' raw Ed25519 keys, client authentication mandatory, and
  the remote's key verified, and those keys are DexDrop's device IDs. So
  devices accept browsers on a second protocol name, `dexdrop-web/1`
  (`remote::WEB_ALPN`): the session protocol straight on the Iroh stream,
  the browser's Iroh key its device ID, and the verification number and
  pairing binding exported from Iroh's TLS session with DexDrop's labels.
  Everything after the handshake is the devices' own code
  (`incoming::serve`).
- **The browser's client is a crate of its own** (`crates/dexdrop-web`):
  the engine needs Tokio's runtime and the file system, a page has
  neither. It speaks the same wire protocol over files held in memory
  (NSH's picker hands the page whole files, up to 512 MiB each), and
  builds both for WebAssembly (CI builds it) and natively, where its tests
  run it against the real engine through a local relay.
- **A page's identity** is a random key the page keeps between visits;
  trusting a browser is trusting that key.
- **The web build is one page** (`app/src/web.rs`), chosen where the app
  runs on the web (`os()`), not by the build, so headless tests show it
  natively with a link of their own (`web::use_link`). No tabs and no
  engine: a device's invitation, files (NSH's picker hands whole files, up
  to 512 MiB each, shared with the client rather than copied) or written
  text, the verification number, progress. It is laid out as the apps'
  Home (the radar, Send and Receive at the bottom) and asks in bottom
  sheets (`ui::panel_sheet`): Send for what to send, then the invitation
  when there is no device yet; Receive for the invitation alone. Paste
  accepts at once, typing on Return, since a partly typed invitation can
  read as a whole one. The browser's name for the device comes from its
  user agent ("Firefox on Windows").
- **An invitation a browser can use carries a relay.** One made before the
  device reached its home relay has none; the engine waits for the relay
  (up to a minute) and makes a new one, which the Receive page and the
  CLI show in its place.
- **A device sends to a browser by waiting for it.** A page cannot be
  dialed, so a transfer to "A browser" (`Target::Browser`) makes an
  invitation flagged `for_browser`, with a token of its own and no
  addresses, once the device knows its relay, and waits up to its ten
  minutes. The browser dials on `dexdrop-web/1` with the token in its
  Hello; the incoming side sees a waiting transfer's token and hands it
  the stream (`browser::Waiting`), and the transfer offers its files as to
  any device (the sender's code runs on a boxed stream, TLS or not). The
  browser takes them into memory (1 GiB at most) and saves them as
  downloads. A browser's transfer is not kept to resume, nor the browser
  as a device to reach later. Older apps read the flag's invitations
  without it (an `InvitationV2` fallback reads theirs).
- **getrandom 0.4.4 at least**: NSH's web builds use getrandom's custom
  backend (NSH supplies the browser's entropy) while Iroh turns on its
  `wasm_js` feature, and 0.4.3 then failed to compile; DexDrop patched
  one `cfg` guard (`third_party/`) until 0.4.4 fixed it the same way
  (third_party/README.md, ADR-006's 0.9.0).
  That backend's function (`__getrandom_v03_custom`) is NSH's
  (`nsh-platform-web`), also in a Rust app since 0.12.0; before, the app
  defined it itself.
- **wasm-bindgen is pinned** to the version NSH links (0.2.129), whose CLI
  `nsh` runs on the page's Rust (Iroh's WebSocket, the user agent).
- **Last words.** Dropping an Iroh connection's last handle closes it at
  once and loses what is still in flight (a refusal, `Complete`): devices
  keep an internet connection up to 3 s after its session for the other
  side to close it, and the browser closes its endpoint gracefully.
- **Found and shared as a page (NSH's web docs, "Search engines").** A
  Rust app has no `Head` (it is `nsh/web`'s, TSX), so the page's `<head>`
  is finished in the files (`deploy/web/finish.py`): title, description,
  canonical, Open Graph and Twitter cards with a 1200 × 630 image,
  favicons (a 192 px one, a multiple of 48 as Google's results want, and
  `favicon.ico` built from the packaged icons), and one JSON-LD graph:
  the publisher, the site, the page and the `WebApplication` (its
  features and screenshots). No ratings or reviews: Google's software
  rich result asks for them and DexDrop has none to show, so the graph
  describes and does not claim. The loading screen carries the app's
  name and what it does (an `<h1>` and a `<p>`, fading in with the
  spinner), the text a crawler that runs no WebAssembly reads; NSH
  replaces it when the app draws or shows its error there. The app's own
  markup reads as a document (headings by `accessibility_level`, `main`,
  `p` and `footer` by `web_element`, the privacy policy and the source as
  `Link`s with `href`s), and on the web the root window's title is the
  page's descriptive title (`web::TITLE`, the same as `finish.py`'s;
  `tests/web.rs` checks both), since that title replaces the document's
  once the app runs.
- **Installed, a full-height app, nothing cached by the page.** The
  manifest is `standalone`, its colors the page's background (light; a
  manifest has no dark one), with a maskable icon and narrow and wide
  screenshots for the browsers' richer install dialog; no service worker
  and no `launch_handler` (a link opened while a transfer runs must not
  take over its window). The viewport is `viewport-fit=cover` and the
  page pads by the safe area (`pl_safe_area_plus`, ...), so it runs from
  edge to edge. The browser's bars take the page's color: `theme-color`
  is the background in light and dark, and Safari 26, which ignores
  `theme-color`, takes the `html` background, which the page sets per
  scheme. iOS keeps `apple-mobile-web-app-status-bar-style` `default`:
  `black-translucent` would draw white status text over the light page.


## ADR-013: Following nsh.dev's docs (0.7.2) — what changed and what did not

**Context.** NSH's documentation (https://nsh.dev/docs, 137 pages) and its
agent skills were read against the project page by page: structure and
build, every platform, packaging and the sandbox, the coding and design
guides, interaction and accessibility, testing and CI. This records the
decisions; the commits carry the details.

**Decision.**

- *Build.* `nsh-base` without its default features (no editor, plot,
  terminal or syntax highlighting: syntect and four more crates left every
  build and the web package). One dev profile for every build,
  `debug = "line-tables-only"` in `.cargo/config.toml`, which NSH's
  generated workspace reads too, so `nsh check`, `nsh test` and `cargo
  test` reuse each other's builds. The desktop binary has no test harness.
  CI caches `app/target`, where NSH builds, and the web job leaves building
  `dexdrop-web` to `nsh package`.
- *`nsh.json`.* The CLI requirement (`nsh`), the first window (`window`)
  and the iOS privacy manifest (docs/PACKAGING.md).
- *Lifetimes.* What the app does whatever window shows (the menu, the
  device's events, files handed to it, the quit guard) starts once in
  `App`, not in the window's content, whose scope ends when it closes
  while the menu-bar extra keeps the app running (docs/nsh-desktop). Files
  handed to the app with its window closed open it.
- *Quitting.* Cmd+Q / Ctrl+Q, and the computer logging out, restarting
  or shutting down (`QuitRequestOptions::system`, ADR-022), while
  transfers run asks first (`on_quit_request`); Cancel cancels the request
  (`cancel_quit_request`, a logout included). However the app stops, the
  engine is told to shut down (`on_app_quit`), so a direct link it hosts
  ends.
- *Reactivity.* Bindings read narrow memos, not whole snapshots: a
  transfer's page and History's rows copy a transfer without its lists
  (`TransferSnapshot::without_lists`) once per update, and its lists only
  when they change; disk reads (a text file's size, a video still there)
  run when the lists change, not per update; the media grid is built once
  per layout kind with its columns and tiles following the window as
  bindings; Send's thumbnails follow what they show; buttons' labels can
  change without building the button again (`ui::icon_btn_live`);
  `files::app_card` only reads, and `want_app_card` starts the read where
  a row is made; the toast count is a signal of its own; several writes of
  a page load are one `batch`.
- *Interaction and accessibility.* Press scales go through `ui::pressed`
  (none with reduced motion); looping indicators run at 30 fps; the
  spinner is a progress bar without a value to screen readers; History's
  rows say their whole line; codes, invitations and searches turn off
  correction; pages pass taps through while the keyboard is up
  (`KeyboardTaps::Handled`); toasts take each device's place (above the
  tab bar on phones and tablets, a phone's browser included); the title
  bar's padding sits inside it; the web page's paddings are NSH's native
  safe-area styles, and its Send rises above the keyboard; the window's
  Receive shortcut is bound as a key, since Windows and Linux show no menu
  bar under the app's own title bar.
- *Tests.* No polling loops or real-time pauses: regex selectors for what
  the engine writes, the manual clock for the perf tests.

**Not done, on purpose.**

- *Inactive tabs stay `invisible()`.* docs/navigation hides them with
  `display: none`; measured (`tests/perf.rs`), that empties their lists, and
  coming back to History rebuilt ~500 mount items against under 10. An
  invisible stack is hidden to each platform's own check, so going back
  still acts on the tab that shows (NSH's `shown_in_layout` covers the
  zero-size stacks that check misses).
- *`android.targetSdk` stays 35*, NSH's documented default; Google Play's
  yearly requirement is checked before a Play release (PACKAGING).
  Superseded by ADR-025: 36.
- *One test binary for the app's tests* (docs/testing's `tests/app/main.rs`)
  waits for settings passed per app (`Root::new` props) instead of the
  environment variables the tests set now, which conflict within one
  process.
- *Owner's decisions and accounts:* store listings, signing (Apple,
  Windows), App Store export compliance, self-updates (`updater` with a
  signing key), a release workflow on tags, AAB and AppImage outputs, and
  whether `dev.dexdrop.app` is under a domain the project owns (an app's
  id cannot change once in a store). Decided before the first store
  upload: `app.dexdrop`, on every platform.

## ADR-014: Staying connected without being asked, and fewer taps

**Context.** An audit of discovery, connections, sessions, transfers and
file handling across the platforms, against the goal of transfers that
need as few taps as possible and recover by themselves. It found links
that died without either side noticing, recoveries that waited for a tap,
and screens that explained in words what a button could do.

**Decision.**

- *Dead links are noticed.* Every TCP link sends keepalive probes after
  15 s of silence (5 s apart, three of them) and, on Linux and Android,
  gives up on data unacknowledged for 30 s (`tls::tcp_link`). Writes and
  chunk reads go in 256 KiB slices, each with a 60 s stall limit, so a slow
  link is never mistaken for a dead one and a dead one is never waited on
  for ever. A receiver waits 10 minutes for the next message (a sender may
  be hashing a large file).
- *A new connection takes over.* When the same sender comes back with the
  same transfer while the receiver's session still runs (its link died
  unseen), the old session stops as a pause does, even in the middle of a
  chunk, keeping what it verified, and the new connection resumes from
  there. Before, it was told "busy" until the old one timed out.
- *Recovery needs no tap.* After the quick retries an outgoing transfer
  keeps trying once a minute for an hour, and at once when its device is
  discovered again, the network changes or the app comes back
  (`RefreshDiscovery`). Discovery that fails starts again with a growing
  wait (2 s to a minute). The listening socket is reopened on the same
  port if accepting keeps failing (iOS reclaims a suspended app's
  sockets). A device that misses an announcement stays listed 8 s.
- *A finished transfer offered again* (its sender missed the end) is
  accepted at once: its files are already there and identical, nothing is
  sent again, and History keeps one entry.
- *One file that cannot be written fails alone* (a name taken by a folder,
  a permission): its bytes are read and dropped, the other files go on,
  and the transfer completes with issues instead of reconnecting for
  ever. Only a full disk ends the session.
- *Addresses best first.* Each device advertises its addresses ranked:
  the primary route's, other IPv4, IPv6, virtual interfaces last; a code
  is tried against up to 8 nearby devices, those whose code is open first.
- *Fewer taps.* Accepting a device trusts it by default (the switch shows
  in the request, on), and trusted devices' transfers are accepted without
  asking (Settings turns it off; new installs only). A code sends when its
  last character is typed; a scanned or pasted invitation sends at once. A
  code entered before choosing files is kept, and Send's button sends to
  it. A browser opened from a device's link receives without a tap. New
  installs take the system's name for the device (a computer's name, an
  Android phone's model). Home's empty state offers *Show my code* and
  *Enter a code* instead of telling the user to find them.

*Measured* (`dexdrop bench` on a RAM disk, release builds of 1b6b76b and
this change, three rounds each, alternating): one 1 GiB file 1.44–1.50 →
1.51–1.67 GB/s (the 256 KiB write slices keep TLS records flowing);
2,000 files of 16 KiB 11,800–12,200 → 12,100–12,700 files/s; 300 files
of 3 MB 995 → 999 MB/s; peak memory unchanged (23 MB, 62–68 MB).

Keys (desktops): ↑ Send and ↓ Receive on Home (Send is above Receive);
← and → go back and forward, a browser's history per tab (`state::forward`:
going back keeps the page, opening another forgets it), with the
platform's own Cmd+[ / Cmd+] (Apple) or Alt+← / Alt+→ too. A focused text
field keeps its arrows (NSH's `KeyOptions::when` default).

*From the first real devices* (an Android phone and a Windows PC):
sharing a 3 GB file to DexDrop did nothing, because NSH's share receiver
copies each shared file into the app's cache and leaves out those over
256 MB (512 MB a share, 16 files). DexDrop now has its own share-sheet
activity (`ShareActivity`, dexdrop-net's Android bridges), which keeps the
`content://` references and hands them, with the read permission, to the
app's single-task activity: the files are read where they are, as picked
documents are (ADR-009), whatever their size. NSH's receiver is off
(`nsh.json` lists no MIME types), so the sheet lists DexDrop once; the cost
is Linux's Open With, which NSH builds from the same MIME types. URIs of
DexDrop's own providers are refused (another app could otherwise make it
send its private files). And Windows refused files dropped on Send: the
drop target is now the whole window.

**Not done, and why.**

- *An internet→LAN upgrade in the middle of a transfer* (CONNECTIVITY
  §4.5): the session layer can already resume on another link; switching
  needs a measured reason (a `RateMeter` policy) and a protocol message, a
  protocol version of its own.
- *BLE* (CONNECTIVITY §4.4): native bridges on every platform; the plan
  stands.
- *Capability flags in `Hello`*: the protocol version both sides
  negotiate already gates new messages.
- *Sending without choosing a device when only one is nearby*: a wrong
  guess sends files to the wrong device; the list takes one tap. (ADR-019
  sends without a tap only to a device the user holds close, clearly
  closer than any other, with 3 s to cancel: nothing is guessed.)

## ADR-015: Tapping phones hands over the invitation (NFC)

Status: accepted. Built and tested headless; not yet tried on phones
(docs/NFC.md).

- **NFC carries the invitation, nothing else.** The QR code's invitation
  already holds everything a tap needs: the pinned peer ID, the
  addresses, the relay, the direct link, a single-use token and its
  expiry. So a tap is another way to read it, not a new pairing scheme.
  Discovery, the transport and the transfer engine are unchanged, and the
  verification number still shows on both screens.
- **Android is the card; both phones read.** Android's host card emulation
  answers DexDrop's application ID (`F0444558445250`). Android's reader
  mode and iOS's Core NFC read it. iPhones cannot be read, so an iPhone
  only taps an Android phone, and two iPhones scan the QR code. Which
  phone reads does not decide which way the files go: a Receive
  invitation brings the reader's files, and a sender's (ADR-011 phase 5)
  takes the card's.
- **The exchange is a lookup.** SELECT returns a version, the length and a
  digest; READ BINARY returns 240-byte chunks (`dexdrop_core::nfc`). A
  card's responses depend on the command alone, so Android's service
  answers from a table the Rust side makes (`Card::to_table_text`), and
  the protocol lives and is tested in one place.
- **A crate of its own** (`crates/dexdrop-nfc`), as `dexdrop-photos` is.
  It has no C build, so it type-checks for iOS and Android on any host.
  Its Android library (`nfc.aar`: classes, the AID resource with
  `R.txt`, the service, the permission and the optional NFC features) and
  its iOS `Info.plist` keys reach the packages through
  `[package.metadata.nsh]`. The Core NFC entitlement is added for device
  packages only, as the Hotspot one is.
- **Send › files › touch: no device to choose.** The invitation read names
  the device, so the files go to it at once (`Target::Invitation`). An
  Android phone reads by itself while Send shows files chosen. An iPhone
  has one button, because iOS starts a reader session only when asked and
  shows its own sheet.
- **Readable whenever DexDrop is in front (Android).** The receiver does
  not open Receive: on any page but Send with files (where it reads), the
  phone shares an invitation to send to it. The app asks the engine for a
  new one when it is used, closed or 30 s from expiring, and shares
  nothing in the background or while reading. One phone cannot be read
  and read at once (reader mode turns card emulation off), so Send reads
  and every other page is read. The request sheet and verification
  number still guard the receiver.
- **Android to iPhone.** An iPhone cannot be read, so the Android phone
  shows a sender's invitation (*Sending to an iPhone?*, ADR-011 phase 5)
  and shares it, and the iPhone takes it on Receive with *Tap phones*.
- **Reads stop with their page.** A read is asked about once a second
  whether to go on (`dexdrop_nfc::read_while`), so a cancel that races its
  start cannot leave reader mode on, which would also keep the phone from
  being read.
- **Reader mode needs the activity in front.** The bridge follows
  activities from the app's start. The app tells it which one shows it
  then, on the UI thread, with NSH's `presenting_activity`
  (`dexdrop_nfc::use_presented_activity`).
- **Android's lifecycle as its guides have it.** DexDrop's card is the
  preferred service while an activity of DexDrop's is resumed
  (`setPreferredService`, unset in `onPause`), so another app's card in
  category `other` cannot answer first. NFC being switched on or off
  (`ACTION_ADAPTER_STATE_CHANGED`) ends a waiting read and updates the
  pages at once. Reader mode is remembered per activity and turned off on
  every one it was turned on for.
- **Failures are typed and said in plain words.** The platforms' text (a
  Java exception, an `NFCReaderError`) is logged and mapped to a reason
  (`ReadError`, `Unavailable`), and the page says one sentence worded for
  where it happened (sending or receiving). iOS's words follow Apple's NFC
  guidelines: *hold near* and *scan*, never NFC, tag or tap. An unusable
  invitation is caught before anything is sent, so the files stay chosen.

**Not done, and why.**

- *iPhone ⇄ iPhone*: iOS lets apps read NFC, not answer it, so two iPhones
  keep the QR code (UWB or Nearby Interaction is a later question).
- *Opening DexDrop by tapping* (an NDEF record or an Android Beam-style
  launch): the app must be open on both phones. That keeps the card from
  answering while the user is elsewhere.
- *Being read and reading at once on one Android phone* (switching reader
  mode on and off in turns): unreliable timing, and two phones on Send
  would still miss each other half the time. Send reads; every other page
  is read.
- *Desktops' NFC readers* (PC/SC): rare on computers, and a computer can
  always show or scan the QR code.

## ADR-016: Scanning QR codes live, with DexDrop's own scanner

Status: accepted. Built and tested headless; not yet tried on phones
(docs/SCANNING.md).

- **Live, not a photo.** *Scan QR* used to take a photo with the system's
  camera and read it (FR-024), because NSH (0.7.2, and still 0.8.0) has no
  camera preview. Now the camera shows full screen and every frame is read
  until an invitation shows. The scanner closes by itself and the
  invitation goes on at once, with no shutter and nothing to press after.
- **Only invitations end a scan.** Other QR codes are passed over, so a
  menu or Wi-Fi code next to the screen never ends the scan with an error.
- **Each platform's own camera, one crate** (`crates/dexdrop-scan`, as
  `dexdrop-nfc`): `Backend` with `set_backend` for tests.
  - Android: an activity of DexDrop's own (Camera2), not Google's code
    scanner. That one needs Google Play services and a dozen libraries
    from Google's Maven, and phones without Play services would lose it.
  - iOS: AVFoundation's capture session and QR detection in a view
    controller. VisionKit's `DataScannerViewController` is Swift-only.
- **One decoder.** Android's frames are read in Rust with the `rqrr`
  decoder that reads photos and pictures (`read_qr_luma`). The Java hands
  over brightness and knows nothing of invitations. iOS uses AVFoundation's
  detector, which is the system's and fast. Its results pass the same
  `is_invitation` check.
- **The photo stays the fallback** where nothing scans live (no camera
  found, simulators), and *QR picture* reads screenshots everywhere.

## ADR-017: Working with the app closed (Android), finishing after leaving (iOS)

Status: accepted. Built and tested headless; not yet tried on a phone
(docs/BACKGROUND.md).

**Context.** With the app closed nothing moved and nothing showed. The
engine was owned by NSH's surface, which `AppActivity.onDestroy` destroys
when the app is swiped away. The foreground service was started by a UI
effect, so it lived only while the app was open. And Android 13+ hid its
notification, because DexDrop never asked to show notifications.

**Decision.**

- **The engine belongs to the process, not the screen** (`keep`), one per
  state directory. A screen made again attaches. An event `hub` replays
  where things stand (status, settings, devices, transfers, requests, the
  invitation and code, trusted devices, history) and passes on what
  follows, to any number of listeners.
- **What shows outside the app runs beside the engine**: the
  `background` model, which is pure and tested on every host, and Android's
  executor, `android_service`, which listens from the engine's start.
  - It owns the foreground service and its notification: progress with
    Pause or Resume and Stop, or *Ready to receive* with Turn off.
  - It posts a request's notification, with the verification number,
    Accept and Decline, and one when a transfer ends. Both show only while
    the app is not in front, which `TransferService.inFront` reads from the
    process's importance.
  - Buttons go through a receiver of DexDrop's own (`TransferActions`, not
    exported), queued for the driver, which sends the engine's commands.
    No NSH API is needed: NSH 0.8.0's `receiver::register` would only
    replace that receiver.
- **Reachable while closed, a setting** (`Settings::background`, on by
  default on Android). The service starts as the app opens (Android allows
  that only in front) and stays. Its type is `connectedDevice`, which has
  no daily cap: nearby devices reach DexDrop over the network, and the
  declared `CHANGE_NETWORK_STATE` and `CHANGE_WIFI_STATE` meet its
  prerequisites. `dataSync` and the Wi-Fi locks are added while a
  transfer connects or moves files, not while one waits for a device or
  a retry. Off, the service runs only while transfers are on their way,
  as before.
- **`POST_NOTIFICATIONS` is asked for when it first matters**, as a
  transfer or request appears.
- **Not sticky.** A service the system restarts in a new process would
  have no engine. DexDrop starts it again when it opens.

**Not done, and why.**

- *Starting the engine without the app* (on boot, or from a restarted
  service): NSH loads the app's Rust library from its activity and sets
  `ndk-context` only then; a headless start would need NSH's help.
- *iOS reachable while closed*: iOS lets no app listen in the background.

**iOS.** The engine is kept for the process there too, and the same
`background` model drives `ios_background`.
- **iOS 26:** one continued processing task (`BGContinuedProcessingTask`),
  submitted as a transfer starts, keeps DexDrop running until the last
  transfer ends. iOS shows the model's title, subtitle and progress, and
  the user can stop it.
- **Earlier iOS, or a refused submission:** UIKit's half-minute background
  task.
- What iOS stops resumes on return, as before.

## ADR-018: Bluetooth finds devices and hands over the way to them

**Context.** Two devices with no Wi-Fi in common (a phone on mobile data
beside a laptop on Ethernet, a café, a car, a field) found each other only
through a code or a QR code, and the direct link (ADR-011) needed the
receiver to start it by hand. CONNECTIVITY 4.4 planned BLE for exactly
this: discovery and the handover of credentials, nothing more.

**Decision.**

- *What goes over Bluetooth.* Each visible device advertises DexDrop's
  service (`ble::SERVICE_UUID`) with no name in the advertisement, and
  serves a GATT service with two characteristics:
  - the **card** (read): peer ID, name, platform, avatar, so a device in
    range shows in Nearby as one on the same Wi-Fi does (claims, as mDNS's
    TXT records are: TLS checks the peer ID when connecting);
  - the **handover** (write a request, read the answer): the sender says
    who it is and whether it can join a network; the device answers with
    a single-use invitation, the one its QR code would carry. When the
    sender can join one and this device can host, the answer waits until
    the direct link it starts for it is up (a few seconds), and carries it.
  Bluetooth carries a few hundred bytes; the files go over the network in
  common, the direct link or the internet, as from a scanned invitation.
- *The handover is sealed and signed* (`ble::seal_answer`,
  `ble::open_answer`): anyone in range may listen, and a device may answer
  in another's place. The request carries a fresh X25519 key; the answer
  carries the device's fresh key, its identity's Ed25519 key and its
  signature over both fresh keys, then the invitation sealed with
  ChaCha20-Poly1305 under a key from their agreement. The sender takes it
  only when that identity key is the peer ID it dials and the signature
  holds: a listener learns neither the network's passphrase nor the
  token, and a device in the middle cannot answer for another. Binary,
  about 450 bytes: within a GATT value's 512.
- *In the engine.* `ble::Radio` is the platform's Bluetooth (advertise,
  scan, serve, exchange); `ble::Loopback` connects the radios of one
  process for tests (`tests/ble.rs`: two engines with no discovery and no
  address in common find each other, and the file goes over the network
  the receiver hosts for the handover). Devices in range are in
  `Ctx::ble_peers`; a send to one with no address on a network starts with
  the handover (`outgoing::handover`). The radio follows visibility (a
  hidden device neither advertises nor scans), is tried again every 30 s
  when it could not start (off, not allowed), and at once when the app
  comes back. A direct link a handover started stops after 3 idle minutes.
- *Platforms.* iPhones and Macs: CoreBluetooth (`ble/apple.rs`), its
  peripheral manager serving the card and the handover and its central
  manager scanning and exchanging, both on a dispatch queue of their own;
  `NSBluetoothAlwaysUsageDescription` in both Info.plists, the radio
  started only after the first-launch explanation (whose words now name
  Bluetooth); CI's Macs run without it (`DEXDROP_BLE=none`: no device to
  find, and the prompt would cover the app). A Mac App Store build would
  also need the sandbox's Bluetooth entitlement. Android
  (`android/dev/dexdrop/BleBridge.java`: an LE
  advertiser and scanner, a GATT server and client), with the "Nearby
  devices" permission asked once at launch (Bluetooth's three, and
  NEARBY_WIFI_DEVICES so a handover can host; location before Android 12),
  BLUETOOTH_SCAN declared never for location, Bluetooth not required to
  install. Windows (`ble/win.rs`): WinRT's GATT service provider serves
  and advertises the service, an advertisement watcher filtered on it
  scans, and `BluetoothLEDevice` reads cards and exchanges; a PC whose
  adapter cannot take the peripheral role still finds the others and
  hands over to them; no permission is asked. Linux (`ble/linux.rs`):
  BlueZ on the system bus (zbus, as the direct link): the service, its two
  characteristics and an advertisement exported under `/dev/dexdrop/ble`
  and registered with the adapter's `GattManager1` and
  `LEAdvertisingManager1`, a discovery filter on the service, and
  `Device1.Connect` with the characteristics' `ReadValue`/`WriteValue` as
  the client. A computer with no adapter, or with it off, says so in the
  log and finds devices over the network and QR codes as before.
- *Bluetooth off.* Android asks to turn it on (its own dialog, one tap)
  when the radio starts with it off, at most once a day; the bridge
  follows the adapter, and the engine starts the radio the moment it is
  on (`RadioEvent::Switched`) rather than at its next 30 s retry. A
  handover waits up to 75 s for its answer, as a receiver whose Wi-Fi is
  off is first asked to turn it on.
- *Wi-Fi Aware* (CONNECTIVITY 4.4a). A request says whether its sender
  can join a Wi-Fi Aware data path (flags byte, bit 2); a receiver that
  can too publishes an Aware service for the handover
  (`DirectLink::host_aware`, `Band::Aware`) rather than a Wi-Fi Direct
  group: no prompt on the sender, and both stay on their Wi-Fi. The
  sender finds the service, opens the data path and connects to the
  receiver's link-local address on it (`Joined::host`). Only handover
  answers carry it; QR codes never do. Android only (10+, with the
  hardware, asked each time: Aware comes and goes); iOS 26's framework is
  Swift-only.

- *The sender hosts for a device that cannot.* A request says whether
  its sender can host (flags byte, bit 4). A device that cannot host but
  can join (an iPhone, a Mac) answers such a request with
  `ble::host_for_me`: a fresh key, sealed and signed as an invitation
  would be. The sender then turns the send into one that waits to be
  dialed (ADR-011 phase 5; no browser invitation is shown for it), hosts,
  and writes the device an offer over Bluetooth (`ble::offer`: `DXO1`, its
  peer ID's first 8 bytes, the length, its wait's invitation sealed to
  that key and signed). The device opens it only with the key it gave,
  checks it is that sender's, answers `DXA1`, and takes it as a scanned
  one (`incoming::take`): it joins the network and is asked to accept
  the files as any. The device that dials in must be the one offered to.
  If hosting fails, the offer still carries the internet address; if the
  offer cannot be delivered, the wait ends and the send retries.
- *Two radios, one trait* (ADR-019). `ble::Radio` also has a Wi-Fi Aware
  implementation on Android (`ble/aware.rs`), which finds devices and
  carries the handover as Aware messages; `ble::Multi` joins the two so
  the engine sees one radio. Radios also report each advertisement's
  signal (`RadioEvent::Heard`) for closeness.
- *Fitting a GATT value.* Invitations sent over Bluetooth (answers,
  offers) leave out the device's name (its card says it), then addresses,
  then the relay hint, until sealed they fit 512 bytes (`ble::fit`).

**Not done yet.**

- A transfer taken this way does not resume after its link drops (as for
  any taken invitation): the send has to be started again.
- Real radios are not in CI (the Android emulator has no Bluetooth peer,
  the runners no adapter): the engine is tested with the loopback radio,
  BlueZ's server side by unit tests, Apple's and Windows' radios are
  type-checked (on Linux) and compiled (on their CI runners).

**Two Android phones did not find each other (2026-12-03).** With
Bluetooth on and Wi-Fi off, neither phone listed the other. The earlier
run (2026-12-01) had worked only with Wi-Fi on, so the phones had found
each other over the network, not Bluetooth. Every failure on Android's
path was silent. Changes:

- *Reading a card* (`BleBridge.Client`):
  - The MTU request no longer fails the read. Android 14+ asks for the
    largest MTU by itself and is not asked again; before 14, the answer
    is waited for 2 s, then the read goes on without it (long reads need
    no MTU).
  - It connects over LE 1M (`PHY_LE_1M_MASK`) and waits 400 ms before
    discovering services.
  - A failed read is tried again after 1 s, then 3 s, before waiting
    20 s.
  - Each new device is read after a random 0–500 ms, so two phones that
    hear each other at once do not connect to each other at the same
    instant.
- *Advertising and scanning start again after a failure.*
  - `onStartFailure` and `onScanFailed` record the code and retry after
    5 s, except where retrying cannot help (data too large, the role not
    supported).
  - A scan that heard nothing for 2 minutes is started again.
  - Scan starts keep to 4 in any 30 s (`BleBridge.ScanStarts`): beyond
    5, Android stops delivering results without saying so. A start over
    the limit waits for the next allowed moment. Seeking (ADR-019) never
    spends one a failure might need.
- *Saying what happens.*
  - `Radio::status` gives one line from the platform. On Android it
    says:
    - whether Bluetooth can be used;
    - advertising's and scanning's state and number of starts;
    - the DexDrop devices heard, the cards read and failed;
    - the last failure.

    Wi-Fi Aware gives a line of its own, and `Multi` joins them, marking
    each radio started or not.
  - The engine reports the radio as `Event::Radio(RadioState)`
    (looking, hidden, or why it cannot start), which the hub replays.
    Settings shows it under "Visible to nearby devices"
    (`bluetooth-status`).
  - The diagnostics report carries `"bluetooth": {"state", "radio"}`.
    A phone that finds no one now says why, and its report can be sent.

**The phones' next run (2026-12-03).** Bluetooth and Wi-Fi Aware found
each other. Three things were wrong:

- *Settings said "looking" with both radios off.* `Multi` kept each
  radio's switch to itself (it starts that radio again), so the engine
  never heard that none ran. It now tells the engine
  `RadioEvent::Switched { on: false }` when the last radio turns off and
  `on: true` when one runs again (`multi_says_when_all_its_radios_are_off`).
- *A send to a device found over Wi-Fi Aware went over the internet.*
  The phones gave no reason, so the path now says why and does more
  before the internet:
  - The receiver hosts a Wi-Fi Direct group when Wi-Fi Aware will not
    publish, so a handover still gets a network of its own.
  - `DirectLinkBridge` tries a fresh Aware session once when publishing or
    subscribing fails. Before Android 14, a session kept from before
    Wi-Fi went off and on is dead and nothing says so.
  - The diagnostics give each recent transfer's `route` (`network`,
    `direct_link`, `internet`, `internet_relayed`) and `direct_link`:
    `state` and `last_failure`. The latter is why the direct link was
    last not used, on either side: hosting failed, joining or reaching it
    failed, or the device answered without one.
- *The tab bar took no presses on Android* (see ADR-010's shell). NSH
  0.8.0's Android runtime gives a touch to
  the topmost child with an NSH view under it (`Box.coverAt`), and makes
  every other child refuse it. The system's tab bar is `box-none` with
  Material's views inside, so it never counted. The tab pages reach under
  it and took every press. The bar now sits in a plain view of its own
  size (80 dp above the system's navigation), which counts and passes
  the touch on. CI's emulator check had passed anyway: it waited for the
  tab's own label. It now waits for words on the page. NSH 0.8.1 fixed
  the routing (#4056: a native component's own views count, also under
  `box-none`), and the wrapper went (ADR-006's 0.8.1).

**The third run (2026-12-03): Wi-Fi Direct "busy", a PC's scan going
stale.**

- *Two Android phones: "The direct link could not start. Wi-Fi Direct is
  busy."* Android answers `BUSY` to a group (or a connect) while its Wi-Fi
  Direct is off or coming up: just after Wi-Fi came on, on Android 13+
  when a new channel brings it up, and while Wi-Fi Aware holds the radio on
  phones whose Wi-Fi cannot run both. DexDrop's Aware discovery (ADR-019)
  holds it whenever the device is visible. `DirectLinkBridge.whenReady`
  now:
  - waits up to 8 s for Wi-Fi Direct to be on (`requestP2pState`,
    Android 10+);
  - on a busy answer, gives the radio to Wi-Fi Direct
    (`AwareBridge.yieldWifi`: Aware stops, saying `off`, until the group
    is stopped or left, then `on` starts it again);
  - then tries again with a fresh channel, three more times, waiting
    longer each time.

  Still busy, it says what may hold Wi-Fi Direct (a hotspot, screen
  casting, another app's), and the 2.4 GHz attempt is skipped.
- *Windows' Bluetooth list went stale until the app restarted.* Windows
  stops an advertisement watcher (and a service's advertising) by itself:
  Bluetooth turned off and on, sleep, the adapter taken by another app.
  It says so only in their status, which nothing read. The radio now
  checks both every 10 s from `poll`, makes a new watcher when it is not
  started or has heard no DexDrop device for a minute, and advertises
  again (with a new service if needed). BlueZ's discovery is checked the
  same way. Windows' radio gives a status line to the diagnostics
  (scanning, advertising, their starts, devices, cards, the last failure).
- *A PC that offers no direct link.* Windows hosts and joins with its
  Wi-Fi adapter; a PC without one (most desktops on Ethernet) cannot. The
  diagnostics' `direct_link` now says `can_host`, `can_join`, `can_aware`
  and why not (`DirectLink::unavailable`: no Wi-Fi adapter, or its WLAN
  service not running).

**The fourth run (2026-12-05): a Wi-Fi Aware device "Reconnecting" for
ever, a Bluetooth one slow to start.**

- *Found over Wi-Fi Aware, never connected.* The joining side said
  "join" and asked for its data path in the same instant; the host asked
  for its side only on reading "join", on its main thread. Android turns
  down a data path asked for before the responder's side exists, and
  every retry made a new one that lost the same race. Now the host asks
  for its side, then answers "ready" (`DirectLinkBridge.serve`, once per
  device); the joining side says "join" up to 4 times, 2 s apart, and asks
  only on "ready", or anyway after the last try (a host from before it).
  A new link is dialed again for up to 8 s (`DIRECT_DIAL`) instead of
  being dropped and made again from the start on the first refusal. The
  scope comes from the address when the interface is not found.
- *Found over Bluetooth, a long "Connecting".* When both phones have
  Aware, the Bluetooth handover leads to the Aware data path above, so it
  failed too and connected only over the internet. Waits cut besides:
  - while Aware holds the radio, the first Wi-Fi Direct attempt waits 2 s
    for it to be on, not 8, to hear "busy" sooner; a phone that said busy
    while Aware ran gives the radio over before asking next time;
  - the radio stays with Wi-Fi Direct between the 5 GHz and the 2.4 GHz
    attempts (given back in between, it was busy again), and no sleep
    follows the last attempt;
  - a Bluetooth connection that fails before the request is written
    (GATT's 133) is made again inside the exchange, not by a whole new
    attempt; the connection asks for a short interval
    (`CONNECTION_PRIORITY_HIGH`);
  - the addresses a handover's answer brought for a network the sender was
    not seen on are dialed after the direct link, not 4 s before it.

## ADR-019: Bringing devices close — Bluetooth proximity, every device still listed

**Context.** Phones tap each other (ADR-015), but computers have no NFC,
and an iPhone cannot be read by another. Bringing two devices together
should still be enough to send between a phone and a computer, or between
two computers, with as few steps as possible. Every radio already heard
each advertisement's signal strength (RSSI) and dropped it. One rule
holds throughout: closeness is added to the device list and replaces
nothing in it. Devices on the same network (mDNS, Bonjour, AWDL), in
Bluetooth range and over Wi-Fi Aware stay listed as before.

**Decision.**

- *One list, saying where each device was found.* `PeerInfo` carries
  `via` (`network`, `bluetooth`, `aware`) and `proximity` (`Far`,
  `Close`, `Closest`). The engine merges a device found several ways
  into one entry by peer ID, where it used to drop the radio's copy. It
  lists close devices first, then trusted ones, then by name, and
  re-emits `Peers` only when an entry or a proximity changes, never on
  each reading.
- *Readings from every radio.* `RadioEvent::Heard { handle, at_ms,
  sample }` carries `Sample::Rssi(dBm)` or `Sample::DistanceMm`. Android
  reports its scan results with the time it heard them; the poll's last
  line gives Android's clock, which places them on the process clock.
  Apple reports `didDiscoverPeripheral`'s RSSI, except 127 ("not
  available"). Windows reports `RawSignalStrengthInDBm`. Linux reports
  BlueZ's `RSSI` from `PropertiesChanged`, and only an RSSI or
  advertising-data change counts as hearing the device.
- *Estimating closeness* (`dexdrop_core::proximity::Estimator`, pure,
  with no clock of its own). It smooths with the median of the last 5
  readings within 1 s. A device becomes close at −50 dBm or stronger held
  for 400 ms, and stops being close below −60 dBm or after 1.5 s without
  a reading. A Wi-Fi Aware ranged distance of 300 mm or less is close;
  more than 500 mm is not. Aware says a device came within range once,
  not again while it stays, so a distance holds for 5 s
  (`DISTANCE_MS`), unless the signal drops below −60 dBm. **Closest** means close and at least 10 dB
  stronger than every other device heard. Two devices held about equally
  close are both marked, and neither is guessed. A per-platform-pair
  offset table is in place, at 0 for every pair until tuned on devices.
- *Looking harder only when it helps* (`Command::Seeking`). While files
  are chosen, the setting is on and the app is in front, the engine polls
  its radios every 150 ms instead of every 500 ms. Android then
  advertises at low latency (advertising has no start limit) and speeds
  its scan up to `SCAN_MODE_LOW_LATENCY`, but only with a scan start to
  spare: Android allows 4 in 30 s, and going to Send and back must not
  use up the ones a failed scan needs. Seeking off never restarts the
  scan; a fast scan slows down at its next start (a failure, or the
  quiet restart).
- *Wi-Fi Aware is a way to find devices* (Android ⇄ Android,
  `ble/aware.rs`, `AwareBridge.java`). It is a second `ble::Radio`. It
  publishes and subscribes to one fixed service, `dexdrop`, whose
  service-specific info is the card fitted to 255 bytes (`ble::fit_card`:
  no avatar, then a shorter name). A device found this way shows in the
  list as one in Bluetooth range does. The handover travels as Aware
  messages, framed and chunked, carrying the same sealed request and
  answer as Bluetooth. `ble::Multi` joins the Bluetooth and Aware radios
  so the engine sees one radio: Aware handles are prefixed `aware:`, and
  request IDs are remapped so the two radios' IDs never collide. A send
  goes over Aware when the sender can join an Aware data path and the
  device was found that way, and over Bluetooth otherwise. Before Android
  14 there is no "lost" callback, so the bridge subscribes again every
  25 s and drops devices it has not seen for 60 s. Ranging needs fine
  location, so it runs only where that is granted; otherwise Bluetooth's
  RSSI decides. No new permission is asked for.
- *In the app* (`pages/close.rs`):
  - Home and Send mark a close device "Close by" and list it first.
  - Send's rows also say how each device was found ("On this network",
    "Bluetooth", "Wi-Fi Aware", or both radios).
  - With files chosen and the setting on, a device that becomes Closest
    gets a medium haptic and a banner, placed where toasts show: "Sending
    to {name}. Held close", with Cancel and a 3 s countdown on the app's
    clock. Then the files go to it as if it had been tapped
    (`send::send_to`).
  - Cancel (or Escape) keeps the files chosen. The device is not offered
    again until it has moved away and come back.
  - The offer is withdrawn if the files are sent another way or the
    setting is turned off. If the device stops being the closest
    (another comes as close, it moves away), the countdown holds for
    400 ms (`close::GRACE`): back within it, the countdown goes on; still
    away, the offer is withdrawn, not declined, and the device that is
    the closest now, if any, is offered instead.
  - Settings › "Send to a device held close" is on by default
    (`Settings::close_send`, `Command::SetCloseSend`).
  - The receiver's consent is unchanged: it is asked as for any send,
    unless it trusts the sender.
- *This amends ADR-014.* Its "no sending without choosing" was about
  guessing when one device is nearby. Here nothing is guessed: the user
  brings the device close, it has to be clearly the closest, and there is
  time to cancel.
- *Reach, for the radar.* Besides held close or not, the estimator keeps
  a coarse `Reach` for each device (`PeerInfo::reach`): `Strong` (the
  signal at −70 dBm or more, or a measured distance read as one), `Faint`
  (heard, weaker), `Unknown` (no reading for 5 s, or never heard by
  radio). Falling back from `Strong` takes a signal under −78 dBm, so a
  device does not hop between rings. Home's radar places a device by it:
  held close on the inner ring, `Strong` on the middle one, the rest on
  the outer one (`app/DESIGN.md`, Home). It only places; nothing is sent
  on it.

**Not done yet.**

- Thresholds and offsets are not yet tuned on real radios. Still to run:
  a phone held to a Mac, a Windows laptop and a Linux laptop; two laptops
  together; and two Android phones with Bluetooth off finding each other
  over Wi-Fi Aware and transferring. The per-pair offsets, and learning
  each pair's touch strength, come from those runs.
- Nothing shows while the app is hidden: a computer does not notify when
  a device comes close.
- iPhones are not on Wi-Fi Aware (ADR-018).

## ADR-020: Lifecycles — who owns a token, a code and a direct link

Status: accepted (2026-12-03). Receiving needs no page: the engine listens
and is visible all the time, trusted devices are accepted on their own, and
requests show over any page. Receive adds the code, the QR code, the
direct-link button and *Take from their QR*. Each thing below closes with
whatever opened it.

- **Invitation tokens have a purpose** (`invitation::Purpose`).
  - `Shown`: Receive's QR code and code, and the invitation NFC shares
    (the same one).
  - `Handover`: one answered over Bluetooth or Wi-Fi Aware.
  - Leaving Receive (`CloseInvitations`) closes the shown ones only
    (`InvitationBook::close_shown`). Before, it cleared every token, so a
    sender that had just been handed one over Bluetooth was refused.
  - Waiting senders' tokens were never in the book (`ctx.browsers`).
- **Receive's code and QR code renew themselves.**
  - While they show, the engine makes a new code when the old one runs
    out, and a new invitation 30 s before (`housekeeping`,
    `EngineConfig::invitation_ttl`).
  - A code that was used is not replaced: Receive offers *New code*.
- **A direct link has an owner** (`LinkOwner` in the engine).
  - `User`: Receive's *Start a direct link*, or Send's invitation. It
    stays while that page shows, stops when the page closes or *Stop* is
    pressed, and its failure shows there.
  - `Handover` and `Offer`: a device asked over Bluetooth, or this device
    hosts for a device that asked it to. These stop once idle for
    3 minutes (`HANDOVER_HOSTING`). A failure goes to the diagnostics
    (`direct_link.last_failure`) and to the device's answer, never to
    Receive. That is what showed "The direct link could not start. Wi-Fi
    Direct is busy." on Receive for a handover the user never saw.
  - The user's start takes over a link already up.
  - A handover's link carries no new QR code unless one shows.
- **A link lives while something needs it** (`link_in_use`):
  - a handover or an offer still to answer with it;
  - a request not yet answered;
  - a transfer running over it.

  A stop asked for meanwhile waits for these (`direct_stop`). An invitation
  on screen no longer blocks the idle stop; NFC kept one on screen all the
  time, so a handover's link never stopped.
- **A start right after a stop waits for the platform's stop**
  (`link_stopping`, `start_after_stop`). Before, both ran at once, and the
  stop could tear the new group down.

Connecting (added the same day):

- **A device listed on the network but not answering there is asked over
  the radio before the internet**, when it is in Bluetooth or Wi-Fi Aware
  range (`outgoing::connect_once`). Before, a listed device was never
  handed over to, so one that had left the network, or a network that
  keeps devices apart, sent the files over the internet or not at all.
  The addresses that just failed are not tried again with the handover's.
- **What a handover gave is forgotten when it fails** (`Route::handed_over`,
  `forget_handover`): its addresses, token and link. The next attempt
  asks again, as the link it named may be gone. Out of quick retries, a
  joined network is left rather than held for the hour of slow retries.
- **Two phones handing over to each other host one Wi-Fi Direct group.**
  A phone is in one group at a time. The request says when the asker
  already hosts a group for the device asked (`ble::Request::hosting`, a
  new flag bit 8); the device asked then joins that group and has its
  files offered there (`host_for_me`, as an iPhone does). When both ask at
  once, the lower peer ID hosts (`ctx.asking`), and a phone just handed a
  group by a device joins it when that device asks back (`ctx.joining`,
  2 minutes). Android's `DirectLinkBridge` remembers its role: hosting
  never removes a group it joined, leaving never removes one it hosts, and
  a group joined twice (a send and a take) is left after both.
- **Hosting has a budget** (`EngineConfig::hosting_budget`, 60 s). A
  handover or an offer that waited that long for the link is answered
  without it (addresses and the internet), in time for the asker's 75 s
  wait. The link may still come up and serve the next try.
- **Wi-Fi Direct and Wi-Fi Aware.** A device without Aware asking while an
  idle Aware link is up gets a group in its place; while the Aware link
  carries a transfer, it is answered without a link and the diagnostics
  say why. A device is reached by the Aware handle it was seen by last
  (`InRange::handle`). Aware answers go back on the session the request
  came in on; the subscription is not renewed while an exchange waits;
  giving the radio to Wi-Fi Direct waits up to 5 s for answers still to
  send; the Aware session is not dropped under a data path in use.
  Connections over an Aware link are recognized by the interface they
  came in on (`incoming::over_hosted_link`), not by `fe80::/10`, which
  devices on the Wi-Fi network in common have too.
- **The Wi-Fi Direct and Aware interfaces stay out of invitations**
  (`discovery::link_interface`): Android numbers every group
  192.168.49.x, so a QR code carrying it sent senders to another device.
  A wrong device at a link-local or `192.168.49.x` address is retried,
  not taken as final.
- **Spent tokens.** A token is bound to the first peer that presents it,
  which may present it again until the user answers its offer or it
  expires (a handshake that failed no longer turns the retry into
  "Declined"). The answer, accept or decline, spends it for good: a
  resumed transfer carries no token. Code attempts count 5 per
  sender and 20 in all, and senders try only devices that show a code, so
  two pairings in one room do not use up each other's attempts.
- **Cancel stops connecting at once**: dialing, joining and asking over
  the radio. A pause asked for while connecting is kept: the session
  pauses as soon as the files would start.
- **A Bluetooth offer that does not arrive is tried again** as any failed
  attempt (`Route::offered`), not taken for an invitation no one opened.
  The Bluetooth server answers only a device's latest request
  (`BleBridge.latest`), so a late answer is not read as the next one's.
- **A device's addresses come from its newest resolution.** Of the
  addresses known before, only those of a family the newest did not
  bring stay (Android resolves one at a time): a device that moved to
  another network is not dialed at its old address. Android's NSD
  follows each service's updates (Android 14's
  `registerServiceInfoCallback`), or resolves every service again every
  30 s before it, so a changed TXT record (a code shown, a new name) is
  seen.
- **Nothing stays listed for ever.** When discovery stops (`Unavailable`),
  what it found fades as if lost (8 s, `FADE`) unless found again. A
  device out of radio range fades the same way after its last handle is
  lost, so one missed scan does not make it blink out of Nearby.
- **Accepted transfers reserve their space.** Free space is measured when
  the user answers, less what the accepted incoming transfers still have
  to write (an interrupted one resumes into it).
- **One Wi-Fi network at a time** (`direct::Turns`). A phone or a
  computer is on one network, so a send that joins another device's
  network waits for the transfers on the one joined (a minute at most,
  then its other routes). Transfers to the same network share it, and
  Wi-Fi Aware data paths need no turn.

## ADR-021: Radios are checked, then turned on the system's way

Status: accepted (2026-12-05). DexDrop finds devices over Bluetooth and
sends over Wi-Fi; with either off it finds fewer devices, or none, and
users who do not know why see an empty radar. The app now checks what the
device has and what is on, and asks to turn on what is off, natively and
as rarely as it can.

- **Checked first** (`dexdrop_net::radios`). `Power` is `Missing` (no
  such hardware, or not needed: never asked for), `Off`, `On`, or
  `Unknown` (the system answers for itself, or no app can turn it on).
  - Android: `RadiosBridge.java`. Bluetooth is missing without an adapter
    or Bluetooth LE (`FEATURE_BLUETOOTH_LE`); Wi-Fi without `FEATURE_WIFI`;
    location services matter only on Android 11 and earlier, where a
    Bluetooth scan and Wi-Fi Direct find nothing without them.
  - Windows: `Windows.Devices.Radios` (a Bluetooth radio without
    Bluetooth LE counts as missing; one switched off in hardware or by an
    administrator is `Unknown`).
  - Linux: BlueZ's adapter (`Powered`) and NetworkManager
    (`WirelessEnabled`; a Wi-Fi device must exist; off in hardware is
    `Unknown`).
  - macOS: Wi-Fi through `networksetup -getairportpower`. Bluetooth is
    CoreBluetooth's own alert: the central manager is made with
    `CBCentralManagerOptionShowPowerAlertKey`, on the Mac and the iPhone.
  - iPhone: Wi-Fi has no API (`Unknown`).
- **Asked the system's way.**
  - Android: its own prompts, one at a time and each waited for until the
    app is back in front: "Nearby devices" (which Bluetooth's dialog
    needs), Bluetooth's *Allow* dialog (`ACTION_REQUEST_ENABLE`), the
    location settings (Android 11 and earlier), the Wi-Fi panel
    (Android 10 and later; earlier, Wi-Fi is turned on directly).
  - Computers: one system alert for all that is off (*Turn On Bluetooth
    and Wi-Fi?*, *Turn On* / *Not Now*), then turned on directly as the
    system's own switches do. Where that is refused, a toast says where
    to turn it on.
  - The engine no longer asks by itself (Android's once-in-20-hours
    Bluetooth dialog is gone): the app is the one place that asks.
- **When.** When the app comes to the front (launch, or back from the
  background), when Receive opens, and when Home's *Turn on …* is pressed.
  A radio the user said no to is not asked for again while the app stays
  in front (Receive does not ask again either); after the background, or
  on *Turn on …*, it is. Home shows *Turn on Bluetooth* (or *Wi-Fi*, or
  both) under the radar while something is off, and hides it while a
  round of asking is on. Whatever turns on, discovery looks again
  (`RefreshDiscovery`).
- **The window's.** The watch runs in the window's content
  (`shell::shell`), so a computer's alert shows in the window; the asking
  runs under the window's scope, not the page's or the effect's that
  asked, as the lifecycle changes while the system's prompt shows.
- **What the radios check before they start** (unchanged, listed here):
  Wi-Fi Aware needs `FEATURE_WIFI_AWARE` and `isAvailable()`; Wi-Fi
  Direct `FEATURE_WIFI_DIRECT`; Bluetooth `FEATURE_BLUETOOTH_LE`, the
  permissions, and the adapter on. A phone whose Bluetooth cannot
  advertise (`isMultipleAdvertisementSupported`) now still scans and
  hands over to the others rather than giving up Bluetooth, as Windows
  already did.
- **Tested** headless with a fake (`radios::set_backend`,
  `app/tests/radios.rs`): a phone's prompts in order; a computer's one
  alert; a radio said no to asked again only after the background or on
  *Turn on …*; a missing one never. The prompts themselves, and the
  Windows, Linux and Mac switches, are checked on the devices.

## ADR-022: A computer's presence — the menu-bar panel, login, quitting, a global key, paste

Status: accepted (2026-12-05). DexDrop on a computer receives in the
background (the menu-bar extra, ADR-006); this finishes it with what NSH
0.8.1 offers natively.

- **The menu-bar panel.** A press on the icon opens a popup window
  (`WindowKind::Popup`: no frame, floating, not in the taskbar, closed by
  Escape and when it loses the focus) at the icon's frame the system
  reports (`TrayClickEvent::bounds`): centred under it when the icon is in
  the upper half of its display (macOS's menu bar), above it otherwise
  (Windows' taskbar), 6 pt away, kept on the display's usable area
  (`tray::panel_position`). It shows this device's status, what moves now
  (3 at most), the devices nearby (5 at most), Open, Send Files… and
  Receive (`panel.rs`). Every action closes it, shows the window (opened
  again if it was closed) and goes on there. Linux reports no frame: a
  press opens the window, as before. The icon's menu (secondary click) is
  unchanged.
- **Open at login.** Settings › This computer › Open at login sets the
  system's login item (`set_launch_at_login`: `SMAppService` on macOS, the
  `Run` key on Windows, an autostart entry on Linux). The system keeps it,
  and the user can remove it there, so the switch reads it
  (`launch_at_login`, again when the app comes to the front) rather than a
  setting of DexDrop's. macOS may wait for the user to allow it: the app
  says where. NSH says nothing of being launched at login, so the window
  opens as on any launch.
- **Logout and shutdown.** The app answers the system's quit requests as
  its own (`QuitRequestOptions::system(true)`); NSH cannot tell them apart,
  so the words are the same. The alert shows in the window, brought
  forward first (the panel and the menu-bar extra keep the app running
  without one).
- **The window's scope.** Alerts and tasks started from the app's root
  (the quit guard, the radios, the tray, the global key) run in the
  window's scope (`ui::in_window`, set by `shell::shell`): from the root's,
  an alert would belong to the invisible app host (`main_window`).
- **A global key.** ⌥⇧⌘D on a Mac, Ctrl+Alt+Shift+D on Windows and Linux,
  opens DexDrop at Send from any app (`register_global_shortcut`). It is a
  setting (`Settings::shortcut`, `Command::SetShortcut`): Off, the default
  or ⌥⇧⌘X / Ctrl+Alt+Shift+X, in Settings › This computer. It is
  registered in an effect's run, so a change lets the old one go; when
  another app holds it, Settings says so. Linux's desktop portal may ask
  the user, or answer no without a portal.
- **Paste.** Cmd+V / Ctrl+V anywhere in the window (not while a text
  field has the focus, which NSH leaves the key to, nor with a sheet up)
  adds the clipboard's files (`clipboard_files`, copied in Finder,
  Explorer or a file manager) where they are; without files, its image
  (`clipboard_image`, a screenshot) is saved in the staging folder as
  "Pasted image <date> at <time>.png" (or its own format) and added. Send
  opens, as for files dropped on the window. Headless runs cannot fake
  those reads, so tests set the clipboard through
  `dexdrop_app::set_clipboard_for_tests`.
- **Tested** headless: `tests/paste.rs`, `tests/tray.rs` (the panel's
  place, its actions, Linux's fallback, dispatching the tray's click event
  as a platform does), `tests/desktop.rs` (the login item with a fake
  `LoginItemBackend`, the global key's registration, press, Off and
  refusal, quitting while a send runs). The panel under a real menu bar,
  the login item after a restart, logging out with a transfer running and
  the key from another app are checked on the computers.

## ADR-023: Sounds, songs, History side by side, iOS bar buttons

Status: accepted (2026-12-05). Roadmap items 2.1 to 2.4, with what NSH
0.8.1 offers natively.

- **Sounds** (`sounds.rs`). Two short chimes, synthesized for DexDrop
  (`assets/sounds/request.wav`, `done.wav`, about 50 KB each): a request
  coming in, a transfer finished (sent or received, completed or with
  issues). In front, NSH's audio engine plays them (`load_sound`, loaded
  once from the bytes built into the app, so no asset file needs reading;
  `Sound::play` at 0.8); the system's notification is then silent. In the
  background the notification plays the bundled file (`Notification::sound`,
  which `nsh package` copies where each system reads sounds), so one
  plays, never both. Settings › Receiving › Sounds (`Settings::sounds`,
  `Command::SetSounds`, on by default) turns both off. Android's
  background notifications come from its service and keep the system's
  sound.
- **Songs in the viewer** (`viewer.rs`). Files named as audio
  (`files::is_audio`) open in the viewer, as videos and photos do: their
  kind large on the media backdrop, a seek bar (`ui::seek_bar`, NSH's
  `Slider` in the app's tokens) with the position and length, and a round
  Play/Pause. NSH's `audio_player` streams the file; its events (load,
  progress, playing, paused, ended, failed) drive the page, dragging the
  thumb holds the shown position until it is let go, then seeks; it
  pauses while its tab is away and closes with the page. A song chosen
  to send plays from its row.
- **History side by side** (`shell::history_split`). With room for both
  (`state::history_split`: the desktop layout and a window 960 pt or
  wider: an iPad in landscape, a computer), History's stack is NSH's
  `split_view`: its list as the sidebar column, the details of the
  transfer chosen as the detail column (`state::past_shown`), or a line
  saying to choose one. A press shows it there instead of pushing, and
  the row stays marked (selected, to screen readers too). On iPadOS the
  split is a `UISplitViewController`; elsewhere columns the user resizes.
  Narrower, History pushes the details as before.
- **iOS bar buttons** (`pages::header_items`). On iOS, pages give UIKit's
  own navigation-bar buttons (`header_right_items`, Liquid Glass on iOS
  26): Transfer, Pause or Resume/Retry and More with Stop Transfer
  (asking first); History, More with Clear History (the page's own Clear
  button is for the other platforms); a past transfer, More with Remove
  from History. Each runs when the platform reports its id. The other
  platforms keep the page's own controls.
- **Tested** headless: `tests/sounds.rs` (the chimes, in order, with an
  engine sending; none with Sounds off; NSH's fake speaker),
  `tests/viewer.rs` (Play, Pause, a drag that seeks, the end),
  `tests/split.rs` (side by side and marked on a wide window, pushed on a
  narrow one), `tests/header.rs` (the bar items read from the screens'
  configuration; choosing Clear History and Remove from History asks; a
  Mac keeps its Clear button).


## ADR-024: Universal Clipboard — copy on one trusted device, paste on another

Status: accepted (2026-12-06). The Universal Clipboard spec: what is
copied on one device is pasted on another with the normal paste, with as
little to do as each system allows.

- **Who.** Trusted devices only (the trust a transfer already made, or My
  Devices' pairing, which needs no transfer: ADR-026),
  opt-in: Settings › Universal Clipboard (`ClipboardSettings`, off by
  default: what is copied can be private), Images too, and each trusted
  device's *Share clipboard* (`TrustedPeer::clipboard`, on unless turned
  off). The receiver decides: an item from a device not trusted, turned
  off, of a kind or size not allowed, or older than
  `ClipboardSettings::expire_secs` (120 s) is refused.
- **The rules** (`dexdrop_core::clipboard`, the part every device shares).
  An item is text, text with its HTML, or an image (`ClipContent`),
  hashed (BLAKE3) for comparing; nothing is logged with its content
  (`Debug` shows kind and size) or kept on disk. `ClipState` decides what
  a copy here and an arrival become: a copy already sent, or one that came
  from a device (for 15 s), does not go out, so nothing echoes back; an
  arrival is compared by **age** (the sender measures how long ago it was
  copied when it sends, so the devices' clocks need not agree): a later
  one wins, never an older one over a newer copy; two within 250 ms are a
  race the larger device ID wins, the same on both; one device's own items
  follow each other, however quick.
- **The wire** (`dexdrop_net::clip`). The same mutual-TLS connection a
  transfer uses (the peer's identity proven by its certificate), with a
  first message that says it is a clipboard's (`Message::Clip`: the item's
  ID, age, kind and length; its bytes follow raw, so an image is not held
  to a message's size), answered by `Message::ClipAck` (Applied, Ignored,
  Refused). Never through an invitation or from a browser. One channel
  per device keeps its connection 90 s for the next copy; a newer copy
  replaces one not yet sent; a broken kept connection is made again at
  once, an unreachable device tried again after 1, 2, 4… s up to 30 s, and
  again as soon as it is back in sight (Wi-Fi or Bluetooth) while the item
  is fresh.
- **The best way there, per item:**
  1. **The network in common** (Wi-Fi, Ethernet): where discovery lists
     the device, else where it answered last this run (`Ctx::reached`;
     multicast is blocked on many office networks). The fastest and
     cheapest, for any size.
  2. **Bluetooth**, for a text of up to 288 bytes (`clip::BLE_MAX`) when
     the device is in Bluetooth range and on no network in common: two
     exchanges on the handover characteristic (ADR-018), so no platform's
     Bluetooth code changed: the sender asks with a fresh X25519 key
     (`DXC1`); the device answers a single-use key sealed to it and signed
     by its identity (as a handover's invitation, which proves it is the
     device trusted); the sender writes the item (`DXC2`) sealed
     (ChaCha20-Poly1305) with that key and signed by its own identity,
     which the device checks against the sender's peer ID; the answer is
     `DXC3` and the outcome. All of it fits one GATT value (512 bytes).
  3. **The internet** (direct or through the relay), when both have it.

  Never a direct link (Wi-Fi Direct or Aware) for a clipboard: bringing
  one up takes seconds and may ask the user, for a few bytes.
- **Noticing a copy** (`app/src/clipboard.rs`; NSH has no clipboard
  change event): Windows' `GetClipboardSequenceNumber` and macOS's
  `NSPasteboard.changeCount` (`dexdrop_net::clipwatch`), read every
  400 ms with the window open or closed, the clipboard read (through NSH)
  only when they move; Linux compares its text every second (an image
  copied over an image is not noticed there); Android compares its text
  while DexDrop is in front (the only time Android lets an app read it),
  so a copy made elsewhere goes when DexDrop opens; iOS reads
  `UIPasteboard.changeCount`, which asks nothing, and offers *Send what you
  copied* on Home, the read following the tap (iOS may ask to allow the
  paste). Text goes first, then an image; files copied in a file manager
  do not (that is a transfer).
- **Arriving** (`Event::Clipboard`): written with NSH's `set_clipboard`,
  `set_clipboard_item` (text with HTML) or `set_clipboard_image` (a
  `data:` URI; not on Android, whose clipboard carries text, so Android
  turns Images too off), with "Copied from Mac." while the window shows.
  A link that opens in another app (`http`, `https`, `mailto`, `tel`)
  says "Link copied from Mac." with its kind's glyph and **Open** at the
  toast's end (`state::ToastAction::OpenLink`, NSH's `open_url`: the
  browser, mail or phone app), so it is one tap from the toast; its
  tooltip on computers names where it goes, and the toast stays 8 s.
  The change that write makes is not taken for a copy (1.5 s, and the
  engine's 15 s). The hub keeps the latest item for a screen made again
  (Android), which writes it only if under a minute old.
- **Tested**: `dexdrop-core` unit tests (the rules: no echo, a late item
  never over a newer one, a race settled once, quick copies on one
  device), `dexdrop-net` `clip` unit test (a Bluetooth item opens with its
  key and sender only, and fits a GATT value), `tests/clipboard.rs` (two
  engines: text and a 600 KB image over one kept connection, a copy read
  twice goes once, the newest replaces one not sent, a device turned off
  or Universal Clipboard off refuses; over loopback Bluetooth with no
  network: a short text goes, a long one waits, no echo, the reply comes
  back), app `tests/clipboard.rs` (a Mac and an engine: the link lands on
  the Mac's clipboard with its toast, the Mac's copy goes with no button,
  Settings and Share clipboard off refusing) and
  `tests/clipboard_phone.rs` (the iPhone's offer and its tap; Android's
  Settings).

## ADR-025: Delivery — Google Play first, one signed native app, no OTA

Status: accepted (2026-12-06). Following nsh.dev's Packaging, Publishing,
Signed Packages, OTA Updates, App Updates, Sandbox and Capabilities and
Backward Compatibility guides (NSH 0.8), for the first store release.

- **Google Play takes the App Bundle CI builds** (docs/PLAY.md): the
  Android job also writes `--format aab` signed with the upload key (Play
  App Signing re-signs what phones install), on `main`, `v*` tags and on
  request; the `play` job uploads it with `nsh publish android` after the
  emulator checks pass, to `PLAY_TRACK` (internal by default), behind the
  `google-play` environment. A `v*` tag plans every job (`ci-plan.sh`), so
  a release is always the full build with every check. The listing lives
  in `deploy/play/store/en-US/` (NSH's store directory, passed with
  `--store`: beside `nsh.json` the Linux package took Play's images for its
  AppStream screenshots, at a doubled path, and failed: CI run 236), the images
  rendered from the web page's look (`deploy/play/render.js`), the privacy
  policy beside the web page (`deploy/web/static/privacy.html`).
  Credentials only in repository secrets, never `nsh.json` (NSH's rule).
- **`android.targetSdk` 36** (supersedes ADR-013's 35): Google Play
  requires Android 16 for new apps and updates since 31 August 2026. Two
  defaults change for the scanner activity, the one activity of DexDrop's
  that holds an orientation and handles Back itself: predictive back no
  longer calls `onBackPressed`, and screens of 600 dp and wider ignore
  `portrait`. `crates/dexdrop-scan`'s manifest opts out of both
  (`enableOnBackInvokedCallback="false"`,
  `PROPERTY_COMPAT_ALLOW_RESTRICTED_RESIZABILITY`) until the preview
  follows the display's rotation, which Android 17 (API 37) will require.
- **`android.allowBackup` false**: the identity's private key is sealed by
  an Android Keystore key that a backup cannot carry; restoring the rest
  on another phone would give it another phone's certificate and trust,
  or a key it cannot open. NSH's data-extraction rules keep device-to-device
  transfers out as well. A new phone is a new device, trusted again with
  one accept (docs/SECURITY.md). `usesCleartextTraffic` stays off: the
  app requests no plain HTTP (a browser on the network, ADR-029, asks the
  engine's own server, which the setting does not govern).
- **The other Android stores take an APK** (2026-12-08, docs/STORES.md):
  Galaxy Store, AppGallery, vivo and Uptodown get CI's store APK
  (arm64-v8a and armeabi-v7a, a third smaller than the universal one),
  uploaded by hand, as `nsh publish` knows only Google Play among
  Android stores. Galaxy Store and AppGallery also take an AAB, but then
  they manage the signing key, and AppGallery caps bundles at 150 MB. One
  signature everywhere, or users cannot move between stores without an
  uninstall that loses their identity: the recommended path gives Play
  the same key as its app signing key at the first release.
- **DexDrop does not install apps** (2026-12-10): no
  `REQUEST_INSTALL_PACKAGES`. Google Play asks for a declaration and a
  video of a core use for it, and on a phone nothing in DexDrop reached
  the installer (only a keyboard shortcut did). Send › Apps still sends
  an installed app as its APK; a received APK opens in the share sheet
  like any other file, and the user installs it from their Files app.
  CI fails if the manifest asks for the permission again.
- **Release builds optimized for size** (2026-12-08): `.cargo/config.toml`
  sets NSH's `runner` profile (fat LTO, one codegen unit; the iOS and
  desktop builds) to opt-level `"s"`. Android's library is built with
  `--release`, which NSH leaves at Cargo's defaults (no LTO), so CI's
  Android packaging sets `release` to fat LTO, one unit and `"s"` with
  `CARGO_PROFILE_RELEASE_*`. The native library is 99% of every package; `"s"` makes it 27%
  smaller (40.2 → 29.2 MB stripped on Linux) with the same transfer rate
  and CPU per GB in `dexdrop bench`, whose work is ring's and BLAKE3's
  assembly. `"z"` (−34%) stops vectorizing loops; a per-crate split
  measured no better than one setting. R8 and resource shrinking are
  Gradle's and NSH uses none; `panic = "abort"` would turn a transfer's
  caught panic into a crash. Numbers in docs/PACKAGING.md, "Size".
- **No signed packages and no OTA updates.** Both carry an app's TSX
  (`nsh publish` builds the TSX bundle; OTA replaces it). DexDrop is
  Rust only (`"rust": "."`, `"root": "App"`), and every change is native
  code, which OTA cannot carry ("The app's Rust code … New app build").
  Updates come from the stores and from Releases, so there are no root,
  release or update keys to keep. If DexDrop ever has TSX screens, OTA's
  keys and `updater.packages.roots` come with them.
- **No self-updates yet** on the desktops. `nsh-updater` would serve them
  for Rust apps through `Config::check` / `Download` /
  `Installation::install`, over a transport the app supplies, with a
  signed manifest (`nsh update-manifest --key`) on GitHub Releases. It
  waits for signed desktop builds (Developer ID, Windows signing): an
  update path that installs unsigned builds is not worth one more key to
  keep.
- **No `capabilities` in `nsh.json`.** An app without them may do
  everything, which suits a standalone app whose code is all its own.
  Capabilities restrict the calls into NSH's services that a host app
  grants to code it did not write. DexDrop's networking is its own engine
  (TLS, Iroh), outside NSH's `network` checks, and a missing capability
  fails silently (logged once), which would break features without a
  test noticing.
- **Compatibility between versions**, DexDrop's counterpart to NSH's
  promise that a built app keeps running. Devices on different versions
  meet every day, so the wire protocol carries `PROTOCOL_VERSION` and
  `MIN_PROTOCOL_VERSION` and negotiates the highest both speak
  (`dexdrop_core::protocol`, tested). A change that an older device
  cannot read raises the version and keeps the older form until
  `MIN_PROTOCOL_VERSION` is raised on purpose. Stored files carry their own versions
  (`identity.json` 1 → 2 is migrated on load), and settings take a
  default for a field not written and ignore one they do not know, so an
  update reads what the last version wrote and the reverse
  (`a_version_1_file_still_loads`, `settings_from_another_version_still_load`). The
  app's `id` never changes (its data lives under it); `build`
  (versionCode) only grows, from CI's run number; NSH is pinned
  (`"nsh": ">=0.8.1, <0.9"`, CI's `NSH_VERSION`), so a new minor version
  of NSH is adopted deliberately (ADR-013).

## ADR-026: My Devices — paired once, always connected

Status: accepted (2026-12-06). Universal Clipboard first asked for a file
sent each way to make two devices trust each other. Most copying is
between one person's own devices, used every day: they should be set up
once and then just work.

- **Adding one, as Bluetooth accessories pair** (`dexdrop_net::mine`). In
  Settings › My devices › *Add a device*, the user presses a nearby device,
  or types the code its Receive shows when it is not nearby. This device
  reaches it every way a transfer would (`outgoing::connect_target`: the
  network in common, a Bluetooth hand-over and the network it gives, a code
  shown nearby, the internet) and asks with `Message::Pair`. Both screens
  show the session's 6-digit number (from the mutual-TLS session, so a
  device in the middle cannot make them agree). The other device asks its
  user, "Add Mac as your device?", with Share clipboard and Not now / Add,
  and answers with `Message::PairAnswer`. A code or invitation alone never
  adds a device: whoever was read a code could otherwise take the
  clipboard, so the device asked always confirms. A device already mine is
  answered yes at once (a reinstall on the other side).
- **What it becomes** (`TrustedPeer::mine`): trusted on both sides, its
  transfers accepted without asking (whatever "Auto-accept trusted
  devices" says), its clipboard shared as each side chose (Universal
  Clipboard turned on for it, without images on Android), its internet
  address kept. Removing it keeps it trusted, no longer kept connected or
  accepted without asking.
- **Always connected** (`clip::channel` with `keep`). Each device keeps one
  connection to each of its devices: on the network in common (where
  discovery lists it, or where it answered last: the asking device sends
  its listening port with `Pair`, so the device asked can reach it back on
  a network that blocks discovery), else over the internet. It is pinged
  every 25 s (`Message::Ping`/`Pong`), made again at once when it breaks
  and when the device comes back in sight (discovery or Bluetooth), and
  otherwise after 1, 2, 4… s up to 30 s. Clipboard items go over it, so a
  copy needs no connection made first. Its state is `Event::Links`; Home
  and Settings show "Connected · Wi-Fi", "Connected · over the internet",
  "In reach · Bluetooth" or "Not connected". Bluetooth carries no lasting
  link; short texts still go over it (ADR-024).
- **Copies after an item came in.** An item now says which item its
  device's clipboard held when it was copied (`ClipHeader::after`): a
  device holding that item knows the new one came after it, however
  quick, so a reply copied right after an item arrived is never taken for
  a race (ADR-024's tie rule is for copies made truly at once). The
  Bluetooth item carries it too, so its text limit is 288 bytes.
- **Limits.** The link runs while the engine does: on Android while
  DexDrop runs or receives in the background (its service), on iOS while
  DexDrop is in front (it reconnects when it comes back), on computers
  while DexDrop runs (the menu-bar icon keeps it running with the window
  closed). Where a device answered last is kept for the run, not across
  restarts: then discovery or the internet finds it again.
- **Tested**: `dexdrop-net` `tests/mydevices.rs` (two engines, no file
  sent: the same number on both, Not now refuses, Add makes each the
  other's with Universal Clipboard on, links both ways (back to where the
  asking device listens), the clipboard both ways at once, a file accepted
  without asking, asked again answered at once, Remove drops the link),
  `dexdrop-core` unit tests (a copy made after an item came wins however
  soon), app `tests/mydevices.rs` (a Mac and an engine: the question with
  the same number, Not now, Add; Home's My devices, Connected; the
  clipboard with no file sent; Add a device looking nearby and a code
  that no device shows; Remove asked first), with headless pictures in
  `target/shots/mine`.

## ADR-027: Dark is a calm near-black, raised by lightness and a hairline

Status: accepted (2026-12-06). Dark was neutral greys (oklch 0.13 page,
0.185 cards, text 0.97). Three directions were weighed: a pure-black OLED
page with white text (the starkest contrast; white glares and halos on
black, and OLED pixels switching fully off smear while scrolling), a
charcoal page with an amber or ice-blue accent (calm, but it gives up the
icon's blue that the main action carries), and an obsidian page with slate
surfaces. DexDrop takes the obsidian one, the calmest that keeps its blue:

- **Surfaces step up by lightness, a hint of cool:** the page `#0A0A0C`,
  the sidebar `#101013`, cards and groups `#141418`, sheets' menus and
  toasts (`popover`, `secondary`) `#1E1E24`, fills on a card (fields,
  tracks, quiet buttons: `muted`) `#222228`, their hover (`accent`)
  `#2A2A31`. Not pure black, so the step to a card stays visible and
  nothing smears.
- **Soft off-white text:** `#E6E6EA` (about 16:1 on the page), quieter
  text `#9A9AA4` (over 6:1 on a card). Pure white is left to text on a
  colored fill (`on-color`) and over media.
- **Hairlines, not shadows:** a shadow barely shows on near-black, so a
  raised surface (cards, groups, tiles, sheets, dialogs, menus, toasts,
  discs) draws a 1 pt line inside its edge, the `edge` token: white at 6 %
  in dark, transparent in light, where the shadow still does the work
  (`ui::Edge`, `.edge()`; NSH's `inset_ring`, which takes no space and is
  not cut by what clips). Dividers (`border`) are white at 8 %, fields'
  outlines (`input`) at 10 %.
- **Accents stay scarce:** the blue (`primary`) only on actions, selection
  and focus; status and file-kind colors as before (each kept at 3:1 on a
  card).
- The launch screens (`nsh.json`) and the web page's head
  (`deploy/web/finish.py`) use the new page color, so opening shows no
  step.

Light is unchanged. Tested by a unit test that `theme.json` reads whole
and keeps these rules (`ui::tokens` `the_theme_reads_whole`); the headless
pictures in dark (`tests/library.rs`, `tests/passes.rs`) show the
surfaces, though not the hairlines (the headless renderer draws no
shadows or rings).

## ADR-028: The question shows what comes, with pictures

Status: accepted (2026-12-06). The incoming request said "wants to send
Holiday · 12 MB": the sender's label, nothing to see. The receiver already
holds the whole manifest when it asks (names, sizes, folders), so the
question can show the files; it cannot show what they look like, because
nothing of a file arrives before Accept.

- **The list** (`api::RequestItem`, `RequestItem::list`): the offer's
  top-level files and folders in the sender's order, a folder with how many
  files it holds and their size, the first 50 (`more` counts the rest). The
  sheet shows one item as a card (its picture or kind, its whole name in
  semibold, its size) and several as a list (picture or kind, name ending
  in "…" before its size), scrolling past about three and a half rows on
  phones (the half row says it scrolls) so Accept stays on screen. The
  heading counts the list: "wants to send 2 files and a folder · 6.47 kB".
- **Kinds** come from the name (`ui::file_badge`, the `kind-*` colors, as
  Send's), a folder its folder glyph.
- **Pictures** (`dexdrop_core::preview`): protocol version 2. After the
  manifest a sender speaking it to a receiver that does too
  (`Hello::takes_previews`) sends `Message::Previews` (possibly empty): a
  JPEG of each of the first 6 top-level image files it decodes (JPEG, PNG,
  WebP, GIF, BMP; up to 40 MB each), 240 px on the longer side and at most
  32 KB, made while it connects within 1.5 s (whatever is not done by then
  is left out; a resume makes none). HEIC and video get their kind: this
  crate decodes neither, and the platforms' decoders are not reachable
  from the engine.
- **Untrusted until accepted.** Any device that reaches this one can make
  an offer, so a picture is checked before anything draws it: at most 6,
  each at most 32 KB (more is an invalid offer), decoded here in pure Rust
  as a JPEG no larger than 240 × 240 within a 4 MB allocation limit, and
  encoded again as a PNG; only that PNG (a `data:` URI) reaches the screen,
  never the bytes that came.
- **Compatibility.** Version 1 builds neither send nor expect the message:
  discovery and the hello still accept them (the minimum stays 1), and
  nothing changes between a version 2 build and a version 1 build. The web
  page speaks version 2 and sends no pictures (an empty message); it skips
  the ones a device sends it.

Tested by `dexdrop_core::preview` (photos pictured small, a broken one and
a text skipped, no time no pictures; what came refused unless a small JPEG;
a version 1 hello gets none; a list of 57 stops at 50 with 7 more),
dexdrop-net `transfers.rs` (`requests_list_their_files_with_pictures`: a
real offer's list, the folder's count and size, only the decodable photo
pictured) and the app's `tests/request.rs` (360 × 760, light and dark: one
photo as a card with its picture and name, several as a list of three with
one picture and the folder's "2 files · 10 B", a long name ending before
its size, Accept on screen; pictures in `target/shots/request`).

## ADR-029: A browser on this network — the device serves the page (Xender Web style)

Status: accepted (2026-12-06). A browser reached a device only through the
page on the internet and the device's Iroh relay (ADR-012): both ways
needed the internet, and a device sent to a browser only once its relay
was up. Xender Web works offline because the phone itself is the web
server. DexDrop now does the same, and keeps ADR-012 as the way when there
is no network in common.

- **The page inside the apps** (`crates/dexdrop-webbundle`). Its build
  script embeds the finished web build named by `DEXDROP_WEB_BUNDLE`, each
  file gzipped (Chrome offers Brotli only over HTTPS), with its media type
  (`.wasm` as `application/wasm`). Without the variable the bundle is
  empty: development builds and the web build itself cannot share, and the
  rows that start it are hidden. CI's package jobs take the `dexdrop-web`
  artifact when the run built it (they wait for Package web; its browser
  checks moved to a job of their own so they do not), adding about the
  page's gzipped size to each app.
- **The engine serves it** (`dexdrop_net::webshare`, hyper 1, which Iroh's
  relay client already builds). `Command::StartWebShare { paths }` reads the
  selection, binds port 8080 (then 8081–8089, then any free one: a short
  address to type) on every address, and serves until
  `Command::StopWebShare` or 30 minutes with no request. `Event::WebShare`
  says where to open it (the hosted network's address first, then IPv4
  before IPv6), what it offers, the browsers that opened it, and the
  network this device hosts (its name and password, while it does).
- **Plain HTTP, by choice.** An address cannot have a certificate a
  browser trusts, and a page over plain HTTP cannot stream an encrypted
  transfer to disk; Xender's way is what people expect, any size, saved by
  the browser's own download manager. Files go unencrypted over shared
  Wi-Fi (the share screen says so); on the device's own network (the direct
  link, ADR-011) its WPA2 password protects them. The internet page keeps
  end-to-end encryption.
- **Routes** (all on one origin): the page; `/dexdrop/hello` (who the
  device is; whether this browser is let in); `/dexdrop/files`;
  `/dexdrop/f/{i}/{name}` (a download, `Range` for resume, through
  `dexdrop_core::source` so a phone's photo is read in place);
  `/dexdrop/offer` and `/dexdrop/offer/{id}` (an upload offer and its
  answer, long-polled); `/dexdrop/up/{offer}/{i}` (one file's body).
- **Consent.** A browser keeps a random id (`?b=`); a new one is put to the
  device's user (`WebBrowser`, `Command::AllowBrowser`; at most 16 browsers
  and 3 waiting). What it sends is an ordinary request through
  `offer_arrived`, with `Route::LocalBrowser`, its name ("Chrome on
  Windows") and the list (ADR-028), and no verification number or Trust: a
  browser has no key, and accepting never trusts it.
- **Saving** reuses the receiver's rules: `pathsafe` components, the
  journal's "keep both" renames, a partial file (`partial_path`) written
  under the destination with no link followed, exactly the offered size,
  then `session::commit`; the journal records what was saved and
  `IncomingEnded` writes history. No file for 10 minutes, a cancel here, or
  sharing stopping ends it, removing partial files.
- **Progress.** What a browser downloads is one outgoing transfer (made at
  its first download, complete once every file was sent from start to end;
  stopped with nothing downloaded, it leaves no trace).
- **Hardening.** The Host header must be an address or `localhost` (a page
  elsewhere cannot point a name of its own here: DNS rebinding); no CORS
  headers; 16 connections per address, 64 in all; header timeouts; the
  page's files and the listed files only.
- **The page** (`app/src/web_local.rs`) is local when its own address is an
  IP, it carries no invitation, and `/dexdrop/hello` there answers as a
  device (`web_local::device_at`); otherwise it is the internet page (a
  copy of it served from an address, as a test runner serves it, stays
  the internet page). It waits to be let in, lists the
  device's files with Download (an `<a download>` to the file: the browser's
  own download) and Download all, and sends files chosen in the browser's
  file input with `XMLHttpRequest` (the `File` read from disk as it goes,
  with progress; NSH's picker and `fetch` would hold it in memory).
- **The apps**: Send's "A browser on this network" (No internet needed)
  and Receive's (From a computer, no internet) open the share sheet
  (`pages::webshare`): the address to type, large, with Copy and a QR code
  for a phone; each browser asking, as a card with Not now / Allow; "No
  Wi-Fi in common? Make one", which hosts the direct link and shows its
  name, password and a Wi-Fi QR code (not on Apple, which cannot host: a
  Personal Hotspot turned on by hand works, its address listed); the
  internet page instead (Send); Stop.
- **CLI**: `dexdrop share [paths] [--allow-all] [--yes]` prints the address
  and asks about each browser and request on the terminal.

Tested by dexdrop-net `tests/webshare.rs` (the page gzipped; a name as the
host refused; not let in, nothing listed; allowed, a whole download and one
from an offset byte-identical and the download complete as one transfer;
an upload's request, a PUT before the answer refused, accepted with "keep
both", a browser never trusted, declined with nothing kept; Stop closes the
port), `dexdrop-webbundle`'s unit tests (with and without a page), the
app's `tests/webshare.rs` (Send's row, the address and QR, Allow, a
download and an upload through the request sheet with no number or Trust,
Stop; Receive on a phone in dark) and `tests/web_local.rs` (the page
waiting, the list and downloads, choosing and sending), and CI's
`app/e2e/local-browser.cjs`: headless Chrome against `dexdrop share` with
no relay, downloading a file and sending one through its file picker.
