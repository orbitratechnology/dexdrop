//! Toasts as NSH builds them (`ToastManager`, `ToastStack`, `Toast`),
//! headless: shown with the alert role, timed out by the manager on the
//! clock, and the first Escape dismisses the newest before Escape goes
//! back.

#[path = "common/window.rs"]
mod window;

use std::time::{Duration, SystemTime};

use nsh_core::{element::Os, geometry::size, prelude::px, time::Clock};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

fn start(env: impl FnOnce(&mut EngineConfig)) -> (Headless, tempfile::TempDir) {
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
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    env(&mut config);
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    (app, dir)
}

/// Copying the invitation says so in a toast: an alert, gone by itself
/// after its 4 s (the manager's timeout, on the manual clock).
#[test]
fn a_toast_shows_then_times_out() {
    let (mut app, _dir) = start(|c| c.clock = Clock::manual(SystemTime::now()));
    app.press("id:receive").unwrap();
    // Copy is there at once, pressable once the invitation is.
    app.wait_for_within("label:QR code invitation", Duration::from_secs(10))
        .unwrap();
    app.press("id:copy-invitation").unwrap();
    app.wait_for("text:Invitation copied.").unwrap();
    assert!(app.screen().id("role:alert").is_ok(), "not an alert");
    app.fast_forward(Duration::from_secs(5)).unwrap();
    app.wait_for_gone("text:Invitation copied.", Duration::from_secs(5))
        .unwrap();
}

/// On a computer, Escape first dismisses the newest toast (its stack hears
/// it), and only then goes back.
#[test]
fn escape_dismisses_a_toast_before_going_back() {
    let (mut app, _dir) = start(|c| {
        c.viewport = size(px(1100.0), px(800.0));
        c.environment.window = c.viewport;
        c.environment.os = Os::MacOs;
        c.environment.platform = Some("macos");
    });
    app.press("id:receive").unwrap();
    // Copy is there at once, pressable once the invitation is.
    app.wait_for_within("label:QR code invitation", Duration::from_secs(10))
        .unwrap();
    app.press("id:copy-invitation").unwrap();
    app.wait_for("text:Invitation copied.").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("text:Invitation copied.", Duration::from_secs(5))
        .unwrap();
    // Still on Receive: the Escape went to the toast.
    assert!(app.screen().id("id:copy-invitation").is_ok());
    app.press_key("escape").unwrap();
    app.wait_for_within("id:receive", Duration::from_secs(5))
        .unwrap();
}

/// (x, y, width, height) of the one view `selector` matches.
fn frame(app: &mut Headless, selector: &str) -> (f32, f32, f32, f32) {
    let id = app
        .screen()
        .id(selector)
        .unwrap_or_else(|e| panic!("{selector}: {e}"));
    let b = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .expect("laid out")
        .bounds;
    (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
}

/// On a phone a toast floats above the bar at the shown page's foot
/// (`ui::foot_bar`), as the Design Guides put it ("above the bottom
/// toolbar"), not over it: a toast raised on Receive and still up back on
/// Home sits above Send and Receive, and Send takes the press (NSH 0.9's
/// tests refuse a press through a cover).
#[test]
fn a_phones_toast_floats_above_the_pages_own_bar() {
    for (os, w, h) in [(Os::Android, 360.0, 760.0), (Os::Ios, 390.0, 844.0)] {
        let (mut app, _dir) = start(|c| {
            c.clock = Clock::manual(SystemTime::now());
            c.viewport = size(px(w), px(h));
            c.environment.window = c.viewport;
            c.environment.os = os;
            c.environment.platform = Some(if os == Os::Ios { "ios" } else { "android" });
        });
        app.press("id:receive").unwrap();
        app.wait_for_within("label:QR code invitation", Duration::from_secs(10))
            .unwrap();
        app.press("id:copy-invitation").unwrap();
        app.wait_for("text:Invitation copied.").unwrap();
        app.back().unwrap();
        app.wait_for_gone("id:copy-invitation", Duration::from_secs(5))
            .unwrap();
        app.settle();
        assert!(app.shows("Invitation copied."), "{os:?}: the toast went");
        let toast = frame(&mut app, "role:alert");
        let send = frame(&mut app, "id:send");
        let receive = frame(&mut app, "id:receive");
        let top = send.1.min(receive.1);
        assert!(
            toast.1 + toast.3 <= top + 0.5,
            "{os:?}: the toast ({toast:?}) covers Send and Receive (from {top})"
        );
        app.press("id:send").unwrap();
        app.wait_for_within("id:pick-files", Duration::from_secs(5))
            .unwrap();
    }
}
