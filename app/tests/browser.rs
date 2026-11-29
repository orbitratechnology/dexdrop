//! A device sends to a browser (FR-083, ADR-012), headless and end to end:
//! the app's engine on a local Iroh relay, files chosen, "A browser" among
//! the devices, the transfer page's invitation copied, and this test as the
//! browser (`dexdrop_web`), which opens it and takes the files.

use std::time::Duration;

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

#[path = "common/shot.rs"]
mod shot;

#[test]
fn a_device_sends_to_a_browser_with_the_invitation_it_shows() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (_map, relay_url, _server) = rt.block_on(iroh::test_utils::run_relay_server()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Desk","internet":true}"#,
        )
        .unwrap();
    }
    // SAFETY: the only test in this binary.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_RELAY_URL", relay_url.to_string());
        std::env::set_var("DEXDROP_INSECURE_RELAY", "1");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    let mut app = Headless::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("Nearby").unwrap();

    let file = dir.path().join("talk.pdf");
    let bytes: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&file, &bytes).unwrap();
    app.on_pick_paths(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("id:send-to-browser", Duration::from_secs(10))
        .unwrap();
    app.press("id:send-to-browser").unwrap();

    // The invitation at once, for devices; once the device knows its
    // relay, one a browser can open too, which the page says.
    app.wait_for_within("id:browser-invitation", Duration::from_secs(30))
        .unwrap();
    app.wait_for_within(
        "text:/In a browser, open the link/",
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(app.shows("Waiting for it to be opened…"));
    // A picture of it: `DEXDROP_SHOTS`, else `target/shots/browser`.
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/browser")
        });
    std::fs::create_dir_all(&out).unwrap();
    camera.shoot(&mut app, &out, "send-to-browser");
    // The link: the web page with the invitation after `#`.
    app.press("id:copy-browser-link").unwrap();
    let link = app.screen().clipboard().expect("copied").to_owned();
    assert!(
        link.starts_with(dexdrop_core::invitation::WEB_PAGE),
        "{link}"
    );
    app.press("id:copy-browser-invitation").unwrap();
    let text = app.screen().clipboard().expect("copied").to_owned();
    assert!(link.ends_with(&text));
    let inv = dexdrop_core::invitation::Invitation::decode(&text, 0).unwrap();
    assert!(inv.for_browser);
    assert_eq!(inv.name, "Desk");

    let browser = rt.spawn(async move {
        let secret = dexdrop_web::new_secret();
        let mut session = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
        session
            .receive_files("Firefox on Windows", |_| {}, |_| {})
            .await
            .unwrap()
    });
    // The transfer page follows it to the end, naming the browser.
    app.wait_for_within("Firefox on Windows", Duration::from_secs(30))
        .unwrap();
    let got = rt.block_on(browser).unwrap();
    let dexdrop_web::Received::Completed { files, failed } = got else {
        panic!("{got:?}");
    };
    assert_eq!(failed, 0);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "talk.pdf");
    assert_eq!(files[0].data, bytes);
    app.wait_for_gone("id:browser-invitation", Duration::from_secs(5))
        .unwrap();
}
