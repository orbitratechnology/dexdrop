//! Wi-Fi Aware as a way to find devices (android/dev/dexdrop/AwareBridge.java;
//! docs/CONNECTIVITY.md 4.4b, ADR-019): Android phones with the hardware
//! publish DexDrop's service with their card and subscribe to it, so they
//! find each other with Bluetooth off. It is a [`Radio`] as Bluetooth is:
//! the same card, the same sealed handover (as Aware messages), and the
//! engine treats both alike ([`super::Multi`]). Handles start with
//! [`super::AWARE_PREFIX`].

use super::{Card, Radio, RadioEvent, Sample};
use crate::jvm::Bridge;

static BRIDGE: Bridge = Bridge::new("dev.dexdrop.AwareBridge");

#[derive(Debug, Default)]
pub struct AwareRadio;

impl Radio for AwareRadio {
    fn start(&self, card: &Card) -> Result<(), String> {
        let why = BRIDGE.call(
            "start",
            &[&dexdrop_core::hex(&super::fit_card(
                card,
                super::AWARE_CARD,
            ))],
        )?;
        if why.is_empty() { Ok(()) } else { Err(why) }
    }

    fn stop(&self) {
        let _ = BRIDGE.call("stop", &[]);
    }

    /// Lines as Bluetooth's (`seen`, `lost`, `req`, `on`, `off`), with
    /// `dist␁handle␁mm␁at` for a measured distance, and last `now␁at`.
    fn poll(&self) -> Vec<RadioEvent> {
        let Ok(text) = BRIDGE.call("poll", &[]) else {
            return Vec::new();
        };
        super::android_lines(&text, |kind, f, here, there| match (kind, f) {
            ("dist", [handle, mm, at]) => Some(RadioEvent::Heard {
                handle: (*handle).to_owned(),
                at_ms: super::place(here, there?, at.parse().ok()?),
                sample: Sample::DistanceMm(mm.parse().ok()?),
            }),
            _ => None,
        })
    }

    fn status(&self) -> Option<String> {
        Some(
            BRIDGE
                .call("status", &[])
                .unwrap_or_else(|e| format!("status unknown ({e})")),
        )
    }

    fn respond(&self, id: u64, answer: &[u8]) {
        let _ = BRIDGE.call("respond", &[&id.to_string(), &dexdrop_core::hex(answer)]);
    }

    fn exchange(&self, handle: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        let out = BRIDGE.call(
            "exchange",
            &[
                handle,
                &dexdrop_core::hex(request),
                &super::HANDOVER_TIMEOUT.as_millis().to_string(),
            ],
        )?;
        match out.strip_prefix('!') {
            Some(why) => Err(why.to_owned()),
            None => super::unhex(&out).ok_or_else(|| "An unreadable Wi-Fi Aware answer.".into()),
        }
    }
}
