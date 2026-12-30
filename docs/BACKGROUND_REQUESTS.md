# Requests while DexDrop is in the background: feasibility

Status: **study, nothing built** (2026-12-06). The ask: when DexDrop is in
the background, or closed but still running, an arriving request either
shows a notification that can accept it, or opens DexDrop at the request,
on every platform. This study says what each platform does today, what it
allows, and how to get there with NSH 0.8.1 and system APIs. Checked
against nsh.dev's docs (`modules/nsh` › Notifications, `nsh-desktop` ›
WindowRef, `ios`, `nshm` › Push, `packaging` › App extensions) and the code
named below. What gets built gets an ADR and `docs/STATUS.md` rows.

## Where things stand

| Platform | App behind other apps | App closed, still running | App not running |
|---|---|---|---|
| **Android** | **Done** (ADR-017): a heads-up notification (`IMPORTANCE_HIGH`) with the verification number, **Accept** and **Decline**; tapping it opens DexDrop at the request | **Done**: the same, from the foreground service with the screen closed (*Receive when DexDrop is closed*, on by default) | Nothing: no engine until DexDrop opens again (Force stop, some battery managers) |
| **macOS, Windows, Linux** | A notification "Incoming transfer" (`bridge.rs`). It has no buttons, and **nothing handles a press**: the press brings the app forward, but nothing opens the request | Only with *Keep in menu bar* on, which is **off by default** (`Settings::menu_bar`). Then the window is opened (`tray.rs`) and the notification posted. Without it, closing the window quits | Nothing (quit). *Open at login* exists (ADR-022) |
| **iOS** | Only within the seconds before iOS suspends DexDrop. After that the iPhone is not reachable and the sender waits for it | Same: iOS suspends it | Nothing |

So Android already does what is asked. The computers are close, and the
rest is NSH work. iOS is where the platform itself is in the way.

## What the platforms allow

- **Opening the app over the user's work.**
  - The computers allow it with limits.
    - NSH's `WindowRef::focus()` brings the window forward and activates the
      app.
    - macOS 14+ (cooperative activation) and Windows (foreground lock) may
      refuse a background app that tries to take focus. Then the window
      shows behind, and `request_attention()` bounces the Dock icon or
      flashes the taskbar button.
    - So the reliable alert is the notification. Opening the window is
      the second half: the request is waiting there when the user looks.
  - Android 10+ forbids starting an activity from the background.
    Full-screen intents are limited to calls and alarms from Android 14.
    The notification is the only allowed way, and DexDrop uses it.
  - iOS has no way to bring an app forward.
- **Buttons on a notification.** NSH has them since 0.12.0
  (`Notification::action`; a press reports the button's id in
  `NotificationPress::action`), on every system whose notifications take
  them, macOS and iOS included; pressing one also brings the app to the
  front. DexDrop does not use them yet. As this was written (0.8), NSH's
  `Notification` had a title, a body,
  a sound and a press, but no action buttons. On Apple platforms NSH is the
  notification center's delegate, and its foreign handler reports "only a
  press of the notification itself, not the actions of its category". So:
  - **Android** already has buttons, through DexDrop's own Java
    (`TransferService`, `TransferActions`).
  - **Windows** toasts take buttons (toast XML `<actions>`). While DexDrop
    runs, the press comes back to the process (`ToastNotification.Activated`),
    through the `windows` crate already built.
  - **Linux**'s notification daemon takes `actions` and reports
    `ActionInvoked` on D-Bus, through the `zbus` already built.
  - **macOS and iOS** need NSH to report category actions. App code can't
    get them past NSH's delegate.

## Proposal

### 1. Computers: the press opens the request, and a choice of what happens (small, NSH only)

- **One notification per request.**
  - Today one fixed id `dexdrop-request` is shared, so a second request
    replaces the first. Use `request:<id>` per request.
  - Close it on `Event::RequestClosed` (`close_notification`), so a
    request answered on another screen, or withdrawn, leaves no stale
    notification.
  - Put the sender, what it sends and the verification number in the
    body, as Android does.
