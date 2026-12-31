//! Text sent as a file (FR-037), headless: written or pasted on Send's
//! Text page, it joins the selection as a `.txt` file named by its first
//! line, on a Mac-sized window (a third choice) and on an Android phone
//! (a link under the heading).

#[path = "common/window.rs"]
mod window;

use std::time::Duration;

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

fn start(os: Os, platform: &'static str, w: f32, h: f32) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test here sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(w), px(h));
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(platform);
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    (app, dir)
}

/// Typed and pasted text joins the selection as a file named by its first
/// line, ready for a device.
#[test]
fn text_written_and_pasted_is_sent_as_a_text_file() {
    let (mut app, _dir) = start(Os::MacOs, "macos", 1100.0, 800.0);
    app.press("id:send").unwrap();
    app.wait_for_within("id:pick-text", Duration::from_secs(5))
        .unwrap();
    app.press("id:pick-text").unwrap();
    app.wait_for_within("id:text-entry", Duration::from_secs(5))
        .unwrap();
    app.type_text("id:text-entry", "Meeting at 5\n").unwrap();
    app.set_clipboard(Some("Room 2".into()));
    app.press("id:paste-text").unwrap();
    app.press("id:add-text").unwrap();
    // Back on Send, the text is a file of the selection.
    app.wait_for_within("Meeting at 5.txt", Duration::from_secs(5))
        .unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
}

/// On a small Android phone the sources fill the thumb's reach, so text is
/// a link under Send's heading, and it opens the same page.
#[test]
fn a_phone_offers_text_under_the_heading() {
    let (mut app, _dir) = start(Os::Android, "android", 320.0, 640.0);
    app.press("id:send").unwrap();
    app.wait_for_within("id:pick-text", Duration::from_secs(5))
        .unwrap();
    app.press("id:pick-text").unwrap();
    app.wait_for_within("id:text-entry", Duration::from_secs(5))
        .unwrap();
}
