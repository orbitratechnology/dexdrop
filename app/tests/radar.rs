//! Home's radar, headless: this device in the middle, nearby devices on
//! rings by how close they are (loopback radios standing in for them, their
//! signal set by hand), moving ring as their signal changes; the list under
//! it names them; choosing several turns Send and Receive into icon buttons
//! that fit any width.
//!
//! Pictures in light and dark go to `target/shots/radar` (or
//! `$DEXDROP_SHOTS`).

#[path = "common/shot.rs"]
mod shot;

use std::{path::PathBuf, time::Duration};

use dexdrop_core::identity::PeerId;
use dexdrop_net::ble::{self, Radio};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, Screen};

const WAIT: Duration = Duration::from_secs(10);
const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 760.0;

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

/// The app on an Android phone with Pixel, Tab and Desk in range.
fn start(
    dark: bool,
) -> (
    Headless,
    tempfile::TempDir,
    Vec<ble::Loopback>,
    shot::Camera,
) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Studio Phone"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_BLE", "loopback");
    }
    let nearby = vec![device("Pixel", 3), device("Tab", 4), device("Desk", 5)];
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(WIDTH), px(HEIGHT));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    if dark {
        config.environment.color_scheme = nsh_core::platform::ColorScheme::Dark;
    }
    let mut app = Headless::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    for name in ["Pixel", "Tab", "Desk"] {
        app.wait_for_within(&format!("label:/^Send to {name}/"), WAIT)
            .unwrap();
    }
    (app, dir, nearby, camera)
}

fn shots() -> PathBuf {
    std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/radar"))
}

/// (x, y, width, height) of a laid-out view.
fn bounds(app: &mut Headless, id: nsh_core::NodeId) -> (f32, f32, f32, f32) {
    let b = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .expect("laid out")
        .bounds;
    (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
}

fn frame(app: &mut Headless, selector: &str) -> (f32, f32, f32, f32) {
    let id = app
        .screen()
        .id(selector)
        .unwrap_or_else(|e| panic!("{selector}: {e}"));
    bounds(app, id)
}

/// The rings' radii as fractions of the radar's (`ui::ORBITS`).
const ORBITS: [f32; 3] = [0.45, 0.66, 0.84];

/// How far each device on the radar is from its middle, as a fraction of
/// the radar's radius, nearest first.
fn rings(screen: &Screen) -> Vec<f32> {
    let nodes = screen.layout_nodes();
    let Some(radar) = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("radar"))
        .map(|n| n.bounds)
    else {
        return Vec::new();
    };
    let r = radar.size.width.0 / 2.0;
    let (cx, cy) = (radar.origin.x.0 + r, radar.origin.y.0 + r);
    let mut out: Vec<f32> = nodes
        .iter()
        .filter(|n| n.test_id.as_deref() == Some("radar-device"))
        .map(|n| {
            let b = n.bounds;
            let dx = b.origin.x.0 + b.size.width.0 / 2.0 - cx;
            let dy = b.origin.y.0 + b.size.height.0 / 2.0 - cy;
            (dx * dx + dy * dy).sqrt() / r
        })
        .collect();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap());
    out
}

/// The devices sit at `want` (fractions of the radius, nearest first).
fn on_rings(screen: &Screen, want: &[f32]) -> bool {
    let got = rings(screen);
    got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.03)
}

