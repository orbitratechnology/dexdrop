# Transfers in the background

DexDrop on Android keeps working with its screen closed (ADR-017):

- **Transfers under way finish** after the app is swiped away or left.
- **It stays reachable**: nearby devices can send to it with DexDrop
  closed, while *Settings › This phone › Receive when DexDrop is closed*
  is on (the default).
- **Notifications say what happens, with buttons**:
  - the transfers' progress with *Pause* or *Resume* and *Stop*;
  - *Ready to receive* with *Turn off* while nothing moves;
  - a request with the verification number, *Accept* and *Decline*;
  - a notice when a transfer ends.

  The last two show only while the app is not in front, where its own
  sheet and toasts say it.

## Why it did not before

Until now:

- The engine belonged to the app's NSH surface. Closing the app (NSH's
  `AppActivity.onDestroy` destroys the surface) dropped the engine, and
  every transfer stopped.
- The foreground service was started by a UI effect, so it ran only while
  the app was open.
- On Android 13+ its notification was hidden, because DexDrop never asked
  to show notifications.

## How it works now

| Piece | Where | What it does |
|---|---|---|
| The kept engine | `dexdrop_net::keep` | One engine per state directory for the life of the process (Android; `DEXDROP_KEEP_ENGINE` elsewhere, for tests). The app's `bridge` starts it, or finds it running when the screen is made again |
| The event hub | `dexdrop_net::hub` | Drains the engine's events on a thread of its own, keeps the present (status, settings, devices, transfers, requests, the invitation and code showing, trusted devices, history) and replays it to each new listener |
| The background driver | `dexdrop_net::background` (the model, tested on every host) and `android_service` (Android) | Listens to the hub from the engine's start, whatever the screen does: shows the service's notification, a request's, a finished transfer's; turns buttons into commands |
| The service | `TransferService.java` (`android/nsd.dex`) | A foreground service of type `connectedDevice` (reachable) and, while a transfer connects or moves files, `dataSync` too, with Wi-Fi locks; its notification and buttons; the request and finished notifications on channels of their own |
| The buttons | `TransferActions.java` | A broadcast receiver, not exported, queueing each press for `TransferService.nextAction`, which the driver reads |

- **The service starts with the engine.** Android starts a foreground
  service only while the app is in front (Android 12+). With DexDrop
  staying reachable, the service starts as the app opens and runs from
  then on, so transfers that start later, with the app closed, are covered.
- **With the setting off**, the service runs only while files move. It is
  started while the app is in front: a transfer that begins with the app
  closed then runs without it, as long as Android keeps the process.
- **Notification permission.** The app asks for `POST_NOTIFICATIONS`
  (Android 13+) the first time a transfer or request appears. The service
  runs either way; without the permission its notification shows only in
  the system's list of running apps.
- **Service types.** `connectedDevice` has no daily limit.
  - Its prerequisites, `CHANGE_NETWORK_STATE` and `CHANGE_WIFI_STATE`, are
    declared already, with `FOREGROUND_SERVICE_CONNECTED_DEVICE`.
  - `dataSync` and the Wi-Fi locks are added only while a transfer
    connects or moves files, not while it waits for a device or a retry.
    Android 15 caps `dataSync` at six hours a day: past that the service stops (`onTimeout`), and transfers
    go on while the app is in front.
- **One source of notifications.** On Android the app's screen posts no
  request or finished notifications of its own; the driver posts them,
  with buttons, only while DexDrop is not in front. A transfer the driver
  first sees already finished (small, accepted without asking) is told
  too.
- **Progress updates** go out at most every 0.7 s; a change of state or
  buttons shows at once.

## What it cannot do

- **A process the system or the user stopped** (Force stop, a battery
  saver that kills apps) has no engine until DexDrop opens again. The
  service is not sticky: a service restarted alone would have no engine
  and could only lie.
- **Doze**, a phone left still with its screen off for a long time, defers
  network access even for foreground services, between maintenance
  windows. A transfer started then goes at the next window, or when the
  screen comes on.
