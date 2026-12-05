//! Bluetooth (ADR-018) between two engines, with loopback radios standing
//! in for Bluetooth and the loopback direct link for Wi-Fi: no discovery on
//! a network, no address in common. The devices find each other over the
//! radio, and the sender's handover gets an invitation carrying the network
//! the receiver starts hosting for it.

mod common;

use std::sync::{Arc, atomic::Ordering};

use common::{Node, write_file};
use dexdrop_core::{
    api::{DirectState, Proximity, Route},
    identity::PeerId,
    invitation::{Band, Invitation},
    naming::ConflictPolicy,
    store::Direction,
};
use dexdrop_net::{
    Command, Event, Target, TransferState, ble, direct,
    discovery::{Discovered, DiscoveryEvent},
};

async fn node(name: &str, room: &str) -> Node {
    node_with(name, room, Arc::new(direct::Loopback::default())).await
}

async fn node_with(name: &str, room: &str, link: Arc<direct::Loopback>) -> Node {
    let radio: Arc<dyn ble::Radio> = Arc::new(ble::Loopback::in_room(room));
    let link: Arc<dyn direct::DirectLink> = link;
    Node::start_with(name, move |c| {
        c.radio = Some(radio);
        c.direct_link = Some(link);
    })
    .await
}

/// A loopback link that can do Wi-Fi Aware.
fn aware_link() -> Arc<direct::Loopback> {
    let link = direct::Loopback::default();
    link.aware.store(true, Ordering::SeqCst);
    Arc::new(link)
}

/// Waits until `node` lists (or no longer lists) `peer` as nearby.
async fn sees(node: &mut Node, peer: PeerId, nearby: bool) {
    node.wait(
        if nearby {
            "the other device in range"
        } else {
            "the other device gone"
        },
        |e| match e {
            Event::Peers(peers)
                if peers.iter().any(|p| p.peer_id == peer && p.nearby) == nearby =>
            {
                Some(())
            }
            _ => None,
        },
    )
    .await
}

/// Found over Bluetooth alone, the receiver hosts a network for the
/// sender's handover, and the file goes over it ("directly over Wi-Fi").
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_found_over_bluetooth_send_over_the_network_it_hands_over() {
    let room = "devices_found_over_bluetooth_send";
    let mut alice = node("Alice", room).await;
    let mut bob = node("Bob", room).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("trip.mov"), 2 * 1024 * 1024, 4);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("trip.mov")],
    });
    // The handover made Bob host: the request comes over that network.
    bob.wait("hosting for the handover", |e| match e {
        Event::Status(s) if matches!(s.direct, DirectState::Hosting { .. }) => Some(()),
        _ => None,
    })
    .await;
    let request = bob.wait_request().await;
    assert_eq!(request.peer_name, "Alice");
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.state, TransferState::Completed, "{got:?}");
    assert_eq!(got.route, Some(Route::PeerToPeer));
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.state, TransferState::Completed, "{sent:?}");
    assert_eq!(sent.route, Some(Route::PeerToPeer));
    assert_eq!(
        std::fs::read(bob.downloads().join("trip.mov")).unwrap(),
        std::fs::read(src.path().join("trip.mov")).unwrap()
    );
}

/// A hidden device stops advertising: it leaves the others' Nearby once
/// it has faded (8 s: one missed scan does not make it blink out), and
/// comes back when visible again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hidden_device_leaves_bluetooth_range() {
    let room = "a_hidden_device_leaves_bluetooth_range";
    let mut alice = node("Alice", room).await;
    let bob = node("Bob", room).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;
    let hidden = std::time::Instant::now();
    bob.send(Command::SetVisible(false));
    sees(&mut alice, bob_id, false).await;
    assert!(
        hidden.elapsed() >= std::time::Duration::from_secs(8),
        "gone after {:?}, without fading",
        hidden.elapsed()
    );
    bob.send(Command::SetVisible(true));
    sees(&mut alice, bob_id, true).await;
}

