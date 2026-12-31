//! Bringing devices close (ADR-019), headless: a phone with two devices in
//! Bluetooth range (loopback radios standing in for them, their signal set
//! by the test). Every device stays listed; one held close is marked and,
//! with files chosen, sent to after a moment to cancel, on the manual clock.

use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime},
};

use dexdrop_core::identity::PeerId;
use dexdrop_net::ble::{self, Radio};
use nsh_core::{element::Os, geometry::size, prelude::px, time::Clock};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, Screen};

const WAIT: Duration = Duration::from_secs(5);

/// One test at a time: the loopback radios share one room per process, so
/// one test's devices would be heard by another's app.
static ROOM: Mutex<()> = Mutex::new(());

/// Taken first in each test, so it is let go last (its app and devices
/// gone by then).
fn room() -> MutexGuard<'static, ()> {
    ROOM.lock().unwrap_or_else(|e| e.into_inner())
}

/// A row of Send's device list that says its device is close.
const CLOSE_ROW: &str = "text:/^Close by · /";

struct Started {
    app: Headless,
    dir: tempfile::TempDir,
    nearby: [ble::Loopback; 2],
}

/// A device in range of the app, for as long as it is kept.
fn device(radio: ble::Loopback, name: &str, n: u8) -> ble::Loopback {
    radio
        .start(&ble::Card {
            peer_id: PeerId([n; 32]),
            name: name.into(),
            platform: "android".into(),
            avatar: None,
        })
        .unwrap();
    radio
}

