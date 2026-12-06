//! Universal Clipboard (ADR-024) between two engines that trust each other:
//! a copy on one comes in on the other over the best way there, the
//! network in common (any size, one kept connection) or Bluetooth (a short
//! text, with no network in common); never back to where it came from, and
//! never to a device that turned it off.

mod common;

use std::sync::Arc;

use common::{Node, write_file};
use dexdrop_core::{
    clipboard::{ClipContent, ClipOutcome, ClipboardSettings},
    identity::PeerId,
    naming::ConflictPolicy,
};
use dexdrop_net::{
    Command, Event, TransferState, ble,
    discovery::{Discovered, DiscoveryEvent},
};

/// `from` sends a file to `to`, which accepts and trusts it.
async fn trust(from: &mut Node, to: &mut Node) {
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("hello.txt"), 10, 1);
    from.send(Command::SendFiles {
        target: to.target(),
        paths: vec![src.path().join("hello.txt")],
    });
    let request = to.wait_request().await;
    to.send(Command::Respond {
        id: request.id,
        accept: true,
        trust: true,
        conflict: ConflictPolicy::KeepBoth,
    });
    to.wait_state("received", |s| *s == TransferState::Completed)
        .await;
}

/// Both trust each other, and turn Universal Clipboard on.
async fn pair(a: &mut Node, b: &mut Node) {
    trust(a, b).await;
    trust(b, a).await;
    for node in [&mut *a, &mut *b] {
        node.send(Command::SetClipboard(ClipboardSettings {
            enabled: true,
            ..ClipboardSettings::default()
        }));
        node.wait("Universal Clipboard on", |e| match e {
            Event::Settings(s) if s.clipboard.enabled => Some(()),
            _ => None,
        })
        .await;
    }
}

/// The next item that comes in on `node`, and from whom.
async fn arrives(node: &mut Node) -> (PeerId, ClipContent) {
    node.wait("a clipboard item", |e| match e {
        Event::Clipboard(item) => Some((item.from, item.content.clone())),
        _ => None,
    })
    .await
}

/// What `peer` made of the next item `node` sent it.
async fn answered(node: &mut Node, peer: PeerId) -> ClipOutcome {
    node.wait("the device's answer", |e| match e {
        Event::ClipboardSent { peer_id, outcome } if *peer_id == peer => Some(*outcome),
        _ => None,
    })
    .await
}

fn text(s: &str) -> ClipContent {
    ClipContent::Text(s.into())
}