/// Discovery stopping (the network went, the system's service failed)
/// does not keep what it found listed for ever: those devices fade, as if
/// lost, unless found again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_found_before_discovery_stopped_fade() {
    let (gone, back) = (PeerId([7; 32]), PeerId([8; 32]));
    let found = |peer_id, name: &str| {
        DiscoveryEvent::Found(Discovered {
            peer_id,
            name: name.into(),
            platform: "linux".into(),
            addrs: vec!["127.0.0.1:9".parse().unwrap()],
            code_open: false,
            avatar: None,
        })
    };
    // Discovery stops once the engine runs: no sooner than this.
    let stopped = std::time::Instant::now();
    let mut alice = common::Node::start_with("Alice", move |c| {
        c.discovered = vec![
            found(gone, "Gone"),
            found(back, "Back"),
            DiscoveryEvent::Unavailable("the network went".into()),
            found(back, "Back"),
        ];
    })
    .await;
    alice
        .wait("the device not found again gone", |e| match e {
            Event::Peers(peers)
                if !peers.iter().any(|p| p.peer_id == gone)
                    && peers.iter().any(|p| p.peer_id == back) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    assert!(
        stopped.elapsed() >= std::time::Duration::from_secs(8),
        "gone after {:?}, without fading",
        stopped.elapsed()
    );
}

/// Two devices that can both do Wi-Fi Aware hand over to it rather than to
/// an access point: the receiver publishes an Aware service, the file goes
/// over its data path, and a QR code the receiver shows meanwhile does not
/// carry it (versions before it could not read the code).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_that_can_both_use_wifi_aware_hand_over_to_it() {
    let room = "devices_that_can_both_use_wifi_aware";
    let mut alice = node_with("Alice", room, aware_link()).await;
    let bob_link = aware_link();
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("clip.mov"), 1024 * 1024, 5);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("clip.mov")],
    });
    bob.wait("publishing over Wi-Fi Aware", |e| match e {
        Event::Status(s)
            if matches!(
                s.direct,
                DirectState::Hosting {
                    band: Band::Aware,
                    ..
                }
            ) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    let request = bob.wait_request().await;
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.state, TransferState::Completed, "{got:?}");
    assert_eq!(got.route, Some(Route::PeerToPeer));
    assert_eq!(bob_link.aware_hosts.load(Ordering::SeqCst), 1);
    assert_eq!(bob_link.hosts.load(Ordering::SeqCst), 0);

    bob.send(Command::CreateInvitation);
    let text = bob
        .wait("a QR invitation", |e| match e {
            Event::Invitation(view) => Some(view.text.clone()),
            _ => None,
        })
        .await;
    assert_eq!(Invitation::decode(&text, 0).unwrap().direct, None);
}

/// A sender that cannot use Wi-Fi Aware gets the access point, even from a
/// receiver that could.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wifi_aware_is_used_only_when_both_can() {
    let room = "wifi_aware_is_used_only_when_both_can";
    let mut alice = node("Alice", room).await;
    let bob_link = aware_link();
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("a.bin"), 64 * 1024, 6);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("a.bin")],
    });
    let request = bob.wait_request().await;
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.route, Some(Route::PeerToPeer));
    assert_eq!(bob_link.hosts.load(Ordering::SeqCst), 1);
    assert_eq!(bob_link.aware_hosts.load(Ordering::SeqCst), 0);
}

/// A receiver that cannot host a network but can join one (an iPhone, a
/// Mac) asks a sender that can to host: the sender starts its network,
/// writes its invitation back over Bluetooth, and the receiver joins and
/// takes the file (asked to accept it as any), over the sender's network.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_that_cannot_host_is_hosted_for_by_the_sender() {
    let room = "a_device_that_cannot_host_is_hosted_for";
    let alice_link = Arc::new(direct::Loopback::default());
    let mut alice = node_with("Alice", room, alice_link.clone()).await;
    let bob_link = Arc::new(direct::Loopback::default());
    bob_link.joins_only.store(true, Ordering::SeqCst);
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("beach.heic"), 3 * 1024 * 1024, 7);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("beach.heic")],
    });
    alice
        .wait("hosting for the device that asked", |e| match e {
            Event::Status(s) if matches!(s.direct, DirectState::Hosting { .. }) => Some(()),
            _ => None,
        })
        .await;
    let request = bob.wait_request().await;
    assert_eq!(request.peer_name, "Alice");
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.state, TransferState::Completed, "{got:?}");
    assert_eq!(got.route, Some(Route::PeerToPeer));
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.state, TransferState::Completed, "{sent:?}");
    assert_eq!(sent.route, Some(Route::PeerToPeer));
    // No browser invitation was shown for it: the offer went over Bluetooth.
    assert_eq!(sent.browser_invitation, None);
    assert_eq!(alice_link.hosts.load(Ordering::SeqCst), 1);
    assert_eq!(bob_link.hosts.load(Ordering::SeqCst), 0);
    assert_eq!(bob_link.joins.load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read(bob.downloads().join("beach.heic")).unwrap(),
        std::fs::read(src.path().join("beach.heic")).unwrap()
    );
}