- **The press opens the request.** Listen to `next_notification_press`
  from the start (a press can launch the app, and it waits for the first
  listener). For `request:<id>`: open the window if closed, `focus()` it,
  and show that request's sheet. A request gone by then shows "That request
  was withdrawn".
- **A setting:** Settings › This computer › *When a request arrives*:
  - **Show a notification**: the default; the window stays as it is.
  - **Open DexDrop**: a closed window opens, the window is focused, and
    `request_attention()` covers a refused activation. The notification
    still shows.

  Today's tray behaviour, opening the window on every request, becomes the
  second choice instead of the only one.
- **Running in the background at all.** A computer receives only while
  DexDrop runs. *Keep in menu bar* stays opt-in (ADR-006: closing quits
  unless the user chose otherwise). The first time the window is closed
  with it off, DexDrop asks once, in the window: "Keep receiving in the
  menu bar?" (Keep / Quit). *Open at login* stays where it is (ADR-022).
- **Tested** headless: `tests/tray.rs` and a new `tests/requests.rs`:
  - a press dispatched as a platform does opens the right request;
  - two requests make two notifications, and answering one closes it;
  - with *Open DexDrop*, a closed window opens and is focused;
  - the first-close question appears once.

### 2. Accept and Decline on computers' notifications

- **Now NSH's own (0.12.0): `Notification::action`**, Accept and Decline
  answered by `NotificationPress::action`. The rest of this section is from
  before it.
- **Preferred: ask NSH** for action buttons on `Notification` (labels, and
  whether a button opens the app), reported like presses
  (`next_notification_action`), on every platform. That is the only route
  on macOS and iOS, and the project's rule is to prefer what NSH documents.
- **If NSH doesn't add them**, Windows and Linux can have them natively:
  - Windows: a toast posted through WinRT with the app's AUMID and
    `<actions>`, handled in the running process.
  - Linux: `org.freedesktop.Notifications.Notify` with
    `accept`/`decline` actions and the `ActionInvoked` signal.

  Both replace NSH's notification for requests only. macOS keeps the press,
  which opens the request (step 1).
- Accepting from a notification is as safe as Android's: the verification
  number is in the body, and the sender's side shows the same one.

### 3. iPhones: being woken for a request

iOS lets no app listen on the network in the background. A suspended
DexDrop can only be woken by something iOS delivers: a Bluetooth event
(with a Bluetooth background mode) or a push notification. Either way the
flow is the same:

1. The sender can't reach the iPhone, so it **knocks**: a small message
   naming itself, signed by its device key.
2. iOS wakes DexDrop for a few seconds. DexDrop checks the knock (a trusted
   device, or anyone if *Visibility: everyone*, rate-limited) and posts a
   **local notification**: "Mac wants to send you 3 files". With push, the
   notification itself is the alert.
3. A tap opens DexDrop, which becomes reachable again. The sender, still
   retrying (it already waits for a device), connects. The request sheet
   shows as usual, with the verification number.
4. **Accept** is a tap in the app, in front. That is the user action iOS
   26's continued processing task needs (`ios_background`), so the
   transfer finishes even if the user leaves.

On iOS the tap opens the app rather than accepting from the notification.
NSH reports no actions there, and the transfer needs the app in front to
start the task and to answer the connection. One tap more than Android,
and as far as iOS allows.

#### 3a. Bluetooth wake (nearby, no server)

- **What to add.**
  - `UIBackgroundModes` `bluetooth-central` and `bluetooth-peripheral` in
    `app/nsh.json`.
  - Core Bluetooth state restoration (restore identifiers on
    `AppleRadio`'s managers), so iOS relaunches DexDrop in the background
    for Bluetooth events after it was terminated for memory.
  - A new **knock** characteristic on DexDrop's GATT service, next to the
    card and the handover (ADR-018).
- **Two directions**, because a backgrounded iPhone's advertisement moves to
  Apple's "overflow area", which only Apple devices scanning for the
  service can see:
  - **A Mac sender** finds the iPhone even in the background and writes a
    knock to it. iOS wakes DexDrop for the write.
  - **Windows, Linux and Android senders** can't see it. Instead, the
    iPhone, as central, keeps a pending connection to each trusted
    computer advertising DexDrop's service (iOS keeps pending connections
    for a backgrounded app, completing them when the device comes in
    range) and subscribes to its knock characteristic. The computer
    notifies, and iOS wakes DexDrop.
  - A computer that can't take the peripheral role (ADR-018's adapters)
    can only reach an iPhone that is in front.
