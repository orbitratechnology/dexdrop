//! Receive, a shown invitation and *Enter a code*, headless: Receive is one
//! pass card (avatar, name, QR code and code) with three icon actions under it,
//! all within a phone's screen without scrolling; *Their QR* and *Enter a
//! code* are bottom sheets, the code's field focused as it opens.
//!
//! Pictures in light and dark go to `target/shots/passes` (or
//! `$DEXDROP_SHOTS`).

#[path = "common/shot.rs"]
mod shot;

use std::{path::PathBuf, time::Duration};

use nsh_core::{
    element::{EdgeInsets, Os},
    geometry::size,
    prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// A phone: its size, safe area (top, bottom) and system.
#[derive(Clone, Copy)]
struct Phone {
    name: &'static str,
    width: f32,
    height: f32,
    top: f32,
    bottom: f32,
    os: Os,
    platform: &'static str,
}

const IPHONE: Phone = Phone {
    name: "iphone",
    width: 390.0,
    height: 844.0,
    top: 47.0,
    bottom: 34.0,
    os: Os::Ios,
    platform: "ios",
};

const ANDROID: Phone = Phone {
    name: "android",
    width: 360.0,
    height: 760.0,
    top: 24.0,
    bottom: 24.0,
    os: Os::Android,
    platform: "android",
};

fn start(phone: Phone, dark: bool) -> (Headless, tempfile::TempDir, shot::Camera) {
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
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(phone.width), px(phone.height));
    config.environment.window = config.viewport;
    config.environment.os = phone.os;
    config.environment.platform = Some(phone.platform);
    if dark {
        config.environment.color_scheme = nsh_core::platform::ColorScheme::Dark;
    }
    config.environment.safe_area = EdgeInsets {
        top: px(phone.top),
        bottom: px(phone.bottom),
        left: px(0.0),
        right: px(0.0),
    };
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    // Before any step: it records the styles mounted from the first batch.
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("Nearby").unwrap();
    (app, dir, camera)
}

