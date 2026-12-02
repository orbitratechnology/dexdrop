# Tapping phones (NFC)

One tap hands an invitation from one phone to another (ADR-015). NFC only
carries the invitation. It holds the same text as the QR code: the peer ID
the reader pins, the addresses, the relay, the direct link, a single-use
token and its expiry (`dexdrop_core::invitation`). After that the files go
as they would after a scan, over the network, the relay or a direct link.
Discovery, the transport and the transfer engine do not change.

## Who reads whom

| | Reads another phone | Is read by another phone |
|---|---|---|
| Android | Reader mode (`NfcAdapter.enableReaderMode`, `IsoDep`) | Host card emulation (`HostApduService`) |
| iOS | Core NFC (`NFCTagReaderSession`, `NFCISO7816Tag`) | No: iOS gives apps no card emulation (outside the EEA's payment-style entitlement) |

| Pair | Sending | Steps for the sender |
|---|---|---|
| Android → Android | The sender reads by itself | Send › files › touch |
| iPhone → Android | The iPhone reads | Send › files › *Tap an Android phone* › touch |
| Android → iPhone | The iPhone reads a sender's invitation | Android: Send › files › *Sending to an iPhone?*; iPhone: Receive › *Tap phones* › touch |
| iPhone ⇄ iPhone | No tap | Scan the QR code |

Which phone reads does not decide which way the files go. The invitation
does, and it also names the device: its peer ID, name and addresses. So
nothing else is chosen.

- **Sending**: Send › choose files › touch phones. The other phone only
  needs DexDrop open. What was chosen goes to it at once, with no device
  list. An Android phone reads by itself while Send shows files. An iPhone
  presses *Tap an Android phone*: iOS reads only when asked, and shows its
  own sheet.
- **An Android phone sending to an iPhone** (the iPhone cannot be read):
  Send › choose files › *Sending to an iPhone?*. That shows a sender's
  invitation (ADR-011 phase 5) and shares it. The iPhone presses *Tap
  phones* on Receive's *Take from their QR* and takes the files.

The receiver confirms, as with any first transfer from a device: the
request sheet and the same verification number on both screens. Trusted
devices skip the request.

## In the app (`app/src/pages/tap.rs`)

- **Readable while in front** (`keep_sharing`, from the shell): an Android
  phone with DexDrop in front shares an invitation to send to it, on every
  page except Send with files chosen (it reads there).
  - It asks the engine for one when there is none: Receive closed its own,
    one was used, or one is about to expire (replaced 30 s before).
  - While Send › *Sending to an iPhone?* shows a sender's invitation, it
    shares that one instead (`offer`).
  - In the background it shares nothing.
  - Receive says so in a line (*Or hold the other phone to the back of
    this one*). Where NFC is off, Receive and Send offer *NFC settings*.
- **Tap to send** (`send_tap`, Send with files chosen):
  - On Android it reads while the page is in front. The read is asked
    about once a second whether to go on (`dexdrop_nfc::read_while`), so
    reader mode ends within a second of leaving the page.
  - An iPhone has its one button.
  - A phone that shares nothing gets *The other phone is not sharing an
    invitation…*. A phone that is itself sending gets told to open DexDrop
    on it.
- **Tap phones on Receive** (`read_button`): reads a sender's invitation
  and takes its files. On Android the app shows a sheet while it waits
  (*Hold the phones together*, Cancel, back).

## The exchange

`dexdrop_core::nfc` defines short ISO 7816-4 APDUs under DexDrop's
proprietary application ID `F0444558445250` (`F0` and "DEXDRP"):

| Command | Bytes | Response |
|---|---|---|
| SELECT | `00 A4 04 00 07 F0 44 45 58 44 52 50 00` | version `01`, length (2 bytes, big-endian), BLAKE3 digest (first 4 bytes) + `90 00` |
| READ BINARY chunk *n* | `00 B0 <n: 2 bytes> 00` | up to 240 bytes + `90 00` |

Anything else, and every command while nothing is shared, answers `6A 82`
(not found). The reader checks the digest. A payload that changed between
chunks (an invitation refreshed after a network change) is read again
once. Commands are matched without their `Le`, because readers send it or
leave it out (iOS's own SELECT has none).

The card's responses depend on the command alone. So `Card` is a table
from command to response, and Android's service looks the command up
(`Card::to_table_text`: one `COMMAND=RESPONSE` line each, in hex). The
service holds no protocol of its own, and the exchange is tested in one
place (`cargo test -p dexdrop-core nfc`).

## The platforms (`crates/dexdrop-nfc`)

Behind `dexdrop_nfc::Backend`: `reader()`, `card()` (`Unavailable`, `Off`,
`Ready`), `read(keep)` (blocks, at most 60 s, while `keep()` says so),
`cancel()`, `share()`,
`open_settings()`, `system_sheet()`. `set_backend` swaps in a test's fake.
Elsewhere (computers, simulators, headless) there is no NFC and nothing
shows.

**Android.** `android/src/dev/dexdrop/nfc/`:

- `NfcBridge`: reader mode, the states, sharing and the settings. Its
  methods take and return text, called from Rust threads.
- `ApduService`: the card, a `HostApduService` answering from the table.

`scripts/build-aar.sh nfc` builds them into `android/nfc.aar`. The
crate's `Cargo.toml` lists it under `[package.metadata.nsh.android]
libraries`, and NSH merges the aar into the package (classes, `res/`,
manifest). The aar carries:

- `res/xml/dexdrop_apdu_service.xml`: the AID, category `other`,
  `requireDeviceUnlock`.
- The `BIND_NFC_SERVICE` service with its `HOST_APDU_SERVICE` filter.
- The `NFC` permission.
- `android.hardware.nfc` and `android.hardware.nfc.hce`, not required, so
  phones without NFC still install DexDrop.

The script compiles the Java, runs d8 over it, links the resources and
manifest with aapt2 against the platform to check them (and writes
`R.txt`, which NSH requires), and zips the aar. Run it after changing
anything under `crates/dexdrop-nfc/android`, then commit `nfc.aar`.

Reader mode belongs to the activity in front. The bridge follows
activities with `ActivityLifecycleCallbacks` from the app's start
(`dexdrop_nfc::use_android_context()`, next to dexdrop-net's). It takes
the activity already in front from NSH's runtime by reflection
(`com.longbridge.nsh.Permissions.front()`, NSH 0.7.2 and 0.8.0, internal). A newer
NSH's `presenting_activity` should replace that. A read moves reader mode
to whichever activity comes to the front.

**iOS.** `src/ios.rs` uses `objc2-core-nfc`: an `NFCTagReaderSession`
(ISO 14443) on a dispatch queue of its own. The exchange runs on the
calling thread, and each command is sent on the session's queue, so
nothing waits on that queue. The crate's `[package.metadata.nsh.ios.infoPlist]`
adds `NFCReaderUsageDescription` and
`com.apple.developer.nfc.readersession.iso7816.select-identifiers` =
`[F0444558445250]`. iOS selects the AID itself when the Android card
answers, then the reader selects it again and reads.

Device packages also need the entitlement
`com.apple.developer.nfc.readersession.formats` = `["TAG"]`, and an App ID
with NFC Tag Reading. That entitlement is added for device packages only,
as the Hotspot one is (`docs/PACKAGING.md`, Signing). NSH signs simulator
packages with an app's entitlements as they are, and simulators have no
NFC.

## Security

An Android phone is readable only while DexDrop is in front (not in the
background, not while it reads) and the phone is unlocked. Otherwise every
command answers "not found". Being read is never enough on its own: the
sender still connects over TLS with the invitation's single-use token, and
the receiver accepts the request (or has trusted the sender before). A
read invitation is what a photographed QR code is: single-use, valid for
10 minutes, the receiver's peer ID pinned by the sender, and the same
verification number on both screens. NFC adds no credential that the QR
code does not already carry.

## Tests

- `cargo test -p dexdrop-core nfc`: the exchange. Payloads of several
  chunks, exactly one and none; commands with and without `Le`; a phone
  sharing nothing; a payload changed while it was read; a phone moved
  away; another version; malformed headers.
- `cargo test -p dexdrop-nfc`: the bridge's answers; no NFC on computers.
- `cargo test -p dexdrop-app --test nfc`: a fake backend whose card and
  reader speak the real exchange, on an Android phone and an iPhone:
  - Nothing shows or is shared without NFC.
  - Android shares an invitation on Home, nothing in the background, again
    in front, and a new one after Receive closes its own.
  - Send with a file reads by itself and shares nothing meanwhile.
    *Sending to an iPhone?* shares a sender's invitation.
  - Touching another phone, an engine in the test, sends with no device to
    choose. It accepts, and the file arrives byte-identical.
  - Receive's *Tap phones* waits in its sheet, and Cancel ends the wait.
  - On an iPhone nothing is shared, and *Tap an Android phone* sends to
    the phone read.
  - Pictures go to `target/shots/nfc`.
- Type-checks for the phones from any host:
  `cargo clippy -p dexdrop-nfc --target aarch64-linux-android` and
  `--target aarch64-apple-ios`, with the stand-in SDK `docs/TESTING.md`
  describes for the C builds.

**Not yet checked on hardware.** Emulators and simulators have no NFC.
Before calling it done, try these on phones, in both orientations of the
tap:

1. Two Android phones, each way, the receiver on Home and on another tab.
2. An iPhone sending to an Android phone (Tap an Android phone).
3. An Android phone sending to an iPhone (Sending to an iPhone?, then
   Receive › Tap phones on the iPhone).
4. Android with NFC off.
5. A phone without HCE.
