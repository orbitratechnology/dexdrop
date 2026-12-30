//! Tapping phones (docs/NFC.md, ADR-015), headless: `dexdrop_nfc` answered
//! by a fake backend, as NSH recommends for system features
//! (`set_backend`), whose card and reader speak the real exchange
//! (`dexdrop_core::nfc`). One test: the backend is process-wide.
//!
//! - Without NFC nothing shows and nothing is shared.
//! - Android is readable on any page while in front: an invitation to send
//!   to it, kept after Receive closes its own; nothing in the background.
//! - Send › choose files › touch phones: Android reads by itself (and is
//!   not readable meanwhile), and the files go to the phone read, with no
//!   device to choose. *Sending to an iPhone?* shows a sender's invitation,
//!   which the phone then shares.
//! - An iPhone sends with one button (iOS shows its own sheet).
//! - Receive's *Tap phones* (taking a sender's files) waits in a sheet on
//!   Android that Cancel closes.
//! - What goes wrong says so in plain words, for where it happened, and
//!   the files stay chosen: a phone that shares nothing, one that is
//!   sending too, an invitation that expired. A read that could not go on
//!   lets the phone be read meanwhile and starts again by itself.
//! - NFC switched off and on while DexDrop stays in front (quick settings)
//!   swaps *NFC settings* in and out at once.
//! - On an iPhone the words are Apple's: "hold near", "scan".

#[path = "common/shot.rs"]
mod shot;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use dexdrop_core::{
    invitation::Invitation,
    naming::ConflictPolicy,
    nfc::{Card, NfcError, Transceive},
};
use dexdrop_net::{Command, Event, TransferState};
use dexdrop_nfc::{Backend, ReadError, State, Unavailable};
use nsh_core::{
    geometry::size,
    platform::{Lifecycle, Os},
    prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

#[derive(Default)]
struct Inner {
    /// An iPhone: reads with iOS's sheet, is never read.
    iphone: bool,
    /// NFC switched off (Android).
    off: bool,
    /// Bumped whenever `off` changes, for `wait_for_change`.
    switches: u64,
    /// The card of the phone held to this one, read once.
    phone: Option<String>,
    /// A phone held to this one that shares nothing, read once.
    silent_phone: bool,
    /// What the next read answers at once.
    fail_next: Option<ReadError>,
    cancelled: bool,
    shared: Option<String>,
    settings_opened: bool,
}

/// A phone's NFC.
#[derive(Default)]
struct Fake {
    inner: Mutex<Inner>,
    changed: Condvar,
}

/// The other phone's card, read over the real exchange.
struct Phone(Card);

impl Transceive for Phone {
    fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError> {
        Ok(self.0.respond(apdu))
    }
}

/// A phone sharing nothing: Android's card with no table ("not found").
struct Silent;

impl Transceive for Silent {
    fn transceive(&mut self, _: &[u8]) -> Result<Vec<u8>, NfcError> {
        Ok(dexdrop_core::nfc::SW_NOT_FOUND.to_vec())
    }
}

impl Fake {
    fn set(&self, f: impl FnOnce(&mut Inner)) {
        f(&mut self.inner.lock().unwrap());
        self.changed.notify_all();
    }

    fn get<T>(&self, f: impl FnOnce(&Inner) -> T) -> T {
        f(&self.inner.lock().unwrap())
    }
}

impl Backend for Fake {
    fn reader(&self) -> State {
        if self.get(|i| i.off && !i.iphone) {
            State::Off
        } else {
            State::Ready
        }
    }

    fn card(&self) -> State {
        match self.get(|i| (i.iphone, i.off)) {
            (true, _) => State::Unavailable,
            (false, true) => State::Off,
            (false, false) => State::Ready,
        }
    }

    fn system_sheet(&self) -> bool {
        self.get(|i| i.iphone)
    }

    fn read(&self, keep: &dyn Fn() -> bool) -> Result<String, ReadError> {
        let mut inner = self.inner.lock().unwrap();
        inner.cancelled = false;
        loop {
            if inner.cancelled || !keep() {
                return Err(ReadError::Cancelled);
            }
            if let Some(err) = inner.fail_next.take() {
                return Err(err);
            }
            if inner.off {
                return Err(ReadError::Off);
            }
            if let Some(text) = inner.phone.take() {
                let card = Card::new(text.as_bytes()).unwrap();
                return dexdrop_core::nfc::read_text(&mut Phone(card)).map_err(ReadError::Failed);
            }
            if std::mem::take(&mut inner.silent_phone) {
                return dexdrop_core::nfc::read_text(&mut Silent).map_err(ReadError::Failed);
            }
            inner = self
                .changed
                .wait_timeout(inner, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }

    fn cancel(&self) {
        self.set(|i| i.cancelled = true);
    }

    fn share(&self, invitation: Option<&str>) -> Result<(), String> {
        let invitation = invitation.map(str::to_owned);
        self.set(|i| i.shared = invitation);
        Ok(())
    }

    fn open_settings(&self) -> Result<(), dexdrop_nfc::NoSettings> {
        self.set(|i| i.settings_opened = true);
        Ok(())
    }

    fn wait_for_change(&self, timeout: Duration) -> Option<bool> {
        let deadline = std::time::Instant::now() + timeout;
        let mut inner = self.inner.lock().unwrap();
        let seen = inner.switches;
        while inner.switches == seen {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Some(false);
            }
            inner = self.changed.wait_timeout(inner, left).unwrap().0;
        }
        Some(true)
    }
}

impl Fake {
    /// NFC switched on or off outside the app (quick settings).
    fn switch(&self, off: bool) {
        self.set(|i| {
            i.off = off;
            i.switches += 1;
        });
    }
}

/// A phone on Home: Android or an iPhone.
fn phone(dir: &tempfile::TempDir, os: Os) -> Headless {
    // SAFETY: every app in this test sets the same values before it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
    }
    let data = dir.path().join("data");
    // The local-network explanation (iOS) is not what this test is about.
    for state in [data.clone(), data.join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true}"#,
        )
        .unwrap();
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(data);
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(if os == Os::Ios { "ios" } else { "android" });
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app
}