/// A node with its own loopback radio kept, to set how strongly the
/// others hear it.
async fn node_heard(name: &str, room: &str) -> (Node, ble::Loopback) {
    let radio = ble::Loopback::in_room(room);
    let kept = radio.clone();
    let link: Arc<dyn direct::DirectLink> = Arc::new(direct::Loopback::default());
    let node = Node::start_with(name, move |c| {
        c.radio = Some(Arc::new(radio));
        c.direct_link = Some(link);
    })
    .await;
    (node, kept)
}

/// Waits until `node` lists all of `peers` as nearby.
async fn sees_all(node: &mut Node, peers: &[PeerId]) {
    node.wait("the other devices in range", |e| match e {
        Event::Peers(list)
            if peers
                .iter()
                .all(|id| list.iter().any(|p| p.peer_id == *id && p.nearby)) =>
        {
            Some(())
        }
        _ => None,
    })
    .await
}

/// Waits until `node` lists `peer` with `proximity`; returns the list.
async fn proximity_of(
    node: &mut Node,
    peer: PeerId,
    proximity: Proximity,
) -> Vec<dexdrop_core::api::PeerInfo> {
    node.wait("the device's proximity", |e| match e {
        Event::Peers(peers)
            if peers
                .iter()
                .any(|p| p.peer_id == peer && p.proximity == proximity) =>
        {
            Some(peers.clone())
        }
        _ => None,
    })
    .await
}

/// Held close (a strong signal for a moment), a device found over
/// Bluetooth becomes the closest and is listed first; moved away, it is in
/// range as before (ADR-019). Proximity adds to the list, never removes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_held_close_is_the_closest_and_listed_first() {
    let room = "a_device_held_close_is_the_closest";
    let (mut alice, _) = node_heard("Alice", room).await;
    let (bob, bob_radio) = node_heard("Zed", room).await;
    let (carol, carol_radio) = node_heard("Carol", room).await;
    let (bob_id, carol_id) = (bob.status.peer_id, carol.status.peer_id);
    sees_all(&mut alice, &[bob_id, carol_id]).await;
    alice.send(Command::Seeking(true));
    carol_radio.set_rssi(-80);
    bob_radio.set_rssi(-40);
    let peers = proximity_of(&mut alice, bob_id, Proximity::Closest).await;
    assert_eq!(peers[0].peer_id, bob_id, "the closest first: {peers:?}");
    let bob_info = &peers[0];
    assert!(bob_info.nearby && bob_info.via.bluetooth && !bob_info.via.network);
    assert!(
        peers
            .iter()
            .any(|p| p.peer_id == carol_id && p.proximity == Proximity::Far)
    );
    // Moved away: still listed, no longer close.
    bob_radio.set_rssi(-85);
    let peers = proximity_of(&mut alice, bob_id, Proximity::Far).await;
    assert!(peers.iter().any(|p| p.peer_id == bob_id && p.nearby));
}

