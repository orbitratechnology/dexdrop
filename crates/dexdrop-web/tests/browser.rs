//! A browser sending to a device (FR-083): the engine over a local Iroh
//! relay, and this crate's client with the engine's own invitation, as the
//! app's web build runs it. Run with `--features test-relay`.
#![cfg(feature = "test-relay")]

use std::time::Duration;

use dexdrop_core::{
    api::{Command, Event, Route, TransferState},
    invitation::Invitation,
    naming::ConflictPolicy,
    protocol::RejectReason,
};
use dexdrop_net::{
    EngineConfig,
    remote::{Relay, RemoteConfig},
};
use dexdrop_web::{OutFile, Sent};

struct Device {
    engine: dexdrop_net::EngineHandle,
    events: tokio::sync::mpsc::UnboundedReceiver<Event>,
    dir: tempfile::TempDir,
    _done: tokio::sync::oneshot::Receiver<()>,
}

impl Device {
    async fn start(relay: &str) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let mut config = EngineConfig::new(
            dir.path().join("state"),
            dir.path().join("Downloads"),
            "linux",
        );
        config.discovery = false;
        config.listen = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        config.key_storage = dexdrop_core::keystore::KeyStorage::File;
        config.default_device_name = "Desk".into();
        config.remote = Some(RemoteConfig {
            relay: Relay::Own(relay.to_owned()),
            insecure_relay_for_tests: true,
            ..Default::default()
        });
        let (engine, events, done) = dexdrop_net::spawn(config).await.unwrap();
        Device {
            engine,
            events,
            dir,
            _done: done,
        }
    }

    async fn wait<T>(&mut self, what: &str, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let event = tokio::time::timeout_at(deadline, self.events.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
                .expect("the engine stopped");

            if let Some(found) = pick(&event) {
                return found;
            }
        }
    }

    /// The device's invitation a browser can use: one made before the
    /// engine reached its relay has none, and the engine makes a new one,
    /// with the relay, once it knows it.
    async fn invitation(&mut self, relay: &str) -> Invitation {
        self.engine.send(Command::CreateInvitation);
        loop {
            let text = self
                .wait("an invitation", |e| match e {
                    Event::Invitation(view) => Some(view.text.clone()),
                    _ => None,
                })
                .await;
            let inv = Invitation::decode(&text, 0).unwrap();
            let remote = inv.remote.as_ref().expect("the device is on the internet");
            if let Some(known) = &remote.relay {
                assert_eq!(known.trim_end_matches('/'), relay.trim_end_matches('/'));
                return inv;
            }
        }
    }
}

fn file(name: &str, len: usize, seed: u8) -> OutFile {
    OutFile::new(
        name,
        (0..len)
            .map(|i| (i as u8).wrapping_mul(seed))
            .collect::<Vec<u8>>(),
        Some(1_700_000_000),
    )
}

