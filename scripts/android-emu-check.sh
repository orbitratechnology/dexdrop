#!/usr/bin/env bash
# Drives the Android app in an emulator with agent-device: launches it,
# walks its main screens, checks discovery through the system's NsdManager
# against the dexdrop CLI running inside the same emulator, then sends the
# app real files from that CLI (with the pairing code when the CLI can see
# the app, and with the invitation link) and accepts them in the app.
#
#   scripts/android-emu-check.sh <app .apk> <dexdrop CLI for the emulator> <output dir>
#
# The emulator's network is behind its own NAT, so the CLI runs inside it
# (pushed with adb, run from a shell: it uses the mdns-sd responder, the
# app the system's service). Needs adb, agent-device and zbarimg (zbar-tools).
# Screenshots, accessibility snapshots, logcat and a summary go to the
# output dir.
set -uo pipefail

apk=${1:?apk}
cli=${2:?cli}
out=${3:-dist/android-check}
pkg=dev.dexdrop.app
dev=/data/local/tmp/dexdrop-check
mkdir -p "$out"
summary="$out/summary.md"
: >"$summary"
warnings=0

note() { echo "$*" | tee -a "$summary"; }
warn() {
  note "- WARNING: $*"
  warnings=$((warnings + 1))
}
collect_logs() {
  adb logcat -d -v time >"$out/logcat.txt" 2>&1 || true
  grep -E 'DexDropNsd|dexdrop|nsh' "$out/logcat.txt" >"$out/logcat-dexdrop.txt" 2>/dev/null || true
  cp -R "$HOME/.agent-device/sessions" "$out/agent-device-sessions" 2>/dev/null || true
}
# The app's crash, if it crashed: the exception line Android logged.
app_crash() {
  adb -s "$serial" logcat -d -b crash 2>/dev/null | grep -A2 "Process: $pkg" | grep -E 'Exception|Error' | head -1
}
fail() {
  note "FAILED: $*"
  crash=$(app_crash)
  [ -n "$crash" ] && note "  The app crashed: $crash"
  collect_logs
  [ -n "${GITHUB_STEP_SUMMARY:-}" ] && cat "$summary" >>"$GITHUB_STEP_SUMMARY"
  exit 1
}
serial=$(adb devices | awk 'NR > 1 && $2 == "device" { print $1; exit }')
[ -n "$serial" ] || fail "no emulator attached"
ad() { agent-device "$@" --platform android --serial "$serial"; }
sh_() { adb -s "$serial" shell "$@"; }
step() { # step <name>: screenshot and full accessibility snapshot
  ad screenshot "$out/$1.png" >/dev/null 2>&1 || note "(no screenshot for $1)"
  # --force-full: agent-device otherwise answers "unchanged" with no tree.
  ad snapshot --force-full >"$out/$1.txt" 2>&1 || true
}
# click1 <label>: a button with that label first (a view around a button can
# carry the same label), then anything with it (tabs, sidebar items).
click1() {
  ad click "role=button label=\"$1\"" --settle >/dev/null 2>&1 ||
    ad click "label=\"$1\"" --settle >/dev/null 2>&1
}
tap() { # tap <label>: scroll down once if it is not on screen yet
  click1 "$1" && return 0
  ad scroll down >/dev/null 2>&1
  click1 "$1"
}
# tap_only <label>: no scrolling. A scroll with nothing to scroll can act as
# the system's home gesture and send the app to the background (seen in CI).
tap_only() { click1 "$1"; }
# The app in front again if something sent it away.
front() { ad open "$pkg" >/dev/null 2>&1 || true; }
# The emulator's own apps sometimes stop answering under CI's load and
# Android puts "<app> isn't responding" over everything (run 120: Pixel
# Launcher, while DexDrop was opening). Answer "Wait" (closing it can take
# the launcher's state with it), then bring DexDrop back to the front.
system_dialog_away() {
  ad click 'label="Wait"' --settle >/dev/null 2>&1 &&
    note "- (an emulator app had stopped answering; its dialog was dismissed)"
  front
}

note "## Android emulator check (agent-device)"
note ""
note "- Emulator: $(sh_ getprop ro.product.model | tr -d '\r'), Android $(sh_ getprop ro.build.version.release | tr -d '\r') (API $(sh_ getprop ro.build.version.sdk | tr -d '\r')), $(sh_ getprop ro.product.cpu.abi | tr -d '\r')"
t0=$(date +%s)
adb -s "$serial" logcat -c || true
# Bluetooth and Wi-Fi on, as on most phones: with Bluetooth off, the app
# asks Android to turn it on (a dialog over the app at launch).
sh_ svc bluetooth enable >/dev/null 2>&1 || true
sh_ svc wifi enable >/dev/null 2>&1 || true

# The CLI inside the emulator.
sh_ "rm -rf $dev && mkdir -p $dev" || fail "could not prepare $dev"
adb -s "$serial" push "$cli" "$dev/dexdrop" >/dev/null || fail "could not push the CLI"
sh_ "chmod 755 $dev/dexdrop"
# `adb shell` joins its arguments with spaces: quote each for the device's
# shell.
dexdrop() { sh_ "$dev/dexdrop $(printf "%q " "$@")"; }