/// Held close, heard well and heard faintly: three devices on three rings,
/// this device in the middle, each listed under the radar. Moving away
/// takes a device out a ring.
#[test]
fn devices_sit_on_rings_by_how_close_they_are() {
    for dark in [false, true] {
        let (mut app, _dir, nearby, camera) = start(dark);
        nearby[0].set_rssi(-40);
        nearby[1].set_rssi(-62);
        nearby[2].set_rssi(-88);
        app.wait_for_within("label:Send to Pixel, close by", WAIT)
            .unwrap();
        app.wait_until("a device on each ring", WAIT, |s| on_rings(s, &ORBITS))
            .unwrap_or_else(|e| panic!("{e}: {:?}", rings(app.screen())));
        // This device is in the middle.
        let radar = frame(&mut app, "id:radar");
        let me = frame(&mut app, "id:me");
        assert!(
            ((me.0 + me.2 / 2.0) - (radar.0 + radar.2 / 2.0)).abs() < 1.0
                && ((me.1 + me.3 / 2.0) - (radar.1 + radar.3 / 2.0)).abs() < 1.0,
            "me {me:?} not centered in {radar:?}"
        );
        assert!(radar.0 >= 0.0 && radar.0 + radar.2 <= WIDTH, "{radar:?}");
        assert_eq!(app.screen().count("id:device").unwrap(), 3, "listed");
        let theme = if dark { "dark" } else { "light" };
        camera.shoot(&mut app, &shots(), &format!("home-android-{theme}"));

        // Tab walks away: out to the outer ring.
        nearby[1].set_rssi(-90);
        let out = [ORBITS[0], ORBITS[2], ORBITS[2]];
        app.wait_until("Tab on the outer ring", WAIT, |s| on_rings(s, &out))
            .unwrap_or_else(|e| panic!("{e}: {:?}", rings(app.screen())));
    }
    choosing_shows_icon_buttons_that_fit();
    several_devices_progress_on_the_radar();
}

/// Choosing several: Cancel and Send are round icon buttons, a finger's
/// size, on one row inside the screen, with the count between them; their
/// names are what they do. (A part of the test above: the loopback radios
/// of two apps at once would see each other.)
fn choosing_shows_icon_buttons_that_fit() {
    for dark in [false, true] {
        let (mut app, _dir, _nearby, camera) = start(dark);
        app.scroll("id:devices", px(400.0)).ok();
        app.long_press("label:Send to Pixel").unwrap();
        app.press("label:Choose Tab").unwrap();
        app.wait_for_within("label:Send to 2 devices", WAIT)
            .unwrap();
        assert!(app.shows("2 chosen"));
        let cancel = frame(&mut app, "id:cancel-chosen");
        let send = frame(&mut app, "id:send-chosen");
        for (name, f) in [("Cancel", cancel), ("Send", send)] {
            assert!(f.2 >= 48.0 && f.3 >= 48.0, "{name} is {f:?}");
            assert!(f.0 >= 0.0 && f.0 + f.2 <= WIDTH, "{name} off screen: {f:?}");
        }
        assert!((cancel.1 - send.1).abs() < 0.5, "one row");
        assert!(app.screen().id("label:Cancel").is_ok());
        let theme = if dark { "dark" } else { "light" };
        camera.shoot(&mut app, &shots(), &format!("choosing-android-{theme}"));
        app.press("id:cancel-chosen").unwrap();
        app.wait_for_within("id:send", WAIT).unwrap();
    }
}

/// A send to several devices shows them on the radar too: each on the
/// ring with its own progress, the figures and their rows under it.
/// Once, in light: an app whose transfers are still connecting takes a
/// while to close.
fn several_devices_progress_on_the_radar() {
    let dark = false;
    let (mut app, dir, _nearby, camera) = start(dark);
    app.scroll("id:devices", px(400.0)).ok();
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
    app.wait_for_within("text:/^Sent to 0 of 2$/", WAIT)
        .unwrap();
    app.wait_until("both devices on the ring", WAIT, |s| {
        let nodes = s.layout_nodes();
        let Some(radar) = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("radar"))
            .map(|n| n.bounds)
        else {
            return false;
        };
        let r = radar.size.width.0 / 2.0;
        let (cx, cy) = (radar.origin.x.0 + r, radar.origin.y.0 + r);
        let on: Vec<f32> = nodes
            .iter()
            .filter(|n| n.test_id.as_deref() == Some("group-device"))
            .map(|n| {
                let b = n.bounds;
                let dx = b.origin.x.0 + b.size.width.0 / 2.0 - cx;
                let dy = b.origin.y.0 + b.size.height.0 / 2.0 - cy;
                (dx * dx + dy * dy).sqrt() / r
            })
            .collect();
        on.len() == 2 && on.iter().all(|f| (f - ORBITS[1]).abs() < 0.03)
    })
    .unwrap();
    for figure in [
        "label:/^Devices: 0\\/2$/",
        "label:/^Size: /",
        "label:All devices",
    ] {
        assert!(app.screen().id(figure).is_ok(), "{figure}");
    }
    let theme = if dark { "dark" } else { "light" };
    camera.shoot(&mut app, &shots(), &format!("group-android-{theme}"));
}
