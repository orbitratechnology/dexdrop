#!/usr/bin/env bash
# Records the videos Google Play's permission declarations ask for
# (docs/PLAY.md, "Permission declarations"), on an emulator, with the
# dexdrop CLI inside it as the user's other device ("My laptop"), driven by
# agent-device as scripts/android-emu-check.sh drives the check:
#
#   play-photos.mp4          READ_MEDIA_IMAGES / READ_MEDIA_VIDEO: Send ›
#                            Photos, Select all, sent to the laptop.
#   play-data-sync.mp4       FOREGROUND_SERVICE_DATA_SYNC: a large file sent,
#                            the app left, the transfer's notification.
#   play-connected-device.mp4  FOREGROUND_SERVICE_CONNECTED_DEVICE: the
#                            setting, the app closed, "Ready to receive",
#                            a file from the laptop arriving.
#
# and, not for Play, the transfer page's shared transition (ADR-010: the
# percentage gives way to the result in place):
#
#   transfer-result.mp4      24 MB sent to the laptop, its page until Sent.
#   transfer-result-slow.mp4 the same with Android's animations 5× slower.
#
#   scripts/play-videos.sh <app .apk> <dexdrop CLI for the emulator> <output dir> [only]
#
# `only`: `transition` records the last two alone; empty, all of them.
#
# Each video is recorded with Android's screenrecord. Needs adb,
# agent-device, zbarimg and ImageMagick (the album's photos).
set -uo pipefail

apk=${1:?apk}
cli=${2:?cli}
out=${3:-dist/play-videos}
only=${4:-}
pkg=app.dexdrop
dev=/data/local/tmp/dexdrop-videos
mkdir -p "$out"
summary="$out/summary.md"
: >"$summary"

note() { echo "$*" | tee -a "$summary"; }
fail() {
  note "FAILED: $*"
  adb logcat -d -v time >"$out/logcat.txt" 2>&1 || true
  stop_recording >/dev/null 2>&1 || true
  [ -n "${GITHUB_STEP_SUMMARY:-}" ] && cat "$summary" >>"$GITHUB_STEP_SUMMARY"
  exit 1
}
serial=$(adb devices | awk 'NR > 1 && $2 == "device" { print $1; exit }')
[ -n "$serial" ] || fail "no emulator attached"
ad() { agent-device "$@" --platform android --serial "$serial"; }
sh_() { adb -s "$serial" shell "$@"; }
step() {
  ad screenshot "$out/$1.png" >/dev/null 2>&1 || true
  ad snapshot --force-full >"$out/$1.txt" 2>&1 || true
}
click1() {
  ad click "role=button label=\"$1\"" --settle >/dev/null 2>&1 ||
    ad click "label=\"$1\"" --settle >/dev/null 2>&1
}
tap() { click1 "$1" && return 0; ad scroll down >/dev/null 2>&1; click1 "$1"; }
tap_only() { click1 "$1"; }
front() { ad open "$pkg" >/dev/null 2>&1 || true; }
# The emulator's own apps sometimes stop answering under CI's load ("Pixel
# Launcher isn't responding", as in scripts/android-emu-check.sh): Wait,
# then DexDrop in front again. A system permission prompt left: Allow.
clear_dialogs() {
  local _
  for _ in 1 2 3; do
    if click1 Wait || click1 Allow; then sleep 2; front; else return 0; fi
  done
  # Still not answering after three Waits (runs 49007865808, 49008906732):
  # Back dismisses the dialog as Wait does.
  if ad snapshot 2>/dev/null | grep -q "isn't responding"; then
    sh_ input keyevent KEYCODE_BACK
    sleep 2
    front
  fi
  return 0
}
dexdrop() { sh_ "$dev/dexdrop $(printf "%q " "$@")"; }
stop_cli() { sh_ "pkill -f '$dev/dexdrop'" >/dev/null 2>&1 || true; }
home_page() { # back to Home from wherever the app is
  front
  clear_dialogs
  sh_ cmd statusbar collapse >/dev/null 2>&1 || true
  tap_only Share || true
  tap_only Done || tap_only "Navigate up" || true
}