/// On a network in common: a text, then an image larger than any message
/// (its bytes follow its header), over one kept connection; a device that
/// turned it off for the sender, or altogether, refuses.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn copies_reach_a_trusted_device_on_the_network() {
    let mut bob = Node::start("Bob").await;
    let (bob_id, bob_addr) = (bob.status.peer_id, bob.addr());
    let mut alice = Node::start_with("Alice", move |c| {
        c.discovered = vec![DiscoveryEvent::Found(Discovered {
            peer_id: bob_id,
            name: "Bob".into(),
            platform: "linux".into(),
            addrs: vec![bob_addr],
            code_open: false,
            avatar: None,
        })];
    })
    .await;
    let alice_id = alice.status.peer_id;
    pair(&mut alice, &mut bob).await;

    alice.send(Command::ShareClipboard(text("https://example.com/a")));
    assert_eq!(
        arrives(&mut bob).await,
        (alice_id, text("https://example.com/a"))
    );
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Applied);

    let image = ClipContent::Image {
        mime: "image/png".into(),
        bytes: (0..600_000u32).map(|i| (i % 251) as u8).collect(),
    };
    alice.send(Command::ShareClipboard(image.clone()));
    assert_eq!(arrives(&mut bob).await, (alice_id, image));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Applied);

    // A copy read twice goes once; one replaced before it went does not
    // go at all: the newest does.
    alice.send(Command::ShareClipboard(text("first")));
    alice.send(Command::ShareClipboard(text("first")));
    assert_eq!(arrives(&mut bob).await, (alice_id, text("first")));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Applied);
    alice.send(Command::ShareClipboard(text("first")));
    alice.send(Command::ShareClipboard(text("second")));
    assert_eq!(arrives(&mut bob).await, (alice_id, text("second")));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Applied);

    // Bob turns it off for Alice: refused, and nothing comes in.
    bob.send(Command::SetPeerClipboard {
        peer_id: alice_id,
        on: false,
    });
    bob.wait("Alice turned off", |e| match e {
        Event::Trusted(t) if t.iter().any(|p| p.peer_id == alice_id && !p.clipboard) => Some(()),
        _ => None,
    })
    .await;
    alice.send(Command::ShareClipboard(text("private")));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Refused);

    // On again, then off altogether: refused again.
    bob.send(Command::SetPeerClipboard {
        peer_id: alice_id,
        on: true,
    });
    bob.wait("Alice turned on", |e| match e {
        Event::Trusted(t) if t.iter().any(|p| p.peer_id == alice_id && p.clipboard) => Some(()),
        _ => None,
    })
    .await;
    alice.send(Command::ShareClipboard(text("after")));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Applied);
    assert_eq!(arrives(&mut bob).await, (alice_id, text("after")));
    bob.send(Command::SetClipboard(ClipboardSettings::default()));
    bob.wait("Universal Clipboard off", |e| match e {
        Event::Settings(s) if !s.clipboard.enabled => Some(()),
        _ => None,
    })
    .await;
    alice.send(Command::ShareClipboard(text("nobody")));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Refused);
}

/// With no network in common, only Bluetooth: a short text goes over it,
/// a long one does not; what came in is not sent back when the receiver's
/// clipboard reports it, and the receiver's own next copy reaches the
/// sender the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn short_texts_go_over_bluetooth_without_a_network() {
    let room = "short_texts_go_over_bluetooth";
    let radio = |room: &str| -> Arc<dyn ble::Radio> { Arc::new(ble::Loopback::in_room(room)) };
    let mut alice = Node::start("Alice").await;
    let mut bob = Node::start("Bob").await;
    let (alice_id, bob_id) = (alice.status.peer_id, bob.status.peer_id);
    pair(&mut alice, &mut bob).await;
    // Started again with radios in a room: trusted and on still, and no
    // network address of each other's known (the pairing's are forgotten,
    // and the ports changed).
    let (ra, rb) = (radio(room), radio(room));
    let mut alice = alice.restart("Alice", move |c| c.radio = Some(ra)).await;
    let mut bob = bob.restart("Bob", move |c| c.radio = Some(rb)).await;
    for (node, peer) in [(&mut alice, bob_id), (&mut bob, alice_id)] {
        node.wait("the other device in Bluetooth range", |e| match e {
            Event::Peers(peers) if peers.iter().any(|p| p.peer_id == peer && p.nearby) => Some(()),
            _ => None,
        })
        .await;
    }

    alice.send(Command::ShareClipboard(text("123 456")));
    assert_eq!(arrives(&mut bob).await, (alice_id, text("123 456")));
    assert_eq!(answered(&mut alice, bob_id).await, ClipOutcome::Applied);

    // Too long for Bluetooth: it waits for a way, and a newer short copy
    // replaces it.
    alice.send(Command::ShareClipboard(text(&"long ".repeat(200))));
    alice.send(Command::ShareClipboard(text("short again")));
    assert_eq!(arrives(&mut bob).await, (alice_id, text("short again")));

    // Bob's clipboard now holds what came in: reported, it does not go
    // back; his own next copy does.
    bob.send(Command::ShareClipboard(text("short again")));
    bob.send(Command::ShareClipboard(text("from Bob")));
    assert_eq!(arrives(&mut alice).await, (bob_id, text("from Bob")));
}
