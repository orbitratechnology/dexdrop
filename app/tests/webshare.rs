//! Sharing with a browser on the local network (ADR-029), headless on a
//! Mac (1040 × 720), the test as the computer's browser (HTTP over a
//! socket), no internet:
//!
//! - Send › a file › "A browser on this network" (`send-to-local-browser`)
//!   opens the sheet with the address to type (`webshare-url`, the port the
//!   engine bound) and a QR code for a phone (`webshare-qr`).
//! - The browser opens the page: "Chrome on Windows wants to connect"
//!   (`webshare-asking`); Allow (`webshare-allow`) lets it list and download
//!   the file, byte-identical.
//! - It sends a file: the request sheet shows no number and no Trust (a
//!   browser has neither), "A browser on this network"; accepted, saved.
//! - Stop (`webshare-stop`): the sheet goes and the port closes.
//!
//! Then on a small Android phone in dark, Receive's "A browser on this
//! network" (`receive-local-browser`) shares to receive only. Pictures in
//! `target/shots/webshare`.

#[path = "common/window.rs"]
mod window;

#[path = "common/shot.rs"]
mod shot;

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::PathBuf,
    time::Duration,
};

use nsh_core::{element::Os, geometry::size, platform::ColorScheme, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

const WAIT: Duration = Duration::from_secs(20);
const CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0 Safari/537.36";
const BROWSER: &str = "headless-browser-1";

fn page() -> &'static [dexdrop_net::webbundle::Asset] {
    Box::leak(Box::new([dexdrop_net::webbundle::Asset {
        path: "/index.html",
        mime: "text/html; charset=utf-8",
        gz: b"",
    }]))
}

/// One request as the computer's browser sends it: (status, body).
fn http(port: u16, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        tcp,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: {CHROME}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    tcp.write_all(body).unwrap();
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = String::from_utf8_lossy(&raw[..split])
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, raw[split + 4..].to_vec())
}

fn json(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap()
}

fn start(dir: &std::path::Path, os: Os, width: f32, height: f32, dark: bool) -> Headless {
    std::fs::create_dir_all(dir.join("state")).unwrap();
    std::fs::write(
        dir.join("state/settings.json"),
        r#"{"local_network_explained":true,"device_name":"Studio"}"#,
    )
    .unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.to_path_buf());
    config.viewport = size(px(width), px(height));
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(if os == Os::Android {
        "android"
    } else {
        "macos"
    });
    if dark {
        config.environment.color_scheme = ColorScheme::Dark;
    }
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app
}

/// The port in the address the sheet shows.
fn shown_port(app: &mut Headless) -> u16 {
    app.wait_for_within("id:webshare-url", WAIT).unwrap();
    let texts: Vec<String> = app.screen().texts().iter().map(|t| t.to_string()).collect();
    texts
        .iter()
        .filter(|t| !t.starts_with("or ") && t.contains(':'))
        .find_map(|t| {
            let (host, port) = t.rsplit_once(':')?;
            let address = host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok();
            address.then(|| port.parse().ok()).flatten()
        })
        .unwrap_or_else(|| panic!("no address among {texts:?}"))
}