# Recording: one screenrecord at a time, stopped with SIGINT so the file
# is finished, then pulled.
recording=
start_recording() {
  clear_dialogs
  recording=$1
  # Outside shared storage, so the file picker's Recent does not list it.
  sh_ "rm -f $dev/$recording.mp4"
  adb -s "$serial" shell screenrecord --bit-rate 6000000 --time-limit 170 "$dev/$recording.mp4" >/dev/null 2>&1 &
  recorder=$!
  sleep 2
}
stop_recording() {
  [ -n "$recording" ] || return 0
  sleep 2
  sh_ "pkill -INT screenrecord" >/dev/null 2>&1 || true
  wait "$recorder" 2>/dev/null || true
  sleep 2
  adb -s "$serial" pull "$dev/$recording.mp4" "$out/$recording.mp4" >/dev/null ||
    note "- (could not pull $recording.mp4)"
  [ -s "$out/$recording.mp4" ] && note "- Recorded $recording.mp4 ($(du -h "$out/$recording.mp4" | cut -f1))"
  recording=
}

note "## Videos for Google Play's declarations"
note ""
note "- Emulator: $(sh_ getprop ro.product.model | tr -d '\r'), Android $(sh_ getprop ro.build.version.release | tr -d '\r')"
# No "… isn't responding" or crash dialogs over the recordings: the
# emulator's launcher stops answering under CI's load (runs 49007865808,
# 49008906732), which is not the app's to show.
sh_ settings put global hide_error_dialogs 1 >/dev/null 2>&1 || true
sh_ svc bluetooth enable >/dev/null 2>&1 || true
sh_ svc wifi enable >/dev/null 2>&1 || true
# A clean status bar: a fixed time, full battery and signal, no
# notification icons of the emulator's own.
sh_ settings put global sysui_demo_allowed 1 >/dev/null 2>&1 || true
demo() { sh_ am broadcast -a com.android.systemui.demo -e command "$@" >/dev/null 2>&1 || true; }
demo enter
demo clock -e hhmm 1024
demo battery -e level 100 -e plugged false
demo network -e wifi show -e level 4 -e mobile show -e level 4
demo notifications -e visible false

sh_ "rm -rf $dev && mkdir -p $dev" || fail "could not prepare $dev"
adb -s "$serial" push "$cli" "$dev/dexdrop" >/dev/null || fail "could not push the CLI"
sh_ "chmod 755 $dev/dexdrop"

ad install "$pkg" "$apk" || { sleep 15; ad install "$pkg" "$apk"; } || fail "the app did not install"
for p in POST_NOTIFICATIONS READ_MEDIA_IMAGES READ_MEDIA_VIDEO READ_MEDIA_AUDIO \
  BLUETOOTH_SCAN BLUETOOTH_ADVERTISE BLUETOOTH_CONNECT NEARBY_WIFI_DEVICES; do
  sh_ pm grant "$pkg" "android.permission.$p" >/dev/null 2>&1 || true
done

# An album of photos to send: varied pictures, in DCIM/Holiday.
sh_ "mkdir -p /sdcard/DCIM/Holiday"
for i in $(seq -w 1 12); do
  convert -size 1200x900 "plasma:fractal" -blur 0x2 "$out/IMG_20261208_$i.jpg" 2>/dev/null ||
    fail "ImageMagick could not make the album's photos"
  adb -s "$serial" push "$out/IMG_20261208_$i.jpg" "/sdcard/DCIM/Holiday/IMG_20261208_$i.jpg" >/dev/null
  rm -f "$out/IMG_20261208_$i.jpg"
done
sh_ "content call --uri content://media --method scan_volume --arg external_primary" >/dev/null 2>&1 || true

ad open "$pkg" --relaunch >/dev/null || fail "the app did not open"
ad alert accept >/dev/null 2>&1 || true
home=no
for _ in 1 2 3 4; do
  if ad wait text "Nearby" 20000 >/dev/null; then home=yes; break; fi
  clear_dialogs
