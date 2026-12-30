//! Universal Clipboard in the app (ADR-024), headless on a Mac, with an
//! engine in the test as the other device ("Pixel"); the two trust each
//! other and have it on.
//!
//! - What Pixel copies lands on the Mac's clipboard, with "Link copied from
//!   Pixel."; it does not go back. The toast's Open (`toast-open`) opens
//!   the link.
//! - What is copied on the Mac (its clipboard's change counter moved) goes
//!   to Pixel, with no button.
//! - Settings › Universal Clipboard: the switch and Images too; Trusted
//!   devices › Share clipboard turned off, Pixel's copies are refused.
//!
//! One test: the app's port and the fake change counter are process-wide.

#[path = "common/window.rs"]
mod window;

#[path = "common/shot.rs"]
mod shot;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};

use dexdrop_core::{
    Identity,
    clipboard::{ClipContent, ClipOutcome},
    identity::PeerId,
    keystore::KeyStorage,
    store::{StateDir, TrustList, TrustedPeer},
};
use dexdrop_net::{
    Command, Event, TransferState,
    discovery::{Discovered, DiscoveryEvent},
};
use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use tokio::sync::mpsc::UnboundedReceiver;

const WAIT: Duration = Duration::from_secs(10);

/// A device's identity, made before its engine starts (so each can trust
/// the other from the start).
fn identity(state: &Path) -> PeerId {
    std::fs::create_dir_all(state).unwrap();
    Identity::load_or_create_with(&StateDir::new(state).identity(), KeyStorage::File)
        .unwrap()
        .peer_id()
}

/// `state` trusts `peer` (accepting its transfers without asking).
fn trusts(state: &Path, peer: PeerId, name: &str, platform: &str) {
    TrustList {
        peers: vec![TrustedPeer {
            peer_id: peer,
            name: name.into(),
            platform: platform.into(),
            auto_accept: true,
            added: 1_700_000_000,
            avatar: None,
            clipboard: true,
            mine: false,
        }],
    }
    .save(&StateDir::new(state).trusted())
    .unwrap();
}

const SETTINGS: &str =
    r#"{"local_network_explained":true,"auto_accept_trusted":true,"clipboard":{"enabled":true}}"#;

/// Whether the switch `selector` is on.
fn on(app: &Headless, selector: &str) -> Option<bool> {
    app.screen()
        .accessibility_state(selector)
        .ok()
        .and_then(|a| a.checked)
        .map(|c| c == nsh_core::Checked::True)
}

/// The next event of Pixel's that `pick` takes, the app running meanwhile
/// (its clocks move only while the test lets it run).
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

fn arrival(event: &Event) -> Option<(PeerId, ClipContent)> {
    match event {
        Event::Clipboard(item) => Some((item.from, item.content.clone())),
        _ => None,
    }
}

