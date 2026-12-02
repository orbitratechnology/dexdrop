//! One-tap sharing over NFC (docs/NFC.md, ADR-015): the APDU exchange that
//! hands an invitation from one phone to another.
//!
//! NFC only carries the invitation, the same text a QR code carries
//! ([`crate::invitation`]): the peer ID the reader pins, the addresses, the
//! relay, the direct link, a single-use token and its expiry. The files then
//! go as they would after scanning the QR code.
//!
//! One side is a **card**: Android's host card emulation answers the
//! commands of a reader with [`Card`]'s responses. The other is a
//! **reader**: an Android phone in reader mode or an iPhone's Core NFC,
//! driving [`read`] over a [`Transceive`]. iPhones read only (Core NFC
//! cannot emulate a card), so an Android phone is the card whenever an
//! iPhone takes part, whichever way the files then go.
//!
//! The exchange, in short APDUs (ISO 7816-4), under DexDrop's proprietary
//! application ID [`AID`]:
//!
//! | Command | Bytes | Response |
//! |---|---|---|
//! | SELECT the application | `00 A4 04 00 07 <AID> 00` | `version, length (2, big-endian), digest (4)` + `90 00` |
//! | READ BINARY chunk *n* | `00 B0 <n, 2 bytes> 00` | the chunk's bytes + `90 00` |
//!
//! Chunks are [`CHUNK`] bytes but the last; the digest is the first four
//! bytes of the payload's BLAKE3 hash, so a payload that changed between
//! chunks (a refreshed invitation) is caught and read again. Anything else,
//! and every command while nothing is shared, answers `6A 82` (not found).
//!
//! A card's responses depend on the command alone, so [`Card`] is a table
//! from command to response. Android's service ([`Card::to_table_text`])
//! looks the command up and holds no protocol of its own.

use std::fmt::Write as _;

/// DexDrop's application ID: proprietary (`F`), then "DEXDRP". Declared in
/// Android's `apduservice.xml` and iOS's
/// `com.apple.developer.nfc.readersession.iso7816.select-identifiers`.
pub const AID: [u8; 7] = [0xF0, 0x44, 0x45, 0x58, 0x44, 0x52, 0x50];

/// [`AID`] as the hexadecimal the platforms' manifests write.
pub const AID_HEX: &str = "F0444558445250";

/// The exchange's version, the first byte of SELECT's response.
pub const VERSION: u8 = 1;

/// Bytes per READ BINARY response: below a short APDU's 256, with room for
/// the status word on every reader.
pub const CHUNK: usize = 240;

/// The longest payload shared. Invitations are a few hundred bytes.
pub const MAX_PAYLOAD: usize = 4096;

/// Success.
pub const SW_OK: [u8; 2] = [0x90, 0x00];
/// Not found: another application, an unknown command, or nothing shared.
pub const SW_NOT_FOUND: [u8; 2] = [0x6A, 0x82];

const INS_SELECT: u8 = 0xA4;
const INS_READ_BINARY: u8 = 0xB0;

/// What went wrong reading a phone.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NfcError {
    /// The other phone has no DexDrop invitation to share now (DexDrop
    /// not open or not in front on it, it is reading itself, or it is not
    /// DexDrop at all).
    #[error(
        "The other phone isn't ready. Open DexDrop on it, then hold the phones together again."
    )]
    NotSharing,
    /// A newer version of the exchange than this one knows.
    #[error("The other phone has a newer DexDrop. Update DexDrop on this one.")]
    Version(u8),
    /// The phones moved apart, or the radio failed mid-read. The text is
    /// what the platform said, for the log; people see the message.
    #[error("The phones moved apart. Hold them together until it is read.")]
    Lost(String),
    /// What was read does not hold together.
    #[error("What the other phone shared could not be read. Hold the phones together again.")]
    Corrupt,
    /// More than [`MAX_PAYLOAD`] bytes to share.
    #[error("The invitation is too long to share by tapping.")]
    TooLong,
}

/// One command to the other phone and its response (status word last).
pub trait Transceive {
    fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError>;
}

/// SELECT DexDrop's application.
pub fn select_command() -> Vec<u8> {
    let mut apdu = vec![0x00, INS_SELECT, 0x04, 0x00, AID.len() as u8];
    apdu.extend_from_slice(&AID);
    apdu.push(0x00);
    apdu
}

/// READ BINARY chunk `index`.
pub fn read_command(index: u16) -> Vec<u8> {
    let [hi, lo] = index.to_be_bytes();
    vec![0x00, INS_READ_BINARY, hi, lo, 0x00]
}

/// `apdu` without its expected length (`Le`), which readers send or leave
/// out as they like (iOS's own SELECT has none): the key a card looks up.
pub fn without_le(apdu: &[u8]) -> &[u8] {
    match apdu.len() {
        // Case 2: header and Le.
        5 => &apdu[..4],
        // Case 4: header, Lc, data and Le.
        n if n > 5 && n == 6 + apdu[4] as usize => &apdu[..n - 1],
        _ => apdu,
    }
}

