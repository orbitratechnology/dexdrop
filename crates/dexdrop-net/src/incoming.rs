//! The receiving side of a connection: handshake, offer, the user's decision
//! and the session.

use std::{sync::Arc, time::Duration};

use dexdrop_core::api::Route;
use dexdrop_core::protocol::{Pairing, clean_name};
use dexdrop_core::{
    protocol::{Hello, Message, RejectReason},
    unix_now,
};
use futures_util::FutureExt;
use tokio::{io::AsyncReadExt, sync::oneshot};

use crate::{
    engine::{Ctx, Decision, Internal, OfferArrived, lock},
    pairing::{self, Role},
    session::{self, ReceivePlan, SessionError},
    tls,
    wire::{self, WireError},
};

const HANDSHAKE: Duration = Duration::from_secs(10);
const DECISION: Duration = Duration::from_secs(10 * 60);

/// How a connection arrived.
pub(crate) enum Via {
    /// The local network or a device-to-device link (TCP), and the other
    /// end's address, which says which.
    Nearby(std::net::SocketAddr),
    /// The internet (Iroh); the connection, to check the sender's key and
    /// follow the route.
    Internet(iroh::endpoint::Connection),
    /// A browser over the internet (`remote::WEB_ALPN`): no TLS inside the
    /// Iroh stream; Iroh's handshake says who it is.
    Web(iroh::endpoint::Connection),
}

pub(crate) async fn handle(ctx: Arc<Ctx>, link: tls::BoxLink, via: Via) {
    let conn = match &via {
        Via::Internet(conn) | Via::Web(conn) => Some(conn.clone()),
        Via::Nearby(_) => None,
    };
    if let Err(err) = run(ctx, link, via).await {
        tracing::debug!("incoming connection ended: {err}");
    }
    // Over the internet the last words (a refusal, Complete) may still be
    // on their way: dropping the connection's last handle would close it
    // at once and lose them. It goes when the other side closes it, or
    // after a few seconds.
    if let Some(conn) = conn {
        let _ = tokio::time::timeout(LAST_WORDS, conn.closed()).await;
    }
}

/// How long an internet connection stays after its session, for the last
/// messages to arrive.
const LAST_WORDS: Duration = Duration::from_secs(3);

async fn run(ctx: Arc<Ctx>, link: tls::BoxLink, via: Via) -> Result<(), SessionError> {
    if let Via::Web(conn) = &via {
        let peer = crate::remote::web_session(conn).map_err(SessionError::Protocol)?;
        return serve(ctx, link, peer, via).await;
    }
    let (stream, peer) = tokio::time::timeout(HANDSHAKE, tls::accept(&ctx.tls, link))
        .await
        .map_err(|_| WireError::Timeout)?
        .map_err(WireError::from)?;
    // Over the internet, the device that dialed (its Iroh key) must be the
    // one in the TLS certificate.
    if let Via::Internet(conn) = &via
        && dexdrop_core::PeerId::from_ed25519_key(conn.remote_id().as_bytes()) != peer.peer_id
    {
        return Err(SessionError::Protocol(
            "the internet key and the certificate name different devices".into(),
        ));
    }
    serve(ctx, stream, peer, via).await
}

/// Whether a connection from `peer` came over the network this device
/// hosts: a Wi-Fi Direct group's address range; for a Wi-Fi Aware data
/// path, whose addresses are link-local as every interface's are, the
/// interface it came in on (its scope), not `fe80::/10`, which a device on
/// the Wi-Fi network in common has too.
fn over_hosted_link(ctx: &Ctx, peer: std::net::SocketAddr) -> bool {
    let hosted = crate::engine::lock(&ctx.hosted);
    let Some(h) = hosted.as_ref() else {
        return false;
    };
    match peer {
        std::net::SocketAddr::V6(v6)
            if h.band == dexdrop_core::invitation::Band::Aware
                && v6.ip().is_unicast_link_local() =>
        {
            crate::discovery::link_interface_index(v6.scope_id())
        }
        _ => h.contains(peer.ip()),
    }
}

