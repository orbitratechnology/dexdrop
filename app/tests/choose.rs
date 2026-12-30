//! Choosing several nearby devices on Home, headless: a phone with two
//! devices in Bluetooth range (loopback radios standing in for them), a
//! long press on one to start choosing, taps to add and take out, then one
//! send to all of them.

use std::time::Duration;

use dexdrop_core::identity::PeerId;
use dexdrop_net::ble::{self, Radio};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(5);

/// A device in Bluetooth range of the app, for as long as it is kept.
fn device(name: &str, n: u8) -> ble::Loopback {
    let radio = ble::Loopback::default();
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

/// The app on an Android phone, Pixel and Tab nearby.
fn start() -> (Headless, tempfile::TempDir, Vec<ble::Loopback>) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_BLE", "loopback");
    }
    let nearby = vec![device("Pixel", 3), device("Tab", 4)];
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(360.0), px(760.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = Headless::start(config).unwrap();
    app.wait_for_within("label:Send to Pixel", Duration::from_secs(10))
        .unwrap();
    app.wait_for_within("label:Send to Tab", WAIT).unwrap();
    (app, dir, nearby)
}

/// A long press starts choosing: Send and Receive become Cancel and "Send
/// to N devices"; taps add a device and take one out; Cancel ends it.
#[test]
fn a_long_press_chooses_several_devices_and_cancel_ends_it() {
    let (mut app, _dir, _nearby) = start();
    // The list under the radar: scrolled into view.
    app.scroll("id:devices", px(400.0)).ok();
    app.long_press("label:Send to Pixel").unwrap();
    app.wait_for_within("label:Pixel, chosen", WAIT).unwrap();
    app.wait_for_within("label:Send to 1 device", WAIT).unwrap();
    assert!(app.screen().id("id:send").is_err(), "Send stayed");
    // A tap now chooses, not sends.
    app.press("label:Choose Tab").unwrap();
    app.wait_for_within("label:Tab, chosen", WAIT).unwrap();
    app.wait_for_within("label:Send to 2 devices", WAIT)
        .unwrap();
    app.press("label:Pixel, chosen").unwrap();
    app.wait_for_within("label:Choose Pixel", WAIT).unwrap();
    app.wait_for_within("label:Send to 1 device", WAIT).unwrap();

    app.press("label:Cancel").unwrap();
    app.wait_for_within("id:send", WAIT).unwrap();
    app.wait_for_within("label:Send to Pixel", WAIT).unwrap();
    assert!(app.screen().id("label:Tab, chosen").is_err());
}

/// Two devices chosen, then files: Send's button sends to both at once,
/// as one group whose progress counts both.
#[test]
fn chosen_devices_all_get_the_files() {
    let (mut app, dir, _nearby) = start();
    app.long_press("label:Send to Pixel").unwrap();
    app.press("label:Choose Tab").unwrap();
    app.wait_for_within("label:Send to 2 devices", WAIT)
        .unwrap();
    app.press("id:send-chosen").unwrap();

    let file = dir.path().join("plan.pdf");
    std::fs::write(&file, vec![9u8; 4096]).unwrap();
    app.wait_for_within("id:pick-files", WAIT).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("label:Send to 2 devices", WAIT)
        .unwrap();
    app.press("label:Send to 2 devices").unwrap();
    // One group of two transfers (the loopback devices never answer: each
    // stays connecting).
    app.wait_for_within("text:/^Sent to 0 of 2$/", WAIT)
        .unwrap();
}