/// Two devices held close together: both close, neither the one to send
/// to without choosing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_devices_held_close_are_both_close_neither_closest() {
    let room = "two_devices_held_close";
    let (mut alice, _) = node_heard("Alice", room).await;
    let (bob, bob_radio) = node_heard("Bob", room).await;
    let (carol, carol_radio) = node_heard("Carol", room).await;
    let (bob_id, carol_id) = (bob.status.peer_id, carol.status.peer_id);
    sees_all(&mut alice, &[bob_id, carol_id]).await;
    alice.send(Command::Seeking(true));
    bob_radio.set_rssi(-40);
    carol_radio.set_rssi(-44);
    let peers = alice
        .wait("both close", |e| match e {
            Event::Peers(peers)
                if [bob_id, carol_id].iter().all(|id| {
                    peers
                        .iter()
                        .any(|p| p.peer_id == *id && p.proximity == Proximity::Close)
                }) =>
            {
                Some(peers.clone())
            }
            _ => None,
        })
        .await;
    assert!(peers.iter().all(|p| p.proximity != Proximity::Closest));
}

/// A node whose radio is Bluetooth (in `bluetooth_room`) and Wi-Fi Aware
/// (in `aware_room`) as one, as on an Android phone, with a link that can
/// do Wi-Fi Aware data paths.
async fn android_node(
    name: &str,
    bluetooth_room: &str,
    aware_room: &str,
) -> (Node, Arc<direct::Loopback>) {
    let radio: Arc<dyn ble::Radio> = Arc::new(ble::Multi::new(vec![
        Arc::new(ble::Loopback::in_room(bluetooth_room)),
        Arc::new(ble::Loopback::aware(aware_room)),
    ]));
    let link = aware_link();
    let kept = link.clone();
    let node = Node::start_with(name, move |c| {
        c.radio = Some(radio);
        c.direct_link = Some(link as Arc<dyn direct::DirectLink>);
    })
    .await;
    (node, kept)
}

/// Found over Bluetooth and over Wi-Fi Aware: listed once, with both ways.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_found_over_bluetooth_and_wifi_aware_is_listed_once() {
    let room = "found_over_bluetooth_and_wifi_aware";
    let (mut alice, _) = android_node("Alice", room, room).await;
    let (bob, _) = android_node("Bob", room, room).await;
    let bob_id = bob.status.peer_id;
    let peers = alice
        .wait("Bob over both radios", |e| match e {
            Event::Peers(peers)
                if peers
                    .iter()
                    .any(|p| p.peer_id == bob_id && p.via.bluetooth && p.via.aware) =>
            {
                Some(peers.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(peers.iter().filter(|p| p.peer_id == bob_id).count(), 1);
    assert!(peers.iter().all(|p| !p.via.network));
}

/// Two Android phones with Bluetooth out of reach of each other (other
/// rooms) find each other over Wi-Fi Aware alone: the handover goes as
/// Aware messages and the file over an Aware data path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_found_over_wifi_aware_alone_send_over_it() {
    let room = "found_over_wifi_aware_alone";
    let (mut alice, _) = android_node("Alice", &format!("{room}-a"), room).await;
    let (mut bob, bob_link) = android_node("Bob", &format!("{room}-b"), room).await;
    let bob_id = bob.status.peer_id;
    let peers = alice
        .wait("Bob over Wi-Fi Aware", |e| match e {
            Event::Peers(peers) if peers.iter().any(|p| p.peer_id == bob_id) => Some(peers.clone()),
            _ => None,
        })
        .await;
    let found = peers.iter().find(|p| p.peer_id == bob_id).unwrap();
    assert!(found.nearby && found.via.aware && !found.via.bluetooth);

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("aware.mov"), 512 * 1024, 6);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("aware.mov")],
    });
    let request = bob.wait_request().await;
    assert_eq!(request.peer_name, "Alice");
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.state, TransferState::Completed, "{got:?}");
    assert_eq!(got.route, Some(Route::PeerToPeer));
    assert_eq!(bob_link.aware_hosts.load(Ordering::SeqCst), 1);
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.peer_name, "Bob", "named from its card");
    assert_eq!(
        std::fs::read(bob.downloads().join("aware.mov")).unwrap(),
        std::fs::read(src.path().join("aware.mov")).unwrap()
    );
}

