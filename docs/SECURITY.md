# Security notes: identity keys and local data

The transport and pairing design is in [ARCHITECTURE.md](ARCHITECTURE.md).
This page covers what DexDrop keeps on the device and what protects it (PRD
9.9: "Use secure OS storage for identity private keys where available;
otherwise use encrypted app-private storage with a documented threat model").

## The identity key

Each install has one Ed25519 key. Its certificate (public) is in
`identity.json` in the app's state directory; the private key is kept here:

| Platform | Private key in | Protects against | Does not protect against |
|---|---|---|---|
| Windows | Credential Manager (encrypted with DPAPI for the user) | other users of the PC; reading the disk offline | programs the same user runs |
| Linux with a Secret Service (GNOME Keyring, KWallet) | the user's keyring (encrypted with the login password) | other users; reading the disk offline while logged out | programs the same user runs while the keyring is unlocked |
| Linux without one (servers, minimal desktops) | `identity.json`, mode 0600 | other users | root; the same user; reading the disk offline unless the disk is encrypted |
| iOS | Keychain, data-protection store, readable by DexDrop only | other apps; reading a locked device | a jailbroken device |
| macOS | `identity.json`, mode 0600 | other users | the same user; reading the disk offline unless FileVault is on (the default) |
| Android | the Android Keystore: encrypted in the app's SharedPreferences (`keyring-dexdrop`) under a Keystore key that never leaves it (`android-native-keyring-store`) | other apps; copying the app's files elsewhere (the key that decrypts them stays in the Keystore, hardware-backed where the phone has it) | a rooted device; code running as DexDrop |

Why not everywhere yet:

- **macOS**: Keychain items are tied to the app's code signature. DexDrop's
  macOS builds are ad-hoc signed until there is a Developer ID (PRD release
  gate), so every update would get a new signature and macOS would ask the
  user to allow access to the key after each one. The Keychain comes with
  signed releases.
- **Android** reaches the Keystore with the Java VM and `Context` NSH sets
  in `ndk-context` (since NSH 0.7.0). The `dexdrop` CLI run from a shell
  has neither and keeps its key in its `identity.json`. A key from before
  (in the app's `identity.json`) moves to the Keystore as described below;
  CI's emulator check reads the app's files to confirm it.

Behaviour:

- A key found in `identity.json` moves to the credential store on the next
  start where the store works; the file keeps its copy until the store has
  confirmed the write by reading it back.
- If `identity.json` says the key is in the store and the store does not
  answer (locked keyring, no session bus), DexDrop reports an error rather
  than replacing the identity. If the store answers that the key is gone
  (deleted by the user), DexDrop creates a new identity: other devices then
  see a new device and must trust it again.
- A key that does not belong to the stored certificate is refused.
- **Settings → Reset device identity…** creates a new key and peer ID
  (PRD 9.9: rotate local identity) and removes the old key from the store.
  Other devices then see a new device; trusted devices, history and
  received files stay. It waits until no transfer is running.
- `DEXDROP_KEY_STORE=file` keeps the key in the file on every platform.
- The diagnostics report says where the key is (`identity_key`) and never
  contains the key, file names or paths (checked by the transfer tests).

What an attacker with the key can do: present itself as this device to
devices that trust it, and so send them files (auto-accepted only where the
user turned that on for this device) or receive files they send to it. They
cannot read past transfers: TLS 1.3 sessions use ephemeral keys.

## Transfers over the internet

Over the internet, DexDrop's TLS runs inside an Iroh QUIC connection, so a
relay or network observer sees two encryption layers and never file names
or contents. What others can see:

- **The relay** (n0's public relays by default; the project's own in
  production): both devices' IP addresses, their public keys (internet
  addresses), when they connect and how much data passes. It cannot decrypt
  anything and keeps nothing.
- **The other device** on a direct path: this device's public IP address,
  as with any direct connection.
- **Address lookup** (n0's DNS, pkarr): a signed record mapping this device's
  public key to its current relay and addresses. It holds no name.

Who can send: anyone who knows the device's key can ask, as anyone on the
local network can; every transfer still needs the receiver's consent unless
the receiver trusts that sender and allows auto-accept. Turning off
"Send over the internet" closes the internet endpoint entirely.

## Backups

Android keeps DexDrop's data out of cloud backups and device-to-device
transfers (`android.allowBackup: false`, ADR-025): a backup could carry
the sealed key without the Keystore key that opens it, and the
certificate and trust lists with it, so a restored phone would claim
another phone's identity or fail to open its key. A new phone is a new
device. Desktop backups (Time Machine, File History) copy the state
directory as any other files; the key itself is in the OS credential store
there, except where the table above says the file holds it.

## Pictures before accepting

The question shows small pictures of the photos a device offers (ADR-028),
before anyone accepted, from any device that can reach this one. The
sender sends at most 6 JPEGs of at most 32 KB; anything more makes the
offer invalid. Each is decoded in pure Rust (the `image` crate) as a JPEG of
at most 240 × 240 pixels within a 4 MB allocation limit, and encoded again
as a PNG; only that PNG is handed to the platform to draw, never the bytes
that came, so a crafted file never reaches the system's image decoders.
Nothing is saved.

## A browser on this network

Sharing with a browser on the local network (ADR-029) is plain HTTP, as
Xender Web is: a page opened by an address cannot have a certificate the
browser trusts. While the share screen is open (and at most 30 minutes
without a request), anyone on the same Wi-Fi could capture the files that
move, and the share screen says so; on the network the device hosts
itself (the direct link), its random WPA2 password protects them. Nothing
is served until this device's user lets a browser in, and what a browser
sends is a request accepted or declined like any other; a browser is never
trusted. Requests must name the device by its address (blocking DNS
rebinding), there are no CORS headers, connections are limited per address,
and only the page's files and the files shared are served. The internet
page (ADR-012) stays end-to-end encrypted.

## Other local data

`trusted-devices.json`, `known-devices.json` (devices this one exchanged
files with, with their public keys), `history.json`, `settings.json` and the
resume journals sit next to `identity.json` with the same file protection. They hold
device names, peer IDs, file names, sizes and the download folder, but no
file contents and no secrets: invitation and pairing secrets live only in
memory and expire.
