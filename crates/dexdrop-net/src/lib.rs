//! DexDrop's networking: TLS transport, the transfer sessions, nearby
//! discovery and the [`Engine`] service the UI drives.
//!
//! The engine runs on its own Tokio runtime and thread. Nothing here depends
//! on the UI toolkit, so it is tested headless and shared by the NSH app and
//! the `dexdrop` command-line tool.

#[cfg(target_os = "android")]
pub mod android_service;
pub mod apps;
pub mod assets;
pub mod background;
pub mod ble;
mod browser;
mod clip;
pub mod clipwatch;
pub mod direct;
pub mod discovery;
pub mod engine;
pub mod hub;
mod incoming;
#[cfg(target_os = "ios")]
mod ios_background;
#[cfg(target_os = "android")]
mod jvm;
pub mod keep;
mod link;
pub mod media;
mod mine;
mod outgoing;
pub mod pairing;
pub mod poster;
pub mod radios;
pub mod remote;
pub mod session;
pub mod system_bars;
pub mod tls;
mod webshare;
/// The browser page this build serves on the local network (ADR-029).
pub use dexdrop_webbundle as webbundle;
pub mod wire;

pub use dexdrop_core::api::*;
pub use engine::{Engine, EngineConfig, EngineError, EngineHandle, spawn, summary};
#[cfg(target_os = "android")]
pub use jvm::use_android_context;

/// The engine's event stream.
pub type Events = tokio::sync::mpsc::UnboundedReceiver<dexdrop_core::api::Event>;
