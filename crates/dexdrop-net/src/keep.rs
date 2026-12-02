//! An engine kept for the life of the process (docs/BACKGROUND.md,
//! ADR-017): on Android the app's screen closes (swiped away, back from
//! Home) while the process lives on with the transfer service, and the
//! engine must go on with it: finishing transfers, receiving while DexDrop
//! stays reachable. The screen made again finds it running and learns
//! where things stand from its [`Hub`].
//!
//! One engine per state directory: starting one for another directory (a
//! test's next app) stops the one before.

use std::{path::PathBuf, sync::Mutex};

use crate::{Engine, EngineConfig, EngineError, EngineHandle, Events, hub::Hub};

struct Kept {
    engine: Engine,
    hub: Hub,
    state_dir: PathBuf,
}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// The engine for `config`'s state directory, started unless it runs
/// already: its handle, a listener of its events (from where things
/// stand), and whether it was running. A new engine gets the background
/// driver (`crate::background`), which outlives every screen. Blocks while
/// an engine starts: call it off the UI thread.
pub fn start(config: EngineConfig) -> Result<(EngineHandle, Events, bool), EngineError> {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kept.as_ref().filter(|k| k.state_dir == config.state_dir) {
        return Ok((k.engine.handle(), k.hub.subscribe(), true));
    }
    // Another directory's engine (a test's earlier app): stopped first.
    drop(kept.take());
    let state_dir = config.state_dir.clone();
    let (engine, events) = Engine::start(config)?;
    let hub = Hub::new(events);
    let listener = hub.subscribe();
    crate::background::attach(&hub, engine.handle());
    let handle = engine.handle();
    *kept = Some(Kept {
        engine,
        hub,
        state_dir,
    });
    Ok((handle, listener, false))
}

/// Stops the kept engine (a new identity, a restart): it ends once its
/// thread finishes. Blocks: call it off the UI thread.
pub fn stop() {
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(kept);
}

/// Whether an engine is kept.
pub fn running() -> bool {
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dexdrop_core::api::{Command, Event};

    fn config(dir: &std::path::Path) -> EngineConfig {
        let mut config = EngineConfig::new(dir.join("state"), dir.join("downloads"), "android");
        config.discovery = false;
        config.listen = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        config.key_storage = dexdrop_core::keystore::KeyStorage::File;
        config
    }

    fn status(events: &mut Events) -> dexdrop_core::api::Status {
        loop {
            match events.blocking_recv() {
                Some(Event::Status(s)) => return s,
                Some(_) => {}
                None => panic!("the engine stopped"),
            }
        }
    }

    /// A screen made again finds the engine running and where it stands;
    /// another state directory gets an engine of its own.
    #[test]
    fn the_engine_outlives_its_screen() {
        let dir = tempfile::tempdir().unwrap();
        let (handle, mut first, attached) = start(config(dir.path())).unwrap();
        assert!(!attached);
        let port = status(&mut first).port;
        handle.send(Command::CreateCode);
        let code = loop {
            if let Some(Event::Code { code, .. }) = first.blocking_recv() {
                break code;
            }
        };
        // The first screen closes; the next one attaches.
        drop(first);
        let (_, mut second, attached) = start(config(dir.path())).unwrap();
        assert!(attached);
        assert_eq!(status(&mut second).port, port, "the same engine");
        let replayed_code = loop {
            match second.try_recv() {
                Ok(Event::Code { code, .. }) => break Some(code),
                Ok(_) => {}
                Err(_) => break None,
            }
        };
        assert_eq!(replayed_code, Some(code), "the code showing, replayed");

        let other = tempfile::tempdir().unwrap();
        let (_, mut third, attached) = start(config(other.path())).unwrap();
        assert!(!attached, "another directory, another engine");
        status(&mut third);
        assert!(running());
        stop();
        assert!(!running());
    }
}
