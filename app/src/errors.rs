//! What people see when something goes wrong: one plain sentence, never
//! what the system said. An error's own text (an `io::Error`, a TLS or QUIC
//! failure, a Java exception) goes to the log (`log`, so the terminal under
//! `nsh run`, logcat and the unified log), as NSH's guides have it; the page
//! gets words for people.
//!
//! - [`io`] and [`failed`] for the app's own errors: what could not be done,
//!   and what to do, from the error's kind.
//! - [`plain`] for text that comes from elsewhere (the engine's notices and
//!   a transfer's reason): kept when it is already for people, its plain
//!   part kept when a detail is appended ("… could not be reached (os
//!   error 111)."), else a sentence for the place it shows.

use std::fmt::Display;

/// `what` could not be done, with what to do for `err`'s kind. `what` is a
/// sentence without its full stop ("Could not open the files").
pub fn io(what: &str, err: &std::io::Error) -> String {
    log::warn!("{what}: {err}");
    use std::io::ErrorKind::*;
    let hint = match err.kind() {
        NotFound => "It is no longer there.",
        PermissionDenied => "DexDrop isn't allowed to open it.",
        StorageFull | QuotaExceeded => "This device is out of space. Free some, then try again.",
        ReadOnlyFilesystem => "That place can't be written to.",
        Interrupted | TimedOut | WouldBlock => "Try again.",
        _ => "Try again.",
    };
    format!("{what}. {hint}")
}

/// `what` could not be done, for an error whose text is not for people.
pub fn failed(what: &str, err: impl Display) -> String {
    log::warn!("{what}: {err}");
    format!("{what}. Try again.")
}

/// Words that only come from systems and code, never from DexDrop's own
/// sentences.
const TECHNICAL: &[&str] = &[
    "os error",
    "Exception",
    "exception",
    "NSError",
    "errno",
    "panicked",
    "Error:",
    "error:",
    "error ",
    "Error ",
    "Error(",
    "Error {",
    "Custom {",
    "kind:",
    "::",
    "0x",
    "{",
    "}",
    "rustls",
    "quinn",
    "tokio",
    "TLS",
    "tls",
    "deadline has elapsed",
    "unexpected ",
    "java.",
    "JNI",
    // The system's socket errors, in its words.
    "by peer",
    "Broken pipe",
    "Connection refused",
    "Connection reset",
    "Connection aborted",
    "Network is unreachable",
    "No route to host",
    "Address already in use",
    "Address not available",
];

/// Whether `text` reads like the system rather than DexDrop.
pub fn technical(text: &str) -> bool {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    // A sentence starts with a capital, or a name that does ("iPhone").
    let sentence = first.is_uppercase() || chars.next().is_some_and(char::is_uppercase);
    !sentence
        || TECHNICAL.iter().any(|word| text.contains(word))
        // A dotted name of the system's ("org.freedesktop.NetworkManager",
        // "android.nfc.TagLostException"); a file name has one dot.
        || text.split_whitespace().any(|word| {
            word.split('.')
                .filter(|part| part.chars().next().is_some_and(char::is_alphabetic))
                .count()
                >= 3
        })
}

/// `text` as people should read it: as it is when it is plain; its plain
/// part when a detail follows (`Sentence (detail).`, `Sentence: detail`);
/// else `instead`. Whatever is dropped is logged.
pub fn plain(text: &str, instead: &str) -> String {
    let text = text.trim();
    if !technical(text) {
        return text.to_owned();
    }
    log::warn!("shown in plain words: {text}");
    let cut = [" (", ": "]
        .iter()
        .filter_map(|sep| text.find(sep))
        .min()
        .map(|at| text[..at].trim_end_matches(['.', ',', ' ']));
    match cut {
        // A sentence of its own, not a name ("NetworkManager: …").
        Some(head) if head.contains(' ') && !technical(head) => format!("{head}."),
        _ => instead.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_kept() {
        for text in [
            "The device name cannot be empty.",
            "This invitation has expired. Ask for a new one.",
            "Connecting to Pixel…",
            "Codes have 8 letters and digits, like K7P2-QX9M.",
            "iPhone ready.",
            "The phones moved apart. Hold them together until it is read.",
        ] {
            assert_eq!(plain(text, "x"), text);
        }
    }

    #[test]
    fn details_are_dropped_and_their_sentence_kept() {
        assert_eq!(
            plain(
                "The device could not be reached (Connection refused (os error 111)).",
                "x"
            ),
            "The device could not be reached."
        );
        assert_eq!(
            plain(
                "The device could not be reached over the internet (deadline has elapsed).",
                "x"
            ),
            "The device could not be reached over the internet."
        );
        assert_eq!(
            plain(
                "Could not save settings: Permission denied (os error 13)",
                "x"
            ),
            "Could not save settings."
        );
        assert_eq!(
            plain("Windows could not start the hotspot (error 1168).", "x"),
            "Windows could not start the hotspot."
        );
        assert_eq!(
            plain(
                "The direct link could not be joined: java.lang.SecurityException: no",
                "x"
            ),
            "The direct link could not be joined."
        );
    }

    #[test]
    fn what_is_all_technical_is_replaced() {
        let instead = "The transfer stopped. Try again.";
        for text in [
            "unexpected Hello",
            "deadline has elapsed",
            "invalid peer certificate: UnknownIssuer",
            "Connection reset by peer (os error 104)",
            "Custom { kind: Other, error: \"boom\" }",
            "NetworkManager: org.freedesktop.NetworkManager.Failed",
            "Bonjour error -65563.",
            "",
        ] {
            assert_eq!(plain(text, instead), instead, "{text}");
        }
    }

    #[test]
    fn io_errors_say_what_to_do() {
        let gone = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(
            io("Could not open the files", &gone),
            "Could not open the files. It is no longer there."
        );
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert!(io("Could not keep the text", &full).contains("out of space"));
        let odd = std::io::Error::other("EBADF 0x9");
        let said = io("Could not read the files", &odd);
        assert!(!technical(&said) && !said.contains("EBADF"), "{said}");
        assert_eq!(
            failed("Could not open it", "No application knows how to open this"),
            "Could not open it. Try again."
        );
    }
}
