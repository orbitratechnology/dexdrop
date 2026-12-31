//! Sending to several devices, headless: a computer with two devices it
//! knows, files dropped on Send, then each device tapped in the list.

#[path = "common/window.rs"]
mod window;

use std::time::Duration;

use dexdrop_core::{
    identity::PeerId,
    store::{KnownPeer, KnownPeers},
};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

fn known(name: &str, n: u8) -> KnownPeer {
    KnownPeer {
        peer_id: PeerId([n; 32]),
        name: name.into(),
        platform: "linux".into(),
        key: [n; 32],
        relay: None,
        last_seen: 1_700_000_000,
        avatar: None,
    }
}

/// The app on a Mac-sized window, knowing Desk and Laptop (listed as
/// devices over the internet).
fn start() -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test","internet":true}"#,
        )
        .unwrap();
        KnownPeers {
            peers: vec![known("Desk", 1), known("Laptop", 2)],
        }
        .save(&state.join("known-devices.json"))
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    (app, dir)
}

/// Tapping a device sends to it and the list stays: another tap sends to
/// another device, each row says how its transfer goes, and the progress
/// shows them all.
#[test]
fn tapping_devices_one_after_another_sends_to_each() {
    let (mut app, dir) = start();
    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.drop_files("id:pick-files", vec![format!("file://{}", file.display())])
        .unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("label:Send to Desk", Duration::from_secs(5))
        .unwrap();

    app.press("label:Send to Desk").unwrap();
    // Sent (it says how it goes); the list is still there.
    app.wait_for_within("label:/^Desk, /", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().id("label:Send to Laptop").is_ok());
    assert!(app.screen().id("id:see-progress").is_ok());

    app.press("label:Send to Laptop").unwrap();
    app.wait_for_within("label:/^Laptop, /", Duration::from_secs(5))
        .unwrap();

    // Both, together.
    app.press("id:see-progress").unwrap();
    app.wait_for_within("text:/^Sent to \\d of 2$/", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().id("label:/^Desk, /").is_ok());
    assert!(app.screen().id("label:/^Laptop, /").is_ok());
}

/// On a small phone (Android, 320 × 640) the device list starts high
/// enough that a device's row is clear of the tab bar floating over the
/// bottom 96 pt: CI's emulator once tapped a row there and hit History.
#[test]
fn devices_clear_the_tab_bar_on_a_small_phone() {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test","internet":true}"#,
        )
        .unwrap();
        KnownPeers {
            peers: vec![known("Desk", 1)],
        }
        .save(&state.join("known-devices.json"))
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(320.0), px(640.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();

    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("label:Send to Desk", Duration::from_secs(5))
        .unwrap();
    let id = app.screen().id("label:Send to Desk").unwrap();
    let row = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .expect("laid out")
        .bounds;
    let bottom = row.origin.y.0 + row.size.height.0;
    assert!(
        bottom <= 640.0 - 96.0,
        "the row ends at {bottom} pt, under the tab bar"
    );
}

/// The device list from the keyboard: Down highlights a device, Return
/// sends to it.
#[test]
fn arrows_and_return_send_to_a_device() {
    let (mut app, dir) = start();
    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.drop_files("id:pick-files", vec![format!("file://{}", file.display())])
        .unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    // Return on Send goes on to the devices.
    app.press_key("enter").unwrap();
    app.wait_for_within("label:Send to Laptop", Duration::from_secs(5))
        .unwrap();
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    // Desk and Laptop, in that order: the second is Laptop.
    app.wait_for_within("label:/^Laptop, /", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().id("label:Send to Desk").is_ok());
}

/// FR-072: on mobile data (the system calls the link expensive), sending
/// to a device over the internet asks first; Cancel sends nothing. Back on
/// Wi-Fi it sends at once.
#[test]
fn mobile_data_asks_before_sending_over_the_internet() {
    use nsh_core::platform::{Network, NetworkKind};
    use nsh_testing::DialogAnswer;

    let (mut app, dir) = start();
    app.set_environment("setNetworkState(cellular, expensive)", |e| {
        e.network = Network::new(NetworkKind::Cellular).expensive(true);
    })
    .unwrap();
    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.drop_files("id:pick-files", vec![format!("file://{}", file.display())])
        .unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("label:Send to Desk", Duration::from_secs(5))
        .unwrap();

    app.answer_dialogs_myself();
    app.press("label:Send to Desk").unwrap();
    let dialog = app.pending_dialog().expect("an alert").clone();
    assert_eq!(dialog.title.as_deref(), Some("Send over mobile data?"));
    app.answer_dialog(DialogAnswer::Press("Cancel".into()))
        .unwrap();
    app.settle();
    assert!(
        app.screen().id("label:/^Desk, /").is_err(),
        "sent after Cancel"
    );

    app.press("label:Send to Desk").unwrap();
    app.answer_dialog(DialogAnswer::Press("Send".into()))
        .unwrap();
    app.wait_for_within("label:/^Desk, /", Duration::from_secs(5))
        .unwrap();

    // On Wi-Fi: no question.
    app.set_environment("setNetworkState(wifi)", |e| {
        e.network = Network::new(NetworkKind::Wifi);
    })
    .unwrap();
    app.press("label:Send to Laptop").unwrap();
    assert!(app.pending_dialog().is_none(), "asked on Wi-Fi");
    app.wait_for_within("label:/^Laptop, /", Duration::from_secs(5))
        .unwrap();
}

/// Files dropped anywhere in the window go to Send: on Home, on another
/// tab, on Send itself (one target around everything, so no part of a page
/// refuses them, as Windows does where it finds no target on the way up).
#[test]
fn files_dropped_anywhere_go_to_send() {
    let (mut app, dir) = start();
    let file = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, vec![7u8; 1024]).unwrap();
        format!("file://{}", path.display())
    };
    // Home: Send opens with the file.
    app.drop_files("text:Nearby", vec![file("a.pdf")]).unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.wait_for("a.pdf").unwrap();
    // Another tab: back to Send, the file added.
    app.press_key("mod+2").unwrap();
    app.wait_for("Files you send and receive show up here.")
        .unwrap();
    app.drop_files(
        "text:Files you send and receive show up here.",
        vec![file("b.pdf")],
    )
    .unwrap();
    app.wait_for_within("b.pdf", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("a.pdf"));
    // Send itself: added where it is.
    app.drop_files("text:a.pdf", vec![file("c.pdf")]).unwrap();
    app.wait_for_within("c.pdf", Duration::from_secs(5))
        .unwrap();
}
