//! My Devices in the app (ADR-026), headless on a Mac, with an engine in
//! the test as the user's phone ("Pixel"), which finds the Mac on the
//! network. No file is ever sent between them.
//!
//! - Pixel asks; the Mac shows "Add Pixel as your device?" with the same
//!   number as Pixel's screen. Not now refuses; asked again, Add adds it.
//! - Home lists Pixel under My devices, Connected; Pixel's copy lands on
//!   the Mac's clipboard.
//! - Settings › My devices › Add a device: looking nearby, a code typed
//!   that no device shows says why.
//! - Remove (asked first) takes Pixel off My devices.
//!
//! One test: the app's port is process-wide.

#[path = "common/window.rs"]
mod window;

#[path = "common/shot.rs"]
mod shot;

#[path = "common/shown.rs"]
mod shown;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use dexdrop_core::{
    api::Pairing, clipboard::ClipContent, identity::PeerId, keystore::KeyStorage, store::StateDir,
};
use dexdrop_net::{
    Command, Event, Target,
    discovery::{Discovered, DiscoveryEvent},
};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DialogAnswer, Headless};
use tokio::sync::mpsc::UnboundedReceiver;

const WAIT: Duration = Duration::from_secs(10);

/// The next event of Pixel's that `pick` takes, the app running meanwhile.
fn next<T>(
    app: &mut Headless,
    events: &mut UnboundedReceiver<Event>,
    what: &str,
    mut pick: impl FnMut(&Event) -> Option<T>,
) -> T {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        while let Ok(event) = events.try_recv() {
            if let Some(found) = pick(&event) {
                return found;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
}

/// Pixel asks the Mac; the number Pixel shows.
fn ask(
    app: &mut Headless,
    pixel: &dexdrop_net::EngineHandle,
    events: &mut UnboundedReceiver<Event>,
    mac: PeerId,
) -> String {
    pixel.send(Command::AddMyDevice {
        target: Target::Peer(mac),
        name: "Mac".into(),
        clipboard: true,
    });
    next(app, events, "Pixel's number", |e| match e {
        Event::Pairing(Pairing::Confirming { sas, .. }) => Some(sas.clone()),
        Event::Pairing(Pairing::Failed(why)) => panic!("{why}"),
        _ => None,
    })
}

#[test]
fn a_phone_becomes_one_of_my_devices() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let state = data.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let mac_id = dexdrop_core::Identity::load_or_create_with(
        &StateDir::new(&state).identity(),
        KeyStorage::File,
    )
    .unwrap()
    .peer_id();
    std::fs::write(
        state.join("settings.json"),
        r#"{"local_network_explained":true,"device_name":"Mac"}"#,
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // SAFETY: the only test in this binary, before the app starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
        std::env::set_var("DEXDROP_PORT", port.to_string());
    }
    // A Mac's clipboard keeps a change counter; nothing else on it.
    dexdrop_app::set_clipboard_count_for_tests(Some(1));
    dexdrop_app::set_clipboard_for_tests(Some((Vec::new(), None)));
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(data.clone());
    // The window's own size (the app's default): a sheet is laid out in
    // the viewport, so the two must agree for its foot to show.
    config.viewport = size(px(1040.0), px(720.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = window::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/mine"));
    std::fs::create_dir_all(&out).unwrap();
    app.wait_for("Nearby").unwrap();
    assert!(app.screen().id("id:my-devices").is_err(), "none yet");

    // Pixel, which finds the Mac on the network.
    let (pixel, mut events, _done) = rt.block_on(async {
        let mut config = dexdrop_net::EngineConfig::new(
            dir.path().join("pixel-state"),
            dir.path().join("pixel-downloads"),
            "android",
        );
        config.discovery = false;
        config.listen = IpAddr::V4(Ipv4Addr::LOCALHOST);
        config.key_storage = KeyStorage::File;
        config.default_device_name = "Pixel".into();
        config.discovered = vec![DiscoveryEvent::Found(Discovered {
            peer_id: mac_id,
            name: "Mac".into(),
            platform: "macos".into(),
            addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)],
            code_open: false,
            avatar: None,
        })];
        dexdrop_net::spawn(config).await.unwrap()
    });

    // Asked: the same number on both; Not now refuses.
    let sas = ask(&mut app, &pixel, &mut events, mac_id);
    shown::appears(&mut app, "id:pair-number", WAIT);
    assert!(app.shows("Add Pixel as your device?"));
    assert!(app.shows(&sas), "the Mac shows Pixel's number {sas}");
    camera.shoot(&mut app, &out, "pair-request");
    shown::appears(&mut app, "id:pair-decline", WAIT);
    app.press("id:pair-decline").unwrap();
    app.wait_for_gone("id:pair-number", WAIT).unwrap();
    let why = next(&mut app, &mut events, "the refusal", |e| match e {
        Event::Pairing(Pairing::Failed(why)) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "Mac said no.");

    // Asked again: Add.
    ask(&mut app, &pixel, &mut events, mac_id);
    shown::appears(&mut app, "id:pair-accept", WAIT);
    app.press("id:pair-accept").unwrap();
    next(&mut app, &mut events, "added", |e| match e {
        Event::Pairing(Pairing::Added { peer_id, .. }) if *peer_id == mac_id => Some(()),
        Event::Pairing(Pairing::Failed(why)) => panic!("{why}"),
        _ => None,
    });
    shown::appears(&mut app, "text:Pixel is one of your devices.", WAIT);

    // Home: My devices, Pixel connected.
    shown::appears(&mut app, "id:my-devices", WAIT);
    shown::appears(&mut app, "label:Send to Pixel", WAIT);
    shown::appears(&mut app, "text:/^Connected/", WAIT);
    camera.shoot(&mut app, &out, "home-my-devices");

    // Pixel's copy lands on the Mac's clipboard: no file was ever sent.
    pixel.send(Command::ShareClipboard(ClipContent::Text(
        "https://dexdrop.dev/b".into(),
    )));
    app.wait_until("Pixel's copy on the Mac's clipboard", WAIT, |s| {
        s.clipboard() == Some("https://dexdrop.dev/b")
    })
    .unwrap();

    // Settings › My devices › Add a device: nobody nearby; a code no
    // device shows says why.
    app.press_key("mod+3").unwrap();
    shown::appears(&mut app, "id:add-my-device", WAIT);
    assert!(app.shows("Pixel"));
    app.press("id:add-my-device").unwrap();
    shown::appears(&mut app, "text:Looking for your devices nearby…", WAIT);
    camera.shoot(&mut app, &out, "add-a-device");
    app.type_text("id:add-code", "K7P2-QX9M").unwrap();
    app.press("id:add-code-go").unwrap();
    shown::appears(&mut app, "id:add-failed", Duration::from_secs(30));
    camera.shoot(&mut app, &out, "add-failed");
    app.press("id:add-close").unwrap();
    app.wait_for_gone("id:add-code", WAIT).unwrap();

    // Remove, asked first: off My devices.
    app.answer_dialogs_myself();
    app.press("label:Remove Pixel").unwrap();
    for _ in 0..100 {
        if app.pending_dialog().is_some() {
            break;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    assert_eq!(
        app.pending_dialog()
            .and_then(|d| d.title.clone())
            .as_deref(),
        Some("Remove Pixel from your devices?")
    );
    app.answer_dialog(DialogAnswer::Press("Remove".into()))
        .unwrap();
    app.wait_for_gone("label:Remove Pixel", WAIT).unwrap();
    app.press_key("mod+1").unwrap();
    app.wait_for_gone("id:my-devices", WAIT).unwrap();
}
