# Remote control and screen mirroring: feasibility

Status: **study, nothing built** (2026-12-06). This covers six requests:
controlling the computer's media players, play/pause, skipping tracks, volume
where it is supported, controlling presentations, and showing the phone's
screen on the computer. For each one it says what NSH provides, which system
APIs can do the rest natively, what the user is asked to allow, and how far
each platform can go. The design follows ADR-024 (Universal Clipboard) and
the native crates beside the engine (`dexdrop-scan`, `dexdrop-nfc`). Once a
feature is accepted it gets an ADR in `docs/ARCHITECTURE.md` and rows in
`docs/STATUS.md`.

## What NSH gives, and what it does not

Checked against nsh.dev's docs for 0.8 (the MCP server's `docs` tool: `nsh`,
`nsh-video`, `nshm`, `native-components`, `packaging`, `ios`) and the
`nsh-extra` features:

- **NSH has none of these features.** (Since 0.12.0 it has `MediaSession`,
  which publishes the app's *own* playback as "now playing" and takes its
  media keys; controlling other apps' players still needs what follows.) It has no media-session or
  now-playing API, no volume API, no input injection and no screen capture.
  `nsh-extra` offers camera, location, photos, push, share and speech.
  `<Video>` plays a URL with the system's player and has no way to push
  decoded frames. It cannot play a live, low-latency stream; AVPlayer would
  need HLS, which adds seconds of delay.
- **NSH gives the extension points**, all documented:
  - **The app's own crates.** A Rust nshm calls system APIs, as
    `dexdrop-net` already does with `windows`, `zbus`, `objc2` and JNI.
    `[package.metadata.nsh.android]` adds its Android libraries, services,
    activities and permissions to every package.
  - **Native components registered from the app's crate.** A function marked
    `#[native_components(macos|windows|linux|ios|android)]` registers an
    `NSView`, a GTK widget, a Direct2D drawing or child `HWND`, a `UIView`,
    or an Android `View`. NSH lays it out, clips it and sends it props like
    any element. The mirrored screen's view and iOS's broadcast button are
    built this way.
  - **iOS app extensions** (`ios.extensions` in `nsh.json`): a prebuilt
    `.appex` is copied into `PlugIns/` and signed with its own profile. A
    ReplayKit broadcast extension ships this way.
  - **Android manifest entries** (`android.application`): a `<service>` with
    `foregroundServiceType="mediaProjection"` and the activity that asks for
    consent.
  - **Global shortcuts** (`register_global_shortcut`) and the tray. DexDrop
    already uses both (ADR-022).

So "as native as possible" here means system APIs called from DexDrop's own
crates, behind NSH's extension points. Nothing patches NSH or the packages.

## Summary

| Request | Windows | macOS | Linux | Effort |
|---|---|---|---|---|
| Play/pause, next/previous | **Yes.** System Media Transport Controls, any app that publishes a session (Spotify, browsers, Groove, VLC…). No prompt | **Yes, with one prompt.** System media-key events (the keyboard's ⏯ ⏭ ⏮), which go to the app macOS calls Now Playing. Needs Accessibility ("control your computer") | **Yes.** MPRIS over D-Bus, every MPRIS player (Spotify, browsers, VLC, Rhythmbox, mpv with its plugin). No prompt | Small |
| What is playing (title, artist, artwork, position) | Yes, same API | **No public API** since macOS 15.4. Music and Spotify only, through Apple Events (one prompt per app) | Yes (MPRIS `Metadata`, `Position`) | Small |
| Volume | System volume (Core Audio endpoint), and per-app volume where the app has an audio session | System output volume (Core Audio). Some outputs have none (HDMI, some USB): shown as unsupported | Per player where its MPRIS `Volume` is writable; system volume through PulseAudio/PipeWire | Small |
| Presentations (next, previous, black screen, start, end) | Yes: keystrokes to the front window (`SendInput`). Not into an app running as administrator | Yes: keystrokes (`CGEventPost`). Same Accessibility prompt as media keys | X11: yes (XTest). Wayland: through the RemoteDesktop portal, asked once with a restore token. Behaviour differs between GNOME and KDE | Small; medium on Wayland |
| Phone screen on the computer | **Android: yes.** MediaProjection and a hardware H.264 encoder on the phone; a hardware decoder and a native view on the computer. Consent each time (Android's rule). **iPhone: yes, much harder.** A ReplayKit broadcast upload extension, which runs in its own process with a 50 MB memory limit and has to encode and send by itself. On a Mac, iPhones already have AirPlay (Control Center › Screen Mirroring), with no DexDrop code | | | Large (Android), very large (iOS) |

## Shared design: the computer is controlled only by a trusted device

All control features share one channel, built the way ADR-024 built the
clipboard's:

- **Who.** Trusted devices only, opt-in on the computer. Settings › This
  computer › *Allow remote control*, off by default; a new
  `TrustedPeer::remote` (like `clipboard`) for each device; and separate
  switches for media/volume and for keystrokes (presentations).
  Keystrokes are the more powerful of the two. The computer decides; the
  phone only asks.
- **The wire.** The same mutual-TLS connection a transfer uses, opened with
  a first message that says it is a remote's. `Message::Remote(RemoteCommand)`
  carries one of: `PlayPause`, `Next`, `Previous`, `SetVolume(f32)`,
  `VolumeStep(i8)`, `Mute`, `Slide(Next|Previous|First|Last|Black|Start|End)`,
  `Subscribe`. It is answered by `Message::RemoteAck` (Applied, Refused,
  Unsupported), and after `Subscribe` the computer pushes
  `Message::NowPlaying` updates (title, artist, artwork hash, position,
  volume, capabilities). The connection is kept while the remote screen is
  open, as the clipboard's channel keeps its connection 90 s.
- **The best route**, as for the clipboard: the network in common first,
  then the internet. A command is a few bytes, so Bluetooth's sealed GATT
  exchange (`DXC1`–`DXC3`, ADR-024) can carry one when nothing else
  reaches. It is too slow for now-playing updates or artwork, so over
  Bluetooth the remote works without them.
- **Where the code lives.**
  - A new `crates/dexdrop-remote` with one backend per OS behind a trait:
    `MediaControl` (sessions, transport, metadata), `Volume`, `Keys`. It
    builds an engine-side "controller" next to the engine, as `background`
    sits beside it, not as a UI effect: a computer can be controlled with
    its window closed (tray mode, ADR-022).
  - The phone's remote page lives in `app/src/pages/` and is built from
    the `ui` layer.
  - `dexdrop_remote::set_backend` provides a fake, so headless tests
    (`app/tests/remote.rs`) and engine tests (two engines, as
    `tests/clipboard.rs` does) never touch the real system. This follows
    `dexdrop_nfc::set_backend` and `dexdrop_scan::set_backend`.

## 1–3. Media players: play/pause, skip, volume

### Windows

- **Transport and metadata.** `Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager`
  (WinRT, Windows 10 1809+). The `windows` crate is already built
  (`dexdrop-net`), so this adds the `Media_Control` feature.
  - `GetCurrentSession()` returns the session Windows' own media flyout
    shows. `GetSessions()` returns all of them, so the phone can pick a
    player.
  - `TryTogglePlayPauseAsync`, `TrySkipNextAsync` and
    `TrySkipPreviousAsync` control the session, and `GetPlaybackInfo().Controls`
    says which buttons apply.
  - `TryGetMediaPropertiesAsync` gives the title, artist and a thumbnail
    stream. `GetTimelineProperties` gives the position.
  - `CurrentSessionChanged`, `MediaPropertiesChanged` and
    `PlaybackInfoChanged` push updates, with no polling.
  - It works from an unpackaged app and asks nothing.
- **Volume.** The system volume uses Core Audio's `IAudioEndpointVolume` on
  the default render endpoint (`IMMDeviceEnumerator`): scalar volume, mute,
  and change notifications through `IAudioEndpointVolumeCallback`. Per-app
  volume uses `IAudioSessionManager2` → `ISimpleAudioVolume` for the
  session whose process matches the media session's
  `SourceAppUserModelId`; where no session matches, the per-app slider is
  hidden.

### macOS

- **Transport.** Post the system-defined media-key events (`NX_KEYTYPE_PLAY`,
  `NX_KEYTYPE_NEXT`, `NX_KEYTYPE_PREVIOUS`: an `NSEvent` of type
  `systemDefined`, subtype 8, posted with `CGEventPost`). macOS routes them
  exactly as the keyboard's media keys, to whichever app it calls Now
  Playing: Music, Spotify, Safari, Chrome, Podcasts, QuickTime.
  - This needs the Accessibility permission. `CGPreflightPostEventAccess`
    checks it and `CGRequestPostEventAccess` opens the prompt. The
    presentation keys need the same permission, so one prompt covers
    both.
  - DexDrop ships outside the Mac App Store (Developer ID, see
    `docs/PACKAGING.md`), where this is allowed. A Mac App Store build
    would have to drop it, because the App Sandbox doesn't allow posting
    events to other apps.
- **Metadata.** Since macOS 15.4, `MediaRemote.framework` (private) returns
  nothing to third-party processes. The known workaround runs it inside
  Apple's `/usr/bin/perl`, which keeps the entitlement (mediaremote-adapter).
  That is a private API borrowed through a system binary, and Apple can
  close it in any update. **Not recommended.** The supported route is Apple
  Events to the two apps most people use:
  - Music (`tell application "Music" to get name of current track`) and
    Spotify (its AppleScript dictionary), through `NSAppleScript` or
    Scripting Bridge.
  - Each app asks once ("DexDrop wants to control Music"). This needs
    `NSAppleEventsUsageDescription` in `macos.infoPlist`, and the
    `com.apple.security.automation.apple-events` entitlement when
    hardened.
  - Anything else shows controls without a title.
- **Whether `MRMediaRemoteSendCommand` still works** for third-party
  processes after 15.4 is not documented either way. The media-key route
  doesn't depend on it. A 15.x / 26.x test decides whether it's worth
  adding to avoid the Accessibility prompt for media alone.
- **Volume.** Core Audio's default output device
  (`kAudioHardwarePropertyDefaultOutputDevice`) and its
  `kAudioHardwareServiceDeviceProperty_VirtualMainVolume`:
  - read, set and listen with `AudioObjectAddPropertyListener`;
  - `AudioObjectIsPropertySettable` says whether the output has a volume
    at all;
  - public API, no permission.
- `objc2-core-audio` and `objc2-app-kit` sit beside the `objc2` crates
  already built.

### Linux

- **Transport and metadata.** MPRIS (`org.mpris.MediaPlayer2.Player`) on
  the session bus, with the `zbus` 5 that `dexdrop-net` already links.
  - List `org.mpris.MediaPlayer2.*` names; `PlayPause`, `Next` and
    `Previous` control a player.
  - `Metadata` (`xesam:title`, `xesam:artist`, `mpris:artUrl`),
    `Position`, and `CanGoNext` / `CanPause`… for which buttons apply.
  - `PropertiesChanged` pushes updates.
  - The player to show is the one playing; if none is, the one that
    played last.
- **Volume.** MPRIS `Volume` per player, where the player makes it writable
  (many do; some, e.g. Spotify's client, ignore it). The system volume
  goes through PulseAudio's API (`libpulse-binding`), which PipeWire serves
  too (`pipewire-pulse`, the default on Ubuntu 24.04+, the GTK version
  DexDrop already needs). This is the "supported integrations" case: the
  phone shows only the sliders the computer reports as writable.

## 4. Presentations

Presentation apps take the same keys a clicker sends:

| Action | Keys |
|---|---|
| Next / previous slide | → / ← (or Page Down / Page Up) |
| Black screen | B |
| White screen | W |
| Start | F5 (PowerPoint), ⌘⏎ (Keynote) |
| End | Esc |

So the native, app-independent way is to type them into the front window.
That covers PowerPoint, Keynote, Google Slides in a browser, LibreOffice
Impress and PDF viewers.

- **Windows.** `SendInput` with virtual-key codes. Windows' UIPI stops
  input to an app running as administrator; the phone is told "the
  presentation app runs as administrator".
- **macOS.** `CGEventCreateKeyboardEvent` + `CGEventPost` (the Accessibility
  prompt above). Keynote also takes Apple Events (`show next`), which would
  work with Keynote in the background. That is optional.
- **Linux, X11.** XTest (`x11rb` with `xtest`), no prompt.
- **Linux, Wayland.** No app may type into another, by design. The native
  way is the RemoteDesktop portal (`org.freedesktop.portal.RemoteDesktop`,
  e.g. through `ashpd`, which is built on `zbus`):
  - a session with the keyboard device type, then `NotifyKeyboardKeysym`;
  - the desktop asks once, and with `persist_mode` 2 it returns a restore
    token for next time;
  - store the newest token after every session, because each token works
    once.
  - GNOME and KDE implement it, and both have had token bugs, so it needs a
    check on each. `/dev/uinput` would avoid the portal but needs root or a
    udev rule. Not proposed.
- **On the phone.** The page shows big previous/next buttons, a timer, and
  Black. On Android, the volume keys turn slides while the page is open
  (see the next section). Slide previews would need the computer's screen
  captured, the reverse of mirroring, so they are left out of this study.

## Native touches on the phone

- **Android.** While a computer is being controlled, publish a
  `MediaSession` whose playback is remote (`setPlaybackToRemote` with a
  `VolumeProvider`).
  - Android then shows the computer's track in the notification shade and
    on the lock screen, with play/pause and skip.
  - The phone's hardware volume buttons change the computer's volume, the
    way Android does for a Cast device.
  - This is the platform's own design for remote playback. It goes in
    `dexdrop-net`'s Java (beside `android_service.rs`), under the
    `connectedDevice` foreground service already declared.
- **iOS.** The lock screen's Now Playing controls belong to an app that is
  itself playing audio, so iOS offers nothing equivalent for a remote; the
  controls stay in the app.
  - A Live Activity with buttons (App Intents, iOS 17+) could show the
    track and play/pause on the lock screen.
  - It would ship as an app extension (`ios.extensions`), which NSH
    supports.
  - This is optional; plan it after the in-app remote works.

## 5. The phone's screen on the computer

### Android → computer

- **Capture.** `MediaProjectionManager.createScreenCaptureIntent()` from a
  small transparent activity, because the consent is an activity result.
  The result goes to a foreground service of type `mediaProjection`. The
  service must be running before `getMediaProjection`.
  - The manifest declares `FOREGROUND_SERVICE_MEDIA_PROJECTION` and the
    service's type.
  - Android 14+ asks **every session** (one token, one
    `createVirtualDisplay`). From Android 14 the user may also share a
    single app instead of the whole screen.
  - Android shows its own capture indicator.
  - Listen to `MediaProjection.Callback.onStop`, because the user can stop
    from the system UI.
- **Encode.** A `VirtualDisplay` drawing straight into a `MediaCodec` H.264
  encoder's input surface.
  - Hardware encoding, with no frame passing through the CPU. At 1080p and
    up to 60 fps (or 30 to save battery) the bitrate adapts, about 4–8
    Mbit/s.
  - Encoded NAL units cross JNI into Rust, as `ScanBridge` frames do.
  - Rotation creates a new `VirtualDisplay` and sends a key frame.
  - Device audio (Android 10+, `AudioPlaybackCaptureConfiguration` on the
    same projection) is possible later. Apps can opt out of being
    captured.
- **Packaging.** A new `crates/dexdrop-mirror` with `android/mirror.aar`
  (the activity, the service, their manifest), built by
  `scripts/build-aar.sh mirror` like `scan.aar`. Its
  `[package.metadata.nsh.android]` adds the permission. Google Play accepts
  MediaProjection for screen sharing; the foreground-service type is
  declared in the Play Console, as `dataSync` and `connectedDevice` are.

### iPhone → computer

- **Capture.** In-app capture (`RPScreenRecorder`) records only DexDrop
  itself. Recording the whole screen takes a **broadcast upload extension**
  (`RPBroadcastSampleHandler`), started from `RPSystemBroadcastPickerView`
  with `preferredExtension` set. The picker is a `UIView` the user taps, so
  it becomes a native component registered with
  `#[native_components(ios)]`, and iOS shows its own red recording
  indicator.
- **Its limits** make this the largest piece:
  - **A process of its own, 50 MB of memory.** The app may be suspended
    while it runs, so the extension encodes (VideoToolbox,
    `VTCompressionSession`, H.264) and sends **by itself**.
  - **Its own network stack.** It must reach the computer without the
    app's engine: a slim Rust static library with the mutual-TLS client and
    the mirror message, not Iroh's whole endpoint, so local network only at
    first. Its identity comes from the shared Keychain
    (`keychain-access-groups`); the target computer and its address come
    from an app group the app writes before the broadcast starts.
  - **Building it.** It is built with Xcode or `swiftc` (`scripts/`, like
    `build-aar.sh`). It is listed in `ios.extensions` with its own
    provisioning profile (`app.dexdrop.Broadcast`) and app-group
    entitlement.
- **On a Mac, AirPlay already does it.** Macs are AirPlay receivers
  (macOS 12+), so Control Center › Screen Mirroring needs no DexDrop code.
  A DexDrop broadcast matters for Windows and Linux, and to keep the
  mirror under DexDrop's trust and network rules.

### The computer's side

- **The wire.** The mutual-TLS connection, first message `Message::Mirror`
  (size, rotation, codec); then length-prefixed H.264 access units follow
  raw, as clipboard images do.
  - Low delay matters more than every frame arriving: the sender drops
    frames while the socket is backed up, and the receiver asks for a key
    frame (`Message::MirrorKeyFrame`) after a loss.
  - It is limited to the network in common by default. A few Mbit/s is
    the kind of load FR-072 keeps off a relay unless the user chooses
    otherwise.
- **Decode and show, natively.** The view is a native component (one
  per OS, registered from the app's crate) and the decoder is the system's
  hardware one:

  | OS | Decode | Show |
  |---|---|---|
  | macOS | VideoToolbox | `AVSampleBufferDisplayLayer` in an `NSView`, fed `CMSampleBuffer`s straight from the NAL units (decode and display in one) |
  | Windows | Media Foundation's H.264 decoder MFT (DXVA) | The component's Direct2D `draw` with the frame as a bitmap, `redraw` per frame; or a child `HWND` with a D3D11 swap chain if Direct2D can't keep up at 60 fps |
  | Linux | GStreamer (`appsrc ! h264parse ! decodebin`), the GStreamer GTK's video already uses | A `gtk::Picture` given each frame as a `gdk::MemoryTexture` (or `gtk4paintablesink` where installed) |

  The system decoders cover H.264's patent licensing too; bundling a
  software decoder (OpenH264 built from source) would not.
- The page has the device's frame, full screen, rotation, and Stop on both
  sides.
- **Controlling the phone from the computer** (tapping on the mirrored
  screen) isn't requested and isn't proposed:
  - Android would need an `AccessibilityService` dispatching gestures,
    which Google Play restricts.
  - iOS has no API for it.

## Testing (docs/TESTING.md's way)

- **Headless.** The phone's remote page, the computer's Settings switches,
  and Refused/Unsupported answers, all with `dexdrop_remote::set_backend`'s
  fake. The mirror page uses a fake source that emits a known test stream;
  the native view itself is an empty component headless.
- **Engine.** Two engines: a command applied once, a device without
  *Allow remote control* refused, now-playing updates after `Subscribe`,
  the mirror's key-frame request after a dropped frame.
- **Unit.** The per-OS mapping (command → keys, MPRIS replies → state).
- **e2e and checks.** `app/e2e/app.test.ts` opens the remote against the
  CLI as the computer (a CLI `dexdrop remote` that prints what it
  receives). A Linux CI check starts a real MPRIS player (`playerctl`'s
  test player or mpv) under Xvfb and checks that it pauses. Wayland's
  portal and macOS's prompt are checked by hand. Mirroring starts on the
  Android emulator (consent through agent-device) and is checked by frames
  arriving at the CLI.

## Proposed order

1. **Media remote, Windows and Linux** (SMTC, Core Audio, MPRIS,
   PulseAudio), the wire and the phone's page: every piece works without a
   prompt.
2. **macOS media** (media keys, Core Audio, opt-in Music/Spotify titles),
   then **presentations** on all three, sharing the Accessibility prompt
   and the keystroke switch. Wayland's portal comes last of these.
3. **Android's remote MediaSession** (lock screen and volume buttons).
4. **Android screen mirroring**, with the three desktop views.
5. **iPhone screen mirroring** (broadcast extension), if Windows and Linux
   users need it; Mac users have AirPlay.

## Open questions to settle by testing

- Does `MRMediaRemoteSendCommand` work for a third-party, non-sandboxed app
  on macOS 15.4+ / 26? If it does, media control alone wouldn't need the
  Accessibility prompt.
- Do GNOME's and KDE's RemoteDesktop portals keep a keyboard-only session's
  restore token across reboots?
- Can Direct2D bitmaps in NSH's Windows component keep 60 fps at 1080p, or
  does mirroring need the child-`HWND` swap chain?
- How much memory does a Rust TLS client plus VideoToolbox take inside the
  50 MB broadcast extension?
