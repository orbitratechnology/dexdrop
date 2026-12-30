//! The incoming request's sheet (FR-040, FR-041) on a small Android phone
//! (360 × 760), light and dark, with an engine in the test as the sender
//! ("Pixel"), which finds the phone on the network:
//!
//! - One photo: a card with the sender's picture of it (`request-preview`)
//!   and its name in full (`request-name`), "a file · 52 KB".
//! - A photo, a text and a folder: a list (`request-items`), each row with
//!   its picture or kind, its name and size (the folder with how many
//!   files it holds), "2 files and a folder" in the heading; Accept still
//!   on screen without scrolling.
//!
//! Pictures in `target/shots/request` (or `DEXDROP_SHOTS`). One test per
//! appearance would share the app's port: both run in one.

#[path = "common/shot.rs"]
mod shot;

#[path = "common/shown.rs"]
mod shown;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use dexdrop_core::{identity::PeerId, keystore::KeyStorage, store::StateDir};
use dexdrop_net::{
    Command, Event, Target,
    discovery::{Discovered, DiscoveryEvent},
};
use nsh_core::{element::Os, geometry::size, platform::ColorScheme, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(20);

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

fn photo(path: &Path) {
    image::RgbImage::from_fn(640, 480, |x, y| {
        image::Rgb([(x / 3) as u8, (y / 2) as u8, 160])
    })
    .save(path)
    .unwrap();
}

#[test]
fn a_request_shows_what_comes() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // SAFETY: the only test in this binary, before any app starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
        std::env::set_var("DEXDROP_PORT", port.to_string());
    }
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/request")
        });
    std::fs::create_dir_all(&out).unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("Trip")).unwrap();
    photo(&src.join("Sunset over the harbour, July.png"));
    std::fs::write(src.join("notes.txt"), "Bring the tickets.").unwrap();
    std::fs::write(src.join("Trip/plan.txt"), "Day 1").unwrap();
    std::fs::write(src.join("Trip/map.txt"), "North").unwrap();

    for (n, dark) in [false, true].into_iter().enumerate() {
        let data = dir.path().join(format!("phone-{n}"));
        let state = data.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let phone: PeerId = dexdrop_core::Identity::load_or_create_with(
            &StateDir::new(&state).identity(),
            KeyStorage::File,
        )
        .unwrap()
        .peer_id();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Phone"}"#,
        )
        .unwrap();
        let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
        config.data_dir = Some(data);
        config.viewport = size(px(360.0), px(760.0));
        config.environment.window = config.viewport;
        config.environment.os = Os::Android;
        config.environment.platform = Some("android");
        if dark {
            config.environment.color_scheme = ColorScheme::Dark;
        }
        let mut app = Headless::start(config).unwrap();
        let camera = shot::Camera::attach(&mut app);
        app.wait_for("Nearby").unwrap();
        let look = if dark { "dark" } else { "light" };

        // Pixel, which finds the phone on the network.
        let (pixel, mut events, _done) = rt.block_on(async {
            let mut config = dexdrop_net::EngineConfig::new(
                dir.path().join(format!("pixel-{n}")),
                dir.path().join(format!("pixel-downloads-{n}")),
                "android",
            );
            config.discovery = false;
            config.listen = IpAddr::V4(Ipv4Addr::LOCALHOST);
            config.key_storage = KeyStorage::File;
            config.default_device_name = "Pixel".into();
            config.discovered = vec![DiscoveryEvent::Found(Discovered {
                peer_id: phone,
                name: "Phone".into(),
                platform: "android".into(),
                addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)],
                code_open: false,
                avatar: None,
            })];
            dexdrop_net::spawn(config).await.unwrap()
        });
        let send = |names: &[&str]| {
            pixel.send(Command::SendFiles {
                target: Target::Peer(phone),
                paths: names.iter().map(|n| src.join(n)).collect(),
            })
        };
        let declined =
            |app: &mut Headless, events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>| {
                app.press("id:decline").unwrap();
                app.wait_for_gone("id:decline", WAIT).unwrap();
                // Pixel hears the answer before it asks again.
                let deadline = std::time::Instant::now() + WAIT;
                'heard: loop {
                    while let Ok(e) = events.try_recv() {
                        if let Event::Transfer(t) = e
                            && t.state.is_finished()
                        {
                            break 'heard;
                        }
                    }
                    assert!(std::time::Instant::now() < deadline, "Pixel never heard no");
                    let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
                }
            };

        // One photo: its picture and its name, highlighted.
        send(&["Sunset over the harbour, July.png"]);
        shown::appears(&mut app, "id:request-item", WAIT);
        assert!(app.shows("Sunset over the harbour, July.png"));
        assert!(
            app.screen()
                .matches("text:/^wants to send a file · /")
                .unwrap()
        );
        assert!(
            app.screen().id("id:request-preview").is_ok(),
            "the photo's picture"
        );
        assert!(app.screen().id("id:request-name").is_ok());
        camera.shoot(&mut app, &out, &format!("one-photo-{look}"));
        declined(&mut app, &mut events);

        // Several: a list, each with its picture or kind.
        send(&["Sunset over the harbour, July.png", "notes.txt", "Trip"]);
        shown::appears(&mut app, "id:request-items", WAIT);
        assert!(
            app.screen()
                .matches("text:/^wants to send 2 files and a folder · /")
                .unwrap()
        );
        for name in ["Sunset over the harbour, July.png", "notes.txt", "Trip"] {
            assert!(app.shows(name), "{name} listed");
        }
        assert!(app.shows("2 files · 10 B"), "the folder's files and size");
        assert_eq!(app.screen().count("id:request-item").unwrap(), 3);
        assert_eq!(
            app.screen().count("id:request-preview").unwrap(),
            1,
            "only the photo"
        );
        // Accept on screen, without scrolling.
        shown::appears(&mut app, "id:accept", WAIT);
        let (_, y, _, h) = frame(&mut app, "id:accept");
        assert!(y + h <= 760.0, "Accept at {y} + {h} is off a 760 pt screen");
        {
            let name = app
                .screen()
                .id("text:Sunset over the harbour, July.png")
                .unwrap();
            let size = app.screen().id("text:6.44 kB").unwrap();
            let nodes = app.screen().layout_nodes();
            let b = |id| nodes.iter().find(|n| n.id == id).unwrap().bounds;
            // A long name ends ("…") before its size, never under it (the
            // pictures draw its whole line: the headless renderer does not
            // cut text).
            let (name, size) = (b(name), b(size));
            assert!(
                name.origin.x.0 + name.size.width.0 <= size.origin.x.0,
                "the name {name:?} runs under its size {size:?}"
            );
        }
        camera.shoot(&mut app, &out, &format!("several-{look}"));
        declined(&mut app, &mut events);
    }
}
