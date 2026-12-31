//! Sounds (ADR-023), headless and end to end on a Mac: a request that comes
//! in plays the request chime, a transfer that finishes plays the done
//! chime (NSH's fake speaker records what the app loads and plays); with
//! Settings › Sounds off, nothing plays. The request comes from a sender
//! (an engine in this test) whose invitation the app takes, as
//! `tests/take.rs` does.

#[path = "common/window.rs"]
mod window;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Mutex,
    time::Duration,
};

/// The environment and the download folder are the process's: one test at
/// a time.
static ONE: Mutex<()> = Mutex::new(());

use dexdrop_core::invitation::Invitation;
use dexdrop_net::{Command, Event, Target};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// A sender on loopback offering `file` to whoever opens its invitation.
async fn sender(
    dir: &std::path::Path,
    file: PathBuf,
) -> (
    dexdrop_net::EngineHandle,
    tokio::sync::mpsc::UnboundedReceiver<Event>,
    tokio::sync::oneshot::Receiver<()>,
    String,
) {
    let mut config = dexdrop_net::EngineConfig::new(
        dir.join("sender-state"),
        dir.join("sender-downloads"),
        "android",
    );
    config.discovery = false;
    config.listen = IpAddr::V4(Ipv4Addr::LOCALHOST);
    config.key_storage = dexdrop_core::keystore::KeyStorage::File;
    config.default_device_name = "Pixel".into();
    let (engine, mut events, done) = dexdrop_net::spawn(config).await.unwrap();
    let port = loop {
        if let Some(Event::Status(s)) = events.recv().await {
            break s.port;
        }
    };
    engine.send(Command::SendFiles {
        target: Target::Browser,
        paths: vec![file],
    });
    let text = loop {
        if let Some(Event::Transfer(t)) = events.recv().await
            && let Some(text) = t.browser_invitation
        {
            break text;
        }
    };
    let mut inv = Invitation::decode(&text, 0).unwrap();
    inv.addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
    (engine, events, done, inv.encode())
}

/// The app with `sounds` on or off takes a sender's file: what it played
/// before the request was answered, and in all.
fn take_a_file(sounds: bool) -> (Vec<String>, Vec<String>) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            format!(r#"{{"local_network_explained":true,"device_name":"Mac","sounds":{sounds}}}"#),
        )
        .unwrap();
    }
    let downloads = dir.path().join("Received");
    // SAFETY: every test here sets the same values before its app starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
        std::env::set_var("DEXDROP_DOWNLOAD_DIR", &downloads);
    }
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, b"a few words").unwrap();
    let (_engine, _events, _done, invitation) = rt.block_on(sender(dir.path(), file));

    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app.press("id:receive").unwrap();
    app.wait_for_within("id:take-open", Duration::from_secs(10))
        .unwrap();
    app.set_clipboard(Some(invitation));
    app.press("id:take-open").unwrap();
    app.wait_for_within("id:take-paste", Duration::from_secs(5))
        .unwrap();
    app.press("id:take-paste").unwrap();
    app.wait_for_within("id:accept", Duration::from_secs(20))
        .unwrap();
    let played = |app: &Headless| {
        app.audio_calls()
            .into_iter()
            .filter(|c| c.command == "play")
            .map(|c| c.src)
            .collect::<Vec<_>>()
    };
    if sounds {
        for _ in 0..50 {
            if !played(&app).is_empty() {
                break;
            }
            let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
        }
    }
    let asked = played(&app);
    app.press("id:accept").unwrap();
    // Received: the file is here.
    let got = downloads.join("notes.txt");
    for _ in 0..200 {
        if got.exists() && (!sounds || played(&app).len() > asked.len()) {
            break;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    assert!(got.exists(), "received");
    (asked, played(&app))
}

#[test]
fn a_request_and_a_finished_transfer_chime() {
    let (asked, all) = take_a_file(true);
    // The request's chime as it came in, then another as it finished (the
    // sounds are the app's own bytes, named by their content).
    assert_eq!(asked.len(), 1, "the request's chime: {asked:?}");
    assert_eq!(all.len(), 2, "the finished transfer's chime: {all:?}");
    assert_ne!(all[0], all[1], "two different sounds");
}

#[test]
fn sounds_off_plays_nothing() {
    let (_, all) = take_a_file(false);
    assert!(all.is_empty(), "played with Sounds off: {all:?}");
}
