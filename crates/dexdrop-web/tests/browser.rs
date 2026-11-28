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
    assert_eq!(last, 9_070_000);
    let downloads = desk.dir.path().join("Downloads");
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