/// The first four bytes of `payload`'s BLAKE3 hash.
fn digest(payload: &[u8]) -> [u8; 4] {
    let hash = blake3::hash(payload);
    let mut out = [0u8; 4];
    out.copy_from_slice(&hash.as_bytes()[..4]);
    out
}

/// A card sharing one payload: each command it answers, with its response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    table: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Card {
    /// A card that shares `payload` (an invitation's text).
    pub fn new(payload: &[u8]) -> Result<Card, NfcError> {
        if payload.len() > MAX_PAYLOAD {
            return Err(NfcError::TooLong);
        }
        let mut header = vec![VERSION];
        header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        header.extend_from_slice(&digest(payload));
        header.extend_from_slice(&SW_OK);
        let mut table = vec![(without_le(&select_command()).to_vec(), header)];
        for (index, chunk) in payload.chunks(CHUNK).enumerate() {
            let mut response = chunk.to_vec();
            response.extend_from_slice(&SW_OK);
            table.push((without_le(&read_command(index as u16)).to_vec(), response));
        }
        Ok(Card { table })
    }

    /// The response to `apdu`.
    pub fn respond(&self, apdu: &[u8]) -> Vec<u8> {
        let key = without_le(apdu);
        self.table
            .iter()
            .find(|(command, _)| command == key)
            .map_or_else(|| SW_NOT_FOUND.to_vec(), |(_, response)| response.clone())
    }

    /// The table as Android's service reads it: one `COMMAND=RESPONSE` line
    /// each, in uppercase hexadecimal, commands without `Le`.
    pub fn to_table_text(&self) -> String {
        let mut out = String::new();
        for (command, response) in &self.table {
            let _ = writeln!(out, "{}={}", hex(command), hex(response));
        }
        out
    }
}

/// Uppercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02X}");
        out
    })
}

/// The bytes of `text`'s hexadecimal, `None` if it is not.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Splits a response into its data and status word.
fn split(response: &[u8]) -> Result<(&[u8], [u8; 2]), NfcError> {
    if response.len() < 2 {
        return Err(NfcError::Corrupt);
    }
    let (data, sw) = response.split_at(response.len() - 2);
    Ok((data, [sw[0], sw[1]]))
}

/// Reads the payload a card shares: SELECT, then every chunk. A payload
/// that changed while it was read (its digest does not match) is read
/// once more.
pub fn read(tag: &mut impl Transceive) -> Result<Vec<u8>, NfcError> {
    match read_once(tag) {
        Err(NfcError::Corrupt) => read_once(tag),
        other => other,
    }
}

fn read_once(tag: &mut impl Transceive) -> Result<Vec<u8>, NfcError> {
    let response = tag.transceive(&select_command())?;
    let (header, sw) = split(&response)?;
    if sw != SW_OK {
        return Err(NfcError::NotSharing);
    }
    let [version, len_hi, len_lo, d0, d1, d2, d3] = *header else {
        return match header.first() {
            Some(&v) if v > VERSION => Err(NfcError::Version(v)),
            _ => Err(NfcError::Corrupt),
        };
    };
    // A newer card may answer differently: say to update. Anything below
    // ours was never made, so it is noise.
    if version > VERSION {
        return Err(NfcError::Version(version));
    }
    if version != VERSION {
        return Err(NfcError::Corrupt);
    }
    let len = u16::from_be_bytes([len_hi, len_lo]) as usize;
    if len > MAX_PAYLOAD {
        return Err(NfcError::Corrupt);
    }
    let mut payload = Vec::with_capacity(len);
    let mut index = 0u16;
    while payload.len() < len {
        let response = tag.transceive(&read_command(index))?;
        let (chunk, sw) = split(&response)?;
        let expected = CHUNK.min(len - payload.len());
        if sw != SW_OK || chunk.len() != expected {
            return Err(NfcError::Corrupt);
        }
        payload.extend_from_slice(chunk);
        index += 1;
    }
    if digest(&payload) != [d0, d1, d2, d3] {
        return Err(NfcError::Corrupt);
    }
    Ok(payload)
}