/// The other phone, an engine on loopback: its invitation to send to it
/// (its address the loopback one this test can reach), and its events.
async fn other_phone(
    dir: &std::path::Path,
) -> (
    dexdrop_net::EngineHandle,
    tokio::sync::mpsc::UnboundedReceiver<Event>,
    tokio::sync::oneshot::Receiver<()>,
    String,
) {
    let mut config = dexdrop_net::EngineConfig::new(
        dir.join("pixel-state"),
        dir.join("pixel-downloads"),
        "android",
    );
    config.discovery = false;
    config.listen = IpAddr::V4(Ipv4Addr::LOCALHOST);
    config.key_storage = dexdrop_core::keystore::KeyStorage::File;
    config.default_device_name = "Pixel".into();
    let (engine, mut events, done) = dexdrop_net::spawn(config).await.unwrap();
    let port = loop {
        if let Some(Event::Status(s)) = events.recv().await {
            break s.port;
        }
    };
    engine.send(Command::CreateInvitation);
    let text = loop {
        if let Some(Event::Invitation(view)) = events.recv().await {
            break view.text;
        }
    };
    let mut inv = Invitation::decode(&text, 0).unwrap();
    inv.addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
    (engine, events, done, inv.encode())
}

/// From Home, Send with a file chosen.
fn choose_a_file(app: &mut Headless, dir: &tempfile::TempDir) {
    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
}