/// The session after the handshake, the same for every way in: the
/// sender's Hello and proof, its offer, the user's answer, the files.
async fn serve<S>(
    ctx: Arc<Ctx>,
    mut stream: S,
    peer: tls::PeerSession,
    via: Via,
) -> Result<(), SessionError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let route = match &via {
        // A device that joined the network this one hosts came over the
        // direct link.
        Via::Nearby(peer) if over_hosted_link(&ctx, *peer) => Route::PeerToPeer,
        Via::Nearby(peer) => crate::link::local_route(*peer),
        Via::Internet(conn) | Via::Web(conn) => crate::remote::route(conn),
    };

    let hello = match wire::read_msg_within(&mut stream, HANDSHAKE).await? {
        Message::Hello(hello) => hello,
        other => {
            return Err(SessionError::Protocol(format!(
                "expected Hello, got {}",
                other.name()
            )));
        }
    };
    let ours =
        Hello::new(&ctx.device_name(), &ctx.platform, None).with_avatar(ctx.avatar().as_deref());
    if ours.negotiate(&hello).is_none() {
        wire::send(&mut stream, &Message::Reject(RejectReason::Incompatible)).await?;
        return Ok(());
    }
    let mut ours = ours;
    let mut invited = Invited::No;
    // A code attempt in progress: the code and the SPAKE2 key.
    let mut attempt: Option<(String, [u8; 32])> = None;
    // A browser or device that opened the invitation of a transfer waiting
    // to be dialed: that transfer offers it its files on this stream
    // (ADR-012, ADR-011 phase 5).
    if let Some(Pairing::Token(token)) = &hello.pairing
        && let Some(waiting) = ctx.browsers.take(token)
    {
        wire::send(&mut stream, &Message::Hello(ours)).await?;
        let (conn, addr) = match &via {
            Via::Internet(conn) | Via::Web(conn) => (Some(conn.clone()), None),
            Via::Nearby(addr) => (None, Some(*addr)),
        };
        let _ = waiting.send(crate::browser::Arrived {
            stream: Box::new(stream),
            session: peer,
            hello,
            conn,
            addr,
            direct: route == Route::PeerToPeer,
        });
        return Ok(());
    }
    match &hello.pairing {
        None => {}
        Some(Pairing::Token(token)) => {
            // Bound to the device that first presented it, which may present
            // it again (a retry after the connection dropped) until the user
            // answers; another device is refused.
            let redeemed = lock(&ctx.invitations).redeem(
                hello.pairing.as_ref().expect("some"),
                peer.peer_id,
                unix_now(),
            );
            let Ok(first) = redeemed else {
                wire::send(
                    &mut stream,
                    &Message::Reject(RejectReason::InvitationInvalid),
                )
                .await?;
                return Ok(());
            };
            invited = Invited::Token(*token);
            if first {
                let _ = ctx.internal.send(Internal::PairingUsed {
                    code: false,
                    by: clean_name(&hello.device_name),
                });
            }
        }
        Some(Pairing::Pake(their_msg)) => {
            let Some(code) = lock(&ctx.invitations).begin_code_attempt(peer.peer_id, unix_now())
            else {
                wire::send(
                    &mut stream,
                    &Message::Reject(RejectReason::InvitationInvalid),
                )
                .await?;
                return Ok(());
            };
            let (exchange, our_msg) = pairing::start(&code);
            let Some(key) = exchange.finish(their_msg) else {
                lock(&ctx.invitations).end_code_attempt(&code, peer.peer_id, false);
                wire::send(
                    &mut stream,
                    &Message::Reject(RejectReason::InvitationInvalid),
                )
                .await?;
                return Ok(());
            };
            ours.pairing = Some(Pairing::PakeReply {
                msg: our_msg,
                confirm: pairing::proof(&key, Role::Receiver, &peer.binding),
            });
            attempt = Some((code, key));
        }
        // Codes are never accepted in the clear, nor replies from a sender.
        Some(_) => {
            wire::send(
                &mut stream,
                &Message::Reject(RejectReason::InvitationInvalid),
            )
            .await?;
            return Ok(());
        }
    }
    wire::send(&mut stream, &Message::Hello(ours)).await?;
    if let Some((code, key)) = attempt {
        // Only a correct proof from the sender uses the code; anything else
        // (a wrong proof, silence, a disconnect) was a failed attempt.
        let expected = pairing::proof(&key, Role::Sender, &peer.binding);
        let proven = matches!(
            wire::read_msg_within(&mut stream, HANDSHAKE).await,
            Ok(Message::PairingConfirm(theirs)) if pairing::matches(&theirs, &expected)
        );
        lock(&ctx.invitations).end_code_attempt(&code, peer.peer_id, proven);
        if !proven {
            let _ = wire::send(
                &mut stream,
                &Message::Reject(RejectReason::InvitationInvalid),
            )
            .await;
            return Ok(());
        }
        invited = Invited::Code;
        let _ = ctx.internal.send(Internal::PairingUsed {
            code: true,
            by: clean_name(&hello.device_name),
        });
    }

    let internet = match &via {
        Via::Internet(conn) => Some(conn.clone()),
        _ => None,
    };
    // An offer, or a clipboard item from a device (ADR-024), never one that
    // came through an invitation or a browser: the engine checks the
    // device is trusted.
    let first = wire::read_msg_within(&mut stream, Duration::from_secs(30)).await?;
    match first {
        Message::Clip(_) | Message::Ping => {
            if invited != Invited::No || matches!(via, Via::Web(_)) {
                return Err(SessionError::Protocol(
                    "a clipboard item through an invitation".into(),
                ));
            }
            return crate::clip::serve(ctx, stream, peer, hello, first).await;
        }
        // One of my devices asking (ADR-025): through a code or an
        // invitation too (the way to reach a device not nearby), never from
        // a browser. Its user confirms.
        Message::Pair { clipboard, port } => {
            if matches!(via, Via::Web(_)) {
                return Err(SessionError::Protocol("pairing from a browser".into()));
            }
            let back = match &via {
                Via::Nearby(addr) if port != 0 => Some(std::net::SocketAddr::new(addr.ip(), port)),
                _ => None,
            };
            return crate::mine::serve(ctx, stream, peer, hello, route, clipboard, back).await;
        }
        _ => {}
    }
    receive(
        ctx,
        stream,
        peer,
        hello,
        route,
        invited,
        internet,
        Some(first),
    )
    .await
}

