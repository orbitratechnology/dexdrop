//! The menu-bar extra (Settings › This computer), headless on a Mac-sized
//! window: the switch shows DexDrop's icon with its menu and keeps the app
//! running when its window closes; off, it removes the icon and closing
//! quits again. The tray and the quit mode are read from the desktop
//! commands the app sends, as a platform would get them.

use std::time::Duration;

use nsh_core::{Command, desktop::DesktopCommand, element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

fn start(menu_bar: bool) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            format!(
                r#"{{"local_network_explained":true,"device_name":"Test","menu_bar":{menu_bar}}}"#
            ),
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
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    (app, dir)
}

/// The last tray the app set: `None` when it set none yet, `Some(None)`
/// when it removed it, else its description (labels included).
fn tray(app: &Headless) -> Option<Option<String>> {
    let mut tray = None;
    for (_, command) in app.screen().commands() {
        if let Command::Desktop(d) = command
            && let DesktopCommand::SetTray(t) = d.as_ref()
        {
            tray = Some(t.as_ref().map(|t| format!("{t:?}")));
        }
    }
    tray
}

/// Waits until the app has set an icon (`true`) or removed it (`false`).
fn wait_icon(app: &mut Headless, shown: bool) {
    app.wait_until("the icon", Duration::from_secs(5), |screen| {
        let mut last = None;
        for (_, command) in screen.commands() {
            if let Command::Desktop(d) = command
                && let DesktopCommand::SetTray(t) = d.as_ref()
            {
                last = Some(t.is_some());
            }
        }
        last == Some(shown)
    })
    .unwrap();
}

/// Settings' switch shows the icon, with its menu; off, the icon goes.
#[test]
fn the_switch_keeps_dexdrop_in_the_menu_bar() {
    let (mut app, _dir) = start(false);
    assert!(matches!(tray(&app), None | Some(None)));
    app.press("Settings").unwrap();
    app.wait_for_within("id:menu-bar", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Keep in the menu bar"));
    app.press("label:Keep in the menu bar").unwrap();
    wait_icon(&mut app, true);
    let shown = tray(&app).flatten().expect("an icon in the menu bar");
    for item in ["Open DexDrop", "Send Files…", "Receive", "Quit DexDrop"] {
        assert!(shown.contains(item), "{item} in {shown}");
    }
    app.press("label:Keep in the menu bar").unwrap();
    wait_icon(&mut app, false);
}

/// With the icon kept, closing the window leaves the app running, its icon
/// there; without it, closing the window quits.
#[test]
fn closing_the_window_leaves_the_icon() {
    let (mut app, _dir) = start(true);
    wait_icon(&mut app, true);
    app.press_window_close("main").unwrap();
    assert!(!app.quit(), "the app stays");
    let ids = app.window_ids().unwrap();
    assert!(!ids.iter().any(|id| id == "main"), "{ids:?}");
    assert!(tray(&app).flatten().is_some(), "the icon stays");

    let (mut app, _dir) = start(false);
    app.press_window_close("main").unwrap();
    assert!(app.quit(), "closing the window quits");
}