/// The app on an Android phone, Pixel in Bluetooth range and Tab over Wi-Fi
/// Aware; `settings` is written as the saved settings.
fn start(settings: &str) -> Started {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("settings.json"), settings).unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_BLE", "loopback");
        std::env::set_var("DEXDROP_AWARE", "loopback");
    }
    let nearby = [
        device(ble::Loopback::default(), "Pixel", 3),
        device(ble::Loopback::aware(""), "Tab", 4),
    ];
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(360.0), px(760.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    config.clock = Clock::manual(SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for_within("label:Send to Pixel", Duration::from_secs(10))
        .unwrap();
    app.wait_for_within("label:Send to Tab", WAIT).unwrap();
    Started { app, dir, nearby }
}

const SETTINGS: &str = r#"{"local_network_explained":true,"device_name":"Test"}"#;

/// Send › a file › Choose device: files chosen, the devices listed.
fn choose_a_file(app: &mut Headless, dir: &tempfile::TempDir) {
    let file = dir.path().join("plan.pdf");
    std::fs::write(&file, vec![9u8; 4096]).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for_within("id:pick-files", WAIT).unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", WAIT).unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("id:device-row", WAIT).unwrap();
}

/// Held close with a file chosen: says whom it sends to with Cancel,
/// still listing every device with the close one marked, and sends once
/// the 3 s are up.
#[test]
fn a_device_held_close_is_sent_to_after_the_wait() {
    let _room = room();
    let Started {
        mut app,
        dir,
        nearby,
        ..
    } = start(SETTINGS);
    choose_a_file(&mut app, &dir);
    assert!(app.screen().id("id:close-send-banner").is_err());

    nearby[0].set_rssi(-40);
    app.wait_for_within("id:close-cancel", WAIT).unwrap();
    let screen = app.screen();
    assert!(screen.matches("label:/^Sending to Pixel/").unwrap());
    assert_eq!(screen.count(CLOSE_ROW).unwrap(), 1, "Pixel marked");
    assert_eq!(screen.count("id:device-row").unwrap(), 2, "Tab gone");
    // Not before its time.
    app.fast_forward(Duration::from_secs(2)).unwrap();
    assert!(app.screen().id("id:close-cancel").is_ok(), "sent early");
    app.fast_forward(Duration::from_millis(1500)).unwrap();
    // The transfer's page, its controls showing.
    app.wait_for_within("id:stop", WAIT).unwrap();
    assert!(app.screen().id("id:close-send-banner").is_err());
    assert!(app.shows("Pixel"));
    // The handover went to Pixel over Bluetooth. Answered with nothing it
    // can open, so the engine does not wait for it on the way out.
    let pixel = &nearby[0];
    app.wait_until("Pixel asked", WAIT, |_| {
        pixel.poll().into_iter().any(|event| match event {
            ble::RadioEvent::Request { id, .. } => {
                pixel.respond(id, &[0]);
                true
            }
            _ => false,
        })
    })
    .unwrap();
}

/// The countdown's bar empties on the UI thread (an animated value, NSH's
/// performance guide: never a signal written every frame): while it runs,
/// the app sends only what screen readers hear once a second, not a
/// commit per tick.
#[test]
fn the_countdown_runs_natively() {
    let _room = room();
    let Started {
        mut app,
        dir,
        nearby,
        ..
    } = start(SETTINGS);
    choose_a_file(&mut app, &dir);
    nearby[0].set_rssi(-40);
    app.wait_for_within("id:close-cancel", WAIT).unwrap();
    app.settle();
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    app.observe(move |_, batch| {
        log.lock().unwrap().extend(
            batch
                .items
                .iter()
                .map(|i| format!("{:.160}", format!("{i:?}"))),
        )
    });
    // A frame at a time, as a device runs it (one forward of 2 s would
    // run every tick in one turn, and commit once).
    for _ in 0..120 {
        app.fast_forward(Duration::from_millis(1000 / 60)).unwrap();
    }
    assert!(app.screen().id("id:close-cancel").is_ok(), "sent early");
    let items = seen.lock().unwrap().clone();
    eprintln!("countdown: {} mount items in 2 s", items.len());
    // A width every 50 ms before (76 in 2 s); now what screen readers
    // hear as the seconds go.
    assert!(
        items.len() <= 8,
        "{} mount items while counting down: {items:#?}",
        items.len()
    );
}

/// Cancel stops it: the file stays chosen, and the device is not offered
/// again until it has moved away and come back.
#[test]
fn cancel_keeps_the_files_and_waits_for_the_device_to_come_back() {
    let _room = room();
    let Started {
        mut app,
        dir,
        nearby,
        ..
    } = start(SETTINGS);
    choose_a_file(&mut app, &dir);
    nearby[0].set_rssi(-40);
    app.wait_for_within("id:close-cancel", WAIT).unwrap();
    app.press("id:close-cancel").unwrap();
    app.wait_for_gone("id:close-send-banner", WAIT).unwrap();
    app.fast_forward(Duration::from_secs(5)).unwrap();
    assert!(app.screen().id("id:stop").is_err(), "sent after Cancel");
    assert!(app.screen().id("id:close-send-banner").is_err());
    assert_eq!(app.screen().count("id:device-row").unwrap(), 2);

    // Away, then back: offered again.
    nearby[0].set_rssi(-80);
    app.wait_for_gone(CLOSE_ROW, WAIT).unwrap();
    nearby[0].set_rssi(-40);
    app.wait_for_within("id:close-cancel", WAIT).unwrap();
}

/// Waits for `done` while the app's clock stands still: the radios' news
/// comes in real time, and a wait on the manual clock would run the
/// countdown on meanwhile.
fn wait_still(app: &mut Headless, what: &str, done: impl Fn(&Screen) -> bool) {
    let deadline = std::time::Instant::now() + WAIT;
    while let Err(e) = app.wait_until(what, Duration::ZERO, &done) {
        assert!(std::time::Instant::now() < deadline, "{e}");
    }
}

/// The device stops being the closest for a moment (another phone passes
/// as close): the countdown waits for it and goes on. Away for longer than
/// the grace, the send is called off, and offered again once it is the
/// closest (not declined).
#[test]
fn a_moment_away_does_not_call_the_send_off() {
    let _room = room();
    let Started {
        mut app,
        dir,
        nearby,
        ..
    } = start(SETTINGS);
    choose_a_file(&mut app, &dir);
    nearby[0].set_rssi(-40);
    app.wait_for_within("id:close-cancel", WAIT).unwrap();

    // Tab passes as close: Pixel is no longer clearly the one.
    nearby[1].set_rssi(-42);
    wait_still(&mut app, "both close", |s| {
        s.count(CLOSE_ROW).unwrap_or(0) == 2
    });
    app.fast_forward(Duration::from_millis(300)).unwrap();
    assert!(
        app.screen().id("id:close-cancel").is_ok(),
        "called off at once"
    );
    // Tab moves on within the grace: Pixel's send goes after all.
    nearby[1].set_rssi(-90);
    wait_still(&mut app, "only Pixel close", |s| {
        s.count(CLOSE_ROW).unwrap_or(0) == 1
    });
    app.fast_forward(Duration::from_millis(500)).unwrap();
    assert!(
        app.screen().id("id:close-cancel").is_ok(),
        "called off late"
    );

    // Away for longer than the grace: called off, nothing sent.
    nearby[1].set_rssi(-42);
    wait_still(&mut app, "both close", |s| {
        s.count(CLOSE_ROW).unwrap_or(0) == 2
    });
    app.fast_forward(Duration::from_millis(500)).unwrap();
    app.wait_for_gone("id:close-send-banner", WAIT).unwrap();
    assert!(
        app.screen().id("id:stop").is_err(),
        "sent while not the one"
    );
    // The closest again: offered again.
    nearby[1].set_rssi(-90);
    app.wait_for_within("id:close-cancel", WAIT).unwrap();
}

/// Two devices as close: neither is guessed. Both are marked, nothing is
/// offered.
#[test]
fn two_devices_as_close_are_marked_and_neither_is_sent_to() {
    let _room = room();
    let Started {
        mut app,
        dir,
        nearby,
        ..
    } = start(SETTINGS);
    choose_a_file(&mut app, &dir);
    nearby[0].set_rssi(-40);
    nearby[1].set_rssi(-42);
    app.wait_until("both marked close by", WAIT, |s| {
        s.count(CLOSE_ROW).unwrap_or(0) == 2
    })
    .unwrap();
    app.fast_forward(Duration::from_secs(4)).unwrap();
    assert!(app.screen().id("id:close-send-banner").is_err());
    assert!(app.screen().id("id:stop").is_err());
}

/// With the setting off, a device held close is marked, never sent to.
#[test]
fn the_setting_off_only_marks_it() {
    let _room = room();
    let Started {
        mut app,
        dir,
        nearby,
        ..
    } = start(r#"{"local_network_explained":true,"device_name":"Test","close_send":false}"#);
    choose_a_file(&mut app, &dir);
    nearby[0].set_rssi(-40);
    app.wait_for_within(CLOSE_ROW, WAIT).unwrap();
    app.fast_forward(Duration::from_secs(4)).unwrap();
    assert!(app.screen().id("id:close-send-banner").is_err());
    assert!(app.screen().id("id:stop").is_err());
}

/// Without files nothing is offered; Home marks the device close by.
#[test]
fn without_files_home_only_marks_it() {
    let _room = room();
    let Started {
        mut app, nearby, ..
    } = start(SETTINGS);
    nearby[0].set_rssi(-40);
    app.wait_for_within("label:Send to Pixel, close by", WAIT)
        .unwrap();
    assert!(app.screen().id("id:close-by").is_ok());
    app.fast_forward(Duration::from_secs(4)).unwrap();
    assert!(app.screen().id("id:close-send-banner").is_err());
}

/// Send's rows say how each device was found.
#[test]
fn send_rows_say_how_each_device_was_found() {
    let _room = room();
    let Started { mut app, dir, .. } = start(SETTINGS);
    choose_a_file(&mut app, &dir);
    app.wait_for_within("text:/Bluetooth/", WAIT).unwrap();
    app.wait_for_within("text:/Wi-Fi Aware/", WAIT).unwrap();
}
