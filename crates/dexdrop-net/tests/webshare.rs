//! Sharing with a browser on the local network (ADR-029), with no internet:
//! the engine serves the page and the files over plain HTTP, and this test
//! is the browser (a few lines of HTTP/1.1 over a socket).
//!
//! - The page, gzipped; a request naming a host instead of an address is
//!   refused (DNS rebinding).
//! - A browser is let in first: before, nothing is listed; it shows as
//!   "Chrome on Windows" until allowed.
//! - Downloads: whole and from an offset (`Range`), byte-identical; every
//!   file downloaded completes one outgoing transfer.
//! - Uploads: an offer is a request (never trusting the browser);
//!   accepted, each file's body is saved, a name already there kept as
//!   both; declined, nothing is taken.
//! - Stopping closes the port.

mod common;

use std::{io::Read, path::Path, sync::OnceLock};

use common::{Node, write_file};
use dexdrop_core::api::{Route, WebShare};
use dexdrop_net::{Command, Event, TransferState};
use dexdrop_webbundle::Asset;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const PAGE: &str = "<!doctype html><title>DexDrop</title>";
const CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0 Safari/537.36";
const BROWSER: &str = "test-browser-0001";

/// A page of one file, as a build with the web bundle has.
fn bundle() -> &'static [Asset] {
    static BUNDLE: OnceLock<&'static [Asset]> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(PAGE.as_bytes()).unwrap();
        let gz: &'static [u8] = Box::leak(gz.finish().unwrap().into_boxed_slice());
        Box::leak(Box::new([Asset {
            path: "/index.html",
            mime: "text/html; charset=utf-8",
            gz,
        }]))
    })
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// One request, as a browser at 127.0.0.1 sends it.
async fn request(
    port: u16,
    method: &str,
    path: &str,
    host: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<Reply> {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await?;
    let host = host.map_or_else(|| format!("127.0.0.1:{port}"), str::to_string);
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {CHROME}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    tcp.write_all(head.as_bytes()).await?;
    tcp.write_all(body).await?;
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).await?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a response head");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Ok(Reply {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    })
}

async fn get(port: u16, path: &str) -> Reply {
    request(port, "GET", path, None, &[], b"").await.unwrap()
}