/// Whether an offer came through one of this device's invitations.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Invited {
    No,
    /// A token from a QR code, a link or a handover, spent once the user
    /// answers.
    Token([u8; 16]),
    /// A code, proven and used up.
    Code,
}

/// Receives from a device that sent `hello` (its offer, the user's answer,
/// the files), whichever side dialed: a device that dialed a sender's
/// invitation ([`take`]) receives the same way. `first` is the message
/// already read when the connection was told from a clipboard's.
#[allow(clippy::too_many_arguments)]
async fn receive<S>(
    ctx: Arc<Ctx>,
    mut stream: S,
    peer: tls::PeerSession,
    hello: Hello,
    route: Route,
    invited: Invited,
    internet: Option<iroh::endpoint::Connection>,
    first: Option<Message>,
) -> Result<(), SessionError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let read = match first {
        Some(first) => session::read_offer_from(&mut stream, first).await?,
        None => session::read_offer(&mut stream).await?,
    };
    let mut offer = match read {
        Ok(offer) => offer,
        Err(reason) => {
            wire::send(&mut stream, &Message::Reject(reason)).await?;
            return Ok(());
        }
    };
    // The pictures follow the manifest, before the question (none from a
    // build that sends none).
    if hello.takes_previews() {
        match session::read_previews(&mut stream).await? {
            Ok(previews) => offer.previews = previews,
            Err(reason) => {
                wire::send(&mut stream, &Message::Reject(reason)).await?;
                return Ok(());
            }
        }
    }
    let id = offer.offer.transfer_id;
    let (decide, decision) = oneshot::channel();
    let arrived = OfferArrived {
        peer_id: peer.peer_id,
        peer_name: clean_name(&hello.device_name),
        peer_platform: hello.platform.clone(),
        sas: peer.sas.clone(),
        via_invitation: invited != Invited::No,
        offer: offer.clone(),
        decide,
        route,
        key: peer.key,
        avatar: dexdrop_core::avatar::Avatar::clean(hello.avatar.as_deref()),
    };
    if ctx
        .internal
        .send(Internal::Offer(Box::new(arrived)))
        .is_err()
    {
        return Ok(());
    }
    if let Some(conn) = &internet {
        crate::remote::follow_route(ctx.clone(), id, conn.clone());
    }

    // The sender sends nothing until it gets an answer: anything readable
    // means it cancelled or went away.
    let mut decision = decision;
    let decided = {
        let mut probe = [0u8; 1];
        tokio::select! {
            decided = &mut decision => decided.ok(),
            _ = stream.read(&mut probe) => None,
            _ = tokio::time::sleep(DECISION) => None,
        }
    };
    // The user may have answered at the very moment the sender left or the
    // wait ran out: an acceptance must still end the transfer it started.
    let decided = decided.or_else(|| decision.try_recv().ok());
    // An answer spends the invitation that brought the offer: a resume
    // carries none, and a declined sender may not ask again with it.
    if let (Some(_), Invited::Token(token)) = (&decided, invited) {
        lock(&ctx.invitations).spend(&token);
    }
    match decided {
        None => {
            let _ = ctx.internal.send(Internal::RequestGone(id));
            Ok(())
        }
        Some(Decision::Accept { journal, .. }) if gone_while_deciding(&mut stream) => {
            let _ = ctx.internal.send(Internal::IncomingEnded {
                id,
                result: Err("The other device left".into()),
                journal,
            });
            Ok(())
        }
        Some(Decision::Reject(reason)) => {
            wire::send(&mut stream, &Message::Reject(reason)).await?;
            Ok(())
        }
        Some(Decision::Accept {
            journal,
            live,
            control,
        }) => {
            // From here the engine shows the transfer as running: whatever
            // happens, it must hear how the session ended.
            let fallback = (*journal).clone();
            let ended = async {
                wire::send(&mut stream, &Message::Accept).await?;
                let plan = ReceivePlan {
                    offer,
                    journal: *journal,
                    records: ctx.state.incoming(),
                    max_rate: ctx.max_receive_rate,
                };
                let (result, journal) = session::run_receiver(stream, plan, live, control).await;
                Ok::<_, SessionError>((result, journal))
            };
            let (result, journal) = match std::panic::AssertUnwindSafe(ended).catch_unwind().await {
                Ok(Ok((result, journal))) => (result.map_err(|e| e.to_string()), journal),
                Ok(Err(err)) => (Err(err.to_string()), fallback),
                Err(_) => (
                    Err("an internal error stopped the transfer".to_owned()),
                    fallback,
                ),
            };
            let _ = ctx.internal.send(Internal::IncomingEnded {
                id,
                result,
                journal: Box::new(journal),
            });
            Ok(())
        }
    }
}