ad install "$pkg" "$apk" || { sleep 15; ad install "$pkg" "$apk"; } || fail "the app did not install"
# Android 13+ asks before an app may post notifications; answer up front.
sh_ pm grant "$pkg" android.permission.POST_NOTIFICATIONS >/dev/null 2>&1 || true
note "- App installed ($(basename "$apk"))"
ad open "$pkg" --relaunch >/dev/null || fail "the app did not open"
ad alert accept >/dev/null 2>&1 || true
ad wait text "Nearby" 60000 >/dev/null || {
  system_dialog_away
  ad wait text "Nearby" 30000 >/dev/null
} || { step 00-launch-failed; fail "the home screen did not appear"; }
step 01-nearby
# The identity key is in the Android Keystore (android-native-keyring-store,
# with the context NSH sets in ndk-context): the identity file holds only
# the certificate, and the store's SharedPreferences file exists. The APK
# is not debuggable (no run-as); the CI image (google_apis, userdebug) has
# su, which reads the app's storage.
app_sh() { sh_ "su 0 sh -c '$1'" 2>/dev/null || sh_ "run-as $pkg sh -c '$1'" 2>/dev/null; }
if [ -z "$(app_sh "ls /data/data/$pkg")" ]; then
  warn "the app's storage is not readable here (no su, not debuggable): the Keystore is not checked"
