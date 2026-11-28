//! Sending to a browser (ADR-012, phase 7c). A page cannot be dialed, so a
//! transfer to a browser waits for one to dial this device: its invitation
//! (`for_browser`) carries a token, and the browser that opens it connects
//! on `remote::WEB_ALPN` with that token in its Hello. The device's
//! incoming side sees the token is a waiting transfer's and hands it the
//! stream; the transfer then offers its files as to any device.

use std::{collections::HashMap, sync::Mutex};

use dexdrop_core::protocol::Hello;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::oneshot,
};

use crate::tls::PeerSession;

/// A stream a session runs on: TLS over TCP or Iroh, or a browser's Iroh
/// stream.
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type BoxIo = Box<dyn Io>;

/// A browser that opened a waiting transfer's invitation.
pub(crate) struct Arrived {
    pub stream: BoxIo,
    pub session: PeerSession,
    pub hello: Hello,
    pub conn: iroh::endpoint::Connection,
}

/// The transfers waiting for a browser, by their invitation's token.
#[derive(Default)]
pub(crate) struct Waiting(Mutex<HashMap<[u8; 16], oneshot::Sender<Arrived>>>);

impl Waiting {
    /// Waits for the browser with `token`; dropping what it returns stops
    /// waiting.
    pub fn wait(&self, token: [u8; 16]) -> oneshot::Receiver<Arrived> {
        let (tx, rx) = oneshot::channel();
        self.lock().insert(token, tx);
        rx
    }

    /// The transfer waiting for `token`, taken: each invitation is used
    /// once.
    pub fn take(&self, token: &[u8; 16]) -> Option<oneshot::Sender<Arrived>> {
        let mut waiting = self.lock();
        waiting.retain(|_, tx| !tx.is_closed());
        waiting.remove(token)
    }

    pub fn forget(&self, token: &[u8; 16]) {
        self.lock().remove(token);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<[u8; 16], oneshot::Sender<Arrived>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