async fn sharing(node: &mut Node, what: &str, pick: impl Fn(&WebShare) -> bool) -> WebShare {
    node.wait(what, |e| match e {
        Event::WebShare(Some(s)) if pick(s) => Some(s.clone()),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_on_the_network_downloads_and_uploads() {
    let mut phone = Node::start_with("Phone", |c| c.web_bundle = bundle()).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("notes.txt"), 120_000, 1);
    write_file(&src.path().join("Trip/clip.bin"), 700_000, 2);
    phone.send(Command::StartWebShare {
        paths: vec![src.path().join("notes.txt"), src.path().join("Trip")],
    });
    let shared = sharing(&mut phone, "sharing", |_| true).await;
    let port = shared.port;
    assert_eq!((shared.files, shared.bytes), (2, 820_000));
    assert!(shared.browsers.is_empty());

    // The page, gzipped.
    let page = get(port, "/").await;
    assert_eq!(page.status, 200);
    assert_eq!(page.header("content-encoding"), Some("gzip"));
    let mut html = String::new();
    flate2::read::GzDecoder::new(&page.body[..])
        .read_to_string(&mut html)
        .unwrap();
    assert_eq!(html, PAGE);
    // A name, not an address: refused.
    let rebound = request(port, "GET", "/", Some("evil.example:8080"), &[], b"")
        .await
        .unwrap();
    assert_eq!(rebound.status, 421);

    // Not let in yet: nothing listed; the phone is asked.
    let q = format!("?b={BROWSER}");
    assert_eq!(get(port, &format!("/dexdrop/files{q}")).await.status, 403);
    let hello = get(port, &format!("/dexdrop/hello{q}")).await.json();
    assert_eq!(hello["name"], "Phone");
    assert!(hello["allowed"].is_null());
    let asked = sharing(&mut phone, "the browser asking", |s| !s.browsers.is_empty()).await;
    assert_eq!(asked.browsers[0].name, "Chrome on Windows");
    assert_eq!(asked.browsers[0].allowed, None);
    phone.send(Command::AllowBrowser {
        id: BROWSER.into(),
        allow: true,
    });
    sharing(&mut phone, "allowed", |s| {
        s.browsers.iter().any(|b| b.allowed == Some(true))
    })
    .await;
    assert_eq!(
        get(port, &format!("/dexdrop/hello{q}")).await.json()["allowed"],
        true
    );

    // Listed and downloaded, whole and from an offset.
    let listed = get(port, &format!("/dexdrop/files{q}")).await.json();
    assert_eq!(listed[0]["path"], "notes.txt");
    assert_eq!(listed[1]["path"], "Trip/clip.bin");
    let notes = std::fs::read(src.path().join("notes.txt")).unwrap();
    let clip = std::fs::read(src.path().join("Trip/clip.bin")).unwrap();
    let whole = get(port, &format!("/dexdrop/f/0/notes.txt{q}")).await;
    assert_eq!(whole.status, 200);
    assert!(
        whole
            .header("content-disposition")
            .unwrap()
            .contains("notes.txt")
    );
    assert_eq!(whole.body, notes);
    let resumed = request(
        port,
        "GET",
        &format!("/dexdrop/f/1/clip.bin{q}"),
        None,
        &[("Range", "bytes=300000-")],
        b"",
    )
    .await
    .unwrap();
    assert_eq!(resumed.status, 206);
    assert_eq!(
        resumed.header("content-range"),
        Some("bytes 300000-699999/700000")
    );
    assert_eq!(resumed.body, clip[300_000..]);
    assert_eq!(
        get(port, &format!("/dexdrop/f/1/clip.bin{q}")).await.body,
        clip
    );
    // Every file downloaded: one outgoing transfer, complete.
    let sent = phone
        .wait("the browser's download complete", |e| match e {
            Event::Transfer(t)
                if t.route == Some(Route::LocalBrowser) && t.state == TransferState::Completed =>
            {
                Some(t.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(sent.peer_name, "Chrome on Windows");
    assert_eq!(sent.bytes_done, 820_000);

    // An upload: a request, accepted; a name already there kept as both.
    std::fs::create_dir_all(phone.downloads()).unwrap();
    std::fs::write(phone.downloads().join("hello.txt"), b"old").unwrap();
    let offered = request(
        port,
        "POST",
        &format!("/dexdrop/offer{q}"),
        None,
        &[("Content-Type", "application/json")],
        br#"{"files":[{"path":"hello.txt","size":5},{"path":"photo.jpg","size":3}]}"#,
    )
    .await
    .unwrap();
    assert_eq!(offered.status, 200);
    let offer = offered.json()["offer"].as_str().unwrap().to_string();
    let request_shown = phone
        .wait("the upload's request", |e| match e {
            Event::Request(r) if r.route == Route::LocalBrowser => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(request_shown.peer_name, "Chrome on Windows");
    assert_eq!(
        request_shown
            .items
            .iter()
            .map(|i| i.name.as_str())
            .collect::<Vec<_>>(),
        vec!["hello.txt", "photo.jpg"]
    );
    // Before an answer, nothing is taken.
    let early = request(
        port,
        "PUT",
        &format!("/dexdrop/up/{offer}/0{q}"),
        None,
        &[],
        b"hello",
    )
    .await
    .unwrap();
    assert_eq!(early.status, 403);
    phone.send(Command::Respond {
        id: request_shown.id,
        accept: true,
        // Asked to trust: a browser never is.
        trust: true,
        conflict: dexdrop_core::naming::ConflictPolicy::KeepBoth,
    });
    // Answered before the page asks (`dexdrop share --yes` answers at
    // once): the answer is kept for it, not only told to a page waiting.
    phone
        .wait("the upload accepted", |e| match e {
            Event::Transfer(t)
                if t.id == request_shown.id && t.state == TransferState::Transferring =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    let state = get(port, &format!("/dexdrop/offer/{offer}{q}"))
        .await
        .json();
    assert_eq!(state["state"], "accepted");
    for (i, body) in [(0, &b"hello"[..]), (1, &b"jpg"[..])] {
        let put = request(
            port,
            "PUT",
            &format!("/dexdrop/up/{offer}/{i}{q}"),
            None,
            &[],
            body,
        )
        .await
        .unwrap();
        assert_eq!(put.status, 200, "{}", String::from_utf8_lossy(&put.body));
    }
    let received = phone
        .wait("the upload complete", |e| match e {
            Event::Transfer(t)
                if t.id == request_shown.id && t.state == TransferState::Completed =>
            {
                Some(t.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(received.saved_files.len(), 2);
    let read = |p: &Path| std::fs::read(p).unwrap();
    assert_eq!(read(&phone.downloads().join("hello.txt")), b"old");
    let kept: Vec<_> = received
        .saved_files
        .iter()
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().to_string(),
                read(p),
            )
        })
        .collect();
    assert_eq!(kept[0].1, b"hello");
    assert_ne!(kept[0].0, "hello.txt", "kept as both");
    assert_eq!(kept[1], ("photo.jpg".to_string(), b"jpg".to_vec()));

    // Declined: nothing is taken.
    let offered = request(
        port,
        "POST",
        &format!("/dexdrop/offer{q}"),
        None,
        &[],
        br#"{"files":[{"path":"no.txt","size":2}]}"#,
    )
    .await
    .unwrap();
    let offer = offered.json()["offer"].as_str().unwrap().to_string();
    let asked = phone
        .wait("the second request", |e| match e {
            Event::Request(r) if r.route == Route::LocalBrowser && r.id != request_shown.id => {
                Some(r.id)
            }
            _ => None,
        })
        .await;
    phone.send(Command::Respond {
        id: asked,
        accept: false,
        trust: false,
        conflict: dexdrop_core::naming::ConflictPolicy::KeepBoth,
    });
    let state = get(port, &format!("/dexdrop/offer/{offer}{q}"))
        .await
        .json();
    assert_eq!(state["state"], "declined");
    let late = request(
        port,
        "PUT",
        &format!("/dexdrop/up/{offer}/0{q}"),
        None,
        &[],
        b"no",
    )
    .await;
    // Refused before its body is read: a 403, or (macOS) the connection
    // reset while the body is still being written.
    if let Ok(late) = late {
        assert_ne!(late.status, 200);
    }
    assert!(!phone.downloads().join("no.txt").exists());
    assert!(
        !phone.downloads().read_dir().unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.')),
        "no partial file left"
    );

    // Stopped: the port closes.
    phone.send(Command::StopWebShare);
    phone
        .wait("stopped", |e| {
            matches!(e, Event::WebShare(None)).then_some(())
        })
        .await;
    let mut closed = false;
    for _ in 0..40 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(closed, "the port still answers");
}
