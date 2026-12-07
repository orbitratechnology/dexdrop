//! My Devices (docs/ARCHITECTURE.md ADR-026): the user's own devices,
//! paired once and kept connected, with no file sent first.
//!
//! - **Asking** ([`ask`]): this device reaches the other the way a transfer
//!   would (nearby, a Bluetooth hand-over, a code it shows, the internet),
//!   over the same mutual TLS, and asks with [`Message::Pair`]. Both screens
//!   show the session's 6-digit number (the same on both, from the TLS
//!   session: a device in the middle cannot make them agree).
//! - **Answering** ([`serve`]): the engine asks its user ("Add Mac as your
//!   device?", the number shown); the answer goes back as
//!   [`Message::PairAnswer`]. A device that is already one of mine is
//!   answered at once.
//! - **Then** both keep it as one of theirs: trusted, its transfers accepted
//!   without asking, its clipboard shared if chosen, and kept connected by
//!   the clipboard's channel (`clip::channel`, kept for good with pings).

use std::{sync::Arc, time::Duration};

use dexdrop_core::{
    api::{Pairing, Route, Target},
    identity::PeerId,
    protocol::{Hello, Message, clean_name},
};
use tokio::{io::AsyncReadExt, sync::oneshot};

use crate::{
    engine::{Ctx, Internal},
    session::SessionError,
    tls, wire,
};

/// How long the other device's user has to answer.
pub const ANSWER_WAIT: Duration = Duration::from_secs(120);

/// A device asking to be one of mine, for the engine to put to its user.
pub(crate) struct PairAsked {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub avatar: Option<String>,
    pub sas: String,
    pub key: Option<[u8; 32]>,
    pub clipboard: bool,
    pub route: Route,
    /// The user's answer: accepted, and whether this device shares its
    /// clipboard with it.
    pub answer: oneshot::Sender<(bool, bool)>,
}

/// A device added as one of mine, on either side.
pub(crate) struct Paired {
    pub peer_id: PeerId,
    pub name: String,
    pub platform: String,
    pub avatar: Option<String>,
    pub key: Option<[u8; 32]>,
    /// This device shares its clipboard with it.
    pub clipboard: bool,
}

fn progress(ctx: &Ctx, pairing: Pairing) {
    let _ = ctx.internal.send(Internal::PairProgress(pairing));
}

/// Asks the device `target` reaches to be one of mine (`name`: what this
/// device's screen calls it while it is reached).
pub(crate) async fn ask(ctx: Arc<Ctx>, target: Target, name: String, clipboard: bool) {
    progress(&ctx, Pairing::Connecting { name: name.clone() });
    let failed = |why: String| progress(&ctx, Pairing::Failed(why));
    let mut c = match crate::outgoing::connect_target(&ctx, &target).await {
        Ok(c) => c,
        Err(why) => return failed(why),
    };
    let peer_id = c.session.peer_id;
    if peer_id == ctx.identity.peer_id() {
        return failed("That is this device.".into());
    }
    let them = clean_name(&c.hello.device_name);
    progress(
        &ctx,
        Pairing::Confirming {
            peer_id,
            name: them.clone(),
            sas: c.session.sas.clone(),
        },
    );
    let ask = Message::Pair {
        clipboard,
        port: ctx.port,
    };
    if let Err(err) = wire::send(&mut c.stream, &ask).await {
        return failed(format!("The connection to {them} broke ({err})."));
    }
    // The user there has a while to answer; nothing else goes meanwhile.
    match wire::read_msg_within(&mut c.stream, ANSWER_WAIT + Duration::from_secs(10)).await {
        Ok(Message::PairAnswer { accepted: true, .. }) => {
            let _ = ctx.internal.send(Internal::Paired(Box::new(Paired {
                peer_id,
                name: them,
                platform: c.hello.platform.clone(),
                avatar: dexdrop_core::avatar::Avatar::clean(c.hello.avatar.as_deref()),
                key: c.session.key,
                clipboard,
            })));
        }
        Ok(Message::PairAnswer {
            accepted: false, ..
        }) => failed(format!("{them} said no.")),
        Ok(Message::Reject(reason)) => failed(reason.explain().into()),
        Ok(other) => failed(format!(
            "{them} answered something else ({}).",
            other.name()
        )),
        Err(wire::WireError::Timeout) => failed(format!("{them} did not answer.")),
        Err(_) => failed(format!("{them} closed the connection without answering.")),
    }
}

/// A device's connection that asked to be one of mine: the engine asks its
/// user, and the answer goes back. The device going away (closing the
/// connection) ends the question.
pub(crate) async fn serve<S>(
    ctx: Arc<Ctx>,
    mut stream: S,
    peer: tls::PeerSession,
    hello: Hello,
    route: Route,
    clipboard: bool,
    back: Option<std::net::SocketAddr>,
) -> Result<(), SessionError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    // Where it listens, for its link back to it.
    if let Some(back) = back {
        crate::engine::lock(&ctx.reached).insert(peer.peer_id, back);
    }
    let (answer, answered) = oneshot::channel();
    let asked = PairAsked {
        peer_id: peer.peer_id,
        name: clean_name(&hello.device_name),
        platform: hello.platform.clone(),
        avatar: dexdrop_core::avatar::Avatar::clean(hello.avatar.as_deref()),
        sas: peer.sas.clone(),
        key: peer.key,
        clipboard,
        route,
        answer,
    };
    if ctx
        .internal
        .send(Internal::PairAsked(Box::new(asked)))
        .is_err()
    {
        return Ok(());
    }
    let mut probe = [0u8; 1];
    let outcome = tokio::select! {
        answer = answered => answer.ok(),
        // The asking device sends nothing until answered: a read ending
        // means it gave up (or the connection broke).
        _ = stream.read(&mut probe) => None,
        _ = tokio::time::sleep(ANSWER_WAIT) => None,
    };
    match outcome {
        Some((accepted, clipboard)) => {
            wire::send(
                &mut stream,
                &Message::PairAnswer {
                    accepted,
                    clipboard,
                },
            )
            .await?;
        }
        None => {
            let _ = ctx.internal.send(Internal::PairGone(peer.peer_id));
        }
    }
    Ok(())
}
