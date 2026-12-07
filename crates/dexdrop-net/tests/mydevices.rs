//! My Devices (ADR-026) between two engines: paired once with no file sent
//! (both see the same number, the other confirms), then kept connected
//! both ways, the clipboard shared and files accepted without asking.

mod common;

use common::{Node, write_file};
use dexdrop_core::{
    api::{PairRequest, Pairing},
    clipboard::ClipContent,
    identity::PeerId,
};
use dexdrop_net::{
    Command, Event, Target, TransferState,
    discovery::{Discovered, DiscoveryEvent},
};

/// Bob, and Alice, who finds him on the network.
async fn alice_and_bob() -> (Node, Node) {
    let bob = Node::start("Bob").await;
    let (bob_id, bob_addr) = (bob.status.peer_id, bob.addr());
    let alice = Node::start_with("Alice", move |c| {
        c.discovered = vec![DiscoveryEvent::Found(Discovered {
            peer_id: bob_id,
            name: "Bob".into(),
            platform: "macos".into(),
            addrs: vec![bob_addr],
            code_open: false,
            avatar: None,
        })];
    })
    .await;
    (alice, bob)
}

/// Alice asks Bob to be one of her devices; the number Alice shows and
/// Bob's request.
async fn ask(alice: &mut Node, bob: &mut Node) -> (String, PairRequest) {
    let bob_id = bob.status.peer_id;
    alice.send(Command::AddMyDevice {
        target: Target::Peer(bob_id),
        name: "Bob".into(),
        clipboard: true,
    });
    let sas = alice
        .wait("the number to compare", |e| match e {
            Event::Pairing(Pairing::Confirming { sas, peer_id, .. }) if *peer_id == bob_id => {
                Some(sas.clone())
            }
            Event::Pairing(Pairing::Failed(why)) => panic!("{why}"),
            _ => None,
        })
        .await;
    let request = bob
        .wait("Alice's request", |e| match e {
            Event::PairRequest(Some(r)) => Some(r.clone()),
            _ => None,
        })
        .await;
    (sas, request)
}

/// `node` lists `peer` as connected.
async fn linked(node: &mut Node, peer: PeerId) {
    node.wait("the link", |e| match e {
        Event::Links(links) if links.iter().any(|l| l.peer_id == peer) => Some(()),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn my_devices_pair_once_and_stay_connected() {
    let (mut alice, mut bob) = alice_and_bob().await;
    let (alice_id, bob_id) = (alice.status.peer_id, bob.status.peer_id);

    // Asked, both see the same number; Bob says no first: nothing changes.
    let (sas, request) = ask(&mut alice, &mut bob).await;
    assert_eq!(request.sas, sas, "both screens show the same number");
    assert_eq!(request.peer_id, alice_id);
    assert_eq!(request.name, "Alice");
    assert!(request.clipboard);
    bob.send(Command::RespondPair {
        id: request.id,
        accept: false,
        clipboard: true,
    });
    let why = alice
        .wait("the refusal", |e| match e {
            Event::Pairing(Pairing::Failed(why)) => Some(why.clone()),
            _ => None,
        })
        .await;
    assert_eq!(why, "Bob said no.");

    // Asked again, Bob says yes: one of each other's devices, clipboard on.
    let (_, request) = ask(&mut alice, &mut bob).await;
    bob.send(Command::RespondPair {
        id: request.id,
        accept: true,
        clipboard: true,
    });
    // Each sees the other as one of its devices, with Universal Clipboard
    // on; Alice is told it is added (all in the order the engine sends).
    for (node, other, told) in [(&mut alice, bob_id, true), (&mut bob, alice_id, false)] {
        let (mut mine, mut on, mut added) = (false, false, !told);
        node.wait("the other one of mine, clipboard on", |e| {
            match e {
                Event::Trusted(t) => {
                    mine |= t
                        .iter()
                        .any(|p| p.peer_id == other && p.mine && p.clipboard && p.auto_accept)
                }
                Event::Settings(s) => on |= s.clipboard.enabled,
                Event::Pairing(Pairing::Added { peer_id, .. }) => added |= *peer_id == other,
                Event::Pairing(Pairing::Failed(why)) => panic!("{why}"),
                _ => {}
            }
            (mine && on && added).then_some(())
        })
        .await;
    }

    // Kept connected, both ways (Bob reaches Alice where she asked from).
    linked(&mut alice, bob_id).await;
    linked(&mut bob, alice_id).await;

    // The clipboard goes both ways with no file ever sent.
    alice.send(Command::ShareClipboard(ClipContent::Text(
        "from Alice".into(),
    )));
    bob.wait("Alice's copy", |e| match e {
        Event::Clipboard(item) if item.from == alice_id => Some(item.content.clone()),
        _ => None,
    })
    .await;
    bob.send(Command::ShareClipboard(ClipContent::Text(
        "from Bob".into(),
    )));
    let got = alice
        .wait("Bob's copy", |e| match e {
            Event::Clipboard(item) if item.from == bob_id => Some(item.content.clone()),
            _ => None,
        })
        .await;
    assert_eq!(got, ClipContent::Text("from Bob".into()));

    // Files from one of my devices need no answer.
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("notes.txt"), 100, 3);
    alice.send(Command::SendFiles {
        target: Target::Peer(bob_id),
        paths: vec![src.path().join("notes.txt")],
    });
    bob.wait("received without asking", |e| match e {
        Event::Request(_) => panic!("Bob was asked"),
        Event::Transfer(t) if t.state == TransferState::Completed => Some(()),
        _ => None,
    })
    .await;

    // Asked again (a reinstall, say): one already mine is answered at once.
    alice.send(Command::AddMyDevice {
        target: Target::Peer(bob_id),
        name: "Bob".into(),
        clipboard: true,
    });
    alice
        .wait("added again without a question", |e| match e {
            Event::Pairing(Pairing::Added { .. }) => Some(()),
            Event::Pairing(Pairing::Failed(why)) => panic!("{why}"),
            _ => None,
        })
        .await;

    // Removed on Bob's side: no longer kept connected from there.
    bob.send(Command::RemoveMyDevice(alice_id));
    bob.wait("no longer linked", |e| match e {
        Event::Links(links) if !links.iter().any(|l| l.peer_id == alice_id) => Some(()),
        _ => None,
    })
    .await;
    bob.wait("no longer mine", |e| match e {
        Event::Trusted(t) if t.iter().any(|p| p.peer_id == alice_id && !p.mine) => Some(()),
        _ => None,
    })
    .await;
}