/// Reads the invitation text a card shares.
pub fn read_text(tag: &mut impl Transceive) -> Result<String, NfcError> {
    String::from_utf8(read(tag)?).map_err(|_| NfcError::Corrupt)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Transceive for Card {
        fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError> {
            Ok(self.respond(apdu))
        }
    }

    /// A long invitation: several chunks, the last a short one.
    fn invitation() -> String {
        format!("DEXDROP1:{}", "AB2C".repeat(150))
    }

    #[test]
    fn a_reader_reads_what_a_card_shares() {
        let text = invitation();
        let mut card = Card::new(text.as_bytes()).unwrap();
        assert_eq!(read_text(&mut card).unwrap(), text);
        // One chunk exactly, and an empty payload.
        let mut card = Card::new(&[7u8; CHUNK]).unwrap();
        assert_eq!(read(&mut card).unwrap(), vec![7u8; CHUNK]);
        let mut card = Card::new(b"").unwrap();
        assert_eq!(read(&mut card).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn commands_are_looked_up_with_or_without_le() {
        let card = Card::new(b"hello").unwrap();
        let select = select_command();
        // iOS selects the application itself, with no Le.
        assert_eq!(
            card.respond(&select),
            card.respond(&select[..select.len() - 1])
        );
        assert!(card.respond(&select).ends_with(&SW_OK));
        assert_eq!(card.respond(&read_command(0)), b"hello\x90\x00");
        assert_eq!(card.respond(&read_command(0)[..4]), b"hello\x90\x00");
        assert_eq!(card.respond(&read_command(1)), SW_NOT_FOUND);
        let mut other = select.clone();
        other[5] = 0xA0;
        assert_eq!(card.respond(&other), SW_NOT_FOUND);
        assert_eq!(card.respond(&[]), SW_NOT_FOUND);
    }

    #[test]
    fn the_table_is_what_androids_service_reads() {
        let card = Card::new(b"hi").unwrap();
        let text = card.to_table_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0].split_once('=').unwrap().0,
            "00A4040007F0444558445250"
        );
        assert_eq!(lines[1], "00B00000=68699000");
        for line in lines {
            let (command, response) = line.split_once('=').unwrap();
            assert_eq!(
                card.respond(&unhex(command).unwrap()),
                unhex(response).unwrap()
            );
        }
        assert_eq!(hex(&AID), AID_HEX);
    }

    /// A phone that shares nothing (Android's service with no table, or
    /// another app's card) answers SELECT with "not found".
    struct Silent;

    impl Transceive for Silent {
        fn transceive(&mut self, _: &[u8]) -> Result<Vec<u8>, NfcError> {
            Ok(SW_NOT_FOUND.to_vec())
        }
    }

    #[test]
    fn a_phone_sharing_nothing_says_so() {
        assert_eq!(read(&mut Silent), Err(NfcError::NotSharing));
    }

    /// A card whose payload changes after the first chunk is read.
    struct Changing {
        cards: Vec<Card>,
        reads: usize,
    }

    impl Transceive for Changing {
        fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError> {
            if apdu[1] == INS_READ_BINARY {
                self.reads += 1;
            }
            let card = &self.cards[usize::from(self.reads > 1)];
            Ok(card.respond(apdu))
        }
    }

    #[test]
    fn a_payload_changed_mid_read_is_read_again() {
        let old = format!("DEXDROP1:{}", "A".repeat(400));
        let new = format!("DEXDROP1:{}", "B".repeat(400));
        let mut tag = Changing {
            cards: vec![
                Card::new(old.as_bytes()).unwrap(),
                Card::new(new.as_bytes()).unwrap(),
            ],
            reads: 0,
        };
        assert_eq!(read_text(&mut tag).unwrap(), new);
    }

    /// A tag that answers once, then is gone.
    struct Gone(bool);

    impl Transceive for Gone {
        fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError> {
            if std::mem::replace(&mut self.0, true) {
                return Err(NfcError::Lost("Tag was lost.".into()));
            }
            Ok(Card::new(&[1u8; 600]).unwrap().respond(apdu))
        }
    }

    #[test]
    fn a_phone_moved_away_is_lost() {
        assert!(matches!(read(&mut Gone(false)), Err(NfcError::Lost(_))));
    }

    #[test]
    fn other_versions_and_bad_headers_are_refused() {
        let mut header = vec![2u8, 0, 1, 0, 0, 0, 0];
        header.extend_from_slice(&SW_OK);
        struct Fixed(Vec<u8>);
        impl Transceive for Fixed {
            fn transceive(&mut self, _: &[u8]) -> Result<Vec<u8>, NfcError> {
                Ok(self.0.clone())
            }
        }
        assert_eq!(read(&mut Fixed(header)), Err(NfcError::Version(2)));
        let mut older = vec![0u8, 0, 1, 0, 0, 0, 0];
        older.extend_from_slice(&SW_OK);
        assert_eq!(read(&mut Fixed(older)), Err(NfcError::Corrupt));
        assert_eq!(
            read(&mut Fixed(vec![1, 0x90, 0x00])),
            Err(NfcError::Corrupt)
        );
        assert_eq!(read(&mut Fixed(vec![0x90])), Err(NfcError::Corrupt));
        assert_eq!(Card::new(&[0u8; MAX_PAYLOAD + 1]), Err(NfcError::TooLong));
        assert_eq!(unhex("0G"), None);
        assert_eq!(unhex("ABC"), None);
    }
}
