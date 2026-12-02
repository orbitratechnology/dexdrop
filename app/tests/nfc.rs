//! Tapping phones (docs/NFC.md), headless: `dexdrop_nfc` answered by a fake
//! backend, as NSH recommends for system features (`set_backend`), whose
//! card and reader speak the real exchange (`dexdrop_core::nfc`). One test:
//! the backend is process-wide.
//!
//! - Without NFC nothing shows: no Tap phones, no line on Receive.
//! - Receive shares the invitation it shows while it shows, and says so;
//!   leaving it shares nothing.
//! - NFC switched off: Receive says so, and its button opens the settings.
//! - Tap phones waits in a sheet (Android) that Cancel closes; a phone read
//!   gives its invitation, which sends what was chosen at once.

#[path = "common/shot.rs"]
mod shot;

use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use dexdrop_core::{
    invitation::Invitation,
    nfc::{Card, NfcError, Transceive},
};
use dexdrop_nfc::{Backend, ReadError, State};
use nsh_core::{geometry::size, platform::Os, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// What the fake's reader finds.
#[derive(Clone)]
enum Next {
    /// No phone comes: it waits until cancelled.
    Wait,
    /// A phone whose card shares this.
    Phone(String),
}

#[derive(Default)]
struct Inner {
    card: Option<State>,
    next: Option<Next>,
    cancelled: bool,
    shared: Option<String>,
    settings_opened: bool,
}

/// An Android phone's NFC.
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
        State::Ready
    }

    fn card(&self) -> State {
        self.get(|i| i.card.unwrap_or(State::Ready))
    }

    fn read(&self) -> Result<String, ReadError> {
        let mut inner = self.inner.lock().unwrap();
        inner.cancelled = false;
        loop {
            if inner.cancelled {
                return Err(ReadError::Cancelled);
            }
            if let Some(Next::Phone(text)) = inner.next.clone() {
                let card = Card::new(text.as_bytes()).unwrap();
                return dexdrop_core::nfc::read_text(&mut Phone(card)).map_err(ReadError::Failed);
            }
            inner = self.changed.wait(inner).unwrap();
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

    fn open_settings(&self) {
        self.set(|i| i.settings_opened = true);
    }
}

/// An Android phone on Home.
fn phone(dir: &tempfile::TempDir) -> Headless {
    // SAFETY: every app in this test sets the same values before it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().join("data"));
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app
}

/// From Home with a file picked to Send's "Use a code" page.
fn code_page(app: &mut Headless, dir: &tempfile::TempDir) {
    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.on_pick_paths(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("text:Use a code", Duration::from_secs(5))
        .unwrap();
    app.press("text:Use a code").unwrap();
    app.wait_for_within("label:Code or invitation", Duration::from_secs(5))
        .unwrap();
}

#[test]
fn tapping_phones_hands_over_the_invitation() {
    // Without NFC: nothing to tap, nothing said.
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir);
    app.press("id:receive").unwrap();
    app.wait_for_within("id:take-paste", Duration::from_secs(10))
        .unwrap();
    app.settle();
    assert!(
        app.screen().id("id:tap-share").is_err(),
        "a tap line without NFC"
    );
    assert!(
        app.screen().id("id:take-tap").is_err(),
        "Tap phones without NFC"
    );
    drop(app);

    let fake = Arc::new(Fake::default());
    dexdrop_nfc::set_backend(Some(fake.clone()));
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/nfc"));
    std::fs::create_dir_all(&out).unwrap();

    // Receive shares the invitation it shows, while it shows.
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir);
    let camera = shot::Camera::attach(&mut app);
    app.press("id:receive").unwrap();
    app.wait_for_within("id:tap-share", Duration::from_secs(10))
        .unwrap();
    assert!(app.shows("Or hold the other phone to the back of this one"));
    app.wait_for_within("id:take-tap", Duration::from_secs(5))
        .unwrap();
    for _ in 0..100 {
        if fake.get(|i| i.shared.is_some()) {
            break;
        }
        app.wait_for_within("id:copy-invitation", Duration::from_millis(100))
            .ok();
    }
    let shared = fake
        .get(|i| i.shared.clone())
        .expect("an invitation shared");
    let invitation = Invitation::decode(&shared, 0).expect("the invitation Receive shows");
    assert!(!invitation.for_browser);
    camera.shoot(&mut app, &out, "receive-tap");
    app.back().unwrap();
    app.wait_for_gone("id:tap-share", Duration::from_secs(5))
        .unwrap();
    assert_eq!(fake.get(|i| i.shared.clone()), None, "shared after Receive");

    // NFC off: Receive says so, and opens the settings.
    fake.set(|i| i.card = Some(State::Off));
    app.press("id:receive").unwrap();
    app.wait_for_within("id:tap-settings", Duration::from_secs(10))
        .unwrap();
    assert_eq!(fake.get(|i| i.shared.clone()), None, "shared with NFC off");
    app.press("id:tap-settings").unwrap();
    assert!(fake.get(|i| i.settings_opened));
    app.back().unwrap();
    app.wait_for_gone("id:tap-settings", Duration::from_secs(5))
        .unwrap();
    fake.set(|i| i.card = Some(State::Ready));

    // Tap phones waits for a phone in a sheet; Cancel ends the wait.
    code_page(&mut app, &dir);
    fake.set(|i| i.next = Some(Next::Wait));
    app.press("id:tap-read").unwrap();
    app.wait_for_within("id:tap-waiting", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Hold the phones together"));
    camera.shoot(&mut app, &out, "tap-waiting");
    app.press("id:tap-cancel").unwrap();
    app.wait_for_gone("id:tap-waiting", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().matches("label:Code or invitation").unwrap());

    // The other phone held to this one: its invitation is read, and what
    // was chosen goes to it at once.
    fake.set(|i| i.next = Some(Next::Phone(shared.clone())));
    app.press("id:tap-read").unwrap();
    app.wait_for_within("text:Invitation read.", Duration::from_secs(10))
        .unwrap();
    app.wait_for_gone("label:Code or invitation", Duration::from_secs(10))
        .unwrap();
    dexdrop_nfc::set_backend(None);
}
