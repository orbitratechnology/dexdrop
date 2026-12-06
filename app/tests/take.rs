//! Taking what another device's invitation offers (ADR-011 phase 5),
//! headless and end to end: a sender (an engine in this test) shows an
//! invitation for whoever takes its files; the app, an Android-sized phone,
//! pastes it on Receive, the offer arrives as a request, and once accepted
//! the file lands byte-identical. The same invitation pasted on Send's code
//! page takes it too; a receiver's invitation pasted on Receive says what
//! to do instead.

#[path = "common/shot.rs"]
mod shot;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use dexdrop_core::invitation::Invitation;
use dexdrop_net::{Command, Event, Target, TransferState};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// A sender on loopback, sending `file` to whoever opens its invitation:
/// the engine, its events, and that invitation (its address the loopback
/// one this test can reach).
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
    assert!(inv.for_browser);
    inv.addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
    (engine, events, done, inv.encode())
}

#[test]
fn a_phone_takes_what_another_devices_invitation_offers() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"iPhone"}"#,
        )
        .unwrap();
    }
    let downloads = dir.path().join("Received");
    // SAFETY: the only test in this binary, before the app starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_DOWNLOAD_DIR", &downloads);
    }
    let file = dir.path().join("trip.jpg");
    let bytes: Vec<u8> = (0..250_000u32).map(|i| (i % 241) as u8).collect();
    std::fs::write(&file, &bytes).unwrap();
    let (_engine, mut events, _done, invitation) = rt.block_on(sender(dir.path(), file));

    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = Headless::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("Nearby").unwrap();
    app.press("id:receive").unwrap();
    app.wait_for_within("id:take-open", Duration::from_secs(10))
        .unwrap();
    app.press("id:take-open").unwrap();
    app.wait_for_within("id:take-paste", Duration::from_secs(5))
        .unwrap();
    assert!(app.shows("Take from their QR"));
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/take"));
    std::fs::create_dir_all(&out).unwrap();
    camera.shoot(&mut app, &out, "receive-take");

    // A receiver's invitation is for sending to it: Receive says so.
    let theirs = Invitation {
        for_browser: false,
        ..Invitation::decode(&invitation, 0).unwrap()
    };
    app.set_clipboard(Some(theirs.encode()));
    app.press("id:take-paste").unwrap();
    app.wait_for_gone("id:take-paste", Duration::from_secs(5))
        .unwrap();
    app.wait_for_within("text:/choose files in Send/", Duration::from_secs(5))
        .unwrap();

    // The sender's invitation: pasted, dialed, its offer a request.
    app.set_clipboard(Some(invitation));
    app.press("id:take-open").unwrap();
    app.wait_for_within("id:take-paste", Duration::from_secs(5))
        .unwrap();
    app.press("id:take-paste").unwrap();
    app.wait_for_within("id:accept", Duration::from_secs(20))
        .unwrap();
    assert!(app.shows("Pixel"));
    // Trusting is offered up front, not behind Options: accepted, the
    // device's next transfers arrive without asking.
    assert!(app.shows("Trust this device"));
    camera.shoot(&mut app, &out, "take-request");
    app.press("id:accept").unwrap();

    // The sender sees it end; the file is here, byte-identical.
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                match events.recv().await {
                    Some(Event::Transfer(t)) if t.state == TransferState::Completed => {
                        assert_eq!(t.peer_name, "iPhone");
                        break;
                    }
                    Some(Event::Transfer(t)) if t.state.is_finished() => {
                        panic!("the sender's transfer ended: {:?}", t.state)
                    }
                    Some(_) => {}
                    None => panic!("the sender stopped"),
                }
            }
        })
        .await
        .expect("sent in time");
    });
    let got = downloads.join("trip.jpg");
    for _ in 0..100 {
        if std::fs::read(&got).is_ok_and(|b| b == bytes) {
            break;
        }
        app.wait_for_within("trip.jpg", Duration::from_millis(100))
            .ok();
    }
    assert_eq!(std::fs::read(&got).unwrap(), bytes);
}
