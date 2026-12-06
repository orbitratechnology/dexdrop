//! Universal Clipboard on phones (ADR-024), headless:
//!
//! - An iPhone: something copied in another app (the clipboard's change
//!   counter moved, which reading asks nothing for) makes Home offer "Send
//!   what you copied"; a tap sends it (iOS may ask to allow the paste).
//!   Settings shows Images too and says why it takes a tap.
//! - An Android phone: no Images too (its clipboard carries text), and
//!   Settings says copies go while DexDrop is open.
//!
//! One test: the fake change counter is process-wide.

use std::time::Duration;

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(5);

fn phone(os: Os) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Phone","clipboard":{"enabled":true}}"#,
        )
        .unwrap();
    }
    // SAFETY: every app here sets the same values before it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(if os == Os::Ios { "ios" } else { "android" });
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    (app, dir)
}

#[test]
fn phones_offer_or_explain_universal_clipboard() {
    // An iPhone: its counter read when DexDrop starts, nothing offered.
    dexdrop_app::set_clipboard_count_for_tests(Some(10));
    dexdrop_app::set_clipboard_for_tests(Some((Vec::new(), None)));
    let (mut app, _dir) = phone(Os::Ios);
    // Its settings read (Universal Clipboard on), back on Home.
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:clipboard-images", WAIT).unwrap();
    app.press_key("mod+1").unwrap();
    app.wait_for_within("Nearby", WAIT).unwrap();
    assert!(app.screen().id("id:clipboard-send").is_err());

    // A code copied in Messages: Home offers to send it; the tap reads it.
    app.set_clipboard(Some("123 456".into()));
    dexdrop_app::set_clipboard_count_for_tests(Some(11));
    app.wait_for_within("id:clipboard-send", WAIT).unwrap();
    assert!(app.shows("Send what you copied"));
    app.press("id:clipboard-send").unwrap();
    app.wait_for_within("text:Sending what you copied to your devices.", WAIT)
        .unwrap();
    app.wait_for_gone("id:clipboard-send", WAIT).unwrap();

    // Settings: Images too, and why it takes a tap.
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:clipboard", WAIT).unwrap();
    app.wait_for_within("id:clipboard-images", WAIT).unwrap();
    assert!(app.screen().matches("text:/one tap on Home/").unwrap());
    drop(app);

    // An Android phone: text only, while DexDrop is open.
    dexdrop_app::set_clipboard_count_for_tests(None);
    let (mut app, _dir) = phone(Os::Android);
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:clipboard", WAIT).unwrap();
    assert!(app.screen().id("id:clipboard-images").is_err());
    assert!(
        app.screen()
            .matches("text:/only while it is open/")
            .unwrap()
    );
}