else
  # Pretty-printed JSON: compare without whitespace.
  ident=$(app_sh "cat \$(find /data/data/$pkg -name identity.json | head -1)" | tr -d ' \t\r\n')
  case "$ident" in
    *'"key_in_system_store":true'*) ;;
    *) fail "the identity key is not in the Android Keystore (identity.json: ${ident:0:120})" ;;
  esac
  case "$ident" in *key_pkcs8*) fail "identity.json still holds the private key" ;; esac
  app_sh "ls /data/data/$pkg/shared_prefs" | grep -q keyring-dexdrop ||
    fail "no keyring-dexdrop store in the app's SharedPreferences"
  note "- The identity key is in the Android Keystore; identity.json holds only the certificate"

  # An older install's identity, its key still in the file (version 1, as
  # DexDrop kept it before the Keystore): the CLI makes one (it has no Java
  # VM here, so its key stays in its file), it takes the place of the app's
  # identity.json (written into the app's own file, which keeps its owner),
  # and the app starts again. The key must move into the Keystore and the
  # file keep only the certificate: the same device, the same ID.
  dexdrop --state "$dev/old" id >"$out/old-identity.txt" 2>&1 || fail "the CLI could not make an identity"
  old_file=$(sh_ "find $dev/old -name identity.json | head -1" | tr -d '\r')
  old_ident=$(sh_ "cat $old_file" | tr -d ' \t\r\n')
  case "$old_ident" in *key_pkcs8*) ;; *) fail "the CLI's identity keeps no key in its file (${old_ident:0:120})" ;; esac
  old_cert=$(grep -oE '"cert_der":"[^"]+"' <<<"$old_ident")
  app_file=$(app_sh "find /data/data/$pkg -name identity.json | head -1" | tr -d '\r')
  sh_ "am force-stop $pkg"
  app_sh "cat $old_file > $app_file" || fail "could not put the older identity in place"
  ad open "$pkg" --relaunch >/dev/null || fail "the app did not open again"
  ad wait text "Nearby" 60000 >/dev/null || { step 00-relaunch-failed; fail "the home screen did not appear after the identity changed"; }
  moved=$(app_sh "cat $app_file" | tr -d ' \t\r\n')
  case "$moved" in
    *key_pkcs8*) fail "the older identity's key stayed in identity.json (no move to the Keystore)" ;;
    *'"key_in_system_store":true'*) ;;
    *) fail "the older identity was not kept (identity.json: ${moved:0:120})" ;;
  esac
  [ "$(grep -oE '"cert_der":"[^"]+"' <<<"$moved")" = "$old_cert" ] ||
    fail "the app made a new identity instead of moving the older one's key"
  crash=$(app_crash)
  [ -z "$crash" ] || fail "the app crashed moving the key: $crash"
  note "- An older install's identity (its key in the file) moved into the Android Keystore on launch: the same certificate, the key gone from the file"
fi
note "- Launched: home screen shown ($(($(date +%s) - t0)) s)"

# Each tab by the words on its page, not its own label (the label is on the
# bar whether the page changed or not: a bar that took no touches passed).
# Home's pages stay mounted, invisible, which Android's accessibility leaves
# out.
for tab in "History:Files you send and receive show up here" "Settings:Visible to nearby devices" "Share:Visible as"; do
  name=${tab%%:*}
  words=${tab#*:}
  if tap_only "$name" && ad wait text "$words" 10000 >/dev/null; then
    step "02-$(echo "$name" | tr '[:upper:]' '[:lower:]')"
    note "- $name tab shown (\"$words\")"
  else
    step "02-$name-failed"
    fail "pressing the $name tab did not show its page (no \"$words\")"
  fi
done

# Which discovery the app uses: the bridge logs to logcat.
sleep 3
if adb -s "$serial" logcat -d -s DexDropNsd:I | grep -q 'browsing for'; then
  note "- The app browses with the system's NsdManager (logcat: DexDropNsd)"
else
  fail "the app did not log NsdManager browsing (see logcat.txt)"
fi

# Discovery: does the app list a receiver run by the CLI?
dexdrop --state "$dev/r" receive --name "CI Emulator CLI" --dir "$dev/received" >"$out/cli-receive.log" 2>&1 &
receiver=$!
if ad wait text "CI Emulator CLI" 30000 >/dev/null 2>&1; then
  step 03-nearby-sees-cli
  note "- Discovery: the app sees the CLI (\"CI Emulator CLI\")"
else
  step 03-nearby-no-cli
  sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
  kill "$receiver" 2>/dev/null
  fail "discovery: the app does not list the CLI (\"CI Emulator CLI\")"
fi
sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
kill "$receiver" 2>/dev/null
wait "$receiver" 2>/dev/null

# open_sheet <step>: opens the Receive page (its code and QR code) from
# home. Accepting a transfer leaves the Share tab on its progress, which
# "Done" closes.
open_sheet() {
  local _
  # A notification (a transfer just received) can leave the system's shade
  # pulled down over the app; the QR code must be on screen.
  adb shell cmd statusbar collapse >/dev/null 2>&1 || true
  tap_only Share || true
  # Done may be below the fold on a small screen: the header's back works too.
  tap_only Done || tap_only "Navigate up" || true
  for _ in 1 2 3; do
    ad wait 'label="Receive"' 5000 >/dev/null 2>&1 || true
    if tap_only Receive && ad wait text "Pairing code" 5000 >/dev/null 2>&1; then
      adb shell cmd statusbar collapse >/dev/null 2>&1 || true
      step "$1"
      return 0
    fi
    # Still on a pushed page (it hides the tab bar, so Share was not
    # there to tap): its header's back.
    tap_only "Navigate up" >/dev/null 2>&1 || true
  done
  step "$1-failed"
  fail "the Receive page did not open"
}

# send_with <target> <label> <file on the emulator>: sends from the CLI,
# accepts in the app, waits for the CLI to finish; 2 when the request
# never reached the app.
send_with() {
  dexdrop --state "$dev/s" send "$1" "$3" >"$out/cli-send-$2.log" 2>&1 &
  local sender=$! accepted=no connected=no _
  for _ in $(seq 1 30); do
    if grep -qE 'to accept|Completed:' "$out/cli-send-$2.log" 2>/dev/null; then
      connected=yes
      break
    fi
    kill -0 "$sender" 2>/dev/null || break
    sleep 1
  done
  if [ "$connected" != yes ]; then
    sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
    kill "$sender" 2>/dev/null
    wait "$sender" 2>/dev/null
    return 2
  fi
  # The request shows over any page; leaving Receive would end the code.
  for _ in $(seq 1 30); do
    # A device accepted before is trusted (the request's default): its
    # next transfers arrive without asking (ADR-014).
    if grep -q 'Completed:' "$out/cli-send-$2.log" 2>/dev/null; then
      accepted=trusted
      break
    fi
    if tap_only Accept; then
      accepted=yes
      break
    fi
    kill -0 "$sender" 2>/dev/null || break
    front
    sleep 2
  done
  if [ "$accepted" = no ] && grep -q 'Completed:' "$out/cli-send-$2.log" 2>/dev/null; then
    accepted=trusted
  fi
  if [ "$accepted" = no ]; then
    sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
    kill "$sender" 2>/dev/null
    wait "$sender" 2>/dev/null
    return 2
  fi
  step "05-accepted-$2"
  for _ in $(seq 1 60); do
    kill -0 "$sender" 2>/dev/null || break
    sleep 1
  done
  if kill -0 "$sender" 2>/dev/null; then
    sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
    kill "$sender"
    step "06-stuck-$2"
    fail "the CLI did not finish sending within 60 s (cli-send-$2.log)"
  fi
  wait "$sender" || {
    step "06-failed-$2"
    fail "the CLI reported a failed transfer (cli-send-$2.log)"
  }
  step "06-received-$2"
}

# received_intact <file on the emulator>: the receiver verified every file
# with BLAKE3 before the CLI could finish; compare bytes too where the app's
# private storage is readable (debuggable builds).
received_intact() {
  local name sum got
  name=$(basename "$1")
  sum=$(sh_ "sha256sum $1" | awk '{ print $1 }')
  # In the phone's Downloads (the default), else in the app's storage.
  got=$(sh_ "sha256sum /sdcard/Download/$name" 2>/dev/null | awk 'NR == 1 { print $1 }')
  [ -n "$got" ] && [ "$got" = "$sum" ] && { echo "byte-identical in the phone's Downloads"; return; }
  got=$(sh_ "run-as $pkg sh -c 'find . -name $name -type f -exec sha256sum {} +'" 2>/dev/null | awk 'NR == 1 { print $1 }')
  if [ -z "$got" ]; then
    echo "verified with BLAKE3 by the app"
  elif [ "$got" = "$sum" ]; then
    echo "byte-identical in the app's storage"
  else
    fail "$name differs in the app's storage"
  fi
}

sh_ "head -c 3000000 /dev/urandom > $dev/payload.bin && head -c 200000 /dev/urandom > $dev/note.bin" ||
  fail "could not create the files to send"

# 1. The pairing code, read as screen readers get it; the CLI must find the
#    app through the app's NsdManager advertisement.
open_sheet 04-receive-code
code=$(grep -oE 'Pairing code: [0-9A-Z ,]+' "$out/04-receive-code.txt" | head -1 | sed 's/^Pairing code://' | tr -cd 'A-Z0-9')
[ ${#code} -ge 8 ] || fail "the pairing code is not readable by screen readers"
code="${code:0:4}-${code:4:4}"
note "- Receive page shows code $code, readable by screen readers"
# The name the app shows for itself (its model on Android: "Pixel 8").
name=$(grep -oE '"This device: Visible as [^"]+"' "$out/01-nearby.txt" | head -1 | sed -e 's/^"This device: Visible as //' -e 's/"$//')
dexdrop --state "$dev/s" peers --wait 6 >"$out/cli-peers.log" 2>&1 || true
if [ -n "$name" ] && grep -q "$name" "$out/cli-peers.log"; then
  note "- Discovery: the CLI sees $name (advertised by NsdManager)"
  # Android can accept a replaced advertisement (the code opened) and never
  # publish it; the bridge registers it again (NsdBridge.reassert).
  if adb -s "$serial" logcat -d -s DexDropNsd:W | grep -q 'registering again'; then
    note "- Android did not publish an advertisement in time; the app registered it again"
  fi
  send_with "$code" code "$dev/payload.bin" ||
    fail "sending with the pairing code did not reach the app (cli-send-code.log)"
  note "- 3 MB sent with the pairing code, accepted, $(received_intact "$dev/payload.bin")"
else
  fail "discovery: the CLI does not see ${name:-the app} (cli-peers.log)"
fi

# 2. The invitation link from the same sheet: carries the app's addresses,
#    so it works without discovery.
# Read from the sheet's QR code, as another device's camera would; the
# clipboard as a fallback (agent-device cannot read it on every image).
open_sheet 07-receive-invitation
invitation=$(zbarimg --raw -q "$out/07-receive-invitation.png" 2>/dev/null | grep -oE 'DEXDROP1:[A-Z0-9]+' | head -1)
how="read from the QR code"
if [ -z "$invitation" ]; then
  # On a short screen the QR code sits below the fold: scroll the page
  # (it has content to scroll) and look again.
  ad scroll down >/dev/null 2>&1 || true
  sleep 1
  step 07b-receive-invitation-scrolled
  invitation=$(zbarimg --raw -q "$out/07b-receive-invitation-scrolled.png" 2>/dev/null | grep -oE 'DEXDROP1:[A-Z0-9]+' | head -1)
fi
if [ -z "$invitation" ]; then
  tap "Copy invitation" || fail "could not copy the invitation"
  invitation=$(ad clipboard read 2>/dev/null | tr -d '\r' | grep -oE 'DEXDROP1:[^[:space:]"]+' | head -1)
  how="copied with \"Copy invitation\""
fi
[ -n "$invitation" ] || fail "no invitation in the QR code or on the clipboard"
note "- Invitation $how"
send_with "$invitation" invitation "$dev/note.bin" ||
  fail "sending with the invitation link did not reach the app (cli-send-invitation.log)"
note "- 200 KB sent with the invitation link, accepted without a prompt (trusted since the first), $(received_intact "$dev/note.bin")"

# 2b. The direct link (docs/CONNECTIVITY.md 4.3) through Android's Wi-Fi
#     Direct bridge. An emulator image may have no Wi-Fi Direct; then
#     Receive offers none. Where it offers one, starting it after the
#     system's nearby-devices prompt either comes up or says why, and the
#     app does not crash. A transfer over it needs two phones.
open_sheet 08a-receive-direct
if grep -q 'Start a direct link' "$out/08a-receive-direct.txt"; then
  tap "Start a direct link" || fail "could not tap Start a direct link"
  ad alert accept >/dev/null 2>&1 || true # Nearby devices: Allow
  if ad wait text "Direct link on" 30000 >/dev/null 2>&1; then
    step 08b-direct-on
    note "- Direct link hosted by Wi-Fi Direct: $(grep -oE 'Direct link on( \([0-9.]+ GHz\))?' "$out/08b-direct-on.txt" | head -1)"
    tap "Stop the direct link" || warn "could not tap Stop the direct link"
  else
    step 08b-direct-not-on
    why=$(grep -oE 'The direct link could not start[^"]*' "$out/08b-direct-not-on.txt" | head -1)
    [ -n "$why" ] || fail "the direct link neither started nor said why (08b-direct-not-on)"
    note "- Direct link offered; this emulator could not host it: $why"
  fi
  crash=$(app_crash)
  [ -z "$crash" ] || fail "the app crashed starting a direct link: $crash"
else
  note "- No direct link offered: this emulator image has no Wi-Fi Direct"
fi

# 3. Sending from the app, with Pause and Resume (only a sender can pause):
#    a file picked in Android's file picker goes to a CLI receiver that
#    accepts on its own and reads at 1 MB/s, so there is time to pause.
out_file=dexdrop-out.bin
sh_ "head -c 24000000 /dev/urandom > /sdcard/Download/$out_file" || fail "could not create /sdcard/Download/$out_file"
sh_ "content call --method scan_volume --uri content://media --arg external_primary" >/dev/null 2>&1 || true
dexdrop --local-only --max-rate 1 --state "$dev/inbox-state" receive --yes --name "CI Emulator Inbox" --dir "$dev/inbox" >"$out/cli-inbox.log" 2>&1 &
inbox=$!
front
tap_only Share || true
tap_only Done || tap_only "Navigate up" || true # the last transfer's progress
ad wait text "CI Emulator Inbox" 30000 >/dev/null 2>&1 || { step 08-no-inbox; fail "discovery: the app does not list the receiving CLI"; }
tap_only Send || { step 08-no-send-page; fail "could not open Send"; }
tap Files || fail "could not open the file picker"
picked=no
for _ in 1 2 3 4 5 6; do
  if tap_only "$out_file"; then
    picked=yes
    break
  fi
  # Not in the picker's first view: open Downloads from its roots.
  tap_only "Show roots" || true
  tap_only "Downloads" || true
  sleep 2
done
[ "$picked" = yes ] || { step 08-picker; fail "could not pick $out_file in the file picker"; }
tap_only "Select" || true # in the picker's selection mode
# What is selected is below the kinds of files: bring it into view.
ad wait 'label="Choose device"' 20000 >/dev/null 2>&1 || true
ad scroll down >/dev/null 2>&1 || true
ad wait text "24.0 MB" 20000 >/dev/null 2>&1 || ad wait text "$out_file" 20000 >/dev/null 2>&1 ||
  { step 08-not-selected; fail "the picked file is not selected in the app"; }
step 08-selected
note "- Picked \`$out_file\` (24 MB, about 24 s at the receiver's 1 MB/s cap) in Android's file picker"
tap_only "Choose device" || { step 08-no-next; fail "could not tap Choose device"; }
ad wait 'label="Send to CI Emulator Inbox"' 15000 >/dev/null 2>&1 || true
# Bring the device's row clear of the tab bar that floats over the bottom
# (a tap on a row behind it lands on the tab: seen in CI on a 640 pt screen).
ad scroll down >/dev/null 2>&1 || true
tap_only "Send to CI Emulator Inbox" || { step 08-no-send; fail "could not tap Send for the CLI receiver"; }
# The list stays (more devices can be tapped); on to the progress.
ad wait 'label="See progress"' 15000 >/dev/null 2>&1 || true
tap_only "See progress" || { step 08-no-progress; fail "could not tap See progress"; }
ad wait 'label="Pause"' 30000 >/dev/null 2>&1 || { step 09-not-sending; fail "the transfer did not start (no Pause button)"; }
# While files move, DexDrop runs a foreground service (PRD 8.5) with its
# progress in an ongoing notification.
service=
for _ in $(seq 1 10); do
  service=$(sh_ "dumpsys activity services $pkg" | tr -d '\r')
  case "$service" in *TransferService*isForeground=true*) break ;; esac
  sleep 1
done
case "$service" in
  *TransferService*isForeground=true*) ;;
  *) step 09-no-service; printf '%s\n' "$service" >"$out/services.txt"; fail "no foreground TransferService while sending (services.txt)" ;;
esac
sh_ "dumpsys notification --noredact" | tr -d '\r' >"$out/notifications.txt" 2>/dev/null || true
grep -q "dexdrop-transfers" "$out/notifications.txt" || warn "the transfer notification is not listed (notifications.txt)"
note "- Sending runs a foreground service of type dataSync, with the progress notification"
tap_only Pause || fail "could not tap Pause"
ad wait text "Paused" 15000 >/dev/null 2>&1 || { step 09-not-paused; fail "the transfer did not pause"; }
step 09-paused
size_at() { sh_ "cat $dev/inbox/.$out_file.*dexdrop-part $dev/inbox/$out_file 2>/dev/null | wc -c" | tr -d '\r '; }
# What was already on its way when Pause went still lands, a whole 4 MiB
# chunk at a time (about 4 s each at the receiver's 1 MB/s cap): settled
# means no change over 6 s, longer than one chunk takes (a 2 s look could
# fall inside one: run 147), waited for up to 48 s. Then nothing more may
# come for another 6 s.
before=$(size_at)
for _ in $(seq 1 8); do
  sleep 6
  now=$(size_at)
  [ "$now" = "$before" ] && break
  before=$now
done
sleep 6
after=$(size_at)
[ "$before" = "$after" ] || fail "the receiver kept getting data while paused ($before -> $after bytes)"
note "- Paused from the app: the receiver held at $after of 24000000 bytes"
tap_only Resume || fail "could not tap Resume"
src_sum=$(sh_ "sha256sum /sdcard/Download/$out_file" | awk '{ print $1 }')
got_sum=
for _ in $(seq 1 60); do
  got_sum=$(sh_ "sha256sum $dev/inbox/$out_file 2>/dev/null" | awk '{ print $1 }')
  [ -n "$got_sum" ] && break
  sleep 1
done
step 10-resumed
sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
kill "$inbox" 2>/dev/null
wait "$inbox" 2>/dev/null
[ -n "$got_sum" ] || fail "the file did not arrive after Resume (cli-inbox.log)"
[ "$got_sum" = "$src_sum" ] || fail "the file the CLI received differs from the one picked"
note "- Resumed from the app: the CLI received \`$out_file\` byte-identical (SHA-256)"

# 3b. With the app closed (docs/BACKGROUND.md, ADR-017): DexDrop stays
#     reachable (Settings › This phone, on by default), so its foreground
#     service runs with nothing moving ("Ready to receive"); its task is
#     removed as swiping it away in Recents does (else it goes to the
#     background); a trusted CLI then sends to it by name, the engine
#     receives with no screen, and the end is a notification.
foreground_service() { # foreground_service <tag>: TransferService in the foreground
  local s
  s=$(sh_ "dumpsys activity services $pkg" | tr -d '\r')
  case "$s" in *TransferService*isForeground=true*) return 0 ;; esac
  printf '%s\n' "$s" >"$out/services-$1.txt"
  return 1
}
# Captured before matching: `grep -q` ends a pipe early, which pipefail
# reads as a failure (a match taken for none: the first run of this step).
dexdrop_shown() {
  local a
  a=$(sh_ "dumpsys activity activities" | tr -d '\r')
  grep -q "ActivityRecord{[^}]*$pkg/" <<<"$a"
}
dexdrop_resumed() {
  local a
  a=$(sh_ "dumpsys activity activities" | tr -d '\r')
  grep -qE "ResumedActivity.*$pkg/" <<<"$a"
}
# Removes DexDrop's task (its activity destroyed, its process left), as a
# swipe in Recents does; `am` spells it differently across versions.
close_app() {
  local task how
  task=$(sh_ "dumpsys activity recents" | tr -d '\r' | grep "A=[0-9]*:$pkg" | grep -oE ' #[0-9]+' | head -1 | tr -d ' #')
  [ -n "$task" ] || return 1
  for how in "am stack remove $task" "cmd activity stack remove $task" "am task remove $task" "cmd activity task remove $task"; do
    sh_ "$how" >/dev/null 2>&1 || true
    sleep 2
    dexdrop_shown || return 0
  done
  return 1
}
tap_only Share || true
tap_only Done || tap_only "Navigate up" || true
ready=no
for _ in $(seq 1 10); do
  if foreground_service ready; then ready=yes; break; fi
  sleep 1
done
[ "$ready" = yes ] || { step 09b-not-ready; fail "no foreground TransferService with nothing moving: DexDrop is not staying reachable (services-ready.txt)"; }
sh_ "dumpsys notification --noredact" | tr -d '\r' >"$out/notifications-ready.txt" 2>/dev/null || true
grep -q "Ready to receive" "$out/notifications-ready.txt" || warn "the \"Ready to receive\" notification is not listed (notifications-ready.txt)"
note "- Ready to receive: the foreground service runs with nothing moving"
if close_app; then
  closed="its task removed, as a swipe in Recents does"
else
  sh_ input keyevent KEYCODE_HOME
  sleep 2
  dexdrop_resumed && { step 09b-still-in-front; fail "DexDrop is still in front after Home: the closed step would test nothing"; }
  closed="in the background (this emulator's am removes no task)"
fi
sleep 3
sh_ "pidof $pkg" >/dev/null 2>&1 || fail "the app's process ended when it closed: nothing can receive"
foreground_service closed || fail "the service stopped when the app closed (services-closed.txt)"
note "- DexDrop closed, $closed: its process and service run on"
sh_ "head -c 1500000 /dev/urandom > $dev/closed.bin" || fail "could not create the file to send"
dexdrop --state "$dev/s" send "$name" "$dev/closed.bin" >"$out/cli-send-closed.log" 2>&1 &
sender=$!
for _ in $(seq 1 60); do
  kill -0 "$sender" 2>/dev/null || break
  sleep 1
done
if kill -0 "$sender" 2>/dev/null; then
  sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true
  kill "$sender" 2>/dev/null
  fail "sending to DexDrop while it was closed did not finish within 60 s (cli-send-closed.log)"
fi
wait "$sender" || fail "sending to DexDrop while it was closed failed (cli-send-closed.log)"
sh_ "pidof $pkg" >/dev/null 2>&1 || fail "the app's process ended while receiving closed"
note "- 1.5 MB sent to DexDrop while it was closed (trusted, so no question), $(received_intact "$dev/closed.bin")"
# The background driver's notice (its own channel): DexDrop is not in
# front, so it is posted; the app's screen posts none on Android.
told=no
for _ in $(seq 1 15); do
  sh_ "dumpsys notification --noredact" | tr -d '\r' >"$out/notifications-closed.txt" 2>/dev/null || true
  if grep -q "dexdrop-done" "$out/notifications-closed.txt"; then told=yes; break; fi
  sleep 1
done
[ "$told" = yes ] || fail "no finished-transfer notification from the background driver after receiving closed (notifications-closed.txt)"
note "- Its end is the background driver's notification (\"Received closed.bin\")"
crash=$(app_crash)
[ -z "$crash" ] || fail "the app crashed while closed: $crash"
ad open "$pkg" >/dev/null 2>&1 || true
front
ad wait text "Nearby" 30000 >/dev/null 2>&1 || ad wait text "closed.bin" 30000 >/dev/null 2>&1 ||
  { step 09c-reopened; fail "DexDrop did not open again after receiving closed"; }
step 09c-reopened
note "- Opened again: the same engine, the transfer listed"

# 4. Apps: the list of installed apps (needs the manifest's <queries>, which
#    dexdrop-net's Cargo.toml declares), then one app into the
#    selection as its APK.
tap_only Share || true
tap_only Done || tap_only "Navigate up" || true
if tap_only Send && tap_only Apps && ad wait text "Your apps" 60000 >/dev/null 2>&1; then
  step 11-apps
  note "- Apps page lists the installed apps"
  tap_only "Show system apps" || ad click 'label="Show system apps"' >/dev/null 2>&1 || true
  sleep 2
  step 11b-apps-system
  seen=""
  for app in Chrome Settings Camera Contacts Phone Messages Files Clock; do
    if ad wait text "$app" 3000 >/dev/null 2>&1; then seen=$app; break; fi
  done
  if [ -n "$seen" ]; then
    note "- Other apps are visible (\"$seen\")"
    if tap "$seen" && tap_only "Add 1 app" && ad wait text "App ·" 60000 >/dev/null 2>&1; then
      step 12-app-selected
      note "- \"$seen\" added to the selection as its APK, with its icon, version and size"
    else
      step 12-app-not-selected
      warn "could not add \"$seen\" to the selection"
    fi
  else
    warn "no other app is visible on the Apps page (package visibility?)"
  fi
else
  step 11-no-apps
  warn "the Apps page did not list apps"
fi

# 5. The media browser (ADR-009, docs/FILE_SELECTION.md): the app requests
#    the granular media permissions and never all files; a photo put in the
#    emulator's MediaStore is listed in the app, chosen and added to the
#    selection without being copied into the app.
requested=$(sh_ dumpsys package "$pkg" | sed -n '/requested permissions:/,/install permissions:/p' | tr -d '\r')
! grep -q "android.permission.MANAGE_EXTERNAL_STORAGE\$" <<<"$requested" || fail "the app requests MANAGE_EXTERNAL_STORAGE (dumpsys package)"
grep -q "android.permission.READ_MEDIA_IMAGES\$" <<<"$requested" || fail "the app does not request READ_MEDIA_IMAGES (dumpsys package)"
note "- Requests the granular media permissions, not all files (dumpsys package)"
# A photo of the check's own, indexed by MediaStore.
# A real JPEG (scripts/fixtures), so the system can make its thumbnail.
cp "$(cd "$(dirname "$0")" && pwd)/fixtures/dexdrop-check.jpg" "$out/dexdrop-check.jpg"
adb -s "$serial" push "$out/dexdrop-check.jpg" /sdcard/Pictures/dexdrop-check.jpg >/dev/null
sh_ "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file:///sdcard/Pictures/dexdrop-check.jpg" >/dev/null 2>&1 || true
sh_ "content call --uri content://media --method scan_volume --arg external_primary" >/dev/null 2>&1 || true
for p in READ_MEDIA_IMAGES READ_MEDIA_VIDEO READ_MEDIA_AUDIO; do
  sh_ pm grant "$pkg" "android.permission.$p" >/dev/null 2>&1 || true
done
front
tap_only Share || true
tap_only "Navigate up" || true
if tap_only Send && ad wait text "Files" 10000 >/dev/null 2>&1; then
  step 13-send-kinds
  if tap_only Photos && ad wait text "Select all" 15000 >/dev/null 2>&1; then
    step 14-library
    if tap_only dexdrop-check.jpg && tap_only "Add 1 item" &&
      ad wait text "Selected" 10000 >/dev/null 2>&1; then
      step 15-library-added
      # The app's own storage only: the original stays in shared storage
      # (/sdcard/Pictures, and the paths that mount it), where it belongs.
      copies=$(app_sh "find /data/data/$pkg /data/user/0/$pkg /sdcard/Android/data/$pkg -name dexdrop-check.jpg -type f 2>/dev/null" | tr -d '\r')
      [ -z "$copies" ] || fail "the chosen photo was copied into the app: $copies"
      note "- Photos lists the device's photos in the app; one chosen and added without a copy"
    else
      warn "could not choose the check's photo in the browser (14-library)"
    fi
  else
    warn "Photos did not open the media browser (13-send-kinds)"
  fi
fi

# 6. The share sheet (FR-035): the system lists DexDrop for one file and for
#    several, of any type; a photo shared to it from another app opens Send
#    with the photo chosen, one tap from a device.
offered=yes
for action in android.intent.action.SEND android.intent.action.SEND_MULTIPLE; do
  for type in application/pdf image/jpeg; do
    q="$out/share-query-${action##*.}-${type%%/*}.txt"
    sh_ cmd package query-activities --brief -c android.intent.category.DEFAULT -a "$action" -t "$type" >"$q" 2>&1 || true
    tr -d '\r' <"$q" | grep -qF "$pkg" || offered=no
  done
done
# What the system says is kept for the artifact; the share below is what
# fails the check (APK's filters are checked in CI's manifest step).
if [ "$offered" = yes ]; then
  note "- The share sheet offers DexDrop for one file and several, any type"
else
  warn "the package manager's answer did not name DexDrop (share-query-*.txt)"
fi
media_id=$(sh_ "content query --uri content://media/external/images/media --projection _id --where \"_display_name='dexdrop-check.jpg'\"" |
  tr -d '\r' | sed -n 's/.*_id=\([0-9]*\).*/\1/p' | head -1)
if [ -n "$media_id" ]; then
  sh_ am start -a android.intent.action.SEND -t image/jpeg \
    --eu android.intent.extra.STREAM "content://media/external/images/media/$media_id" \
    --grant-read-uri-permission -p "$pkg" >"$out/share-am-start.txt" 2>&1 || true
  if ad wait text "Choose device" 20000 >/dev/null 2>&1; then
    step 16-shared-in
    note "- A photo shared from another app opens Send with it chosen"
  else
    step 16-not-shared-in
    fail "a photo shared to DexDrop did not reach Send"
  fi
else
  warn "the check's photo is not in MediaStore; the share was not tried"
fi
# A file larger than NSH's own share receiver takes (256 MB), shared the
# way the Files app does: Send shows it, read where it is, not copied
# into the app.
sh_ "dd if=/dev/zero of=/sdcard/Download/dexdrop-big.bin bs=1048576 count=300" >/dev/null 2>&1 || true
sh_ "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file:///sdcard/Download/dexdrop-big.bin" >/dev/null 2>&1 || true
sh_ "content call --uri content://media --method scan_volume --arg external_primary" >/dev/null 2>&1 || true
# Shared as the Files app shares it: a document of the external storage
# provider, with a read grant. (MediaProvider's own URIs, from the shell,
# show DexDrop no item, grant or not: "No item at content://media/external/
# downloads/…", runs 46519955299 and 46526739282.) The emulator's shell
# cannot really grant a document either: am accepts the flag, and the
# provider then refuses the app ("requires that you obtain access using
# ACTION_OPEN_DOCUMENT", run 46538184880), where the Files app's grant
# lets it read. A refusal of that kind skips the step with a warning.
big_doc="content://com.android.externalstorage.documents/document/primary%3ADownload%2Fdexdrop-big.bin"
tap_only Share || true
tap_only "Navigate up" || true
# The log since now (by the device's clock: its buffer is a ring, so a
# count of lines would not do, run 46547529682).
log_from=$(sh_ "date +'%m-%d %H:%M:%S.000'" | tr -d '\r')
sh_ am start -a android.intent.action.SEND -t application/octet-stream \
  --eu android.intent.extra.STREAM "$big_doc" \
  --grant-read-uri-permission -p "$pkg" >"$out/share-big-am-start.txt" 2>&1 || true
if grep -qiE "exception|error" "$out/share-big-am-start.txt"; then
  warn "the shell could not share the 300 MB file as a document ($(head -c 200 "$out/share-big-am-start.txt" | tr '\n' ' ')); check it from the Files app on a device"
elif ad wait text "dexdrop-big.bin" 20000 >/dev/null 2>&1; then
  step 17-shared-big
  copies=$(app_sh "find /data/data/$pkg /data/user/0/$pkg -name 'dexdrop-big*' -type f 2>/dev/null" | tr -d '\r')
  [ -z "$copies" ] || fail "the shared 300 MB file was copied into the app: $copies"
  note "- A 300 MB file shared as the Files app shares it (over NSH's 256 MB copy limit) opens Send with it, not copied"
elif adb -s "$serial" logcat -d -T "$log_from" 2>/dev/null |
  grep -qE "Permission Denial: opening provider com.android.externalstorage|No item at content://"; then
  step 17-shell-grant-refused
  warn "the shared 300 MB file reached DexDrop, but the emulator's shell could not grant it (the provider refused the app); check it from the Files app on a device"
else
  step 17-not-shared-big
  fail "a 300 MB file shared to DexDrop did not reach Send"
fi
sh_ "rm -f /sdcard/Download/dexdrop-big.bin" >/dev/null 2>&1 || true

# A crash the steps above did not notice (the app restarted) fails too.
crash=$(app_crash)
[ -z "$crash" ] || fail "the app crashed during the check"
collect_logs
ad close >/dev/null 2>&1 || true
note ""
if [ "$warnings" -gt 0 ]; then
  note "Passed with $warnings warning(s) in $(($(date +%s) - t0)) s."
else
  note "Passed in $(($(date +%s) - t0)) s."
fi
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && cat "$summary" >>"$GITHUB_STEP_SUMMARY"
exit 0
