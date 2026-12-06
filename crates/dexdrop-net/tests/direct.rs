//! The direct link (docs/CONNECTIVITY.md 4.3) between two engines, with
//! the loopback link standing in for the radio: one hosts, its invitation
//! carries the network, the other joins it and sends.

mod common;

use std::sync::{Arc, atomic::Ordering};

use common::{Node, write_file};
use dexdrop_core::{
    api::{DirectState, Route},
    invitation::Invitation,
    naming::ConflictPolicy,
};
use dexdrop_net::{Command, Event, Target, TransferState, direct::Loopback};

async fn node(
    name: &str,
    link: &Arc<Loopback>,
    tweak: impl FnOnce(&mut dexdrop_net::EngineConfig),
) -> Node {
    let link = link.clone();
    Node::start_with(name, move |c| {
        c.direct_link = Some(link);
        tweak(c);
    })
    .await
}

async fn direct_state(
    node: &mut Node,
    what: &str,
    want: impl Fn(&DirectState) -> bool,
) -> DirectState {
    node.wait(what, |e| match e {
        Event::Status(s) if want(&s.direct) => Some(s.direct.clone()),
        _ => None,
    })
    .await
}

/// Hosts and returns the invitation the receiver shows, with only the
/// direct link in it: no address on a network in common, no internet.
async fn host(bob: &mut Node) -> Invitation {
    bob.send(Command::HostDirectLink);
    direct_state(bob, "hosting", |d| matches!(d, DirectState::Hosting { .. })).await;
    let text = bob
        .wait("the invitation", |e| match e {
            Event::Invitation(view) => Some(view.text.clone()),
            _ => None,
        })
        .await;
    let mut inv = Invitation::decode(&text, 0).unwrap();
    let hint = inv
        .direct
        .clone()
        .expect("the invitation carries the direct link");
    assert!(hint.is_valid());
    assert_eq!(hint.host.port(), bob.status.port);
    inv.addrs.clear();
    inv.remote = None;
    inv
}

fn accept(id: [u8; 16]) -> Command {
    Command::Respond {
        id,
        accept: true,
        trust: false,
        conflict: ConflictPolicy::KeepBoth,
    }
}

/// With no network in common, the sender joins the network the receiver
/// hosts and the files go over it; both say so ("directly over Wi-Fi").
/// Hosting stops when the receiver asks once the transfer is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_go_over_the_network_the_receiver_hosts() {
    let (alice_link, bob_link) = (Arc::new(Loopback::default()), Arc::new(Loopback::default()));
    let mut alice = node("Alice", &alice_link, |_| {}).await;
    let mut bob = node("Bob", &bob_link, |_| {}).await;
    assert_eq!(bob.status.direct, DirectState::Off);
    assert!(alice.status.direct_join);

    let inv = host(&mut bob).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("clip.mov"), 400_000, 7);
    alice.send(Command::SendFiles {
        target: Target::Invitation(inv.encode()),
        paths: vec![src.path().join("clip.mov")],
    });
    let request = bob.wait_request().await;
    assert!(request.via_invitation);
    bob.send(accept(request.id));
    let received = bob
        .wait_state("received", |s| *s == TransferState::Completed)
        .await;
    let sent = alice
        .wait_state("sent", |s| *s == TransferState::Completed)
        .await;
    assert_eq!(received.route, Some(Route::PeerToPeer));
    assert_eq!(sent.route, Some(Route::PeerToPeer));
    assert_eq!(alice_link.joins.load(Ordering::SeqCst), 1);
    assert_eq!(bob_link.hosts.load(Ordering::SeqCst), 1);

    bob.send(Command::StopDirectLink);
    direct_state(&mut bob, "stopped", |d| *d == DirectState::Off).await;
    assert_eq!(bob_link.stops.load(Ordering::SeqCst), 1);
}

/// A link just joined that refuses the first dials (its address still
/// being checked) is dialed again, not given up and joined from the start:
/// the files go over it, joined once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_that_refuses_at_first_is_dialed_again() {
    let (alice_link, bob_link) = (Arc::new(Loopback::default()), Arc::new(Loopback::default()));
    alice_link.refuse_dials.store(2, Ordering::SeqCst);
    let mut alice = node("Alice", &alice_link, |_| {}).await;
    let mut bob = node("Bob", &bob_link, |_| {}).await;

    let inv = host(&mut bob).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("clip.mov"), 100_000, 3);
    alice.send(Command::SendFiles {
        target: Target::Invitation(inv.encode()),
        paths: vec![src.path().join("clip.mov")],
    });
    let request = bob.wait_request().await;
    bob.send(accept(request.id));
    let sent = alice
        .wait_state("sent", |s| *s == TransferState::Completed)
        .await;
    assert_eq!(sent.route, Some(Route::PeerToPeer));
    assert_eq!(alice_link.refuse_dials.load(Ordering::SeqCst), 0);
    assert_eq!(alice_link.joins.load(Ordering::SeqCst), 1, "joined again");
}