- **iPhones** cannot stay reachable while DexDrop is closed: iOS gives apps
  no way to listen in the background. What they can do is below.
- **Some manufacturers' battery managers** stop foreground services
  regardless. DexDrop says nothing about them yet.

## iPhones: finishing what was started

iOS suspends an app moments after it leaves the screen, and lets no app
listen in the background. So an iPhone cannot receive with DexDrop
closed. Transfers the user started do go on after leaving DexDrop
(`dexdrop-net/src/ios_background.rs`, driven by the same model as
Android's notifications):

- **iOS 26.** As a transfer starts (the user just pressed Send or Accept,
  which iOS requires), DexDrop submits one *continued processing* task
  (`BGContinuedProcessingTaskRequest`, strategy *fail*: now or not at all)
  under `<bundle>.transfer.<n>`. `Info.plist` permits `dev.dexdrop.app.transfer.*`
  (`BGTaskSchedulerPermittedIdentifiers`, in `app/nsh.json`).
  - iOS shows the task's title, subtitle and progress (the words of
    Android's notification) and lets the user stop it.
  - DexDrop keeps running until the last transfer ends, or until iOS
    expires the task.
  - While the task runs, the app does not post its "Return to DexDrop"
    notice.
- **Earlier iOS, or a task iOS declines**: UIKit's background task
  (`beginBackgroundTaskWithName:`), half a minute or so, enough for a
  small transfer. The notice asks the user to return.
- Either way, a transfer iOS stops is journaled and resumes when DexDrop
  comes back.

The engine is kept for the process on iOS too, so the driver runs beside
it from the start.

## Tests

- `cargo test -p dexdrop-net --lib -- hub keep background`:
  - A later listener learns the present: the newest of each transfer, none
    removed, no past notices.
  - The engine outlives its first listener, the same engine (its port, its
    code) found again; another state directory gets its own.
  - The notifications' wording and buttons: *Ready to receive* with the
    device's name, or with the code when hidden; progress with Pause and
    Stop, Resume when paused, the end said once; several transfers;
    failures; requests with the verification number.
  - What each button sends.
- `cargo test -p dexdrop-app --test background`:
  - An Android phone sends to another device (an engine in the test), and
    its screen closes before the other side accepts. The file arrives
    byte-identical.
  - The screen opened again shows the transfer done.
  - Settings shows *This phone*, on by default; off is saved.
- Android code type-checked and linted from any host (`docs/TESTING.md`);
  the Java built by `scripts/build-nsd-dex.sh`, its manifest entries
  checked by aapt2 and by CI's APK check.

- `scripts/android-emu-check.sh` (CI's Android emulator check), step 3b:
  - The service runs with nothing moving (*Ready to receive*).
  - DexDrop's task is removed as a swipe in Recents does (`am stack
    remove`; Home where this emulator's `am` cannot). Its process and
    service run on.
  - The CLI sends it a file by name, received intact with no screen. The
    end is the background driver's notification, and DexDrop opens again.
  - Whether DexDrop is still shown is read from `dumpsys` captured first:
    `grep -q` in a pipe under `pipefail` once read a match as none, so the
    step passed with DexDrop in front.
- iOS's driver type-checked and linted for `aarch64-apple-ios` from any
  host, and on CI's macOS runner (`cargo clippy -p dexdrop-net --target
  aarch64-apple-ios`). The whole app type-checks for iOS too.

**Not yet checked on a phone**:

1. Swiping DexDrop away mid-transfer, both directions.
2. Receiving with DexDrop closed, a request accepted from the
   notification.
3. Pause, Resume and Stop from the notification.
4. Turn off.
5. The permission prompt on Android 13+.
6. A phone left still with its screen off for an hour (Doze).
7. An iPhone on iOS 26 leaving DexDrop mid-transfer: the system's
   progress, Stop, and the end; on iOS 18 the half-minute grace.