/// Wi-Fi Aware that will not publish on the receiver: it hosts a Wi-Fi
/// Direct group instead and the file still goes device to device, not over
/// the internet (seen on two phones). Each side's diagnostics say how the
/// transfer went and why Aware was not used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wifi_aware_that_cannot_host_falls_back_to_wifi_direct() {
    let room = "wifi_aware_that_cannot_host_falls_back";
    let (mut alice, _) = android_node("Alice", &format!("{room}-a"), room).await;
    let (mut bob, bob_link) = android_node("Bob", &format!("{room}-b"), room).await;
    *bob_link.refuse_aware.lock().unwrap() = Some("Wi-Fi Aware did not publish.".into());
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("group.mov"), 256 * 1024, 7);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("group.mov")],
    });
    let request = bob.wait_request().await;
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.state, TransferState::Completed, "{got:?}");
    assert_eq!(got.route, Some(Route::PeerToPeer));
    assert_eq!(bob_link.aware_hosts.load(Ordering::SeqCst), 0);
    assert_eq!(
        bob_link.hosts.load(Ordering::SeqCst),
        1,
        "a Wi-Fi Direct group"
    );
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.route, Some(Route::PeerToPeer));

    bob.send(Command::ExportDiagnostics);
    let report = bob
        .wait("diagnostics", |e| match e {
            Event::Diagnostics(report) => Some(report.clone()),
            _ => None,
        })
        .await;
    let json: serde_json::Value = serde_json::from_str(&report).expect("diagnostics are JSON");
    assert_eq!(json["recent"][0]["route"], "direct_link", "{report}");
    let why = json["direct_link"]["last_failure"]
        .as_str()
        .unwrap_or_default();
    assert!(
        why.starts_with("hosting over Wi-Fi Aware failed: Wi-Fi Aware did not publish."),
        "{report}"
    );
    // The last few reasons, newest first: a later one does not hide it.
    let failures = json["direct_link"]["failures"]
        .as_array()
        .expect("failures");
    assert_eq!(failures[0].as_str(), Some(why), "{report}");
    // What this device's direct link can do, so a device that offers none
    // (a PC without Wi-Fi) says why.
    assert_eq!(json["direct_link"]["can_host"], true, "{report}");
    assert_eq!(json["direct_link"]["can_join"], true, "{report}");
    assert!(json["direct_link"]["unavailable"].is_null(), "{report}");
}

/// A radio that cannot start (Bluetooth off, not allowed) says so: the app
/// is told why, the diagnostics report carries it with the radio's own
/// line, and once the radio can start, the app is told it looks.
#[tokio::test(flavor = "multi_thread")]
async fn a_radio_that_cannot_start_says_why() {
    let radio = ble::Loopback::in_room("a_radio_that_cannot_start_says_why");
    radio.refuse_to_start(Some("Bluetooth is off."));
    let shared: Arc<dyn ble::Radio> = Arc::new(radio.clone());
    let mut a = Node::start_with("Pixel", move |c| c.radio = Some(shared)).await;
    a.wait("the radio's reason", |e| match e {
        Event::Radio(dexdrop_core::api::RadioState::Unavailable(why)) => {
            assert_eq!(why, "Bluetooth is off.");
            Some(())
        }
        _ => None,
    })
    .await;

    a.send(Command::ExportDiagnostics);
    let report = a
        .wait("diagnostics", |e| match e {
            Event::Diagnostics(report) => Some(report.clone()),
            _ => None,
        })
        .await;
    let json: serde_json::Value = serde_json::from_str(&report).expect("diagnostics are JSON");
    assert_eq!(json["bluetooth"]["state"], "unavailable: Bluetooth is off.");
    assert_eq!(json["bluetooth"]["radio"], "loopback=stopped seen=0");

    // Turned on, and the app looks again (as when the permission is given).
    radio.refuse_to_start(None);
    a.send(Command::RefreshDiscovery);
    a.wait("looking", |e| {
        matches!(e, Event::Radio(dexdrop_core::api::RadioState::Looking)).then_some(())
    })
    .await;
}

