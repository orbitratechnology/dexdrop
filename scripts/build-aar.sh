#!/usr/bin/env bash
# Builds a crate's Android library: crates/dexdrop-<name>/android/<name>.aar,
# which that crate's Cargo.toml lists ([package.metadata.nsh.android]
# libraries). `nfc` (docs/NFC.md) and `scan` (docs/SCANNING.md). It carries
#
# - classes.jar: the crate's Java (android/src), which `nsh package` turns
#   into dex;
# - res/ and R.txt, when the crate has resources (nfc: the card's
#   application ID), which NSH merges into the package (it stops without
#   R.txt);
# - AndroidManifest.xml: permissions, features and components, which join
#   the app's manifest (https://nsh.dev/docs/packaging.md#java-code).
#
# aapt2 links the resources and manifest once against the platform, which
# checks them and writes R.txt. Run after changing anything under the
# crate's android/ and commit the result.
#
#   ANDROID_HOME=/opt/android-sdk scripts/build-aar.sh nfc
#   ANDROID_HOME=/opt/android-sdk scripts/build-aar.sh scan
set -euo pipefail
name=${1:?usage: scripts/build-aar.sh nfc|scan}
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/opt/android-sdk}}
platform=$(ls -d "$sdk"/platforms/android-* | sort -V | tail -1)
tools=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
here=$(cd "$(dirname "$0")/.." && pwd)
src="$here/crates/dexdrop-$name/android"
[ -f "$src/AndroidManifest.xml" ] || { echo "no $src/AndroidManifest.xml" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

javac --release 8 -Xlint:-options -cp "$platform/android.jar" -d "$work/classes" \
  $(find "$src/src" -name '*.java')
# d8 only checks the classes here; NSH dexes the jar when it packages.
"$tools/d8" --release --min-api 26 --lib "$platform/android.jar" --output "$work" \
  $(find "$work/classes" -name '*.class')

link=()
if [ -d "$src/res" ]; then
  "$tools/aapt2" compile --dir "$src/res" -o "$work/res.zip"
  link=("$work/res.zip")
fi
"$tools/aapt2" link -I "$platform/android.jar" --manifest "$src/AndroidManifest.xml" \
  --min-sdk-version 26 --target-sdk-version 35 --non-final-ids \
  --output-text-symbols "$work/R.txt" -o "$work/check.apk" "${link[@]}"

mkdir -p "$work/aar"
(cd "$work/classes" && find . -name '*.class' | sort | zip -q -X -D "$work/aar/classes.jar" -@)
cp "$src/AndroidManifest.xml" "$work/aar/"
if [ -d "$src/res" ]; then
  cp "$work/R.txt" "$work/aar/"
  cp -R "$src/res" "$work/aar/res"
fi
rm -f "$src/$name.aar"
(cd "$work/aar" && find . -type f | sort | zip -q -X -D "$src/$name.aar" -@)
echo "wrote $src/$name.aar ($(wc -c <"$src/$name.aar") bytes)"