/// A browser sends two files with the device's invitation: the device asks
/// its user, who sees a browser and the same verification number, and the
/// files arrive whole, over the internet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browser_sends_files_with_an_invitation() {
    let (_map, relay_url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
    let relay = relay_url.to_string();
    let mut desk = Device::start(&relay).await;
    let inv = desk.invitation(&relay).await;
    // The same notes are already there: the device asks the browser for
    // their hash and does not take them again (FR-059).
    let downloads = desk.dir.path().join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(
        downloads.join("notes.txt"),
        file("notes.txt", 70_000, 3).bytes(),
    )
    .unwrap();

    let secret = dexdrop_web::new_secret();
    let mut session = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
    assert_eq!(session.peer_id, inv.peer_id);
    let files = vec![
        file("notes.txt", 70_000, 3),
        file("photo.jpg", 9_000_000, 7),
    ];
    let sas = session.sas.clone();
    let sending = tokio::spawn(async move {
        let mut last = 0;
        let sent = session
            .send_files("Firefox on a laptop", &files, |n| last = n)
            .await;
        (sent, last)
    });

    let request = desk
        .wait("the request", |e| match e {
            Event::Request(r) => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(request.peer_name, "Firefox on a laptop");
    assert_eq!(request.peer_platform, "web");
    assert_eq!(request.peer_id, dexdrop_web::peer_id_of(&secret));
    assert_eq!(request.sas, sas, "both screens show the same number");
    assert!(request.via_invitation);
    assert_eq!(request.files, 2);
    desk.engine.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let done = desk
        .wait("received", |e| match e {
            Event::Transfer(t) if t.state == TransferState::Completed => Some(t.clone()),
            Event::Transfer(t) if t.state.is_finished() => panic!("ended {:?}", t.state),
            _ => None,
        })
        .await;
    // Over the internet: through the relay in a browser (it has no UDP);
    // natively, as here, Iroh may also find a direct path.
    assert!(
        matches!(done.route, Some(Route::Relayed | Route::Direct)),
        "{:?}",
        done.route
    );
    let (sent, last) = sending.await.unwrap();
    assert_eq!(
        sent.unwrap(),
        Sent::Completed {
            files: 2,
            failed: 0
        }
    );
    assert_eq!(last, 9_000_000, "only the photo crossed");
    assert!(!downloads.join("notes (1).txt").exists());
    assert_eq!(
        std::fs::read(downloads.join("photo.jpg")).unwrap(),
        file("photo.jpg", 9_000_000, 7).bytes()
    );
    assert_eq!(
        std::fs::read(downloads.join("notes.txt")).unwrap(),
        file("notes.txt", 70_000, 3).bytes()
    );
}

/// An invitation used once is spent: a second browser session with it is
/// refused before anything is offered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_spent_invitation_is_refused() {
    let (_map, relay_url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
    let relay = relay_url.to_string();
    let mut desk = Device::start(&relay).await;
    let inv = desk.invitation(&relay).await;
    let secret = dexdrop_web::new_secret();

    let mut first = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
    let files = vec![file("a.txt", 10, 1)];
    let sending = tokio::spawn(async move { first.send_files("Browser", &files, |_| {}).await });
    let request = desk
        .wait("the request", |e| match e {
            Event::Request(r) => Some(r.clone()),
            _ => None,
        })
        .await;
    desk.engine.send(Command::Respond {
        id: request.id,
        accept: false,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    assert!(matches!(sending.await.unwrap().unwrap(), Sent::Declined(_)));

    let mut again = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
    let sent = again
        .send_files("Browser", &[file("b.txt", 10, 1)], |_| {})
        .await
        .unwrap();
    assert_eq!(sent, Sent::Declined(RejectReason::InvitationInvalid));
}

/// The device's invitation for a browser to receive with: its waiting
/// transfer shows one at once (for devices nearby), then one with its relay
/// once known, which a browser needs.
async fn browser_invitation(
    desk: &mut Device,
    paths: Vec<std::path::PathBuf>,
) -> (Invitation, [u8; 16]) {
    desk.engine.send(Command::Send {
        targets: vec![dexdrop_core::api::Target::Browser],
        paths,
        group: None,
    });
    let (id, text) = desk
        .wait("the browser's invitation", |e| match e {
            Event::Transfer(t) => t
                .browser_invitation
                .clone()
                .filter(|text| {
                    Invitation::decode(text, 0)
                        .is_ok_and(|inv| inv.remote.is_some_and(|r| r.relay.is_some()))
                })
                .map(|text| (t.id, text)),
            _ => None,
        })
        .await;
    let inv = Invitation::decode(&text, 0).unwrap();
    assert!(inv.for_browser);
    assert!(inv.remote.as_ref().is_some_and(|r| r.relay.is_some()));
    (inv, id)
}

/// A device sends to a browser: its transfer to a browser shows an
/// invitation, the browser opens it, is offered the files, and takes them
/// whole; the device sees the browser by name, with the same number. The
/// invitation is spent then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_sends_files_to_a_browser() {
    let (_map, relay_url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
    let relay = relay_url.to_string();
    let mut desk = Device::start(&relay).await;
    let src = desk.dir.path().join("out");
    std::fs::create_dir_all(src.join("Trip")).unwrap();
    let photo = file("map.png", 3_000_000, 5);
    std::fs::write(src.join("Trip/map.png"), photo.bytes()).unwrap();
    std::fs::write(src.join("Trip/notes.txt"), b"day one").unwrap();
    let (inv, id) = browser_invitation(&mut desk, vec![src.join("Trip")]).await;

    let secret = dexdrop_web::new_secret();
    let mut session = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
    let sas = session.sas.clone();
    let receiving = tokio::spawn(async move {
        let mut offered = None;
        let mut last = 0;
        let got = session
            .receive_files(
                "Chrome on a Mac",
                |o| offered = Some(o.clone()),
                |n| last = n,
            )
            .await;
        (got, offered, last)
    });
    let done = desk
        .wait("sent", |e| match e {
            Event::Transfer(t) if t.id == id && t.state == TransferState::Completed => {
                Some(t.clone())
            }
            Event::Transfer(t) if t.id == id && t.state.is_finished() => {
                panic!("ended {:?}", t.state)
            }
            _ => None,
        })
        .await;
    assert_eq!(done.peer_name, "Chrome on a Mac");
    assert_eq!(done.peer_platform, "web");
    assert_eq!(
        done.sas.as_deref(),
        Some(sas.as_str()),
        "both show the same number"
    );
    assert_eq!(done.browser_invitation, None);

    let (got, offered, last) = receiving.await.unwrap();
    let offered = offered.expect("the offer was heard");
    assert_eq!(offered.files, 2);
    assert_eq!(offered.total_bytes, 3_000_007);
    assert_eq!(last, 3_000_007);
    let dexdrop_web::Received::Completed { files, failed } = got.unwrap() else {
        panic!("not completed");
    };
    assert_eq!(failed, 0);
    let mut paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["Trip/map.png", "Trip/notes.txt"]);
    let map = files.iter().find(|f| f.name == "map.png").unwrap();
    assert_eq!(map.data, photo.bytes());

    // Spent: opened again, it is refused.
    let mut again = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
    let got = again
        .receive_files("Chrome on a Mac", |_| {}, |_| {})
        .await
        .unwrap();
    assert_eq!(
        got,
        dexdrop_web::Received::Declined(RejectReason::InvitationInvalid)
    );
}

/// A transfer to a browser that no browser opened yet can be cancelled:
/// its invitation goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transfer_waiting_for_a_browser_cancels() {
    let (_map, relay_url, _server) = iroh::test_utils::run_relay_server().await.unwrap();
    let relay = relay_url.to_string();
    let mut desk = Device::start(&relay).await;
    let path = desk.dir.path().join("a.txt");
    std::fs::write(&path, b"a").unwrap();
    let (inv, id) = browser_invitation(&mut desk, vec![path]).await;
    desk.engine.send(Command::Cancel(id));
    desk.wait("cancelled", |e| match e {
        Event::Transfer(t) if t.id == id && matches!(t.state, TransferState::Cancelled { .. }) => {
            assert_eq!(t.browser_invitation, None);
            Some(())
        }
        _ => None,
    })
    .await;
    let secret = dexdrop_web::new_secret();
    let mut late = dexdrop_web::connect_insecure(&secret, &inv).await.unwrap();
    let got = late.receive_files("Browser", |_| {}, |_| {}).await.unwrap();
    assert_eq!(
        got,
        dexdrop_web::Received::Declined(RejectReason::InvitationInvalid)
    );
}
