# Packaging DexDrop

How DexDrop is packaged for each platform, following NSH's packaging guide
(https://nsh.dev/docs/packaging.md) for NSH 0.9.0. CI packages every target
on every push (`.github/workflows/ci.yml`); the commands below are the ones
it runs.

## Metadata (`app/nsh.json`)

| Key | Value | Notes |
|---|---|---|
| `name` | `DexDrop` | Display name, output file names |
| `id` | `app.dexdrop` | Bundle id and Android package (Google Play's package name, permanent once a bundle is uploaded); also where the app keeps its data, so it never changes. It was `dev.dexdrop.app` before the first store upload: builds up to v0.1.0-build.251 keep their data under that id, so a computer that ran one starts again with a new identity |
| `version` | `0.1.0` | `CFBundleShortVersionString`, Android `versionName`; raise it for each release |
| `build` | `1`, CI passes `--build <run number>` | `CFBundleVersion`, Android `versionCode`: grows with every build, so a newer APK installs over an older one |
| `icon` | one file per platform (below) | |
| `ios.launchScreen`, `android.launchScreen` | off-white `#fbfaf8` / near-black `#0a0a0c` (the theme's backgrounds), the icon at 96 pt | On Android the window's background from the tap on, and the system splash screen (Android 12+) |
| `application.quitMode` | `lastWindowClosed` | Closing the window quits on every computer, macOS included (ADR-006) |
| `singleInstance` | `true` | Windows and Linux: launching DexDrop again hands the running app its command line (`next_second_instance`) and exits, so one engine owns the identity and the data; files named on it go to Send. macOS activates the running app itself |
| `fileTypes` | one type, any file (`mimeTypes: ["*/*"]`, `contentTypes: ["public.data"]`) | Android's share sheet, macOS's Open With and Dock icon, iOS's "Open in": the files go to Send (FR-035). Windows and Linux match file types by extension, and this type lists none, so Open With does not offer DexDrop there |
| `macos.infoPlist.LSApplicationCategoryType` | `public.app-category.utilities` | The App Store's and Finder's category |
| `android.targetSdk` | `36` | Android 16, what Google Play requires of new apps and updates since 31 August 2026 (NSH's default is 35); CI installs `platforms;android-36`. The level moves each August: check Play's requirement before the summer's releases. The scanner keeps its Back and orientation under 36 (ADR-025) |
| `android.allowBackup` | `false` | The app's data stays out of cloud backups and device-to-device transfers (NSH adds the data-extraction rules): the identity key is sealed by the Android Keystore and must not be copied to another phone (docs/PLAY.md, ADR-025) |
| `android.permissions` | `REQUEST_INSTALL_PACKAGES` | Opening a received APK hands it to the system's installer |
| `ios.infoPlist.NSCameraUsageDescription` | why DexDrop uses the camera | Scan QR (FR-024); `nsh-extra`'s `camera` feature would add a generic text |
| `nsh` | `>=0.9.0, <0.10` | Every `nsh` command checks the CLI against it first and stops with one message, rather than build errors from another version |
| `window` | title, 1040 × 720 by default, at least 360 × 560, the title bar hidden | The first window's launch settings, which it has from its first frame (the Linux runner's own default is a phone's size); the root sets the same in code for `cargo run` and the tests |
| `ios.privacyManifest` | no tracking; disk space (`E174.1`: free space checked before receiving) and file timestamps (`3B52.1`: modification times of files the user picks) | Joined to NSH's own entries (`C617.1`, `35F9.1`) in the package; App Store Connect refuses an app whose required-reason APIs have no reason |

The engine's own Android needs are in `crates/dexdrop-net/Cargo.toml`
(`[package.metadata.nsh.android]`), which `nsh` adds to every package of
an app that links it: the Java bridges (`libraries`: `android/nsd.dex`),
the `<queries>` entry for launcher apps (Send › Apps), and the foreground
service that keeps DexDrop reachable and transfers going with the app
closed (`application`: `TransferService`, types `dataSync` and
`connectedDevice`, with `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`
and `FOREGROUND_SERVICE_CONNECTED_DEVICE`; `TransferActions`, the receiver
of its notifications' buttons; docs/BACKGROUND.md). Likewise
`nsh-extra`'s `camera` adds the camera apps' `<queries>`.

iOS devices need one entitlement more, the Hotspot Configuration
entitlement (`com.apple.developer.networking.HotspotConfiguration`), for
the direct link's joiner (ADR-011). It is added only for device packages
(Signing below): NSH signs simulator packages with an app's entitlements
as they are, and the simulator does not launch an ad hoc app with this
one (CI run 144: `simctl launch` refused it).

On iOS, `app/nsh.json`'s `ios.infoPlist` permits the continued processing
tasks that finish transfers after leaving DexDrop
(`BGTaskSchedulerPermittedIdentifiers`: `app.dexdrop.transfer.*`, its
prefix the bundle ID; docs/BACKGROUND.md). Changing the app's `id` changes
it too.

Live QR scanning (docs/SCANNING.md) brings `crates/dexdrop-scan`'s
`scan.aar`: the scanner activity (portrait, not exported), `CAMERA` (which
NSH declares too) and `android.hardware.camera` not required; on iOS the
camera's usage text, which the app's `nsh.json` sets.

Tapping phones (docs/NFC.md) brings its own: `crates/dexdrop-nfc`'s
`nfc.aar` (the card's `HostApduService` with DexDrop's application ID,
`NFC`, and `android.hardware.nfc` / `android.hardware.nfc.hce` not
required), and on iOS `NFCReaderUsageDescription` and the application ID
iOS may select. iOS devices then need the Core NFC entitlement as well,
`com.apple.developer.nfc.readersession.formats` = `["TAG"]`, added for
device packages only like the Hotspot one (Signing below; simulators have
no NFC).

Phones browse their media in the app and send it in place (ADR-009):
Android declares the granular `READ_MEDIA_IMAGES`, `READ_MEDIA_VIDEO`,
`READ_MEDIA_AUDIO` and `READ_MEDIA_VISUAL_USER_SELECTED` (and
`READ_EXTERNAL_STORAGE` up to Android 12), never
`MANAGE_EXTERNAL_STORAGE`; iOS declares `NSPhotoLibraryUsageDescription`
(from `crates/dexdrop-photos`). CI fails an APK without the media
permissions or with `MANAGE_EXTERNAL_STORAGE`, and the simulator check an
app without the photo library's description. Google Play needs the photo
and video permission declaration accepted before a release. The Play Console also asks
what the foreground service's types do: `dataSync`, a user-started file
transfer; `connectedDevice`, staying reachable by the user's nearby
devices while DexDrop is closed (a setting, on by default, with a
notification that says so and turns it off), and why the app installs packages (`REQUEST_INSTALL_PACKAGES`:
received APKs, a file-transfer app's core use). Check a package's with
`aapt2 dump xmltree --file AndroidManifest.xml DexDrop.apk`; CI does.

## Icons

The artwork is a blue rounded square with two white arrows, given in two
versions: on a transparent background and on white. NSH takes one square
PNG per platform, ideally 1024 × 1024, and makes every size from it.

| File | Platforms | What it is |
|---|---|---|
| `app/icon.png` | Windows, Linux, web | The transparent artwork filling the canvas with a 4 % margin. Windows gets `.ico` sizes 16–256 embedded in `DexDrop.exe` (only when packaged on Windows, as CI does); Linux `dev.dexdrop.app.png` named by the `.desktop` file; web the favicon, Apple touch icon and manifest icons |
| `app/icon-macos.png` | macOS | The artwork at 824 px on a transparent 1024 canvas: Apple's icon grid, which NSH does not apply itself |
| `app/icon-ios.png` | iOS | The white-background artwork, opaque (the App Store refuses icons with transparency); iOS rounds the corners |
| `app/launch.png` | iOS launch screen | 288 px, drawn at 96 pt on 3x screens |
| `app/icon-android-foreground.png`, `app/icon-android-monochrome.png` | Android 8+ | `icon.android`'s adaptive icon: the artwork in the 66 dp safe zone of a 432 px layer on a white `background`, and a monochrome layer (the rounded square with the arrows cut out) for Android 13's themed icons |

To change the icon, replace the two source images and regenerate the files
above at the same sizes (the transparent one trimmed to its rounded square
first).

## Commands

| Target | Command (CI) | Output |
|---|---|---|
| Linux | `nsh package app --target linux --build N` | `DexDrop/` and `DexDrop.tar.gz`; needs GTK 4.14+, Pango, WebKitGTK 6.0 on the target |
| Windows | `nsh package app --target windows --build N` | `DexDrop\`, `.zip`, `.iss` and the per-user `DexDrop-setup.exe` (Inno Setup 6, on GitHub's Windows runners); CI appends a Send to shortcut (`{usersendto}\DexDrop`) to the `.iss` and builds the installer again with `ISCC.exe` |
| macOS | `nsh package app --target macos --build N` | `DexDrop.app`, ad hoc signed |
| iOS simulator | `nsh package app --target ios-simulator --build N` | `DexDrop.app` |
| Android | `nsh package app --target android --abi arm64-v8a,armeabi-v7a,x86_64 --build N [--keystore … --key-alias …]` | `DexDrop.apk` |
| Android, Google Play | the same with `--format aab`, the upload keystore required | `DexDrop.aab` and its native debug symbols (`symbols/<abi>/libnsh.so`); `nsh publish android` uploads it (docs/PLAY.md) |
| Android, other stores | the APK with `--abi arm64-v8a,armeabi-v7a`, the same keystore | `DexDrop.apk` for Galaxy Store, AppGallery, vivo and Uptodown (docs/STORES.md) |
| Web | `nsh package app --target web --build N` | `DexDrop/`, a static site; CI's `dexdrop-web` artifact adds `deploy/vercel/vercel.json` and drops the `.br`/`.gz` copies, ready to deploy on Vercel (`deploy/vercel/README.md`) |

## Signing

**Android.** Without a release keystore, NSH signs with a debug key that
CI creates afresh on every runner: each APK then has a different
signature, and Android refuses to install one over another (uninstalling
first loses the app's data). With the project's release keystore, every
build installs over the last. To set it up, once:

```sh
keytool -genkeypair -v -keystore dexdrop-release.jks -alias upload \
  -keyalg RSA -keysize 2048 -validity 10000
base64 -w0 dexdrop-release.jks   # the value of ANDROID_KEYSTORE_BASE64
```

then add three repository secrets (Settings › Secrets and variables ›
Actions): `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEY_ALIAS` (`upload`) and
`NSH_KEYSTORE_PASSWORD`. Keep the `.jks` file and its password out of the
repository and somewhere safe: an app's updates must be signed with the
same key for its whole life. CI decodes it to the runner's temporary
folder, passes it to `nsh package --keystore`, and deletes it.

For Google Play the same key is the upload key: CI also builds the App
Bundle with it (`--format aab`) and `nsh publish android` uploads it
(docs/PLAY.md). Play App Signing then signs what phones install with
Google's own key, so an APK from Releases and DexDrop from Google Play
have different signatures: moving from one to the other takes an
uninstall (the data goes with it), unless Play is given this key as its
app signing key at the first release (docs/STORES.md, "One signature
everywhere"), which the other stores need anyway.

**iOS devices** need an Apple Distribution identity and an App Store
provisioning profile for `app.dexdrop`: `nsh package app --target ios
--sign "Apple Distribution: …" --profile AppStore.mobileprovision`, then
`nsh publish ios` (App Store Connect API key, kept out of the repository).
The App ID needs the Hotspot Configuration capability, so the profile
grants it, and the device package declares it: before `nsh package app
--target ios`, add `"entitlements": {
"com.apple.developer.networking.HotspotConfiguration": true }` under
`ios` in `app/nsh.json` (not committed, as the simulator package would
carry it too). Tapping phones adds `"com.apple.developer.nfc.readersession.formats":
["TAG"]` there the same way, and the App ID the NFC Tag Reading
capability; without it *Tap phones* says NFC is not available. Without it the iPhone cannot join a direct link and says
why. Not set up yet.

**macOS** builds are ad hoc signed: fine on the Mac that built them;
distribution needs a Developer ID signature and notarization. Not set up
yet.

## Size

Almost all of a package is the app's native library: in the App Bundle,
`lib/<abi>/libnsh.so` for three ABIs, stored uncompressed and 16 KB
aligned, is 99% of it (`classes.dex` 0.8 MB, resources 0.4 MB). The
bundle's own size (~200 MB at opt-level 3) is what CI uploads, not
what anyone downloads: Google Play cuts it into one APK per ABI and
compresses what it sends. `bundletool get-size total` on build 8cbede2's
bundle, before the change below: arm64-v8a 33.1 MB, armeabi-v7a 30.2 MB,
x86_64 35.0 MB to download, ~75 MB installed on arm64.

- **Built for size.** `nsh package` builds the iOS and desktop apps in its
  generated workspace's `runner` profile (fat LTO over one codegen unit,
  `release`'s opt-level 3, symbols stripped); `.cargo/config.toml` sets
  that profile's opt-level to `"s"` (the generated workspace reads the
  file, as it does for the getrandom patch). Android's `libnsh.so` is
  built with `cargo build --release` instead (nsh-cli's `rust_app.rs`,
  `android_runtime`), and the generated workspace leaves `release` at
  Cargo's defaults: no LTO, 16 codegen units, opt-level 3. CI's Android
  packaging step sets it to the runner's settings and `"s"` with
  `CARGO_PROFILE_RELEASE_LTO=fat`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`
  and `CARGO_PROFILE_RELEASE_OPT_LEVEL=s`, there alone so the CLI's
  release builds stay quick; a local `nsh package --target android`
  matches CI's with the same three variables. Measured on Linux with the
  runner's LTO, stripped:

  | opt-level | Binary | Compressed | Link |
  |---|---|---|---|
  | 3 | 40.2 MB | 17.6 MB | 582 s |
  | `"s"` (used) | 29.2 MB (−27%) | 12.9 MB | 440 s |
  | `"z"` | 26.6 MB (−34%) | 11.7 MB | 426 s |

  The packages themselves, main's CI build 8cbede2 against the same code
  built this way:

  | Package | Before | After |
  |---|---|---|
  | Linux app (`nsh package --target linux`) | 61.8 MB | 43.9 MB (`.tar.gz` 27.8 → 16.9 MB) |
  | Android `libnsh.so`, arm64-v8a | 72.9 MB (33.4 MB compressed in the APK) | 46.8 MB (25.2 MB) |
  | Android `libnsh.so`, armeabi-v7a | 49.8 MB (30.2 MB) | 34.7 MB (23.6 MB) |
  | Android `libnsh.so`, x86_64 | 79.4 MB (35.0 MB) | 50.2 MB (26.0 MB) |
  | Universal APK (three ABIs) | 99.2 MB | 75.7 MB |

  Android gained most, as it had had no LTO at all: Cargo's default
  `release` (opt-level 3, no LTO, 16 units) is 52.1 MB on Linux, 20.4 MB
  compressed, against 29.2 and 12.9 MB with the runner's LTO and `"s"`.
  The App Bundle's libraries add up to 132 MB instead of 202 MB, and the
  store APK (arm64-v8a, armeabi-v7a) is about 49 MB. The fat LTO costs CI
  time: the Android packaging step takes about 40 minutes instead of 15.
  The libraries hold every feature of NSH's platform crate (editor, plot,
  terminal, ...), which `nsh package` names for every Rust app
  (`RUST_APP_PLATFORM` in nsh-cli); only TSX apps' runners are trimmed to
  what they use.

  Transfers are unchanged: the CLI built each way (`dexdrop bench`, 1 GB
  and 3,000 files of 16 KiB, interleaved runs) shows the same rate and
  2.5–3.3 s of CPU per GB at every level, because ring's and BLAKE3's
  assembly and system calls do the work. Keeping the transfer crates at 3
  and the rest at `"s"` measured the same, so one setting stays. `"z"`
  saves 9% more but stops vectorizing loops (layout, images), for little.
  The web build has its own `web` profile, already `"z"` in NSH.
- **R8 and resource shrinking do not apply.** They are Gradle's, for
  Java/Kotlin code and Android resources; NSH builds without Gradle, and
  the whole dex and resources are 1.2 MB.
- **Not possible: `panic = "abort"`.** A panic in a transfer becomes "an
  internal error stopped the transfer" (`catch_unwind` in
  `dexdrop_net::incoming`), and NSH catches panics too; abort would close
  the app instead.

## Before a release

1. Raise `version` in `app/nsh.json` (CI raises `build`).
2. Android: the release keystore secrets are set (`apksigner verify
   --print-certs DexDrop.apk` names the key: `upload`, not
   `androiddebugkey`).
3. iOS and macOS: the signing above, once there is an Apple developer
   account.
4. Update `docs/RELEASE_NOTES.md` and `deploy/play/store/en-US/release_notes.txt`.
5. Push a `v*` tag: CI builds and checks everything, publishes the GitHub
   release and uploads the App Bundle to Google Play (docs/PLAY.md,
   "Every release").

## What NSH offers that DexDrop does not use

NSH's [signed packages](https://nsh.dev/docs/signed-packages.md) and
[OTA updates](https://nsh.dev/docs/ota-updates.md) deliver an app's TSX;
DexDrop is Rust only, so every update is a new build from the stores or
Releases, and there are no package keys to keep. Desktop self-updates
([App Updates](https://nsh.dev/docs/app-updates.md), `nsh-updater` for
Rust apps) wait for signed desktop builds, and `nsh.json` declares no
`capabilities` (an app's own code may do everything). ADR-025 has the
reasons.
