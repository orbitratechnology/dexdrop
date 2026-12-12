//! Shared transitions on a transfer's page, headless and end to end
//! (docs/animation, "Shared elements"): a sender (an engine in this test,
//! as `tests/take.rs` has) sends slowly enough for the page to show the
//! percentage; when the file is in, the outcome takes its place as one
//! shared pair, starting where the number was.

#[path = "common/shared.rs"]
mod shared;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use dexdrop_core::invitation::Invitation;
use dexdrop_net::{Command, Event, Target};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// A sender on loopback, at most `rate` bytes a second, sending `file` to
/// whoever opens its invitation: the engine and that invitation.
async fn sender(
    dir: &std::path::Path,
    file: PathBuf,
    rate: u64,
) -> (dexdrop_net::EngineHandle, String) {
    let mut config = dexdrop_net::EngineConfig::new(
        dir.join("sender-state"),
        dir.join("sender-downloads"),
        "android",
    );
    config.discovery = false;
    config.listen = IpAddr::V4(Ipv4Addr::LOCALHOST);
    config.key_storage = dexdrop_core::keystore::KeyStorage::File;
    config.default_device_name = "Pixel".into();
    config.max_send_rate = Some(rate);
    // Small chunks, so the cap paces the file (it paces between chunks).
    config.chunk_size = 64 * 1024;
    let (engine, mut events, _done) = dexdrop_net::spawn(config).await.unwrap();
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
    // The events are not read again: the engine keeps running without.
    std::mem::forget(events);
    (engine, inv.encode())
}

#[test]
fn the_outcome_takes_the_percentages_place() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Phone"}"#,
        )
        .unwrap();
    }
    // SAFETY: the only test in this binary, before the app starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_DOWNLOAD_DIR", dir.path().join("Received"));
    }
    // 600 KB at 200 KB/s: about 3 s on its page.
    let file = dir.path().join("trip.bin");
    std::fs::write(&file, vec![5u8; 600_000]).unwrap();
    let (_engine, invitation) = rt.block_on(sender(dir.path(), file, 200_000));

    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = Headless::start(config).unwrap();
    let moves = shared::Moves::watch(&mut app);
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
    app.press("id:accept").unwrap();

    // Its page, from Home's running transfer, while the file comes.
    app.back().unwrap();
    app.wait_for_within("label:trip.bin", Duration::from_secs(5))
        .unwrap();
    app.press("label:trip.bin").unwrap();
    app.wait_for_within("id:transfer-percent", Duration::from_secs(5))
        .unwrap();
    app.wait_for_within("id:transfer-outcome", Duration::from_secs(30))
        .unwrap();
    app.settle();
    assert!(
        moves.moved("transfer-outcome"),
        "the outcome did not start where the percentage was"
    );
}
