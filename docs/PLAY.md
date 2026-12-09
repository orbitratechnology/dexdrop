# Google Play

How DexDrop goes to Google Play, following NSH's publishing guide
(https://nsh.dev/docs/publish.md, "Publish to Google Play") and packaging
guide (https://nsh.dev/docs/packaging.md, "Android"). What is in the
repository is listed first. After it come the steps that only the owner of the Play account can
take, once each, in order.

## What the repository does

| Piece | Where | What it does |
|---|---|---|
| The App Bundle | `.github/workflows/ci.yml`, *Package Android* | Next to the APK, `nsh package app --target android --format aab`, signed with the upload key, on `main`, on `v*` tags, and when *Run workflow* names a Play track. It holds arm64-v8a, armeabi-v7a and x86_64, and its versionCode is the CI run number, which always grows. Artifact: `dexdrop-android-play` (the `.aab` and `native-debug-symbols.zip`). No bundle is made without the keystore's secrets, because Play refuses the debug key's. |
| The upload | `ci.yml`, *Google Play* (`play` job) | After the Android job and its emulator checks pass, `nsh publish doctor android`, then `nsh publish android <aab>` to the track. It runs on every `v*` tag (the `PLAY_TRACK` variable, `internal` by default) and on *Run workflow* with *play* set to a track. It runs in the `google-play` environment, so the repository can require an approval. |
| The listing | `deploy/play/store/en-US/` (NSH's store directory, passed with `--store`; not beside `nsh.json`, where the Linux package would take Play's images for its screenshots) | `name.txt` (30 characters at most), `short_description.txt` (80), `description.txt` (4000), `release_notes.txt` (500, sent with every release), `privacy_policy_url.txt`, `support_url.txt`, `marketing_url.txt`, `android/icon/1.png` (512 × 512) and `android/featureGraphic/1.png` (1024 × 500), rendered by `deploy/play/render.js`. Texts and images go to Play only with `PLAY_LISTING=true` (`--listing`); the release notes always go. |
| The privacy policy | `deploy/web/static/privacy.html` | Served at https://dexdrop.vercel.app/privacy.html by the web deploy. |
| The manifest | `app/nsh.json` and the crates' `[package.metadata.nsh.android]` | `targetSdk` 36: Google Play has required Android 16 for new apps and updates since 31 August 2026. `allowBackup: false`: the device's identity stays on the device (below). The permissions, each with its reason, are in docs/PACKAGING.md. CI fails the package if a declaration goes missing. |

### Why `allowBackup` is off

On Android, DexDrop's private key is encrypted in the app's
SharedPreferences under a key held in the Android Keystore
(docs/SECURITY.md). A cloud backup or a device-to-device transfer would
copy the encrypted key without the Keystore key that decrypts it, and the
certificate, trusted devices and history along with them. The new phone would
then claim another phone's identity, or fail to open the key at all. With
`allowBackup: false`, NSH also writes data-extraction rules that leave
everything out of both kinds of transfer (Android 12+). A new phone
starts with a new identity, and the user's devices trust it again with one
accept. This also keeps Play's Data safety answers simple: nothing is
backed up to Google.

### Why plain HTTP stays off

`android.usesCleartextTraffic` stays unset (off). DexDrop's transfers are its
own TLS 1.3 over TCP or QUIC, which the setting does not cover. The HTTP it
requests is HTTPS: the relays and the address lookup. Sharing with a browser
on the network (ADR-029) serves plain HTTP from the engine's own server in
Rust; the setting governs the app's outgoing Java and WebView connections,
not what the app serves, so it stays off.

## Repository secrets and variables

Settings › Secrets and variables › Actions. Never commit any of them, or the
keystore (`.gitignore` lists `*.jks`, `*.keystore` and `play-*.json`).

| Name | Kind | Value |
|---|---|---|
| `ANDROID_KEYSTORE_BASE64` | secret | `base64 -w0 upload.jks` (macOS: `base64 -i upload.jks`) |
| `ANDROID_KEY_ALIAS` | secret | `upload` |
| `NSH_KEYSTORE_PASSWORD` | secret | the keystore's password |
| `PLAY_SERVICE_ACCOUNT_JSON` | secret | the whole JSON key of the Play service account |
| `PLAY_DRAFT` | variable | `true` until the first release has been rolled out in Play Console, then delete it |
| `PLAY_TRACK` | variable | the track a `v*` tag goes to: `internal` (default), `alpha` (closed testing), `beta` (open testing) or `production` |
| `PLAY_LISTING` | variable | `true` to send the listing's texts and images with each upload (replaces what Play Console has for en-US) |
| `PLAY_ROLLOUT` | variable | with `PLAY_TRACK=production`, a staged rollout fraction such as `0.1` |

## Once: what only the account owner can do

1. **The package name is `app.dexdrop`** (`app/nsh.json` `id`, on every
   platform). Google Play makes it permanent with the first upload, and it
   is also where the app keeps its data. Builds before the change used
   `dev.dexdrop.app` (docs/PACKAGING.md).
2. **Create the app** in Play Console › Create app: name *DexDrop*,
   default language English (United States), *App*, *Free*. Accept the
   declarations.
3. **The upload key.** `upload.jks` (PKCS12, alias `upload`, RSA 2048,
   valid until 2054) was made on 7 December 2026 and handed to the owner
   with its password. Its certificate's SHA-256 is
   `1A:DB:56:1B:48:A1:9D:43:BD:39:D7:9C:3E:B6:D7:FD:65:1F:B2:4E:20:11:EB:31:AF:DD:7D:7F:5D:0C:CA:56`,
   which Play Console shows under Test and release › App integrity › Upload
   key certificate after the first upload. **Decided (8 December 2026):
   this key is also Play's app signing key**, so every store's install
   carries the same signature. At the first release, before the bundle
   is uploaded, give it to Play with PEPK (docs/STORES.md, "One signature
   everywhere"); Play Console then shows the same SHA-256 under App
   signing key certificate. Keep
   `upload.jks` and its password in a password manager, with a second
   backup. If they are lost or leak, Play Console support can reset the
   upload key (App integrity › Request upload key reset), but the APKs on
   GitHub Releases would then change signature, so users would have to
   uninstall before an update. A new key is made the same way:

   ```sh
   keytool -genkeypair -v -keystore upload.jks -alias upload -keyalg RSA -keysize 2048 -validity 10000
   ```

   Set `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEY_ALIAS` and
   `NSH_KEYSTORE_PASSWORD` (above): github.com › the repository › Settings ›
   Secrets and variables › Actions › New repository secret, once per
   secret, or from a computer with the GitHub CLI:

   ```sh
   gh secret set ANDROID_KEYSTORE_BASE64 -R orbitratechnology/dexdrop < upload.jks.base64
   gh secret set ANDROID_KEY_ALIAS -R orbitratechnology/dexdrop --body upload
   gh secret set NSH_KEYSTORE_PASSWORD -R orbitratechnology/dexdrop < password.txt
   ```

   The next CI run on `main` signs the APK with the key and makes the App
   Bundle (artifact `dexdrop-android-play`).
4. **Upload: by hand, or by CI.** Choose one.
   - **By hand, without Google Cloud.** Leave `PLAY_SERVICE_ACCOUNT_JSON`
     unset; the `play` job then only notes that nothing was uploaded. For
     each release, open the CI run of the commit (Actions › CI › the run ›
     Artifacts), download `dexdrop-android-play`, unzip it, and upload
     `DexDrop.aab` in Play Console › Test and release › the track (Internal
     testing first) › Create new release. Upload `native-debug-symbols.zip`
     afterwards (Every release, 4). The version code is the run number, so
     a later run's bundle is always accepted.
   - **By CI, with a service account** (needs a Google Cloud project; it
     is free):
     - In Google Cloud Console, create a project (or pick one) and enable
       the **Google Play Android Developer API**.
     - Under IAM › Service accounts, create one with no roles, then add a
       JSON key.
     - In Play Console › Users and permissions › Invite new users, enter
       the service account's e-mail. Under *App permissions*, add DexDrop
       with *Release apps to testing tracks*, plus *Release to
       production…* if CI may release to production, and *Manage store
       presence* for `PLAY_LISTING`.
     - Store the JSON key as `PLAY_SERVICE_ACCOUNT_JSON`.
     - The first upload must be a draft: set the variable
       `PLAY_DRAFT=true`, then Actions › CI › Run workflow with
       *platforms* `android`, *checks* on, and *play* `internal`. Roll the
       draft out in Play Console › Testing › Internal testing, then delete
       `PLAY_DRAFT`: from then on CI releases directly.
5. **Internal testing.** In Play Console › Testing › Internal testing,
   add testers (an e-mail list), roll out the first release and install it
   from the opt-in link. Internal testing needs no review and no App
   content, so it is the place to check the package before the rest.
6. **Fill in App content** (Play Console › Policy › App content). Every
   section must be complete before a closed or production release. The
   answers are below.
7. **Finish the store listing** (Grow › Store presence › Main store listing):
   - Paste the texts from `deploy/play/store/en-US/`, or set `PLAY_LISTING=true`
     and let the next upload send them with the icon and feature graphic.
   - Add **phone screenshots**: 2 to 8, PNG or JPEG without transparency,
     each side 320 to 3840 px, the long side at most twice the short one. For
     example 1080 × 1920 from a phone, cropped from a 20:9 screen. Take them
     on a real phone with real devices nearby: Home with devices, a
     request with the verification number, a transfer in progress, the
     media browser. Put them in `deploy/play/store/en-US/android/phoneScreenshots/`
     (`1.png`, `2.png`, …) to keep them with the listing; a tablet set can go
     in `sevenInchScreenshots` and `tenInchScreenshots`.
   - Under Store settings, choose category *Tools* (or *Productivity*) and
     give a contact e-mail. Play shows the e-mail publicly, and the
     privacy policy refers to it.
8. **Closed testing first** if the developer account is a *personal* one
   made after 13 November 2023. Google then grants production access only
   after a closed test with at least 12 testers opted in for 14 days in a
   row. Upload to Testing › Closed testing (by hand, or with
   `PLAY_TRACK=alpha` and a tag, or *Run workflow* with *play* `alpha`),
   invite the testers through a Google Group or e-mail list, then apply
   for production in the Dashboard. Organization accounts skip this.
9. **Production.** Promote what testers had, without building again: Play
   Console › the track › *Promote release* › Production. With the service
   account, also:

   ```sh
   export NSH_PLAY_CREDENTIALS=~/secure/play.json
   cd app
   nsh publish android --from alpha --track production --rollout 0.2
   nsh publish android --from alpha --track production   # finish the rollout
   ```

   or *Run workflow* with *play* `production`. Releases to closed, open and
   production tracks are reviewed by Google first; the first review can
   take several days.

## App content: the answers

Play Console › Policy › App content (*Monitor and improve › Policy and
programs › App content*), in the order Play lists them. The data
practices are what DexDrop does (docs/SECURITY.md, the privacy policy);
check them again whenever a feature changes what leaves the device.

**Privacy policy:** `https://dexdrop.vercel.app/privacy.html`. It names
the developer as "Orbitra Tech (Pvt) Ltd" (the web page's publisher too,
`PUBLISHER` in `deploy/web/finish.py`) and points to the listing's
contact address: the name must be the developer name of the Play account
and of every other store's, so change both if an account says otherwise.

**Ads:** *No, my app does not contain ads.*

**App access:** *All functionality in my app is available without any
access restrictions.* No sign-in. Under instructions, if Play offers a
field:

> DexDrop transfers files between two devices running DexDrop, with no
> account. To try it, open DexDrop on a second device (another Android
> phone, or https://dexdrop.vercel.app in any browser). On one device tap
> Receive, on the other tap Send, choose a file and pick the device, or
> pair with the 8-character code shown under Receive. The receiver
> accepts, and both screens show the same 6-digit number.

**Content rating** (the IARC questionnaire): e-mail for the certificate;
category *All other app types* (Utility, Productivity, Communication or
Other). Answer **No** to every question about violence, fear, sexuality,
language, controlled substances, crude humour, gambling and
user-generated content shown publicly, with these exceptions:

| Question | Answer |
|---|---|
| Does the app allow users to interact or exchange content with other users through voice, text, images or files? | **Yes**: users send files to devices they choose, and every transfer needs the receiver's consent |
| Does the app share the user's current physical location with other users? | **No** |
| Does the app allow users to purchase digital goods? | **No** |
| Is the app a web browser or search engine? | **No** |

Expect *Everyone* / PEGI 3 / USK 0 with the "Users Interact" notice.

**Target audience and content:** age groups **13–15, 16–17 and 18 and
over**. DexDrop is not designed for children; an age group under 13
brings in the Families policy. *Could your store listing unintentionally
appeal to children?* **No.**

**News app:** No. **Government app:** No. **Financial features:** *My app
doesn't provide any financial features.* **Health apps:** *My app does
not have any health features.* **COVID-19 contact tracing and status:**
not one. **Advertising ID:** *No*: DexDrop uses no advertising ID and its
manifest has no `AD_ID` permission.

**Data safety:**

| Question | Answer |
|---|---|
| Does your app collect or share any of the required user data types? | **No** |
| (Play then skips the data types.) Is all of the user data collected by your app encrypted in transit? | Only if Play asks: **No**, because sharing with a browser on the network is plain HTTP (below) |
| Do you provide a way for users to request that their data is deleted? | Only if Play asks: **No** (nothing is collected; uninstalling removes everything on the device) |
| Independent security review | No |

Why **No**: nothing goes to the developer or to third parties. Files,
names and clipboard text go only from the user's device to devices the
user chose, encrypted end to end. Play counts that as neither collection
nor sharing (*user-initiated transfers*; *end-to-end encrypted* data no
third party can read). *A browser on this network* (ADR-029) is the one
transfer that is not encrypted: files the user chose go over plain HTTP
on the local network, straight to a browser the user let in. It is
still a user-initiated transfer to a recipient the user picked, never to
the developer or a third party, so it is not collection either; the
privacy policy describes it, and the screen warns before it starts.

**The relay and address lookup: not declared.** When sending over the
internet, n0's servers (a third party) see the device's IP address and
public key so they can forward encrypted packets. Play's data types have
no "IP address" entry, and the relay uses it only to route the
connection while it lasts and keeps nothing, which Play's guidance calls
*ephemeral processing* and does not count as collection. The privacy
policy says it in full (*Transfers over the internet*), and Settings ›
Send over the internet turns it off. If Google questions it in review,
declare *Device or other IDs*: collected and shared with a service
provider, for app functionality, processed ephemerally, required.
Running the project's own relay (docs/STATUS.md, What's next 7) removes
the third party.

**Permission declarations.** Play asks for these while reviewing the first
release that uses each one (Policy › App content, or on the release's
*Review* page). The videos go in as links (YouTube unlisted, or a Google
Drive link anyone with it can open), one per form, under 30 seconds,
recorded on a phone with Android's screen recorder, or on an emulator by
Actions › Play videos › Run workflow (`scripts/play-videos.sh`): its
`play-videos` artifact has `play-photos.mp4`, `play-data-sync.mp4` and
`play-connected-device.mp4`, with the CLI as "My laptop".

*Install unknown apps* (`REQUEST_INSTALL_PACKAGES`). Core functionality:
**File sharing, transfer or management**. Description:

> DexDrop is a file-transfer app. Users can send an installed app (its
> APK) from one of their own devices to another (Send › Apps). When the
> user opens a received APK, DexDrop hands it to Android's package
> installer, which asks the user to confirm. DexDrop never installs
> anything by itself and does not download apps from the internet.

Video: on phone A, Send › Apps, choose an app and send it to phone B; on
phone B, accept, open the received APK, and show Android's install
prompt.

*Photo and video permissions* (`READ_MEDIA_IMAGES`, `READ_MEDIA_VIDEO`).
This is the declaration with the most rejection risk; the answer is that
browsing the whole library is the app's core use, not an occasional
picker. Core use: **File transfer / file management**. Description:

> DexDrop's core purpose is transferring files between the user's own
> devices. Its Send screen is an in-app media browser that shows the
> whole photo and video library, filtered by album, so the user can
> select many items at once (for example a whole album with Select all)
> and send them at full quality to another device. Selected items
> are read in place and streamed directly to the receiving device; they
> are not copied, uploaded to any server, or used for any other purpose.
> The Android photo picker is not sufficient: it caps a selection at
> 100 items and has no Select all, so a whole album or a day's photos
> cannot be sent in one go. Received files are saved to Downloads.

Play Console's form now has one box per permission, 250 characters
each:

- *Read media images*: "DexDrop's core purpose is sending files between the user's own devices. Send browses the whole photo library by album, with Select all, to send hundreds at once at full quality. The photo picker caps a selection at 100 and has no Select all."
- *Read media video*: "DexDrop's core purpose is sending files between the user's own devices. Send browses all videos by album, with Select all, and streams large videos in place at full quality. The photo picker caps a selection at 100 and has no Select all."

Video: open DexDrop, tap Send, open Photos, pick an album, Select all, choose a
nearby device, and show the transfer completing on the other device. If
Google still refuses, the fallback is the system picker only
(docs/FILE_SELECTION.md), which needs an app change.

*Foreground service types.* Declare both, each with its own video.

`dataSync`, task: **Data transfer** (*Network transfer: upload or
download*):

> When the user starts sending or receiving files, DexDrop runs a
> foreground service with a progress notification (with Pause and Stop
> buttons) so the transfer keeps going when the user switches apps or
> turns off the screen. The service stops when the transfer ends. If it
> were deferred or interrupted, a large transfer the user started would
> stop part-way and have to be resumed by hand.

Video: start sending a large video, go to the home screen, pull down the
notification shade and show the progress notification and its buttons.

`connectedDevice`, task: **Interacting with a connected device**
(*Staying reachable by the user's own nearby devices*):

> DexDrop keeps a connection open to the user's own nearby devices over
> Bluetooth and Wi-Fi so that a transfer the user starts from their
> computer or another phone arrives while DexDrop is closed. It shows a
> persistent notification saying so, with a button that turns it off,
> and it is a setting (Settings › Receive when DexDrop is closed). If it were deferred,
> files the user sends from their other devices would not arrive until
> they reopened the app.

Video: close DexDrop and show its notification; from a computer running
DexDrop, send a file to the phone and show it arriving; then turn the
setting off from the notification.

`ACCESS_FINE_LOCATION` (Android 12L and older only: `maxSdkVersion` 32
in `direct-link.aar`'s manifest) is not a location feature: those
versions require it for Bluetooth scans, Wi-Fi Direct and Wi-Fi Aware.
Data safety stays "no location collected". Play Console still asks for
it under App content › Location permissions:

- *User-facing features*: **Nearby devices** only (not *Search nearby*,
  which is for places near the user, nor *Other*).
- *Precise location reason*:

  > DexDrop does not use the device's location. It sends files directly
  > between the user's own nearby devices over Bluetooth, Wi-Fi Direct
  > and Wi-Fi Aware. The manifest limits ACCESS_FINE_LOCATION to Android
  > 12L and older (android:maxSdkVersion="32"). From Android 13 the app
  > uses NEARBY_WIFI_DEVICES and BLUETOOTH_SCAN instead, both declared
  > with neverForLocation.
  >
  > On Android 12L and older, the system requires ACCESS_FINE_LOCATION,
  > not ACCESS_COARSE_LOCATION, to find nearby devices: Bluetooth LE
  > scans return no results without it (Android 10 and later), and
  > Wi-Fi Direct peer discovery, Wi-Fi Direct groups and Wi-Fi Aware
  > fail without it. Coarse location does not give access to these
  > APIs, so without the precise permission DexDrop could not find the
  > user's other devices on those Android versions, or send to them
  > without a shared Wi-Fi network.
  >
  > The permission is requested with the system's dialog when DexDrop
  > starts looking for nearby devices. It is used only while the app is
  > open, or while its foreground service shows a notification (a
  > transfer, or receiving from the user's own devices when they turned
  > that on). The app does not request background location. It never
  > reads the device's position, and no location data is collected,
  > stored or shared.
  >
  > The location button does not apply. It grants access to the user's
  > position, not to Bluetooth and Wi-Fi Direct scanning, and DexDrop
  > does not request this permission on Android 13 and later.

`QUERY_ALL_PACKAGES` is not used:
Send › Apps lists launcher apps through a `<queries>` intent, which needs
no declaration.

**Store settings:** category **Tools** (App category: *Tools*), tags
*File transfer* and *File sharing* if offered, contact e-mail the
owner's support address (shown publicly), website
`https://dexdrop.vercel.app/`.

## Every release

1. Raise `version` in `app/nsh.json` (semver; it is the `versionName`
   users see). `build` needs no change, because CI's run number is the
   versionCode and only ever grows.
2. Write `deploy/play/store/en-US/release_notes.txt` (500 characters at most) and
   add the release to `docs/RELEASE_NOTES.md`.
3. Commit to `main`, then tag: `git tag v0.2.0 && git push origin v0.2.0`.
   The tag's CI run packages and checks everything. The release job publishes
   the GitHub release, and the `play` job uploads the bundle to
   `PLAY_TRACK`.
4. Upload the native debug symbols: from the run's `dexdrop-android-play`
   artifact, `native-debug-symbols.zip` goes to Play Console › App bundle
   explorer › the version › Downloads › Native debug symbols. Without them,
   crash stacks in Android vitals stay unreadable.
5. Promote: Play Console, or `nsh publish android --from <track> --track
   production [--rollout 0.1]` (above). `nsh publish status android --json`
   shows every track.

Try a bundle on a phone before it goes out:
`bundletool build-apks --bundle DexDrop.aab --output dexdrop.apks --connected-device`,
then `bundletool install-apks --apks dexdrop.apks`.

## When something fails

| Message | Fix |
|---|---|
| `No App Bundle: set the Android keystore secrets` | Set the three keystore secrets; the Android job then makes the bundle. |
| `could not open an edit on Google Play` with HTTP 403 | The service account was not invited to the app in Play Console, or the Play Android Developer API is off in its Cloud project. |
| … HTTP 404 | No app with the package `app.dexdrop` in Play Console yet. |
| `Google Play refused the … release` … draft | The first release has not been rolled out in Play Console yet: set `PLAY_DRAFT=true`. |
| … `version code that has already been used` | The same run uploaded twice. Run CI again; a new run number makes a new versionCode. |
| … signed with the wrong key | The keystore secrets changed after the first upload: use the upload key Play has, or ask Play support to reset it. |
| `Invalid JWT Signature.` | The service account's key was deleted or rotated. Make a new JSON key and replace the secret. |