/// Leaving the Receive page (its invitations closed) while a transfer runs
/// over the network keeps it up until the transfer ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hosting_outlasts_the_invitation_while_a_transfer_uses_it() {
    let (alice_link, bob_link) = (Arc::new(Loopback::default()), Arc::new(Loopback::default()));
    let mut alice = node("Alice", &alice_link, |_| {}).await;
    // 1.5 MB at 300 KB/s: about five seconds of transfer to close it in.
    let mut bob = node("Bob", &bob_link, |c| c.max_receive_rate = Some(300_000)).await;
    let inv = host(&mut bob).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("big.bin"), 1_500_000, 3);
    alice.send(Command::SendFiles {
        target: Target::Invitation(inv.encode()),
        paths: vec![src.path().join("big.bin")],
    });
    let request = bob.wait_request().await;
    bob.send(accept(request.id));
    bob.wait_state("receiving", |s| *s == TransferState::Transferring)
        .await;

    bob.send(Command::CloseInvitations);
    bob.wait("invitations closed", |e| {
        matches!(e, Event::InvitationsClosed).then_some(())
    })
    .await;
    assert_eq!(
        bob_link.stops.load(Ordering::SeqCst),
        0,
        "stopped under a transfer"
    );

    bob.wait_state("received", |s| *s == TransferState::Completed)
        .await;
    direct_state(&mut bob, "stopped after the transfer", |d| {
        *d == DirectState::Off
    })
    .await;
    assert_eq!(bob_link.stops.load(Ordering::SeqCst), 1);
    alice
        .wait_state("sent", |s| *s == TransferState::Completed)
        .await;
}

/// When the platform cannot start the network, the receiver hears why, and
/// asking again later is possible.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_that_cannot_start_says_why() {
    let link = Arc::new(Loopback::default());
    *link.refuse_host.lock().unwrap() = Some("Wi-Fi is off.".into());
    let mut bob = node("Bob", &link, |_| {}).await;
    bob.send(Command::HostDirectLink);
    let failed = direct_state(&mut bob, "failed", |d| matches!(d, DirectState::Failed(_))).await;
    assert_eq!(failed, DirectState::Failed("Wi-Fi is off.".into()));

    *link.refuse_host.lock().unwrap() = None;
    bob.send(Command::HostDirectLink);
    direct_state(&mut bob, "hosting", |d| {
        matches!(d, DirectState::Hosting { .. })
    })
    .await;
}

/// Receive's code and QR code are made anew as they run out, while the
/// page shows (ADR-020): before, an expired code stayed on screen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn receive_renews_its_code_and_invitation() {
    let mut bob = Node::start_with("Bob", |c| c.invitation_ttl = 2).await;
    bob.send(Command::CreateCode);
    bob.send(Command::CreateInvitation);
    let first = bob
        .wait("the code", |e| match e {
            Event::Code { code, .. } => Some(code.clone()),
            _ => None,
        })
        .await;
    let shown = bob
        .wait("the invitation", |e| match e {
            Event::Invitation(view) => Some(view.text.clone()),
            _ => None,
        })
        .await;
    bob.wait("a new code", |e| match e {
        Event::Code { code, .. } if *code != first => Some(()),
        _ => None,
    })
    .await;
    bob.wait("a new invitation", |e| match e {
        Event::Invitation(view) if view.text != shown => Some(()),
        _ => None,
    })
    .await;
}

/// Stopped and at once started again (Receive left and opened, Stop then
/// Start): the start waits for the platform to finish stopping, so the
/// new network is not torn down by the old one's stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_right_after_a_stop_keeps_the_new_link() {
    let link = Arc::new(Loopback::default());
    let mut bob = node("Bob", &link, |_| {}).await;
    host(&mut bob).await;
    bob.send(Command::StopDirectLink);
    bob.send(Command::HostDirectLink);
    bob.wait("hosting again", |e| match e {
        Event::Status(s)
            if matches!(s.direct, DirectState::Hosting { .. })
                && link.hosts.load(Ordering::SeqCst) == 2 =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(link.stops.load(Ordering::SeqCst), 1);
    // Its invitation carries the network.
    bob.send(Command::CreateInvitation);
    let text = bob
        .wait("the invitation", |e| match e {
            Event::Invitation(view) => Some(view.text.clone()),
            _ => None,
        })
        .await;
    assert!(Invitation::decode(&text, 0).unwrap().direct.is_some());
}

/// Without a direct link, nothing changes: the state says it is not
/// available, and an invitation carries no network.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_direct_link_nothing_is_hosted() {
    let mut bob = Node::start("Bob").await;
    assert_eq!(bob.status.direct, DirectState::Unavailable);
    assert!(!bob.status.direct_join);
    bob.send(Command::HostDirectLink);
    bob.wait("refused", |e| match e {
        Event::Notice { text, .. } if text.contains("direct link") => Some(()),
        _ => None,
    })
    .await;
}

/// The invitation a waiting transfer shows (`Target::Browser`: whoever
/// opens it receives), once it carries what `want` asks.
async fn waiting_invitation(node: &mut Node, want: impl Fn(&Invitation) -> bool) -> Invitation {
    node.wait("the sender's invitation", |e| match e {
        Event::Transfer(t) => t
            .browser_invitation
            .as_deref()
            .and_then(|text| Invitation::decode(text, 0).ok())
            .filter(|inv| want(inv)),
        _ => None,
    })
    .await
}