#[test]
fn a_browser_on_the_network_takes_and_sends_files() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: the only test in this binary, before the apps start.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
    }
    dexdrop_app::set_web_page_for_tests(page());
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/webshare")
        });
    std::fs::create_dir_all(&out).unwrap();
    let file = dir.path().join("Holiday plan.txt");
    std::fs::write(&file, b"Day 1: the harbour. Day 2: the hills.").unwrap();

    let mut app = start(&dir.path().join("mac"), Os::MacOs, 1040.0, 720.0, false);
    let camera = shot::Camera::attach(&mut app);
    app.on_open_dialog(vec![file.clone()]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", WAIT).unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("id:send-to-local-browser", WAIT)
        .unwrap();
    app.press("id:send-to-local-browser").unwrap();
    let port = shown_port(&mut app);
    assert!(
        app.screen().id("id:webshare-qr").is_ok(),
        "a QR code for a phone"
    );

    // The browser opens the page: asked first.
    let q = format!("?b={BROWSER}");
    let (status, _) = http(port, "GET", &format!("/dexdrop/files{q}"), b"");
    assert_eq!(status, 403);
    let (_, hello) = http(port, "GET", &format!("/dexdrop/hello{q}"), b"");
    assert_eq!(json(&hello)["name"], "Studio");
    app.wait_for_within("id:webshare-asking", WAIT).unwrap();
    assert!(app.shows("Chrome on Windows wants to connect"));
    camera.shoot(&mut app, &out, "asking");
    app.press("id:webshare-allow").unwrap();
    app.wait_for_gone("id:webshare-asking", WAIT).unwrap();
    app.wait_for_within("text:Connected: Chrome on Windows", WAIT)
        .unwrap();
    camera.shoot(&mut app, &out, "sharing");

    // It downloads the file.
    let (_, listed) = http(port, "GET", &format!("/dexdrop/files{q}"), b"");
    assert_eq!(json(&listed)[0]["path"], "Holiday plan.txt");
    let (status, got) = http(port, "GET", &format!("/dexdrop/f/0/x{q}"), b"");
    assert_eq!(status, 200);
    assert_eq!(got, std::fs::read(&file).unwrap());

    // It sends one: a request with no number and no Trust.
    let (_, offered) = http(
        port,
        "POST",
        &format!("/dexdrop/offer{q}"),
        br#"{"files":[{"path":"notes.txt","size":4}]}"#,
    );
    let offer = json(&offered)["offer"].as_str().unwrap().to_string();
    app.wait_for_within("id:accept", WAIT).unwrap();
    assert!(app.shows("A browser on this network"));
    assert!(!app.shows("Same number on both screens?"));
    assert!(
        app.screen().id("id:trust").is_err(),
        "a browser is not trusted"
    );
    camera.shoot(&mut app, &out, "request");
    app.press("id:accept").unwrap();
    app.wait_for_gone("id:accept", WAIT).unwrap();
    let (status, _) = http(port, "PUT", &format!("/dexdrop/up/{offer}/0{q}"), b"note");
    assert_eq!(status, 200);
    app.wait_for_within("text:/^Received notes.txt/", WAIT)
        .unwrap();

    // Stop: the sheet goes, the port closes.
    if app.screen().id("id:webshare-stop").is_err() {
        // The transfer's page took the tab: the sheet is still over it.
        app.wait_for_within("id:webshare-stop", WAIT).unwrap();
    }
    app.press("id:webshare-stop").unwrap();
    app.wait_for_gone("id:webshare-url", WAIT).unwrap();
    let mut closed = false;
    for _ in 0..60 {
        if TcpStream::connect(("127.0.0.1", port)).is_err() {
            closed = true;
            break;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    assert!(closed, "the port still answers");
    drop(app);

    // Receive, on a phone in dark: to receive only.
    let mut phone = start(&dir.path().join("phone"), Os::Android, 360.0, 760.0, true);
    let camera = shot::Camera::attach(&mut phone);
    phone.press("id:receive").unwrap();
    phone
        .wait_for_within("id:receive-local-browser", WAIT)
        .unwrap();
    phone.press("id:receive-local-browser").unwrap();
    let port = shown_port(&mut phone);
    let (_, hello) = http(port, "GET", &format!("/dexdrop/hello{q}"), b"");
    assert_eq!(json(&hello)["files"], 0, "nothing to download");
    phone.wait_for_within("id:webshare-asking", WAIT).unwrap();
    assert!(
        phone
            .screen()
            .matches("text:/It can send you files.$/")
            .unwrap()
    );
    camera.shoot(&mut phone, &out, "receive-phone-dark");
    phone.press("id:webshare-stop").unwrap();
    phone.wait_for_gone("id:webshare-url", WAIT).unwrap();
}