/// Waits (at most 5 s) until the fake says `what`.
fn until(app: &mut Headless, fake: &Fake, what: &str, f: impl Fn(&Inner) -> bool) {
    for _ in 0..100 {
        if fake.get(&f) {
            return;
        }
        // Lets the app's work (the engine's answer, a read) arrive.
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    panic!("the fake never said: {what}");
}

/// Waits (at most 10 s) until some text on screen says `part`.
fn says(app: &mut Headless, part: &str) {
    for _ in 0..200 {
        if app.screen().texts().iter().any(|t| t.contains(part)) {
            return;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    panic!("never said {part:?}: {:?}", app.screen().texts());
}

/// Nothing on screen reads like an error from the platform.
fn nothing_technical(app: &Headless) {
    for text in app.screen().texts() {
        for word in ["Exception", "NSError", "os error", "panicked", "::", "0x"] {
            assert!(!text.contains(word), "technical words on screen: {text}");
        }
    }
}

/// A sender's invitation from another phone, valid for ten minutes.
fn senders_invitation() -> String {
    Invitation {
        peer_id: dexdrop_core::identity::PeerId([3; 32]),
        name: "Pixel".into(),
        addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9)],
        token: [5; 16],
        expires: dexdrop_core::unix_now() + 600,
        remote: None,
        direct: None,
        for_browser: true,
    }
    .encode()
}

/// What the fake shares, as an invitation.
fn shared(fake: &Fake) -> Option<Invitation> {
    fake.get(|i| i.shared.clone())
        .map(|text| Invitation::decode(&text, 0).expect("an invitation"))
}

#[test]
fn tapping_phones_sends_with_no_device_to_choose() {
    // Without NFC: nothing to tap, nothing shared.
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir, Os::Android);
    choose_a_file(&mut app, &dir);
    app.settle();
    assert!(app.screen().id("id:tap-send").is_err(), "a tap without NFC");
    drop(app);

    let fake = Arc::new(Fake::default());
    dexdrop_nfc::set_backend(Some(fake.clone()));
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/nfc"));
    std::fs::create_dir_all(&out).unwrap();

    // Android in front, on Home: readable, with an invitation to send here.
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir, Os::Android);
    let camera = shot::Camera::attach(&mut app);
    until(&mut app, &fake, "an invitation shared on Home", |i| {
        i.shared.is_some()
    });
    let mine = shared(&fake).unwrap();
    assert!(!mine.for_browser, "Home shares an invitation to send here");

    // In the background it shares nothing; back in front, again.
    app.set_environment("background", |e| e.lifecycle = Lifecycle::Background)
        .unwrap();
    until(&mut app, &fake, "nothing shared in the background", |i| {
        i.shared.is_none()
    });
    app.set_environment("active", |e| e.lifecycle = Lifecycle::Active)
        .unwrap();
    until(&mut app, &fake, "shared again in front", |i| {
        i.shared.is_some()
    });

    // Receive says so; leaving it (which closes its invitations) keeps the
    // phone readable with a new one.
    app.press("id:receive").unwrap();
    app.wait_for_within("id:tap-share", Duration::from_secs(10))
        .unwrap();
    camera.shoot(&mut app, &out, "receive-tap");
    app.back().unwrap();
    app.wait_for_gone("id:tap-share", Duration::from_secs(5))
        .unwrap();
    until(&mut app, &fake, "readable after Receive", |i| {
        i.shared.is_some()
    });

    // Send with a file: the phone reads by itself, so it is not read.
    choose_a_file(&mut app, &dir);
    app.wait_for_within("id:tap-send", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Tap to send"));
    assert!(
        app.screen().id("id:tap-read").is_err(),
        "a button on Android"
    );
    until(&mut app, &fake, "nothing shared while reading", |i| {
        i.shared.is_none()
    });
    camera.shoot(&mut app, &out, "send-tap");

    // A phone that shares nothing, then one that is sending too: each says
    // what to do on it, worded for Send, and the file stays chosen.
    fake.set(|i| i.silent_phone = true);
    says(&mut app, "The other phone isn't ready to receive.");
    fake.set(|i| i.phone = Some(senders_invitation()));
    says(&mut app, "That phone is sending, not receiving.");
    assert!(
        app.screen().id("id:tap-send").is_ok(),
        "the file is still chosen"
    );
    nothing_technical(&app);
    app.settle();
    camera.shoot(&mut app, &out, "send-tap-not-ready");

    // A read that could not go on (the radio restarted): the phone can be
    // read meanwhile, and reads again by itself a moment later.
    fake.set(|i| i.fail_next = Some(ReadError::Unavailable(Unavailable::Interrupted)));
    until(&mut app, &fake, "readable while reading pauses", |i| {
        i.shared.is_some()
    });
    until(&mut app, &fake, "reading again", |i| i.shared.is_none());
    nothing_technical(&app);

    // NFC switched off from quick settings, DexDrop still in front: the
    // way to its settings shows at once; switched on, the tap is back.
    fake.switch(true);
    app.wait_for_within("id:tap-settings", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().id("id:tap-send").is_err());
    app.settle();
    camera.shoot(&mut app, &out, "send-tap-off");
    app.press("id:tap-settings").unwrap();
    until(&mut app, &fake, "the settings opened", |i| {
        i.settings_opened
    });
    fake.switch(false);
    app.wait_for_within("id:tap-send", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().id("id:tap-settings").is_err());

    // Sending to an iPhone: this phone shows a sender's invitation and
    // shares it for the iPhone to read on Receive.
    app.press("id:tap-to-iphone").unwrap();
    app.wait_for_within("id:browser-invitation", Duration::from_secs(10))
        .unwrap();
    assert!(app.shows("Or hold the phones back to back"));
    camera.shoot(&mut app, &out, "shown-invitation");
    until(&mut app, &fake, "a sender's invitation shared", |i| {
        i.shared
            .as_deref()
            .and_then(|t| Invitation::decode(t, 0).ok())
            .is_some_and(|inv| inv.for_browser)
    });
    app.press("id:cancel-browser").unwrap();
    app.wait_for_gone("id:browser-invitation", Duration::from_secs(10))
        .unwrap();
    app.wait_for_within("id:done", Duration::from_secs(10))
        .unwrap();
    app.press("id:done").unwrap();
    app.wait_for_within("id:send", Duration::from_secs(5))
        .unwrap();

    // Touching the other phone sends to it, with no device to choose: it
    // asks its user, accepts, and has the file.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (pixel, mut events, _done, theirs) = rt.block_on(other_phone(dir.path()));
    // The two failed reads' toasts are still up: they float above Home's
    // Send and Receive (`ui::foot_bar`), so Send takes the press (NSH 0.9
    // refuses a press through a cover, `ERR_NSH_TEST_COVERED`).
    choose_a_file(&mut app, &dir);
    app.wait_for_within("id:tap-send", Duration::from_secs(5))
        .unwrap();
    fake.set(|i| i.phone = Some(theirs.clone()));
    app.wait_for_gone("id:tap-send", Duration::from_secs(10))
        .unwrap();
    assert!(app.screen().id("id:next").is_err(), "a device to choose");
    app.wait_for_within("Pixel", Duration::from_secs(5))
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                match events.recv().await {
                    Some(Event::Request(r)) => pixel.send(Command::Respond {
                        id: r.id,
                        accept: true,
                        trust: false,
                        conflict: ConflictPolicy::KeepBoth,
                    }),
                    Some(Event::Transfer(t)) if t.state == TransferState::Completed => break,
                    Some(Event::Transfer(t)) if t.state.is_finished() => {
                        panic!("the tapped phone's transfer ended: {:?}", t.state)
                    }
                    Some(_) => {}
                    None => panic!("the tapped phone stopped"),
                }
            }
        })
        .await
        .expect("received in time");
    });
    let got = dir.path().join("pixel-downloads").join("talk.pdf");
    assert_eq!(std::fs::read(&got).unwrap(), vec![7u8; 4096]);
    camera.shoot(&mut app, &out, "sent-by-tap");
    until(&mut app, &fake, "readable again after sending", |i| {
        i.shared.is_some()
    });

    // Receive's Tap phones (a sender's files): Android's sheet, and Cancel.
    app.wait_for_within("id:done", Duration::from_secs(5))
        .unwrap();
    app.press("id:done").unwrap();
    app.wait_for_within("id:receive", Duration::from_secs(5))
        .unwrap();
    app.press("id:receive").unwrap();
    app.wait_for_within("id:take-open", Duration::from_secs(10))
        .unwrap();
    app.press("id:take-open").unwrap();
    app.wait_for_within("id:take-tap", Duration::from_secs(5))
        .unwrap();
    app.press("id:take-tap").unwrap();
    app.wait_for_within("id:tap-waiting", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Hold the phones together"));
    camera.shoot(&mut app, &out, "tap-waiting");
    app.press("id:tap-cancel").unwrap();
    app.wait_for_gone("id:tap-waiting", Duration::from_secs(5))
        .unwrap();
    drop(app);

    // An iPhone: never read; Send has one button, and the phone it reads
    // gets the files at once.
    fake.set(|i| {
        i.iphone = true;
        i.shared = None;
    });
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir, Os::Ios);
    choose_a_file(&mut app, &dir);
    app.wait_for_within("id:tap-read", Duration::from_secs(5))
        .unwrap();
    // Apple's words: hold near and scan, not tap.
    assert!(app.shows("Hold near to send"));
    assert!(app.shows("Scan an Android phone"));
    assert!(!app.shows("Tap to send"));
    assert!(app.screen().id("id:tap-to-iphone").is_err());
    assert_eq!(fake.get(|i| i.shared.clone()), None, "an iPhone shared");
    let (_pixel, _events, _done, theirs) = rt.block_on(other_phone(dir.path()));
    fake.set(|i| i.phone = Some(theirs));
    app.press("id:tap-read").unwrap();
    app.wait_for_gone("id:tap-send", Duration::from_secs(10))
        .unwrap();

    drop(app);

    // Receive's *Scan their phone* on a phone that offers nothing: worded
    // for taking files, with no sheet of the app's own (iOS shows one).
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir, Os::Ios);
    app.press("id:receive").unwrap();
    app.wait_for_within("id:take-open", Duration::from_secs(10))
        .unwrap();
    app.press("id:take-open").unwrap();
    app.wait_for_within("id:take-tap", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Scan their phone"));
    fake.set(|i| i.silent_phone = true);
    app.press("id:take-tap").unwrap();
    says(&mut app, "The other phone isn't offering files.");
    assert!(
        app.screen().id("id:tap-waiting").is_err(),
        "iOS shows its own sheet"
    );
    nothing_technical(&app);
    app.settle();
    camera.shoot(&mut app, &out, "take-tap-not-offering");
    dexdrop_nfc::set_backend(None);
}