fn shots() -> PathBuf {
    std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/passes"))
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

/// Receive on an iPhone and a small Android phone, light and dark: the
/// code, the QR code and the three actions all show without scrolling,
/// above the home indicator, each action a round icon button named for
/// what it does (no words to overflow).
#[test]
fn receive_fits_one_screen() {
    let camera_dir = shots();
    for phone in [IPHONE, ANDROID] {
        for dark in [false, true] {
            let (mut app, _dir, camera) = start(phone, dark);
            app.press("id:receive").unwrap();
            app.wait_for("Ready to receive").unwrap();
            app.wait_for_within("label:QR code invitation", Duration::from_secs(10))
                .unwrap();
            assert!(app.shows("Studio Phone"), "the pass names this device");
            // The QR code as wide as the pass lets it: the phone's width
            // less the page's margins and the card's.
            let (_, _, qr, _) = frame(&mut app, "id:receive-qr");
            assert!(
                qr >= phone.width - 2.0 * 16.0 - 2.0 * 24.0 - 1.0,
                "{}: the QR code is {qr} pt wide",
                phone.name
            );
            for name in ["Copy invitation", "Copy browser link", "Take from their QR"] {
                assert!(app.screen().id(&format!("label:{name}")).is_ok(), "{name}");
            }
            let floor = phone.height - phone.bottom;
            for id in ["receive-code", "copy-invitation", "copy-link", "take-open"] {
                let (_, y, w, h) = frame(&mut app, &format!("id:{id}"));
                assert!(
                    y + h <= floor,
                    "{}: {id} ends at {} pt, past {floor}",
                    phone.name,
                    y + h
                );
                if id != "receive-code" {
                    // Round icon buttons, a finger's size and more.
                    assert!(
                        h >= 56.0 && (w - h).abs() < 0.5,
                        "{}: {id} is {w} × {h}",
                        phone.name
                    );
                }
            }
            // The three actions share one row.
            let rows: Vec<f32> = ["copy-invitation", "copy-link", "take-open"]
                .iter()
                .map(|id| frame(&mut app, &format!("id:{id}")).1)
                .collect();
            assert!(
                rows.windows(2).all(|w| (w[0] - w[1]).abs() < 0.5),
                "{rows:?}"
            );
            let theme = if dark { "dark" } else { "light" };
            camera.shoot(
                &mut app,
                &camera_dir,
                &format!("receive-{}-{theme}", phone.name),
            );

            // Their QR: a sheet of choices, each a row as wide as the sheet.
            app.press("id:take-open").unwrap();
            app.wait_for_within("id:take-paste", Duration::from_secs(5))
                .unwrap();
            let (_, _, w, h) = frame(&mut app, "id:take-paste");
            assert!(h >= 44.0 && w >= phone.width - 64.0, "Paste is {w} × {h}");
            camera.shoot(
                &mut app,
                &camera_dir,
                &format!("take-{}-{theme}", phone.name),
            );
            app.press("id:take-close").unwrap();
            app.wait_for_gone("id:take-paste", Duration::from_secs(5))
                .unwrap();
            assert!(app.shows("Ready to receive"), "still on Receive");
        }
    }
}

/// Home's *Enter a code* is a sheet over Home, its field focused: typed
/// straight away, the whole code goes on to choosing what to send, the
/// sheet gone. Paste sits inside the field's end.
#[test]
fn enter_a_code_is_a_sheet_with_the_field_focused() {
    for dark in [false, true] {
        let (mut app, _dir, camera) = start(ANDROID, dark);
        app.fast_forward(Duration::from_secs(9)).unwrap();
        app.wait_for("id:enter-code").unwrap();
        // Nobody found: the words and the two ways with a code are under
        // the radar, not in it, above Send and Receive.
        let enter = frame(&mut app, "id:enter-code");
        let show = frame(&mut app, "id:show-code");
        let words = frame(&mut app, "id:looking");
        let radar = frame(&mut app, "id:radar");
        let send = frame(&mut app, "id:send");
        for (what, f) in [
            ("the words", words),
            ("My code", show),
            ("Enter code", enter),
        ] {
            assert!(
                f.1 >= radar.1 + radar.3,
                "{what} {f:?} inside the radar {radar:?}"
            );
        }
        assert!(
            enter.1 + enter.3 <= send.1,
            "Enter a code {enter:?} under Send {send:?}"
        );
        let theme = if dark { "dark" } else { "light" };
        camera.shoot(&mut app, &shots(), &format!("home-empty-android-{theme}"));
        app.press("id:enter-code").unwrap();
        app.wait_for_within("id:code-entry", Duration::from_secs(5))
            .unwrap();
        assert!(app.shows("Nearby"), "over Home, not a page of its own");
        let field = frame(&mut app, "id:code-entry");
        let paste = frame(&mut app, "id:code-paste");
        assert!(
            paste.0 > field.0 + field.2 / 2.0 && paste.0 + paste.2 <= field.0 + field.2,
            "Paste {paste:?} inside the field's end {field:?}"
        );
        let picture = frame(&mut app, "id:code-picture");
        assert!(picture.3 >= 64.0, "QR picture is {} pt tall", picture.3);
        camera.shoot(&mut app, &shots(), &format!("code-android-{theme}"));
        // Typed without touching the field first: it has the focus.
        for key in ["k", "7", "p", "2", "q", "x", "9", "m"] {
            app.press_key(key).unwrap();
        }
        app.wait_for_within("id:pick-files", Duration::from_secs(5))
            .unwrap();
        app.wait_for_gone("id:code-entry", Duration::from_secs(5))
            .unwrap();
    }
}

/// Close and the back button put the code sheet away, leaving Home as it
/// was.
#[test]
fn the_code_sheet_closes() {
    let (mut app, _dir, _camera) = start(IPHONE, false);
    app.fast_forward(Duration::from_secs(9)).unwrap();
    app.wait_for("id:enter-code").unwrap();
    app.press("id:enter-code").unwrap();
    app.wait_for_within("id:code-entry", Duration::from_secs(5))
        .unwrap();
    app.press("id:code-close").unwrap();
    app.wait_for_gone("id:code-entry", Duration::from_secs(5))
        .unwrap();
    app.press("id:enter-code").unwrap();
    app.wait_for_within("id:code-entry", Duration::from_secs(5))
        .unwrap();
    app.back().unwrap();
    app.wait_for_gone("id:code-entry", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Nearby"));
}
