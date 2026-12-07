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

1. **Decide the package name.** `dev.dexdrop.app` (`app/nsh.json` `id`) is
   permanent on Google Play once a bundle is uploaded, and it is also where
   the app keeps its data. Keep it, or change it now (docs/PACKAGING.md says what
   follows the id) before anything is uploaded.
2. **Create the app** in Play Console › Create app: name *DexDrop*,
   default language English (United States), *App*, *Free*. Accept the
   declarations.
3. **Make the upload key** on your own computer and back it up. It is the key
   every bundle is signed with, and with Play App Signing (the default)
   Google signs what phones install with its own key:

   ```sh
   keytool -genkeypair -v -keystore upload.jks -alias upload -keyalg RSA -keysize 2048 -validity 10000
   ```

   Set `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEY_ALIAS` and
   `NSH_KEYSTORE_PASSWORD` (above). The next CI run on `main` signs the APK
   with it and makes the App Bundle. Keep `upload.jks` and its password in a
   password manager. If they are lost, Play Console support can reset the
   upload key, but the APKs on GitHub Releases would then change
   signature, so users would have to uninstall before an update.
4. **Make the service account:**
   - In Google Cloud Console, create a project (or pick one) and enable the
     **Google Play Android Developer API**.
   - Under IAM › Service accounts, create one with no roles, then add a JSON key.
   - In Play Console › Users and permissions › Invite new users, enter the
     service account's e-mail. Under *App permissions*, add DexDrop with
     *Release apps to testing tracks*, plus *Release to production…* if
     CI may release to production, and *Manage store presence* for
     `PLAY_LISTING`.
   - Store the JSON key as `PLAY_SERVICE_ACCOUNT_JSON`.
5. **Upload the first bundle as a draft.** Set the variable
   `PLAY_DRAFT=true`. Then go to Actions › CI › Run workflow, choose
   *platforms* `android`, *checks* on, and *play* `internal`. The job prints
   `nsh publish doctor android` and the version code it uploaded. In Play
   Console › Testing › Internal testing, add testers (an e-mail list) and
   roll out the draft. Then delete `PLAY_DRAFT`: from now on CI releases
   directly.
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
   made after 13 November 2023. Google then grants production access only after a closed
   test with at least 12 testers opted in for 14 days in a row. Set
   `PLAY_TRACK=alpha` and push a tag (or *Run workflow* with *play*
   `alpha`), invite the testers through a Google Group or e-mail list, then
   apply for production in the Dashboard. Organization accounts skip this.
9. **Production.** Promote what testers had, without building again:

   ```sh
   export NSH_PLAY_CREDENTIALS=~/secure/play.json
   cd app
   nsh publish android --from alpha --track production --rollout 0.2
   nsh publish android --from alpha --track production   # finish the rollout
   ```

   Or use *Run workflow* with *play* `production`, or Play Console's *Promote
   release*. Releases to closed, open and production tracks are reviewed
   by Google first; the first review can take several days.

## App content: the answers

The data practices are what DexDrop does (docs/SECURITY.md, the privacy
policy). Check them again whenever a feature changes what leaves the device.