/// A link a handover started belongs to that handover, not to Receive
/// (ADR-020): the receiver opening and leaving Receive while the request
/// waits closes Receive's own invitation, but neither the handed-over token
/// nor the network, and the file still goes over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaving_receive_keeps_the_link_a_handover_started() {
    let room = "leaving_receive_keeps_the_link";
    let mut alice = node("Alice", room).await;
    let bob_link = Arc::new(direct::Loopback::default());
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("notes.pdf"), 512 * 1024, 9);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("notes.pdf")],
    });
    let request = bob.wait_request().await;
    // Receive opened and left while the request waits for an answer.
    bob.send(Command::CreateCode);
    bob.send(Command::CreateInvitation);
    bob.send(Command::CloseInvitations);
    bob.wait("Receive closed", |e| {
        matches!(e, Event::InvitationsClosed).then_some(())
    })
    .await;
    assert_eq!(
        bob_link.stops.load(Ordering::SeqCst),
        0,
        "leaving Receive stopped the handover's network under its request"
    );
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let got = bob.wait_state("received", |s| s.is_finished()).await;
    assert_eq!(got.state, TransferState::Completed, "{got:?}");
    assert_eq!(got.route, Some(Route::PeerToPeer));
}

/// A network a handover asked for that cannot start is that handover's
/// failure: the sender is answered without it, the diagnostics say why,
/// and Receive does not show it ("The direct link could not start": the
/// user never asked for one there).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handover_that_cannot_host_shows_no_failure_on_receive() {
    let room = "a_handover_that_cannot_host";
    let mut alice = node("Alice", room).await;
    let bob_link = Arc::new(direct::Loopback::default());
    *bob_link.refuse_host.lock().unwrap() = Some("Wi-Fi Direct is busy.".into());
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("a.bin"), 16 * 1024, 2);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("a.bin")],
    });
    bob.wait("starting for the handover", |e| match e {
        Event::Status(s) if s.direct == DirectState::Starting => Some(()),
        _ => None,
    })
    .await;
    let after = bob
        .wait("the start's end", |e| match e {
            Event::Status(s) if s.direct != DirectState::Starting => Some(s.direct.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        after,
        DirectState::Off,
        "Receive would show the handover's failure"
    );
    assert_eq!(bob_link.hosts.load(Ordering::SeqCst), 0);
}

/// A device listed on the network that does not answer there (it left the
/// network, or the network keeps devices apart) and is in Bluetooth range
/// is asked over the radio before the internet: the file goes over the
/// link it hands over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_listed_but_not_answering_is_asked_over_bluetooth() {
    let room = "a_device_listed_but_not_answering";
    let bob_link = Arc::new(direct::Loopback::default());
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let bob_id = bob.status.peer_id;
    let radio: Arc<dyn ble::Radio> = Arc::new(ble::Loopback::in_room(room));
    let link: Arc<dyn direct::DirectLink> = Arc::new(direct::Loopback::default());
    let mut alice = common::Node::start_with("Alice", move |c| {
        c.radio = Some(radio);
        c.direct_link = Some(link);
        // Listed at an address where nothing answers.
        c.discovered = vec![DiscoveryEvent::Found(Discovered {
            peer_id: bob_id,
            name: "Bob".into(),
            platform: "android".into(),
            addrs: vec!["127.0.0.1:9".parse().unwrap()],
            code_open: false,
            avatar: None,
        })];
    })
    .await;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("menu.pdf"), 64 * 1024, 5);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("menu.pdf")],
    });
    let request = bob.wait_request().await;
    assert_eq!(
        bob_link.hosts.load(Ordering::SeqCst),
        1,
        "the request came without a handover"
    );
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.state, TransferState::Completed, "{sent:?}");
}

