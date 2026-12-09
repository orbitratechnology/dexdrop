# Android stores besides Google Play

DexDrop goes to Google Play as an App Bundle (docs/PLAY.md) and to the
other Android stores as an APK. NSH's `nsh publish` uploads only to Google
Play among Android stores, so the others are uploaded by hand in each
store's console. The decisions are in ADR-025.

## Which file for which store

CI's Android job makes three files from one build, with one version code
(the run number), on `main`, on `v*` tags and when *Run workflow* names a
Play track, once the keystore's secrets are set:

| Artifact | File | ABIs | For |
|---|---|---|---|
| `dexdrop-android-play` | `DexDrop.aab` (+ `native-debug-symbols.zip`) | arm64-v8a, armeabi-v7a, x86_64 | Google Play |
| `dexdrop-android-stores` | `DexDrop.apk` | arm64-v8a, armeabi-v7a | Galaxy Store, AppGallery, vivo, Uptodown, other phone stores |
| `dexdrop-android` | `DexDrop.apk` (`DexDrop-android.apk` on Releases) | arm64-v8a, armeabi-v7a, x86_64 | GitHub Releases, Chromebooks with Intel or AMD chips, emulators |

| Store | Upload | Why |
|---|---|---|
| Google Play | the App Bundle | Play requires one for new apps. Play builds an APK per device from it, so a phone downloads one ABI. |
| Samsung Galaxy Store (Seller Portal) | the store APK | It takes an AAB too, but then Samsung manages the signing key and makes one universal APK from it, x86_64 included. The APK keeps DexDrop's own signature and is smaller. |
| Huawei AppGallery (AppGallery Connect) | the store APK | An AAB needs AppGallery's App Signing (Huawei's key) and may be at most 150 MB. AppGallery requires 64-bit code, and the APK has arm64-v8a. DexDrop uses no Google services, so it runs on Huawei phones without them. |
| vivo App Store | the store APK | vivo documents APK uploads only. |
| Uptodown | the store APK | Uptodown lists APK and XAPK as its Android formats, not AAB. |

The store APK leaves out x86_64, which only emulators and some
Chromebooks use: phones are ARM. armeabi-v7a stays for phones that run
32-bit Android (Android Go and older budget phones, common in the
markets these stores serve). The native library is compressed in an APK
and stored uncompressed in a bundle, so each file is its own size; both
are built for size (docs/PACKAGING.md, "Size").

## One signature everywhere

Android installs an update only when the update carries the same
signature as the installed app. Two copies of DexDrop with different
signatures cannot update each other: a user would have to uninstall
first, which deletes the app's identity and its trusted devices. Every
store's APK should therefore carry the same signature as the APKs Google
Play installs.

CI signs every APK and the bundle with `upload.jks` (alias `upload`).
Google Play then signs what phones install with its app signing key,
chosen once, when the first release is created in Play Console:

- **The same key everywhere (chosen).** At the first release, when
  Play Console asks for the app signing key, choose to use your own key
  and export it from the Java keystore. Play Console gives the PEPK
  command and its encryption key. Run that command on `upload.jks`, alias
  `upload`, and upload the encrypted file. The key must be RSA of 2048
  bits or more, which `upload.jks` is. Play then signs with the key CI
  already signs the store APK with, and the other stores need nothing
  more. Play suggests a separate upload key; that step is optional. If
  you skip it, `upload.jks` stays the upload key as well. Keep it as safe
  as the stores' accounts, because it is now the key for every install.
- **Google's own key (Play's default).** Phones installing from Play get
  Google's signature. For the other stores, download each release's
  signed universal APK from Play Console's App bundle explorer, and upload
  that APK instead of CI's. It carries all three ABIs, so it is larger.
  Uploading it is one more manual step per release.

Decide before the first upload to any track, internal testing included.
Once Google's key has signed a release, moving to your own key takes
Play's one-time app signing key upgrade, which is meant for a key that
has to be replaced.

DexDrop's owner chose the same key everywhere on 8 December 2026, before
anything was uploaded.

## Each store, once

The listing text, screenshots and icon in `deploy/play/store/en-US/`
serve every store. The privacy policy is
`https://dexdrop.vercel.app/privacy.html`. It names the developer as
"Orbitra Tech (Pvt) Ltd", which must match each store account's developer
name. The data-safety and content answers in docs/PLAY.md ("App content:
the answers") apply to every store's questionnaire.

1. **Galaxy Store:** Seller Portal (seller.samsungapps.com). Add an
   Android app, upload the store APK, then fill in the listing and
   content rating.
2. **AppGallery:** AppGallery Connect (developer.huawei.com). Create the
   app with package type APK, upload the store APK, then fill in the
   listing and privacy details.
3. **vivo:** the vivo developer platform. Create the app and upload the
   store APK.
4. **Uptodown:** Uptodown's developer console. Claim or create the app,
   then upload the store APK.

## Every release

The same build goes everywhere. Upload the bundle to Play (docs/PLAY.md,
"Every release"). Then upload the `dexdrop-android-stores` APK from the
same CI run to each store; its version code matches the bundle's. Every
store requires a growing version code, and CI's run number always grows.