done
[ "$home" = yes ] || { step launch-failed; fail "the home screen did not appear"; }
# A system prompt the grants above did not cover (Android's "Nearby
# devices" asks once per group): allowed, as the user would.
# A phone's name rather than the emulator's model ("sdk gphone64 x86
# 64"): set in the app's settings, as Settings' pencil would, with the
# app stopped (the image's su reads and writes the app's storage).
settings=$(sh_ "su 0 sh -c 'find /data/data/$pkg -name settings.json'" 2>/dev/null | tr -d '\r' | head -1)
if [ -n "$settings" ]; then
  sh_ "am force-stop $pkg"
  printf '%s\n' "sed -i -E 's/(\"device_name\": *)\"[^\"]*\"/\\1\"Pixel 6\"/' $settings" >"$out/rename.sh"
  adb -s "$serial" push "$out/rename.sh" "$dev/rename.sh" >/dev/null
  sh_ "su 0 sh $dev/rename.sh"
  rm -f "$out/rename.sh"
  ad open "$pkg" --relaunch >/dev/null || fail "the app did not open again"
  home=no
  for _ in 1 2 3 4 5 6; do
    if ad wait text "Nearby" 20000 >/dev/null; then home=yes; break; fi
    clear_dialogs
  done
  [ "$home" = yes ] || { step relaunch-failed; fail "Home did not appear after renaming"; }
fi
name=
for _ in 1 2 3 4 5; do
  sleep 3
  clear_dialogs
  step 01-nearby
  name=$(grep -oE '"This device: Visible as [^"]+"' "$out/01-nearby.txt" | head -1 | sed -e 's/^"This device: Visible as //' -e 's/"$//')
  [ -n "$name" ] && break
done
[ -n "$name" ] || fail "the app's name is not on Home (01-nearby.txt)"

