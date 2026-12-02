#!/usr/bin/env bash
# Builds dexdrop-nfc's Android library (docs/NFC.md):
# crates/dexdrop-nfc/android/nfc.aar, which dexdrop-nfc's Cargo.toml lists
# ([package.metadata.nsh.android] libraries). It carries
#
# - classes.jar: the bridge and the card's service (android/src), which
#   `nsh package` turns into dex;
# - res/ and R.txt: the service's application ID (res/xml) and description,
#   which NSH merges into the package (it stops without R.txt);
# - AndroidManifest.xml: the NFC permission, the optional NFC features and
#   the service, which join the app's manifest
#   (https://nsh.dev/docs/packaging.md#java-code).
#
# aapt2 links the resources and manifest once against the platform, which
# checks them and writes R.txt. Run after changing anything under
# crates/dexdrop-nfc/android and commit the result.
#
#   ANDROID_HOME=/opt/android-sdk scripts/build-nfc-aar.sh
set -euo pipefail
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/opt/android-sdk}}
platform=$(ls -d "$sdk"/platforms/android-* | sort -V | tail -1)
tools=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
here=$(cd "$(dirname "$0")/.." && pwd)
src="$here/crates/dexdrop-nfc/android"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

javac --release 8 -Xlint:-options -cp "$platform/android.jar" -d "$work/classes" \
  $(find "$src/src" -name '*.java')
# d8 only checks the classes here; NSH dexes the jar when it packages.
"$tools/d8" --release --min-api 26 --lib "$platform/android.jar" --output "$work" \
  $(find "$work/classes" -name '*.class')

"$tools/aapt2" compile --dir "$src/res" -o "$work/res.zip"
"$tools/aapt2" link -I "$platform/android.jar" --manifest "$src/AndroidManifest.xml" \
  --min-sdk-version 26 --target-sdk-version 35 --non-final-ids \
  --output-text-symbols "$work/R.txt" -o "$work/check.apk" "$work/res.zip"

mkdir -p "$work/aar"
(cd "$work/classes" && find . -name '*.class' | sort | zip -q -X -D "$work/aar/classes.jar" -@)
cp "$src/AndroidManifest.xml" "$work/R.txt" "$work/aar/"
cp -R "$src/res" "$work/aar/res"
rm -f "$src/nfc.aar"
(cd "$work/aar" && find . -type f | sort | zip -q -X -D "$src/nfc.aar" -@)
echo "wrote $src/nfc.aar ($(wc -c <"$src/nfc.aar") bytes)"