#[test]
fn a_mac_and_a_phone_share_their_clipboard() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (data, pixel_state) = (dir.path().join("data"), dir.path().join("pixel-state"));
    let state = data.join("state");
    let (mac_id, pixel_id) = (identity(&state), identity(&pixel_state));
    trusts(&state, pixel_id, "Pixel", "android");
    trusts(&pixel_state, mac_id, "Mac", "macos");
    std::fs::write(
        state.join("settings.json"),
        r#"{"device_name":"Mac","local_network_explained":true,"clipboard":{"enabled":true}}"#,
    )
    .unwrap();
    std::fs::write(StateDir::new(&pixel_state).settings(), SETTINGS).unwrap();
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
    // A Mac's clipboard keeps a change counter; no files or image on it
    // (headless answers only text reads).
    dexdrop_app::set_clipboard_count_for_tests(Some(1));
    dexdrop_app::set_clipboard_for_tests(Some((Vec::new(), None)));
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(data.clone());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = window::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/clipboard")
        });
    std::fs::create_dir_all(&out).unwrap();
    app.wait_for("Nearby").unwrap();

    // Pixel, which finds the Mac on the network.
    let (pixel, mut events, _done, invitation) = rt.block_on(async {
        let mut config = dexdrop_net::EngineConfig::new(
            pixel_state.clone(),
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
        let (engine, mut events, done) = dexdrop_net::spawn(config).await.unwrap();
        let pixel_port = loop {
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
        let mut inv = dexdrop_core::invitation::Invitation::decode(&text, 0).unwrap();
        inv.addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), pixel_port)];
        (engine, events, done, inv.encode())
    });

    // Pixel copies a link: it lands on the Mac's clipboard.
    pixel.send(Command::ShareClipboard(ClipContent::Text(
        "https://dexdrop.dev/a".into(),
    )));
    app.wait_until("the link on the Mac's clipboard", WAIT, |s| {
        s.clipboard() == Some("https://dexdrop.dev/a")
    })
    .unwrap();
    app.wait_for_within("text:Link copied from Pixel.", WAIT)
        .unwrap();
    assert_eq!(answer(&mut app, &mut events, mac_id), ClipOutcome::Applied);
    camera.shoot(&mut app, &out, "link-toast");
    // One tap on the toast's Open: the link opens outside the app, and the
    // toast goes.
    app.press("id:toast-open").unwrap();
    assert_eq!(
        app.screen().opened_urls().to_vec(),
        vec!["https://dexdrop.dev/a".to_string()]
    );
    app.wait_for_gone("text:Link copied from Pixel.", WAIT)
        .unwrap();
    // Writing it moved the Mac's counter: DexDrop's own change, not a copy.
    dexdrop_app::set_clipboard_count_for_tests(Some(2));

    // The Mac reaches Pixel once (a file sent through its invitation, as a
    // code pasted on Send): from then on its copies go there too.
    let file = dir.path().join("note.txt");
    std::fs::write(&file, b"hello").unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", WAIT).unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("text:Use a code", WAIT).unwrap();
    app.press("text:Use a code").unwrap();
    app.wait_for_within("label:Code or invitation", WAIT)
        .unwrap();
    app.set_clipboard(Some(invitation));
    app.press("id:code-paste").unwrap();
    next(&mut app, &mut events, "the file at Pixel", |e| match e {
        Event::Transfer(t) if t.state == TransferState::Completed => Some(()),
        Event::Transfer(t) if t.state.is_finished() => panic!("{:?}", t.state),
        _ => None,
    });

    // Copied on the Mac (its counter moves): it goes to Pixel, no button;
    // the link that came from Pixel did not go back before it.
    app.set_clipboard(Some("Meeting at 4 in room 2".into()));
    dexdrop_app::set_clipboard_count_for_tests(Some(5));
    assert_eq!(
        next(&mut app, &mut events, "the Mac's copy at Pixel", arrival),
        (mac_id, ClipContent::Text("Meeting at 4 in room 2".into()))
    );

    // Settings › Universal Clipboard: on, with Images too.
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:clipboard", WAIT).unwrap();
    assert_eq!(on(&app, "label:Copy here, paste there"), Some(true));
    app.wait_for_within("id:clipboard-images", WAIT).unwrap();
    assert_eq!(on(&app, "label:Images too"), Some(true));

    // Trusted devices › Pixel › Share clipboard off (once the engine saved
    // it, the switch shows it): Pixel's next copy is refused, and the Mac's
    // clipboard keeps what it holds.
    app.press("text:Trusted devices").unwrap();
    app.wait_for_within("label:Share clipboard", WAIT).unwrap();
    assert_eq!(on(&app, "label:Share clipboard"), Some(true));
    app.press("label:Share clipboard").unwrap();
    app.wait_until("Share clipboard off", WAIT, |s| {
        s.accessibility_state("label:Share clipboard")
            .ok()
            .and_then(|a| a.checked)
            == Some(nsh_core::Checked::False)
    })
    .unwrap();
    pixel.send(Command::ShareClipboard(ClipContent::Text("private".into())));
    assert_eq!(answer(&mut app, &mut events, mac_id), ClipOutcome::Refused);
    assert_eq!(app.screen().clipboard(), Some("Meeting at 4 in room 2"));
}

/// What `peer` made of the next item Pixel sent it.
fn answer(app: &mut Headless, events: &mut UnboundedReceiver<Event>, peer: PeerId) -> ClipOutcome {
    next(app, events, "the Mac's answer", |e| match e {
        Event::ClipboardSent { peer_id, outcome } if *peer_id == peer => Some(*outcome),
        _ => None,
    })
}
