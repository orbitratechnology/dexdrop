//! Transfers that outlive the app's screen (docs/BACKGROUND.md, ADR-017),
//! headless: the engine kept for the process (`dexdrop_net::keep`, as on
//! Android; `DEXDROP_KEEP_ENGINE` here). One test: the kept engine is
//! process-wide.
//!
//! - An Android phone sends to another device (an engine in the test) and
//!   its screen closes before the other side accepts: the file still
//!   arrives, byte-identical.
//! - The screen opened again finds the same engine and shows what happened.
//! - Settings › This phone › Receive when DexDrop is closed is on by
//!   default, and switching it off is saved.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};

use dexdrop_core::{invitation::Invitation, naming::ConflictPolicy};
use dexdrop_net::{Command, Event, TransferState};
use nsh_core::{geometry::size, platform::Os, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// An Android phone's screen, opened on Home, its data in `data`.
fn open(data: &Path) -> Headless {
    // SAFETY: every app in this test sets the same values before it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_KEEP_ENGINE", "1");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(data.to_path_buf());
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app
}

/// The other device, an engine on loopback: its invitation (its address
/// the loopback one this test can reach) and its events.
async fn other_device(
    dir: &Path,
) -> (
    dexdrop_net::EngineHandle,
    tokio::sync::mpsc::UnboundedReceiver<Event>,
    tokio::sync::oneshot::Receiver<()>,
    String,
) {
    let mut config = dexdrop_net::EngineConfig::new(
        dir.join("pixel-state"),
        dir.join("pixel-downloads"),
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
    engine.send(Command::CreateInvitation);
    let text = loop {
        if let Some(Event::Invitation(view)) = events.recv().await {
            break view.text;
        }
    };
    let mut inv = Invitation::decode(&text, 0).unwrap();
    inv.addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
    (engine, events, done, inv.encode())
}

#[test]
fn a_transfer_finishes_after_the_screen_closes() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let (pixel, mut events, _done, invitation) = rt.block_on(other_device(dir.path()));

    // Send › a file › Use a code › the other device's invitation.
    let mut app = open(&data);
    let file = dir.path().join("talk.pdf");
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&file, &bytes).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("text:Use a code", Duration::from_secs(5))
        .unwrap();
    app.press("text:Use a code").unwrap();
    app.wait_for_within("label:Code or invitation", Duration::from_secs(5))
        .unwrap();
    // Pasted, as invitations usually are.
    app.set_clipboard(Some(invitation.clone()));
    app.press("id:code-paste").unwrap();
    app.wait_for_gone("label:Code or invitation", Duration::from_secs(10))
        .unwrap();

    // The other device is asked; meanwhile this phone's screen closes.
    let request = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(Event::Request(r)) = events.recv().await {
                    break r;
                }
            }
        })
        .await
        .expect("asked in time")
    });
    drop(app);

    // Accepted with the screen closed: the file arrives all the same.
    pixel.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                match events.recv().await {
                    Some(Event::Transfer(t)) if t.state == TransferState::Completed => break,
                    Some(Event::Transfer(t)) if t.state.is_finished() => {
                        panic!("the transfer ended: {:?}", t.state)
                    }
                    Some(_) => {}
                    None => panic!("the other device stopped"),
                }
            }
        })
        .await
        .expect("received in time");
    });
    let got = dir.path().join("pixel-downloads").join("talk.pdf");
    assert_eq!(std::fs::read(&got).unwrap(), bytes);

    // The screen opened again: the same engine, and what happened (in
    // History: Home shows only what is moving now; Android's tabs are the
    // system's, so the app's shortcut opens it).
    let mut app = open(&data);
    app.wait_for_within("Nearby", Duration::from_secs(5))
        .unwrap();
    app.press_key("mod+2").unwrap();
    app.wait_for_within("talk.pdf", Duration::from_secs(5))
        .unwrap();
    assert!(
        !app.screen().matches("text:Connecting").unwrap(),
        "still connecting after it finished"
    );

    // Settings › This phone: on by default; off is saved. (The phone's
    // switch is Android's own, which headless cannot flip: its command goes
    // to the same kept engine, as the switch sends it.)
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:background-receive", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Receive when DexDrop is closed"));
    let saved =
        || std::fs::read_to_string(data.join("state").join("settings.json")).unwrap_or_default();
    assert!(!saved().contains("\"background\": false"), "off by default");
    let config =
        dexdrop_net::EngineConfig::new(data.join("state"), data.join("Received"), "android");
    let (engine, _events, running) = dexdrop_net::keep::start(config).unwrap();
    assert!(running, "the app's engine, kept");
    engine.send(Command::SetBackground(false));
    for _ in 0..100 {
        if saved().contains("\"background\": false") {
            break;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    assert!(saved().contains("\"background\": false"), "{}", saved());
    dexdrop_net::keep::stop();
}
