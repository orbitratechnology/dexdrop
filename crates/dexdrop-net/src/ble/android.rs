//! Android's Bluetooth (android/dev/dexdrop/BleBridge.java): an LE
//! advertiser and scanner, and a GATT server and client for the card and
//! the handover. Bytes cross the bridge as hex.

use super::{Card, Radio, RadioEvent, unhex};
use crate::jvm::Bridge;

static BRIDGE: Bridge = Bridge::new("dev.dexdrop.BleBridge");

#[derive(Debug, Default)]
pub struct AndroidRadio;

impl Radio for AndroidRadio {
    fn start(&self, card: &Card) -> Result<(), String> {
        let why = BRIDGE.call(
            "start",
            &[
                super::SERVICE_UUID,
                super::CARD_UUID,
                super::HANDOVER_UUID,
                &dexdrop_core::hex(&card.encode()),
            ],
        )?;
        if why.is_empty() { Ok(()) } else { Err(why) }
    }

    fn stop(&self) {
        let _ = BRIDGE.call("stop", &[]);
    }

    /// Lines: `seen␁handle␁card`, `lost␁handle`, `req␁id␁handle␁bytes`,
    /// `rssi␁handle␁dBm␁at`, `on` and `off` (Bluetooth switched), and last
    /// `now␁at`: Android's clock (milliseconds since boot) at the poll,
    /// which places each reading on this process's clock.
    fn poll(&self) -> Vec<RadioEvent> {
        let Ok(text) = BRIDGE.call("poll", &[]) else {
            return Vec::new();
        };
        super::android_lines(&text, |kind, f, here, there| match (kind, f) {
            ("rssi", [handle, dbm, at]) => Some(RadioEvent::Heard {
                handle: (*handle).to_owned(),
                at_ms: super::place(here, there?, at.parse().ok()?),
                sample: super::Sample::Rssi(dbm.parse().ok()?),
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

    fn seeking(&self, on: bool) {
        let _ = BRIDGE.call("seeking", &[if on { "1" } else { "0" }]);
    }

    /// The answer's hex, or `!` and why there is none.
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
            None => unhex(&out).ok_or_else(|| "An unreadable Bluetooth answer.".into()),
        }
    }
}