**Privacy policy:** `https://dexdrop.vercel.app/privacy.html`. It is live once the web
deploy has run on `main`. Fill in the developer's name and contact
e-mail there if they differ from what it says ("Orbitra Technology", the
listing's contact address).

**Ads:** No.

**App access:** All functionality is available without special access
(no sign-in). Add a note for the reviewer: *"DexDrop transfers files
between two devices running DexDrop. To try it, install DexDrop on a second
device (Android, or https://dexdrop.vercel.app in a browser), open Receive
on one and Send on the other, or pair with the 8-character code shown under
Receive."*

**Content rating** (IARC questionnaire): category *Utility, Productivity,
Communication or Other*. Answer no to violence, sexuality, language,
controlled substances, gambling and the rest. To *"Does the app allow
users to interact or exchange content with other users?"*, answer **Yes**: users
send files to devices they choose, and every transfer needs the receiver's
consent. To sharing location: **No**. Expect *Everyone* / PEGI 3 with an
"Users interact" notice.

**Target audience and content:** 13 and over (or 18 and over). DexDrop is not
designed for children, and choosing an age group under 13 brings in the
Families policy. *Could the app unintentionally appeal to children?* No.

**Data safety:**

| Question | Answer | Why |
|---|---|---|
| Does your app collect or share any of the required user data types? | **No** | Nothing goes to the developer or to third parties. Files, names and clipboard text go only from the user's device to devices the user chose, end to end encrypted, which Play counts as neither collection nor sharing (*user-initiated transfers*; *end-to-end encrypted* data that no third party can read). The exception is *A browser on this network* (ADR-029): files the user chose go over plain HTTP on the local network, straight to a browser the user let in, never to the developer or a third party. The owner should confirm the *user-initiated transfer* reading covers it before answering. |
| Is all of the user data collected by your app encrypted in transit? | Yes (if Play asks despite *No* above), except a browser on the network | TLS 1.3 between devices; the relay sees only ciphertext. Sharing with a browser on the local network is plain HTTP (the privacy policy says so); if Play asks this question, that sharing is not encrypted in transit. |
| Do you provide a way for users to request that their data is deleted? | Not applicable: no data is collected. Uninstalling removes everything on the device. | |

The judgement call is the **relay and address lookup**. When sending over
the internet, n0's servers (a third party) see the device's IP address and
public key so they can forward encrypted packets. Play's data types have no
"IP address" entry, and data processed only to route a connection, not kept,
is *ephemeral processing*, which Play does not count as collection. If you
would rather declare it, declare *Device or other IDs*: shared with a
service provider for app functionality, not optional, not kept. Running the
project's own relay (docs/STATUS.md, What's next 7) removes the third
party.

**Permission declarations** (Play Console asks while reviewing the first
release that uses each one):

| Permission | Declaration |
|---|---|
| `REQUEST_INSTALL_PACKAGES` | *Core functionality: file sharing, transfer or management.* Users receive APKs from their own devices (Send › Apps), and DexDrop hands a received APK to the system's installer only when the user opens it. Play permits this use for file-transfer apps. |
| `READ_MEDIA_IMAGES`, `READ_MEDIA_VIDEO` (photo and video permissions) | *Core functionality*: DexDrop is a file-transfer app whose main screen browses the device's photos and videos so the user can send them in place, many at a time, at full quality and without copies (ADR-009). The system photo picker cannot list the whole library to choose many items quickly, and it copies files. This is the declaration the policy is strictest about. Explain the in-app browser and attach a short video of choosing and sending a whole album. If Google refuses, the fallback is the system picker only (`docs/FILE_SELECTION.md`), which needs an app change. |
| Foreground service: `dataSync` | A user-started file transfer that keeps going when the user leaves the app, with a progress notification and its Pause and Stop buttons. Attach a video: start a large transfer, leave the app, show the notification. |
| Foreground service: `connectedDevice` | Staying reachable by the user's own nearby devices (Bluetooth, Wi-Fi) while DexDrop is closed, so a transfer they start from a computer arrives. It is a setting, on by default, with a notification saying so and a button that turns it off. Attach a video. |
| `ACCESS_FINE_LOCATION` (Android 12 and older only) | Not a location feature: required by those Android versions for Wi-Fi Direct and Bluetooth scanning. No background location, so no declaration form; the Data safety answer stays "no location collected". |

`QUERY_ALL_PACKAGES` is not used: Send › Apps lists launcher apps through
a `<queries>` intent, which needs no declaration.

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
| … HTTP 404 | No app with the package `dev.dexdrop.app` in Play Console yet. |
| `Google Play refused the … release` … draft | The first release has not been rolled out in Play Console yet: set `PLAY_DRAFT=true`. |
| … `version code that has already been used` | The same run uploaded twice. Run CI again; a new run number makes a new versionCode. |
| … signed with the wrong key | The keystore secrets changed after the first upload: use the upload key Play has, or ask Play support to reset it. |
| `Invalid JWT Signature.` | The service account's key was deleted or rotated. Make a new JSON key and replace the secret. |
