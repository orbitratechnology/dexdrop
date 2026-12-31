//! The menu-bar extra (Settings › This computer), headless on a Mac-sized
//! window: the switch shows DexDrop's icon with its menu and keeps the app
//! running when its window closes; off, it removes the icon and closing
//! quits again. The tray and the quit mode are read from the desktop
//! commands the app sends, as a platform would get them.

#[path = "common/window.rs"]
mod window;

use std::time::Duration;

use nsh_core::{
    Command, EventKind, EventPayload, PayloadValue, ROOT_ID,
    desktop::DesktopCommand,
    element::Os,
    geometry::{Bounds, point, size},
    prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

fn start(menu_bar: bool) -> (Headless, tempfile::TempDir) {
    start_on(menu_bar, Os::MacOs)
}

fn start_on(menu_bar: bool, os: Os) -> (Headless, tempfile::TempDir) {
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
    config.environment.os = os;
    config.environment.platform = Some(if os == Os::Linux { "linux" } else { "macos" });
    let mut app = window::start(config).unwrap();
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

/// The id the platform reports a press on the icon with.
fn click_id(app: &Headless) -> u32 {
    let mut id = 0;
    for (_, command) in app.screen().commands() {
        if let Command::Desktop(d) = command
            && let DesktopCommand::SetTray(Some(t)) = d.as_ref()
        {
            id = t.click;
        }
    }
    assert!(id != 0, "the icon takes presses");
    id
}

/// A press on the icon, at `bounds` where the system says where it is.
fn press_icon(app: &mut Headless, bounds: Option<(f32, f32)>) {
    let mut entries = vec![("id", PayloadValue::Number(click_id(app) as f64))];
    if let Some((x, y)) = bounds {
        entries.push((
            "bounds",
            PayloadValue::Bounds(Bounds {
                origin: point(px(x), px(y)),
                size: size(px(24.0), px(22.0)),
            }),
        ));
    }
    app.engine()
        .control()
        .dispatch_event(ROOT_ID, EventKind::Menu, EventPayload::Map(entries));
}

fn windows(app: &mut Headless) -> Vec<String> {
    app.window_ids().unwrap()
}

/// A press on the icon in the menu bar opens the panel (ADR-022): this
/// device's status, Nearby, Open and Send/Receive; Open shows the window
/// and closes the panel. With the window closed, Receive in the panel
/// opens it at Receive.
#[test]
fn the_icon_opens_the_panel() {
    let (mut app, _dir) = start(true);
    wait_icon(&mut app, true);
    press_icon(&mut app, Some((900.0, 0.0)));
    app.wait_for_within("id:panel", Duration::from_secs(5))
        .unwrap();
    let open = windows(&mut app);
    assert!(open.iter().any(|w| w == "tray-panel"), "{open:?}");
    for id in ["panel-status", "panel-open", "panel-send", "panel-receive"] {
        assert!(app.screen().id(&format!("id:{id}")).is_ok(), "{id}");
    }
    assert!(app.shows("Nearby"));
    app.press("id:panel-open").unwrap();
    app.wait_until("the panel closed", Duration::from_secs(5), |s| {
        s.id("id:panel").is_err()
    })
    .unwrap();
    assert!(!windows(&mut app).iter().any(|w| w == "tray-panel"));

    // The window closed (DexDrop in the menu bar): Receive in the panel
    // opens it at Receive.
    app.press_window_close("main").unwrap();
    assert!(!windows(&mut app).iter().any(|w| w == "main"));
    press_icon(&mut app, Some((900.0, 0.0)));
    app.wait_for_within("id:panel-receive", Duration::from_secs(5))
        .unwrap();
    app.press("id:panel-receive").unwrap();
    app.wait_for_within("Ready to receive", Duration::from_secs(5))
        .unwrap();
    assert!(windows(&mut app).iter().any(|w| w == "main"));
}

/// The panel goes under an icon at the top of the screen (the menu bar),
/// centred on it, 6 pt away; above one at its foot (Windows' taskbar).
#[test]
fn the_panel_sits_by_the_icon() {
    let (mut app, _dir) = start(true);
    wait_icon(&mut app, true);
    // A 24 pt icon at x 900 in the menu bar: centred at 912.
    press_icon(&mut app, Some((900.0, 0.0)));
    app.wait_for_within("id:panel", Duration::from_secs(5))
        .unwrap();
    let b = app
        .window_state("tray-panel")
        .unwrap()
        .expect("the panel")
        .bounds;
    assert_eq!(
        (b.origin.x.0, b.origin.y.0),
        (912.0 - 170.0, 22.0 + 6.0),
        "{b:?}"
    );
    app.press("id:panel-open").unwrap();
    app.wait_until("the panel closed", Duration::from_secs(5), |s| {
        s.id("id:panel").is_err()
    })
    .unwrap();

    // At the screen's foot (the taskbar): above it, centred on it.
    press_icon(&mut app, Some((600.0, 770.0)));
    app.wait_for_within("id:panel", Duration::from_secs(5))
        .unwrap();
    let b = app
        .window_state("tray-panel")
        .unwrap()
        .expect("the panel")
        .bounds;
    assert_eq!(
        (b.origin.x.0, b.origin.y.0),
        (612.0 - 170.0, 770.0 - 460.0 - 6.0),
        "above the icon: {b:?}"
    );
}

/// Linux does not say where the icon is: a press opens the window.
#[test]
fn without_the_icons_place_the_window_opens() {
    let (mut app, _dir) = start_on(true, Os::Linux);
    wait_icon(&mut app, true);
    app.press_window_close("main").unwrap();
    assert!(!windows(&mut app).iter().any(|w| w == "main"));
    press_icon(&mut app, None);
    app.wait_until("the window", Duration::from_secs(5), |_| true)
        .unwrap();
    app.wait_for_within("Nearby", Duration::from_secs(5))
        .unwrap();
    assert!(windows(&mut app).iter().any(|w| w == "main"));
    assert!(!windows(&mut app).iter().any(|w| w == "tray-panel"));
}
