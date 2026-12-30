//! Bluetooth and Wi-Fi turned on when DexDrop needs them (ADR-021),
//! headless with a fake of the engine's radios
//! (`dexdrop_net::radios::set_backend`): a phone uses the system's own
//! prompts, one at a time, waited for until the app is back in front; a
//! computer asks once with a system alert, then turns them on itself. What
//! the user said no to is asked for again only after the app has been in
//! the background, or when they press "Turn on …"; what the device does
//! not have is never asked for.

use std::{
    collections::HashMap,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use dexdrop_net::radios::{self, Backend, Power, Radio, Switch};
use nsh_core::{element::Os, geometry::size, platform::Lifecycle, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DialogAnswer, Headless};

const WAIT: Duration = Duration::from_secs(5);

/// The radios are the process's: one test at a time.
static ONE: Mutex<()> = Mutex::new(());

/// Radios as a test sets them: `prompts`, a phone's (the system asks;
/// `allow` says whether the user turns it on), else a computer's.
struct Fake {
    power: Mutex<HashMap<Radio, Power>>,
    prompts: bool,
    allow: AtomicBool,
    asked: Mutex<Vec<Radio>>,
    /// How many times a system prompt has shown ([`answer_prompt`]).
    shown: (Mutex<u32>, Condvar),
}

impl Fake {
    fn new(prompts: bool, radios: &[(Radio, Power)]) -> Arc<Fake> {
        Arc::new(Fake {
            power: Mutex::new(radios.iter().copied().collect()),
            prompts,
            allow: AtomicBool::new(true),
            asked: Mutex::new(Vec::new()),
            shown: (Mutex::new(0), Condvar::new()),
        })
    }

    fn asked(&self) -> Vec<Radio> {
        self.asked.lock().unwrap().clone()
    }

    fn prompt_shown(&self) {
        *self.shown.0.lock().unwrap() += 1;
        self.shown.1.notify_all();
    }
}

impl Backend for Fake {
    fn power(&self, radio: Radio) -> Power {
        *self
            .power
            .lock()
            .unwrap()
            .get(&radio)
            .unwrap_or(&Power::Missing)
    }

    fn system_prompt(&self, _: Radio) -> bool {
        self.prompts
    }

    fn switch_on(&self, radio: Radio) -> Switch {
        let shown = *self.shown.0.lock().unwrap();
        self.asked.lock().unwrap().push(radio);
        if !self.prompts || self.allow.load(Ordering::SeqCst) {
            self.power.lock().unwrap().insert(radio, Power::On);
        }
        if !self.prompts {
            return Switch::On;
        }
        // As on a phone that is quick to show it: the app has left the front
        // for the system's prompt before this call returns.
        let _ = self
            .shown
            .1
            .wait_timeout_while(self.shown.0.lock().unwrap(), WAIT, |now| *now == shown);
        Switch::Asked
    }
}

/// The app on `os` with `fake`'s radios, on Home.
fn start(os: Os, fake: &Arc<Fake>) -> (Headless, tempfile::TempDir, MutexGuard<'static, ()>) {
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    radios::set_backend(Some(fake.clone()));
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: set under the lock, read by the app as it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_BLE", "none");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    let phone = matches!(os, Os::Android | Os::Ios);
    if phone {
        config.viewport = size(px(390.0), px(844.0));
    }
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(match os {
        Os::Android => "android",
        Os::Ios => "ios",
        _ => "linux",
    });
    let mut app = Headless::start(config).unwrap();
    // The alert may come with the first screen: it is the test's to answer.
    app.answer_dialogs_myself();
    app.wait_for_within("Nearby", Duration::from_secs(10))
        .unwrap();
    (app, dir, one)
}

/// Lets the app work until `f` holds.
fn until(app: &mut Headless, what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    panic!("never: {what}");
}

/// The system's prompt shown and answered: the app leaves the front and
/// comes back.
fn answer_prompt(app: &mut Headless, fake: &Fake) {
    app.set_environment("prompt shown", |e| e.lifecycle = Lifecycle::Inactive)
        .unwrap();
    fake.prompt_shown();
    app.set_environment("prompt answered", |e| e.lifecycle = Lifecycle::Active)
        .unwrap();
}

fn lifecycle(app: &mut Headless, now: Lifecycle) {
    app.set_environment("lifecycle", |e| e.lifecycle = now)
        .unwrap();
}

/// A phone with Bluetooth and Wi-Fi off: the system's prompts, Bluetooth
/// first, each waited for; both on, Home offers nothing. Location (not
/// needed on this phone) is never asked for.
#[test]
fn a_phone_asks_the_systems_way_one_radio_at_a_time() {
    let fake = Fake::new(
        true,
        &[(Radio::Bluetooth, Power::Off), (Radio::Wifi, Power::Off)],
    );
    let (mut app, _dir, _one) = start(Os::Android, &fake);
    until(&mut app, "Bluetooth asked for", || {
        fake.asked() == [Radio::Bluetooth]
    });
    answer_prompt(&mut app, &fake);
    until(&mut app, "then Wi-Fi", || {
        fake.asked() == [Radio::Bluetooth, Radio::Wifi]
    });
    answer_prompt(&mut app, &fake);
    until(&mut app, "both on", || {
        fake.power(Radio::Bluetooth) == Power::On && fake.power(Radio::Wifi) == Power::On
    });
    // No alert of the app's own on a phone.
    assert!(app.pending_dialog().is_none());
    app.wait_for_gone("id:turn-on", WAIT).unwrap();
    assert!(!fake.asked().contains(&Radio::Location));
    radios::set_backend(None);
}

/// Said no to: not asked again while the app stays in front; Home offers
/// "Turn on …", which asks again; so does coming back from the background.
#[test]
fn a_radio_said_no_to_is_asked_again_only_when_it_matters() {
    let fake = Fake::new(
        true,
        &[(Radio::Bluetooth, Power::Off), (Radio::Wifi, Power::On)],
    );
    fake.allow.store(false, Ordering::SeqCst);
    let (mut app, _dir, _one) = start(Os::Android, &fake);
    until(&mut app, "Bluetooth asked for", || fake.asked().len() == 1);
    answer_prompt(&mut app, &fake);
    app.wait_for_within("id:turn-on", WAIT).unwrap();
    app.wait_for_within("label:Turn on Bluetooth", WAIT)
        .unwrap();

    // In front again after a moment away (a notification shade): not
    // asked again.
    answer_prompt(&mut app, &fake);
    let _ = app.wait_for_within("id:never-shown", Duration::from_millis(500));
    assert_eq!(fake.asked().len(), 1, "asked again while in front");

    // Receive needs it, but the user said no: not asked again either.
    app.press("id:show-code").ok();
    let _ = app.wait_for_within("id:never-shown", Duration::from_millis(500));
    assert_eq!(fake.asked().len(), 1, "Receive asked again");
    app.press_key("Escape").ok();

    // Back from the background: asked again.
    lifecycle(&mut app, Lifecycle::Background);
    lifecycle(&mut app, Lifecycle::Active);
    until(&mut app, "asked on return", || fake.asked().len() == 2);
    answer_prompt(&mut app, &fake);
    app.wait_for_within("id:turn-on", WAIT).unwrap();

    // "Turn on Bluetooth" asks again, now allowed.
    fake.allow.store(true, Ordering::SeqCst);
    app.press("id:turn-on").unwrap();
    until(&mut app, "asked from Home", || fake.asked().len() == 3);
    answer_prompt(&mut app, &fake);
    app.wait_for_gone("id:turn-on", WAIT).unwrap();
    assert_eq!(fake.power(Radio::Bluetooth), Power::On);
    radios::set_backend(None);
}

/// A computer asks once, with a system alert for all that is off, then
/// turns them on itself. "Not Now" leaves Home's button, which asks again.
#[test]
fn a_computer_asks_once_with_an_alert_then_turns_them_on() {
    let fake = Fake::new(
        false,
        &[(Radio::Bluetooth, Power::Off), (Radio::Wifi, Power::Off)],
    );
    let (mut app, _dir, _one) = start(Os::Linux, &fake);
    let launch = alert(&mut app);
    assert_eq!(launch.as_deref(), Some("Turn On Bluetooth and Wi-Fi?"));
    app.answer_dialog(DialogAnswer::Press("Not Now".into()))
        .unwrap();
    app.wait_for_within("label:Turn on Bluetooth and Wi-Fi", WAIT)
        .unwrap();
    assert!(fake.asked().is_empty(), "turned on after Not Now");

    app.press("id:turn-on").unwrap();
    assert_eq!(
        alert(&mut app).as_deref(),
        Some("Turn On Bluetooth and Wi-Fi?")
    );
    app.answer_dialog(DialogAnswer::Press("Turn On".into()))
        .unwrap();
    until(&mut app, "both turned on", || {
        fake.asked() == [Radio::Bluetooth, Radio::Wifi]
    });
    app.wait_for_gone("id:turn-on", WAIT).unwrap();
    radios::set_backend(None);
}

/// The title of the system alert the app shows, once it shows.
fn alert(app: &mut Headless) -> Option<String> {
    for _ in 0..100 {
        if let Some(dialog) = app.pending_dialog() {
            return dialog.title.clone();
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    None
}

/// What the device does not have, or what the system answers for itself
/// (an iPhone), is never asked for, and Home offers nothing.
#[test]
fn what_the_device_lacks_is_never_asked_for() {
    let fake = Fake::new(
        true,
        &[
            (Radio::Bluetooth, Power::Missing),
            (Radio::Wifi, Power::Unknown),
        ],
    );
    let (mut app, _dir, _one) = start(Os::Ios, &fake);
    let _ = app.wait_for_within("id:never-shown", Duration::from_secs(1));
    assert!(fake.asked().is_empty());
    assert!(app.screen().id("id:turn-on").is_err());
    radios::set_backend(None);
}
