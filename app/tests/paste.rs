//! Pasting to send (ADR-022): files copied in a file manager, or an image
//! (a screenshot) on the clipboard, pasted with Cmd+V / Ctrl+V anywhere in
//! the window, are added to the selection and Send opens. Headless runs
//! cannot fake the system's clipboard files and images, so the app's seam
//! (`dexdrop_app::set_clipboard_for_tests`) stands in for them.

#[path = "common/window.rs"]
mod window;

use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(5);

/// The clipboard is the process's: one test at a time.
static ONE: Mutex<()> = Mutex::new(());

fn start(os: Os) -> (Headless, tempfile::TempDir, MutexGuard<'static, ()>) {
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: set under the lock, read by the app as it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(match os {
        Os::Windows => "windows",
        Os::Linux => "linux",
        _ => "macos",
    });
    let mut app = window::start(config).unwrap();
    app.wait_for_within("Nearby", Duration::from_secs(10))
        .unwrap();
    (app, dir, one)
}

fn url(path: &std::path::Path) -> String {
    format!("file://{}", path.display())
}

/// A few pixels of PNG, as a screenshot copied to the clipboard is.
fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbImage::from_pixel(8, 8, image::Rgb([20, 120, 240]))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// Files copied in Finder, pasted on Home: Send opens with them chosen.
#[test]
fn pasted_files_are_chosen_to_send() {
    let (mut app, dir, _one) = start(Os::MacOs);
    let report = dir.path().join("Report.pdf");
    let notes = dir.path().join("notes.txt");
    std::fs::write(&report, vec![1u8; 4096]).unwrap();
    std::fs::write(&notes, b"hello").unwrap();
    dexdrop_app::set_clipboard_for_tests(Some((vec![url(&report), url(&notes)], None)));
    app.press_key("mod+v").unwrap();
    app.wait_for_within("label:Remove Report.pdf", WAIT)
        .unwrap();
    app.wait_for_within("label:Remove notes.txt", WAIT).unwrap();
    // Pasting the same again adds nothing twice.
    app.press_key("mod+v").unwrap();
    app.wait_for_within("text:/^2 files/", WAIT).unwrap();
    dexdrop_app::set_clipboard_for_tests(None);
}

/// A screenshot on the clipboard (Windows): saved as "Pasted image … .png"
/// and chosen, a photo tile on Send.
#[test]
fn a_pasted_image_is_saved_and_chosen() {
    let (mut app, _dir, _one) = start(Os::Windows);
    dexdrop_app::set_clipboard_for_tests(Some((Vec::new(), Some(("image/png".into(), png())))));
    app.press_key("mod+v").unwrap();
    app.wait_for_within(
        "label:/^View Pasted image \\d{4}-\\d{2}-\\d{2} at \\d{2}\\.\\d{2}\\.\\d{2}\\.png$/",
        WAIT,
    )
    .unwrap();
    dexdrop_app::set_clipboard_for_tests(None);
}

/// Nothing to send on the clipboard: it says so, and Send does not open.
#[test]
fn an_empty_clipboard_says_so() {
    let (mut app, _dir, _one) = start(Os::Linux);
    dexdrop_app::set_clipboard_for_tests(Some((Vec::new(), None)));
    app.press_key("mod+v").unwrap();
    app.wait_for_within("text:Nothing to send on the clipboard.", WAIT)
        .unwrap();
    assert!(app.screen().id("id:pick-files").is_err(), "Send opened");
    dexdrop_app::set_clipboard_for_tests(None);
}

/// With the code sheet up (its field focused), Cmd+V is the field's: no
/// files are added.
#[test]
fn the_code_field_keeps_its_paste() {
    let (mut app, dir, _one) = start(Os::MacOs);
    let report = dir.path().join("Report.pdf");
    std::fs::write(&report, vec![1u8; 4096]).unwrap();
    dexdrop_app::set_clipboard_for_tests(Some((vec![url(&report)], None)));
    app.wait_for_within("id:enter-code", Duration::from_secs(15))
        .unwrap();
    app.press("id:enter-code").unwrap();
    app.wait_for_within("id:code-entry", WAIT).unwrap();
    app.press_key("mod+v").unwrap();
    let _ = app.wait_for_within("id:never-shown", Duration::from_millis(500));
    assert!(
        app.screen().id("label:Remove Report.pdf").is_err(),
        "pasted into the selection with the code field up"
    );
    dexdrop_app::set_clipboard_for_tests(None);
}
