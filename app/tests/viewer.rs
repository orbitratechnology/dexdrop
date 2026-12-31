//! Playing a song in the app (ADR-023), headless on a Mac: a song chosen
//! to send plays from its row (its picture's play mark) in the viewer,
//! with NSH's audio player (the test's fake speaker): Play and Pause, its
//! position dragged to seek, and its end.

#[path = "common/window.rs"]
mod window;

use std::time::Duration;

use nsh_core::{
    element::Os,
    geometry::{point, size},
    prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DragOptions, Headless};

const WAIT: Duration = Duration::from_secs(5);

fn calls(app: &Headless) -> Vec<&'static str> {
    app.audio_calls().into_iter().map(|c| c.command).collect()
}

#[test]
fn a_song_plays_pauses_seeks_and_ends() {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Mac"}"#,
        )
        .unwrap();
    }
    // SAFETY: the only test in this binary, before the app starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
    }
    let song = dir.path().join("song.mp3");
    std::fs::write(&song, vec![7u8; 64 * 1024]).unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    dexdrop_app::set_clipboard_for_tests(Some((vec![format!("file://{}", song.display())], None)));
    app.press_key("mod+v").unwrap();
    app.wait_for_within("label:Play song.mp3", WAIT).unwrap();
    dexdrop_app::set_clipboard_for_tests(None);

    // The viewer: the song, its player, its length once loaded.
    app.press("label:Play song.mp3").unwrap();
    app.wait_for_within("id:audio-play", WAIT).unwrap();
    assert!(app.shows("song.mp3"));
    app.press("label:Play").unwrap();
    app.wait_for_within("label:Pause", WAIT).unwrap();
    assert!(calls(&app).contains(&"open"), "{:?}", calls(&app));
    assert!(
        calls(&app)
            .iter()
            .any(|c| *c == "resume" || *c == "preload"),
        "played: {:?}",
        calls(&app)
    );

    // Paused, then its position dragged three quarters along (the track is
    // 420 pt): it seeks there once let go.
    app.press("label:Pause").unwrap();
    app.wait_for_within("label:Play", WAIT).unwrap();
    assert!(calls(&app).contains(&"pause"), "{:?}", calls(&app));
    app.drag(
        "label:Position",
        point(px(315.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    for _ in 0..40 {
        if calls(&app).contains(&"seek") {
            break;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    let seek = app
        .audio_calls()
        .into_iter()
        .find(|c| c.command == "seek")
        .unwrap_or_else(|| panic!("no seek: {:?}", calls(&app)));
    let at = seek.position.unwrap().as_secs_f64();
    assert!((30.0..=60.0).contains(&at), "sought to {at} s of 60");

    // Played to its end: Play again, the position at the end.
    app.press("label:Play").unwrap();
    app.wait_for_within("label:Pause", WAIT).unwrap();
    app.end_audio().unwrap();
    app.wait_for_within("label:Play", WAIT).unwrap();
    app.wait_for_within("text:1:00", WAIT).unwrap();
}
