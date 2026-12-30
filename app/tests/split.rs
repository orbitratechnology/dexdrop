//! History side by side on a wide window (ADR-023): NSH's split view, the
//! list beside the details of the transfer chosen in it, which stays
//! marked; a narrower window pushes the details over the list as before.

#[path = "common/window.rs"]
mod window;

use std::time::Duration;

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(5);

/// Three past transfers.
fn history() -> String {
    let entries: Vec<String> = (0..3)
        .map(|i| {
            format!(
                r#"{{"transfer_id":"{i:032x}","direction":"Incoming","peer_name":"Desk {i}","peer_platform":"linux","label":"Report {i}.pdf","files":1,"bytes":{bytes},"outcome":"Completed","finished":{finished},"saved_to":null,"items":[{{"path":"Report {i}.pdf","size":1000,"local":null}}]}}"#,
                bytes = 1000 + i,
                finished = 1_700_000_000 + i,
            )
        })
        .collect();
    format!(r#"{{"entries":[{}]}}"#, entries.join(","))
}

fn start(width: f32) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("history.json"), history()).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Mac"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test here sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(width), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app.press_key("mod+2").unwrap();
    app.wait_for_within("label:/^Report 1\\.pdf, /", WAIT)
        .unwrap();
    (app, dir)
}

fn frame(app: &Headless, selector: &str) -> (f32, f32, f32, f32) {
    let id = app.screen().id(selector).unwrap();
    let b = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .unwrap()
        .bounds;
    (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
}

/// A wide window: the list, and beside it a line to choose one; a press
/// shows its details beside the list, which stays, the row marked.
#[test]
fn a_wide_window_shows_history_side_by_side() {
    let (mut app, _dir) = start(1280.0);
    app.wait_for_within("id:history-split", WAIT).unwrap();
    app.wait_for_within("id:history-choose", WAIT).unwrap();
    app.press("label:/^Report 1\\.pdf, /").unwrap();
    app.wait_for_within("text:Received from", WAIT).unwrap();
    // The list is still there, left of the details.
    let row = frame(&app, "label:/^Report 1\\.pdf, /");
    let details = frame(&app, "text:Received from");
    assert!(
        row.0 + row.2 <= details.0,
        "the list {row:?} left of the details {details:?}"
    );
    let state = app
        .screen()
        .accessibility_state("label:/^Report 1\\.pdf, /")
        .unwrap();
    assert!(state.selected, "the row shown is marked");
    // Another one replaces it.
    app.press("label:/^Report 2\\.pdf, /").unwrap();
    app.wait_until("Report 2's details", WAIT, |s| {
        s.texts().contains(&"Desk 2")
    })
    .unwrap();
}

/// A narrower window: the details are pushed over the list, as on a phone.
#[test]
fn a_narrow_window_pushes_the_details() {
    let (mut app, _dir) = start(800.0);
    assert!(app.screen().id("id:history-split").is_err());
    app.press("label:/^Report 1\\.pdf, /").unwrap();
    app.wait_for_within("text:Received from", WAIT).unwrap();
    app.wait_for_gone("label:/^Report 1\\.pdf, /", WAIT)
        .unwrap();
}
