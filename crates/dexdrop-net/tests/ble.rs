//! Bluetooth (ADR-018) between two engines, with loopback radios standing
//! in for Bluetooth and the loopback direct link for Wi-Fi: no discovery on
//! a network, no address in common. The devices find each other over the
//! radio, and the sender's handover gets an invitation carrying the network
//! the receiver starts hosting for it.

mod common;

use std::sync::{Arc, atomic::Ordering};

use common::{Node, write_file};
use dexdrop_core::{
    api::{DirectState, Route},
    identity::PeerId,
    invitation::{Band, Invitation},
    naming::ConflictPolicy,
};
use dexdrop_net::{Command, Event, Target, TransferState, ble, direct};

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

/// A hidden device stops advertising: it leaves the others' Nearby, and
/// comes back when visible again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hidden_device_leaves_bluetooth_range() {
    let room = "a_hidden_device_leaves_bluetooth_range";
    let mut alice = node("Alice", room).await;
    let bob = node("Bob", room).await;
    let bob_id = bob.status.peer_id;
    sees(&mut alice, bob_id, true).await;
    bob.send(Command::SetVisible(false));
    sees(&mut alice, bob_id, false).await;
    bob.send(Command::SetVisible(true));
    sees(&mut alice, bob_id, true).await;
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
