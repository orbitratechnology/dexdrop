//! Android's Bluetooth (android/dev/dexdrop/BleBridge.java): an LE
//! advertiser and scanner, and a GATT server and client for the card and
//! the handover. Bytes cross the bridge as hex.

use super::{Card, Radio, RadioEvent};
use crate::jvm::Bridge;

static BRIDGE: Bridge = Bridge::new("dev.dexdrop.BleBridge");

#[derive(Debug, Default)]
pub struct AndroidRadio;

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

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
    /// `on` and `off` (Bluetooth switched).
    fn poll(&self) -> Vec<RadioEvent> {
        let Ok(text) = BRIDGE.call("poll", &[]) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| {
                let f: Vec<&str> = line.split('\u{1}').collect();
                match f.as_slice() {
                    ["seen", handle, card] => Some(RadioEvent::Seen {
                        handle: (*handle).to_owned(),
                        card: Card::decode(&unhex(card)?)?,
                    }),
                    ["lost", handle] => Some(RadioEvent::Lost {
                        handle: (*handle).to_owned(),
                    }),
                    ["req", id, from, bytes] => Some(RadioEvent::Request {
                        id: id.parse().ok()?,
                        from: (*from).to_owned(),
                        request: unhex(bytes)?,
                    }),
                    ["on"] => Some(RadioEvent::Switched { on: true }),
                    ["off"] => Some(RadioEvent::Switched { on: false }),
                    _ => None,
                }
            })
            .collect()
    }

    fn respond(&self, id: u64, answer: &[u8]) {
        let _ = BRIDGE.call("respond", &[&id.to_string(), &dexdrop_core::hex(answer)]);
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