/// A device takes what a sender's invitation offers (phase 5's way in):
/// it dials the sender, the offer arrives as a request, and the files come
/// once accepted. Sending to such an invitation is refused, as is taking a
/// receiver's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_takes_what_a_senders_invitation_offers() {
    let mut alice = Node::start("Alice").await;
    let mut bob = Node::start("Bob").await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("notes.pdf"), 300_000, 5);
    alice.send(Command::SendFiles {
        target: Target::Browser,
        paths: vec![src.path().join("notes.pdf")],
    });
    let mut inv = waiting_invitation(&mut alice, |inv| inv.for_browser).await;
    assert_eq!(inv.peer_id, alice.status.peer_id);
    // The engines listen on loopback only: that is the network in common.
    inv.addrs = vec![alice.addr()];

    // Sending to it (both sending) is refused with what to do instead.
    let other = tempfile::tempdir().unwrap();
    write_file(&other.path().join("x.bin"), 10, 1);
    bob.send(Command::SendFiles {
        target: Target::Invitation(inv.encode()),
        paths: vec![other.path().join("x.bin")],
    });
    let refused = bob
        .wait_state("refused", |s| matches!(s, TransferState::Failed(_)))
        .await;
    assert!(
        matches!(&refused.state, TransferState::Failed(why) if why.contains("Receive")),
        "{:?}",
        refused.state
    );

    bob.send(Command::Take(inv.encode()));
    let request = bob.wait_request().await;
    // Bob asked for it: no code or invitation of his was used.
    assert!(!request.via_invitation);
    assert_eq!(request.peer_name, "Alice");
    bob.send(accept(request.id));
    let received = bob
        .wait_state("received", |s| *s == TransferState::Completed)
        .await;
    let sent = alice
        .wait_state("sent", |s| *s == TransferState::Completed)
        .await;
    assert_eq!(sent.peer_name, "Bob");
    assert_ne!(received.route, Some(Route::PeerToPeer));
    assert_eq!(
        std::fs::read(bob.downloads().join("notes.pdf")).unwrap(),
        std::fs::read(src.path().join("notes.pdf")).unwrap()
    );

    // A receiver's invitation is for sending to it, not taking from it.
    alice.send(Command::CreateInvitation);
    let theirs = alice
        .wait("a receiver's invitation", |e| match e {
            Event::Invitation(view) => Some(view.text.clone()),
            _ => None,
        })
        .await;
    bob.send(Command::Take(theirs));
    bob.wait("refused", |e| match e {
        Event::Notice { text, .. } if text.contains("choose files") => Some(()),
        _ => None,
    })
    .await;
}

/// Phase 5: the sender hosts (a receiver that cannot host, such as an
/// iPhone, takes from an Android phone): the sender's invitation carries
/// its network, the receiver joins it to take the files, both say "directly
/// over Wi-Fi", and hosting stops once asked after the transfer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sender_hosts_and_the_receiver_joins_to_take() {
    let (alice_link, bob_link) = (Arc::new(Loopback::default()), Arc::new(Loopback::default()));
    let mut alice = node("Alice", &alice_link, |_| {}).await;
    let mut bob = node("Bob", &bob_link, |_| {}).await;
    let src = tempfile::tempdir().unwrap();
    write_file(&src.path().join("clip.mov"), 400_000, 9);
    alice.send(Command::SendFiles {
        target: Target::Browser,
        paths: vec![src.path().join("clip.mov")],
    });
    waiting_invitation(&mut alice, |inv| inv.direct.is_none()).await;
    alice.send(Command::HostDirectLink);
    direct_state(&mut alice, "hosting", |d| {
        matches!(d, DirectState::Hosting { .. })
    })
    .await;
    // The waiting transfer's invitation now carries the network.
    let mut inv = waiting_invitation(&mut alice, |inv| inv.direct.is_some()).await;
    let hint = inv.direct.clone().unwrap();
    assert!(hint.is_valid());
    assert_eq!(hint.host.port(), alice.status.port);
    inv.addrs.clear();
    inv.remote = None;

    bob.send(Command::Take(inv.encode()));
    let request = bob.wait_request().await;
    bob.send(accept(request.id));
    let received = bob
        .wait_state("received", |s| *s == TransferState::Completed)
        .await;
    let sent = alice
        .wait_state("sent", |s| *s == TransferState::Completed)
        .await;
    assert_eq!(received.route, Some(Route::PeerToPeer));
    assert_eq!(sent.route, Some(Route::PeerToPeer));
    assert_eq!(bob_link.joins.load(Ordering::SeqCst), 1);
    assert_eq!(alice_link.hosts.load(Ordering::SeqCst), 1);

    alice.send(Command::StopDirectLink);
    direct_state(&mut alice, "stopped", |d| *d == DirectState::Off).await;
    assert_eq!(alice_link.stops.load(Ordering::SeqCst), 1);
}
