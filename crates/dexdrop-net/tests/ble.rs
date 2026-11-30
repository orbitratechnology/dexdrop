//! Bluetooth (ADR-015) between two engines, with loopback radios standing
//! in for Bluetooth and the loopback direct link for Wi-Fi: no discovery on
//! a network, no address in common. The devices find each other over the
//! radio, and the sender's handover gets an invitation carrying the network
//! the receiver starts hosting for it.

mod common;

use std::sync::Arc;

use common::{Node, write_file};
use dexdrop_core::{
    api::{DirectState, Route},
    identity::PeerId,
    naming::ConflictPolicy,
};
use dexdrop_net::{Command, Event, Target, TransferState, ble, direct};

async fn node(name: &str, room: &str) -> Node {
    let radio: Arc<dyn ble::Radio> = Arc::new(ble::Loopback::in_room(room));
    let link: Arc<dyn direct::DirectLink> = Arc::new(direct::Loopback::default());
    Node::start_with(name, move |c| {
        c.radio = Some(radio);
        c.direct_link = Some(link);
    })
    .await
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
