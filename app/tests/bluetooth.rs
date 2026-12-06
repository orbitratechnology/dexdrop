//! Bluetooth's state in Settings and in the diagnostics (ADR-018),
//! headless on an Android phone: a radio that runs says it looks for
//! devices; one that cannot start says why, so a phone that finds no one
//! is not silent about it. The radios are loopback stand-ins
//! (`DEXDROP_BLE=loopback`, `refusing:<why>`).

use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(5);

/// The radio is chosen from the environment when the engine starts, which
/// can be after the first frame: one test at a time, holding this for its
/// whole run.
static STARTING: Mutex<()> = Mutex::new(());

/// The app on an Android phone, its radio `radio` (`DEXDROP_BLE`),
/// visible to others or not, on Settings. The guard keeps other tests from
/// changing the environment while this one runs.
fn settings_with(
    radio: &str,
    visible: bool,
) -> (Headless, tempfile::TempDir, MutexGuard<'static, ()>) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            format!(
                r#"{{"local_network_explained":true,"device_name":"Test","visible":{visible}}}"#
            ),
        )
        .unwrap();
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(360.0), px(760.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let starting = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: set under the lock, read by the app as it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_BLE", radio);
        std::env::remove_var("DEXDROP_AWARE");
    }
    let mut app = Headless::start(config).unwrap();
    app.wait_for_within("Nearby", Duration::from_secs(10))
        .unwrap();
    app.press_key("mod+3").unwrap();
    app.wait_for_within("Visible to nearby devices", WAIT)
        .unwrap();
    (app, dir, starting)
}

/// A radio that runs: Settings says it looks; the diagnostics carry its
/// state and its own line.
#[test]
fn settings_say_bluetooth_looks() {
    let (mut app, _dir, _starting) = settings_with("loopback", true);
    app.wait_for_within("text:Bluetooth: looking for devices nearby", WAIT)
        .unwrap();
    assert!(app.screen().id("id:bluetooth-status").is_ok());

    app.press("role:button[Export diagnostics]").unwrap();
    app.wait_for_within("role:dialog[Diagnostics]", WAIT)
        .unwrap();
    app.wait_for_within(
        "text:/\"bluetooth\": \\{\"state\": \"looking\", \"radio\": \"loopback=started/",
        WAIT,
    )
    .unwrap();
}

/// A radio that cannot start: Settings says why, in its words.
#[test]
fn settings_say_why_bluetooth_cannot_look() {
    let (mut app, _dir, _starting) = settings_with(
        "refusing:DexDrop may not use Bluetooth: allow Nearby devices.",
        true,
    );
    app.wait_for_within(
        "text:DexDrop may not use Bluetooth: allow Nearby devices.",
        WAIT,
    )
    .unwrap();
}

/// Hidden from others, the radio does not run, and Settings says so.
/// (Android's switch is the system's own, which headless cannot flip: the
/// device starts hidden.)
#[test]
fn hidden_devices_say_bluetooth_is_off() {
    let (mut app, _dir, _starting) = settings_with("loopback", false);
    app.wait_for_within("text:Bluetooth: off while this device is hidden", WAIT)
        .unwrap();
}