/// Two phones sending to each other at once over Bluetooth would each host
/// a Wi-Fi Direct group, and a phone has one: one hosts, the other joins it
/// and has the files offered there (ADR-020). Both transfers complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_phones_sending_to_each_other_share_one_group() {
    let room = "two_phones_sending_to_each_other";
    let alice_link = Arc::new(direct::Loopback::default());
    let bob_link = Arc::new(direct::Loopback::default());
    let mut alice = node_with("Alice", room, alice_link.clone()).await;
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let (alice_id, bob_id) = (alice.status.peer_id, bob.status.peer_id);
    sees(&mut alice, bob_id, true).await;
    sees(&mut bob, alice_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("to-bob.bin"), 128 * 1024, 1);
    write_file(&src.path().join("to-alice.bin"), 128 * 1024, 2);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("to-bob.bin")],
    });
    bob.send(Command::SendFiles {
        target: Target::Peer(alice_id),
        paths: vec![src.path().join("to-alice.bin")],
    });
    for node in [&mut alice, &mut bob] {
        let request = node.wait_request().await;
        node.send(Command::Respond {
            id: request.id,
            accept: true,
            trust: false,
            conflict: ConflictPolicy::KeepBoth,
        });
    }
    for (node, name) in [(&mut alice, "to-alice.bin"), (&mut bob, "to-bob.bin")] {
        let got = node
            .wait("received", |e| match e {
                Event::Transfer(t)
                    if t.direction == Direction::Incoming && t.state.is_finished() =>
                {
                    Some(t.clone())
                }
                _ => None,
            })
            .await;
        assert_eq!(got.state, TransferState::Completed, "{got:?}");
        assert!(node.downloads().join(name).exists());
    }
    let groups = alice_link.hosts.load(Ordering::SeqCst) + bob_link.hosts.load(Ordering::SeqCst);
    assert_eq!(groups, 1, "both phones hosted a group");
}

/// A direct link slow to start (a phone waiting on its Wi-Fi panel) does
/// not leave the asker without an answer: past the hosting budget it is
/// answered without the link, tries again, and is answered with it once
/// up (ADR-020).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_slow_to_start_is_answered_without_it_in_time() {
    let room = "a_link_slow_to_start";
    let mut alice = node("Alice", room).await;
    let bob_link = Arc::new(direct::Loopback::default());
    *bob_link.host_delay.lock().unwrap() = Some(std::time::Duration::from_secs(8));
    let radio: Arc<dyn ble::Radio> = Arc::new(ble::Loopback::in_room(room));
    let link: Arc<dyn direct::DirectLink> = bob_link.clone();
    let mut bob = common::Node::start_with("Bob", move |c| {
        c.radio = Some(radio);
        c.direct_link = Some(link);
        c.hosting_budget = std::time::Duration::from_secs(1);
    })
    .await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("slow.bin"), 32 * 1024, 3);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("slow.bin")],
    });
    alice
        .wait_state("answered without the link", |s| {
            matches!(s, TransferState::Interrupted { retrying: true, .. })
        })
        .await;
    assert_eq!(
        bob_link.hosts.load(Ordering::SeqCst),
        0,
        "answered only once the link was up"
    );
    let request = bob.wait_request().await;
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.state, TransferState::Completed, "{sent:?}");
}

/// Bob, whose direct link takes `delay` to start.
async fn slow_host(room: &str, delay: u64) -> (common::Node, Arc<direct::Loopback>) {
    let link = Arc::new(direct::Loopback::default());
    *link.host_delay.lock().unwrap() = Some(std::time::Duration::from_secs(delay));
    (node_with("Bob", room, link.clone()).await, link)
}

/// Waits until Bob, asked over Bluetooth, starts his link (the sender's
/// request is out: what it does next is while it connects).
async fn bob_starts(bob: &mut common::Node) {
    bob.wait("starting the link", |e| match e {
        Event::Status(s) if s.direct == DirectState::Starting => Some(()),
        _ => None,
    })
    .await;
}

/// Cancel while the sender asks over Bluetooth and waits for the link:
/// it stops at once, not when the link is up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_while_connecting_stops_at_once() {
    let room = "cancel_while_connecting";
    let mut alice = node("Alice", room).await;
    let (mut bob, bob_link) = slow_host(room, 4).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("c.bin"), 16 * 1024, 4);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("c.bin")],
    });
    let connecting = alice
        .wait_state("connecting", |s| *s == TransferState::Connecting)
        .await;
    bob_starts(&mut bob).await;
    alice.send(Command::Cancel(connecting.id));
    alice
        .wait_state("cancelled", |s| {
            *s == TransferState::Cancelled { by_peer: false }
        })
        .await;
    assert_eq!(
        bob_link.hosts.load(Ordering::SeqCst),
        0,
        "cancelled only once the link was up"
    );
    // Bob answers the radio once up (the asking thread ends with it).
    bob.wait("hosting", |e| match e {
        Event::Status(s) if matches!(s.direct, DirectState::Hosting { .. }) => Some(()),
        _ => None,
    })
    .await;
}