- **Limits.**
  - Bluetooth range (~10 m).
  - **A force-quit DexDrop is not relaunched**: iOS's rule, with an
    exception only for AccessorySetupKit accessories on iOS 26.
  - App Review must accept the background modes. The case is that nearby
    devices wake it to hand over a transfer, which is what ADR-018's
    Bluetooth is for. Still a review risk.
- **To check with NSH.** A Bluetooth relaunch starts the app with no
  scene, so no NSH surface and no UI. The knock listener and the local
  notification must run from the app crate's `#[native_module]` entry
  (`nsh_platform_ios::on_application_event`, `Launched`), not from a
  screen. The engine is already kept for the process (`keep`), so it can
  start there too.
- **Tests.** The knock's wording, signature check and rate limit in
  `dexdrop-net` unit tests. Over `ble::Loopback`, a sender that can't dial
  knocks, the woken side posts the notification, and the transfer goes
  once it is reachable. Headless, the notification's press opens the
  request (fake press). Then the real thing on an iPhone, locked, for each
  sender platform.

#### 3b. Push (any distance, any sender)

- **What it needs.**
  - `nsh-extra`'s `push` feature: the APNs token, the
    `remote-notification` background mode, and its handler.
  - The iPhone hands its token to its trusted devices over the trusted
    connection, never in an invitation.
  - A **push relay**: a small service holding DexDrop's APNs key, which
    posts `{token, sealed knock}` to Apple. A sender that can't reach a
    trusted iPhone directly asks the relay.
- **What the notification shows.**
  - Either a generic alert ("A trusted device wants to send you files"),
    so the relay learns nothing but a token, or the sender's name and what
    it sends, sealed to the iPhone.
  - The sealed version needs a Notification Service Extension to open it
    (an `.appex` listed in `ios.extensions`, sharing a key through an app
    group).
- **Strengths.** It works at any distance, from any platform, and even
  after a force quit: iOS shows push alerts whether DexDrop runs or not.
  The tap goes on as in step 3.
- **Costs.**
  - DexDrop's first service of its own besides the planned relay (FR-081),
    with no accounts: the token is the address. It needs an Apple
    developer account (not set up yet), the relay's hosting, and rate
    limits against misuse of a leaked token.
  - The same relay could later send FCM messages to Android phones whose
    process was stopped. That is optional, since the foreground service
    covers Android.

### 4. Android

Nothing to build for the ask. Still to do from `docs/BACKGROUND.md`'s list:

- check on a phone that a request accepted from the notification
  transfers, and that tapping it opens the request;
- with step 1, close the notification when the request is answered in the
  app or withdrawn, if it doesn't already.

## Order

1. **Computers, step 1**: small, NSH only, and it covers "open DexDrop with
   the request" on all three.
2. **Ask NSH for notification actions** (step 2), which would also bring
   buttons to iOS's notifications. Windows/Linux native buttons only if NSH
   declines.
3. **iPhone Bluetooth wake** (3a): the nearby case, DexDrop's core one,
   with no server.
4. **iPhone push** (3b), once there is an Apple developer account and a
   decision to run a push relay.

## Open questions

- Does NSH 0.8.1 run the app crate's native-module entry when iOS relaunches
  DexDrop in the background for Bluetooth, with no scene?
- Will App Review accept `bluetooth-central` / `bluetooth-peripheral` for
  being woken by nearby devices?
- How long does iOS take to complete a backgrounded pending connection, or
  deliver a knock, with the iPhone locked? It decides whether the sender's
  wait feels acceptable.
- Should *Keep in menu bar* become the default on computers (a reversal of
  ADR-006), or stay behind the first-close question?
