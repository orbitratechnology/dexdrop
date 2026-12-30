//! Phones: a tab's root keeps clear of the system's tab bar, and a page
//! pushed in a tab has the whole height (it hides the bar,
//! `hides_bottom_bar_when_pushed`; `ui::page_bottom`), clear of the home
//! indicator or the navigation only. Headless keeps no system bar, so this
//! checks where the app lays its own bars out and that nothing of the bar
//! takes presses on a pushed page; the emulator and simulator e2e checks
//! show the bar leaving.

use std::time::Duration;

use nsh_core::{
    geometry::{Edges, size},
    platform::Os,
    prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// The app on `os`, `width` × `height` points, with `bottom` points of
/// home indicator or navigation.
fn phone(os: Os, width: f32, height: f32, bottom: f32) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(width), px(height));
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(if os == Os::Ios { "ios" } else { "android" });
    config.environment.safe_area = Edges {
        top: px(0.0),
        right: px(0.0),
        bottom: px(bottom),
        left: px(0.0),
    };
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    // iOS says once why DexDrop uses the local network (FR-004).
    if os == Os::Ios {
        app.wait_for_within("Find your devices", Duration::from_secs(10))
            .unwrap();
        app.press("role:button[Continue]").unwrap();
        app.wait_for_gone("Find your devices", Duration::from_secs(5))
            .unwrap();
    }
    (app, dir)
}

/// The bottom edge of the one view `selector` matches.
fn bottom_of(app: &mut Headless, selector: &str) -> f32 {
    let id = app
        .screen()
        .id(selector)
        .unwrap_or_else(|e| panic!("{selector}: {e}"));
    let node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .expect("laid out");
    node.bounds.origin.y.0 + node.bounds.size.height.0
}

#[test]
fn pushed_pages_have_the_whole_height_on_phones() {
    // (os, width, height, home indicator or navigation, the tab bar above it)
    for (os, w, h, inset, bar) in [
        (Os::Ios, 390.0, 844.0, 34.0, 96.0 - 34.0),
        (Os::Android, 360.0, 760.0, 24.0, 64.0),
    ] {
        let (mut app, dir) = phone(os, w, h, inset);
        // Home, a root: its buttons sit above the tab bar.
        let send = bottom_of(&mut app, "id:send");
        assert!(
            send <= h - inset - bar + 0.5,
            "{os:?}: Home's Send ends at {send}, under the tab bar"
        );

        // Send, pushed: its way on sits at the foot, above the inset only.
        app.press("id:send").unwrap();
        app.wait_for_within("id:pick-files", Duration::from_secs(5))
            .unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, b"hello").unwrap();
        app.on_pick_paths(vec![file]).unwrap();
        app.press("id:pick-files").unwrap();
        app.wait_for_within("id:next", Duration::from_secs(5))
            .unwrap();
        let next = bottom_of(&mut app, "id:next");
        assert!(
            next <= h - inset + 0.5,
            "{os:?}: Choose device ends at {next}, under the home indicator"
        );
        assert!(
            next > h - inset - bar,
            "{os:?}: Choose device ends at {next}, still clear of a tab bar"
        );
        // A press there is the page's, not the bar's.
        app.press("id:next").unwrap();
        // The devices page: its title is the system header's, which NSH
        // 0.10's headless engine leaves out on phones, so its contents.
        app.wait_for_within("id:send-to-browser", Duration::from_secs(5))
            .unwrap();
    }
}