/// Pause while connecting is kept: once the other device accepts, the
/// session pauses rather than sending everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_while_connecting_is_kept() {
    let room = "pause_while_connecting";
    let mut alice = node("Alice", room).await;
    let (mut bob, _bob_link) = slow_host(room, 2).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("p.bin"), 256 * 1024, 6);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("p.bin")],
    });
    let connecting = alice
        .wait_state("connecting", |s| *s == TransferState::Connecting)
        .await;
    bob_starts(&mut bob).await;
    alice.send(Command::Pause(connecting.id));
    let request = bob.wait_request().await;
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let paused = alice
        .wait_state("paused or finished", |s| {
            s.is_finished() || matches!(s, TransferState::Paused { .. })
        })
        .await;
    assert_eq!(paused.state, TransferState::Paused { by_peer: false });
    bob.wait_state("the receiver paused", |s| {
        *s == TransferState::Paused { by_peer: true }
    })
    .await;
}

/// An offer over Bluetooth that does not arrive (the device went out of
/// range a moment) is tried again as any failed attempt, not taken for an
/// invitation no one opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offer_lost_on_the_way_is_made_again() {
    let room = "an_offer_lost_on_the_way";
    let radio = ble::Loopback::in_room(room);
    radio.lose_offers(1);
    let alice_radio: Arc<dyn ble::Radio> = Arc::new(radio);
    let alice_link: Arc<dyn direct::DirectLink> = Arc::new(direct::Loopback::default());
    let mut alice = common::Node::start_with("Alice", move |c| {
        c.radio = Some(alice_radio);
        c.direct_link = Some(alice_link);
    })
    .await;
    let bob_link = Arc::new(direct::Loopback::default());
    bob_link.joins_only.store(true, Ordering::SeqCst);
    let mut bob = node_with("Bob", room, bob_link).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("again.bin"), 64 * 1024, 8);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("again.bin")],
    });
    alice
        .wait_state("the lost offer retried", |s| {
            matches!(s, TransferState::Interrupted { retrying: true, .. })
        })
        .await;
    let request = bob.wait_request().await;
    bob.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    });
    let sent = alice.wait_state("sent", |s| s.is_finished()).await;
    assert_eq!(sent.state, TransferState::Completed, "{sent:?}");
}

/// A device without Wi-Fi Aware asking while an idle Aware link is up gets
/// a Wi-Fi Direct group in its place, not an answer without a link.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idle_aware_link_gives_way_to_a_group_for_a_device_without_aware() {
    let room = "an_idle_aware_link_gives_way";
    let mut alice = node_with("Alice", room, aware_link()).await;
    let bob_link = aware_link();
    let mut bob = node_with("Bob", room, bob_link.clone()).await;
    let mut carol = node("Carol", room).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;
    sees(&mut carol, bob_id, true).await;

    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("first.bin"), 64 * 1024, 1);
    write_file(&src.path().join("second.bin"), 64 * 1024, 2);
    for (sender, file) in [(&mut alice, "first.bin"), (&mut carol, "second.bin")] {
        sender.send(Command::SendFiles {
            target: Target::Peer(bob_id),
            paths: vec![src.path().join(file)],
        });
        let request = bob.wait_request().await;
        bob.send(Command::Respond {
            id: request.id,
            accept: true,
            trust: false,
            conflict: ConflictPolicy::KeepBoth,
        });
        let sent = sender.wait_state("sent", |s| s.is_finished()).await;
        assert_eq!(sent.state, TransferState::Completed, "{file}: {sent:?}");
        assert_eq!(sent.route, Some(Route::PeerToPeer), "{file}");
    }
    assert_eq!(bob_link.aware_hosts.load(Ordering::SeqCst), 1);
    assert_eq!(
        bob_link.hosts.load(Ordering::SeqCst),
        1,
        "no Wi-Fi Direct group for the device without Aware"
    );
}