/// Receives from the device whose invitation this is, one that waits to
/// be dialed (`for_browser`: whoever opens it receives; ADR-011 phase 5):
/// dials it as a sender would (its addresses, the network it hosts, which
/// this device joins, or the internet), with the invitation's token, then
/// receives as from any device. Returns once the transfer is over, or why
/// the device could not be reached.
pub(crate) async fn take(ctx: Arc<Ctx>, text: String) -> Result<(), String> {
    let inv = dexdrop_core::invitation::Invitation::decode(&text, unix_now())
        .map_err(|e| e.to_string())?;
    if !inv.for_browser {
        return Err(
            "This invitation is for sending to that device: choose files and send to it.".into(),
        );
    }
    // The network joined for it stays joined until the transfer is over.
    let (connected, _route) = crate::outgoing::dial_invitation(&ctx, inv).await?;
    let route = connected.route();
    let internet = connected.internet.clone();
    // Not "used your code": this device asked for it.
    let result = receive(
        ctx,
        connected.stream,
        connected.session,
        connected.hello,
        route,
        Invited::No,
        internet.clone(),
        None,
    )
    .await;
    if let Some(conn) = internet {
        let _ = tokio::time::timeout(LAST_WORDS, conn.closed()).await;
    }
    result.map_err(|e| e.to_string())
}

/// Whether the sender went away while the user was deciding: the stream
/// already ended. (Checked without waiting.)
fn gone_while_deciding<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> bool {
    use std::task::{Context, Poll};
    use tokio::io::ReadBuf;
    let waker = futures_util::task::noop_waker();
    let mut cx = Context::from_waker(&waker);
    let mut byte = [0u8; 1];
    let mut buf = ReadBuf::new(&mut byte);
    // Ready with no bytes (end of stream), data (a Cancel) or an error all
    // mean the sender is not waiting for an answer any more.
    matches!(
        std::pin::Pin::new(stream).poll_read(&mut cx, &mut buf),
        Poll::Ready(_)
    )
}