# The laptop paired once, as a user would before (not recorded): it sends
# with the Receive page's code and the app accepts; accepted devices are
# trusted (ADR-014), so later files from it arrive without asking.
tap_only Receive || fail "could not open Receive"
ad wait text "Pairing code" 15000 >/dev/null || { step pairing-failed; fail "the Receive page did not open"; }
step 02-receive
code=$(grep -oE 'Pairing code: [0-9A-Z ,]+' "$out/02-receive.txt" | head -1 | sed 's/^Pairing code://' | tr -cd 'A-Z0-9')
[ ${#code} -ge 8 ] || fail "no pairing code on the Receive page"
# The laptop's name is kept in its state the first time it runs.
dexdrop --state "$dev/laptop" receive --name "My laptop" --dir "$dev/inbox" >"$out/cli-name.log" 2>&1 &
first=$!
sleep 5
stop_cli
kill "$first" 2>/dev/null
wait "$first" 2>/dev/null
sh_ "head -c 100000 /dev/urandom > '$dev/Hello.txt'"
dexdrop --state "$dev/laptop" send "${code:0:4}-${code:4:4}" "$dev/Hello.txt" >"$out/cli-pair.log" 2>&1 &
pair=$!
accepted=no
for _ in $(seq 1 30); do
  if tap_only Accept; then accepted=yes; break; fi
  kill -0 "$pair" 2>/dev/null || break
  sleep 2
done
[ "$accepted" = yes ] || fail "the pairing send never reached the app (cli-pair.log)"
wait "$pair" || fail "the pairing send failed (cli-pair.log)"
note "- My laptop (the CLI) paired and trusted"

if [ "$only" != transition ]; then
# 1. Photos: Send › Photos, the album, Select all, to the laptop.
dexdrop --local-only --max-rate 8 --state "$dev/laptop" receive --yes --name "My laptop" --dir "$dev/inbox" >"$out/cli-inbox.log" 2>&1 &
inbox=$!
home_page
ad wait text "My laptop" 30000 >/dev/null 2>&1 || fail "the app does not list My laptop"
start_recording play-photos
sleep 2
tap_only Send || fail "could not open Send"
sleep 1
tap_only Photos || fail "could not open Photos"
ad wait text "Select all" 15000 >/dev/null || { step photos-failed; fail "Photos did not open the media browser"; }
sleep 2
tap_only Holiday || true # the album, where albums are offered
sleep 2
step 10-photos
tap_only "Select all" || fail "could not tap Select all"
sleep 2
added=no
for n in 12 13 14; do
  if tap_only "Add $n items"; then added=yes; break; fi
done
[ "$added" = yes ] || { step 11-not-added; fail "could not add the album's photos (11-not-added)"; }
sleep 2
tap_only "Choose device" || { step 12-no-choose; fail "could not tap Choose device"; }
ad wait 'label="Send to My laptop"' 15000 >/dev/null 2>&1 || true
ad scroll down >/dev/null 2>&1 || true
tap_only "Send to My laptop" || { step 12-no-send; fail "could not send to My laptop"; }
ad wait 'label="See progress"' 15000 >/dev/null 2>&1 && tap_only "See progress"
ad wait text "Sent" 60000 >/dev/null 2>&1 || ad wait text "Completed" 30000 >/dev/null 2>&1 || true
sleep 3
step 13-photos-sent
stop_recording
stop_cli
kill "$inbox" 2>/dev/null
wait "$inbox" 2>/dev/null

# 2. dataSync: a large video sent; the user leaves the app; the transfer
#    goes on with its notification (Pause, Stop), and finishes.
video="Holiday video.mp4"
sh_ "head -c 40000000 /dev/urandom > '/sdcard/Download/$video'"
sh_ "content call --method scan_volume --uri content://media --arg external_primary" >/dev/null 2>&1 || true
dexdrop --local-only --max-rate 1.2 --state "$dev/laptop" receive --yes --name "My laptop" --dir "$dev/inbox" >"$out/cli-inbox2.log" 2>&1 &
inbox=$!
home_page
ad wait text "My laptop" 30000 >/dev/null 2>&1 || fail "the app does not list My laptop"
start_recording play-data-sync
sleep 2
tap_only Send || fail "could not open Send"
tap Files || fail "could not open the file picker"
picked=no
for _ in 1 2 3 4 5 6; do
  if tap_only "$video"; then picked=yes; break; fi
  tap_only "Show roots" || true
  tap_only "Downloads" || true
  sleep 2
done
[ "$picked" = yes ] || { step 20-picker; fail "could not pick the video in the file picker"; }
tap_only "Select" || true
ad wait 'label="Choose device"' 20000 >/dev/null 2>&1 || true
sleep 1
tap_only "Choose device" || { step 21-no-choose; fail "could not tap Choose device"; }
ad wait 'label="Send to My laptop"' 15000 >/dev/null 2>&1 || true
ad scroll down >/dev/null 2>&1 || true
tap_only "Send to My laptop" || { step 21-no-send; fail "could not send to My laptop"; }
ad wait 'label="See progress"' 15000 >/dev/null 2>&1 && tap_only "See progress"
ad wait 'label="Pause"' 30000 >/dev/null 2>&1 || { step 22-not-sending; fail "the transfer did not start"; }
sleep 2
sh_ input keyevent KEYCODE_HOME
sleep 3
sh_ cmd statusbar expand-notifications
sleep 6
step 23-notification
sh_ cmd statusbar collapse
sleep 2
front
ad wait text "Sent" 60000 >/dev/null 2>&1 || ad wait text "Completed" 20000 >/dev/null 2>&1 || true
sleep 3
step 24-sent
stop_recording
stop_cli
kill "$inbox" 2>/dev/null
wait "$inbox" 2>/dev/null
sh_ "rm -f '/sdcard/Download/$video'"

# 3. connectedDevice: the setting; DexDrop closed from Recents; its
#    "Ready to receive" notification; the laptop sends; it arrives.
home_page
start_recording play-connected-device
sleep 2
tap_only Settings || fail "could not open Settings"
# "This phone" is near the end of the page, after Devices.
for _ in 1 2 3 4 5 6; do
  ad scroll down >/dev/null 2>&1 || true
  sleep 1
done
sleep 3
step 30-setting
# Closed as a user closes it: Recents, the card swiped away.
size=$(sh_ wm size | tr -d '\r' | sed -n 's/.*: \([0-9]*\)x\([0-9]*\)$/\1 \2/p' | tail -1)
read -r w h <<<"${size:-1080 2400}"
sh_ input keyevent KEYCODE_APP_SWITCH
sleep 3
sh_ input swipe $((w / 2)) $((h / 2)) $((w / 2)) $((h / 12)) 250
sleep 3
sh_ input keyevent KEYCODE_HOME
sleep 2
sh_ cmd statusbar expand-notifications
sleep 5
step 31-ready
sh_ "head -c 3000000 /dev/urandom > '$dev/Report.pdf'"
dexdrop --state "$dev/laptop" send "$name" "$dev/Report.pdf" >"$out/cli-send-closed.log" 2>&1 &
sender=$!
for _ in $(seq 1 60); do kill -0 "$sender" 2>/dev/null || break; sleep 1; done
wait "$sender" || note "- (the send to the closed app did not finish: cli-send-closed.log)"
sh_ cmd statusbar expand-notifications
sleep 6
step 32-received
sh_ cmd statusbar collapse
stop_recording
fi

size=$(sh_ wm size | tr -d '\r' | sed -n 's/.*: \([0-9]*\)x\([0-9]*\)$/\1 \2/p' | tail -1)
read -r w h <<<"${size:-1080 2400}"

# 4. A transfer's page (not for Play): the percentage gives way to the
#    result in place, one shared pair (docs/animation, "Shared elements").
#    A 24 MB file at the laptop's 2 MB/s cap: the first megabytes fill the
#    network's buffers at once (6 MB showed 100% before its page opened,
#    run 49009962953), then the page counts up for about 10 s.
#    Then again with Android's animator 5× slower, to see the move itself.
for speed in 1 5; do
  clip=transfer-result
  [ "$speed" = 1 ] || clip=transfer-result-slow
  file="Trip video $speed.mp4"
  sh_ "head -c 24000000 /dev/urandom > '/sdcard/Download/$file'"
  sh_ "content call --method scan_volume --uri content://media --arg external_primary" >/dev/null 2>&1 || true
  sh_ settings put global animator_duration_scale "$speed" >/dev/null 2>&1 || true
  dexdrop --local-only --max-rate 2 --state "$dev/laptop" receive --yes --name "My laptop" --dir "$dev/inbox" >"$out/cli-$clip.log" 2>&1 &
  inbox=$!
  ad open "$pkg" >/dev/null 2>&1 || true
  home_page
  ad wait text "My laptop" 30000 >/dev/null 2>&1 || fail "the app does not list My laptop ($clip)"
  tap_only Send || { step "40-no-send-$speed"; fail "could not open Send ($clip)"; }
  ad wait text "Files" 15000 >/dev/null 2>&1 || true
  # The tap may land while its settle times out on a slow emulator (run
  # 49012509710 had the picker open): the picker showing is what counts.
  tap_only Files || true
  ad wait text "Show roots" 20000 >/dev/null 2>&1 ||
    { tap Files || true; ad wait text "Show roots" 20000 >/dev/null 2>&1; } ||
    { step "40-no-files-$speed"; fail "could not open the file picker ($clip)"; }
  picked=no
  for _ in 1 2 3 4 5 6; do
    if tap_only "$file"; then picked=yes; break; fi
    tap_only "Show roots" || true
    tap_only "Downloads" || true
    sleep 2
  done
  [ "$picked" = yes ] || { step "40-picker-$speed"; fail "could not pick $file"; }
  tap_only "Select" || true
  ad wait 'label="Choose device"' 20000 >/dev/null 2>&1 || true
  sleep 1
  tap_only "Choose device" || { step "41-no-choose-$speed"; fail "could not tap Choose device ($clip)"; }
  ad wait 'label="Send to My laptop"' 15000 >/dev/null 2>&1 || true
  ad scroll down >/dev/null 2>&1 || true
  start_recording "$clip"
  sleep 1
  tap_only "Send to My laptop" || { step "41-no-send-$speed"; fail "could not send to My laptop ($clip)"; }
  # See progress at once, as a finger would: agent-device's reads take a
  # second or more while the row's progress moves, and its taps landed
  # only once the file was in (runs 49010977060, 49014158602). The button
  # sits across the foot of the page, above the gesture bar.
  sleep 2
  sh_ input tap $((w / 2)) $((h * 925 / 1000))
  ad wait text "Sent" 90000 >/dev/null 2>&1 || ad wait text "Completed" 20000 >/dev/null 2>&1 ||
    note "- ($clip: the page did not say Sent in time)"
  sleep $((3 * speed))
  step "42-$clip"
  stop_recording
  stop_cli
  kill "$inbox" 2>/dev/null
  wait "$inbox" 2>/dev/null
  sh_ "rm -f '/sdcard/Download/$file'"
  tap_only Done || true
done
sh_ settings put global animator_duration_scale 1 >/dev/null 2>&1 || true

demo exit
note ""
note "Done."
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && cat "$summary" >>"$GITHUB_STEP_SUMMARY"
exit 0
