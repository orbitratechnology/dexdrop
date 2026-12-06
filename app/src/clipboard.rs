//! Universal Clipboard in the app (docs/ARCHITECTURE.md ADR-024): what is
//! copied here goes to the trusted devices it is on for, and what is copied
//! there lands on this clipboard, for the usual paste. No button on
//! computers and Android; one tap on iPhones and iPads, which ask before an
//! app reads what another copied.
//!
//! - **Noticing a copy**, as each system allows:
//!   - **Windows, macOS**: the system's change counter
//!     (`dexdrop_net::clipwatch`), read every [`COUNTER_EVERY`], with the
//!     window open or closed (the menu-bar extra keeps the app running);
//!     the clipboard is read only when it moved.
//!   - **Linux**: its text compared every [`READ_EVERY`] (no counter there).
//!   - **Android**: the same, while DexDrop is in front, the only time
//!     Android lets an app read the clipboard; something copied elsewhere
//!     goes when DexDrop comes back to the front.
//!   - **iPhone, iPad**: the counter, which reading asks nothing for; when
//!     it moved Home offers to send what was copied ([`offer`]), and the
//!     read follows the tap (iOS may ask to allow the paste).
//! - **What goes**: text (a link is text), then an image (not on Android,
//!   whose clipboard carries text); files copied in a file manager do not
//!   (sending them is a transfer). The engine decides the rest: Settings'
//!   kinds and size, a copy already sent, one that came from a device.
//! - **What comes**: written to the clipboard as it came (text, text with
//!   its formatting, an image), with a short "Copied from Mac" while the
//!   window shows. What DexDrop wrote is not taken for a new copy.

use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use dexdrop_core::{
    api::{ClipArrival, Command, NoticeKind},
    clipboard::{ClipContent, ClipboardSettings},
};
use nsh_core::{
    element::ClipboardItem,
    platform::{Lifecycle, Os},
    prelude::*,
    time::{Instant, now},
};

use crate::{
    bridge,
    state::{desktop_platform, engine, toast, toast_with},
};

/// How often the system's change counter is read.
const COUNTER_EVERY: Duration = Duration::from_millis(400);

/// How often the clipboard's text is compared where there is no counter.
const READ_EVERY: Duration = Duration::from_secs(1);

/// An item older than this when the app gets it (a screen made again,
/// replaying what came while it was gone) is not written: someone copying
/// now would have it overwrite what they copied since.
const FRESH_MS: u64 = 60_000;

/// After DexDrop writes the clipboard, how long the change that follows is
/// its own, not a copy to send.
const OWN_WRITE: Duration = Duration::from_millis(1500);

/// What the watcher saw last.
#[derive(Default)]
struct Seen {
    /// The system's change counter.
    count: Option<u64>,
    /// The hash of the text (or what came in) last seen.
    hash: Option<[u8; 32]>,
    /// Until when a change is DexDrop's own write.
    own_until: Option<Instant>,
    /// The item last written, so a replay does not write it again.
    applied: Option<[u8; 16]>,
    /// A read is under way (one at a time).
    reading: bool,
}

thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

fn seen<R>(f: impl FnOnce(&mut Seen) -> R) -> R {
    SEEN.with(|s| f(&mut s.borrow_mut()))
}

/// iPhones and iPads: something new was copied in another app, and Home
/// offers to send it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Offer(pub bool);

pub fn offer() -> Signal<Offer> {
    global::<Offer>()
}

/// How this device notices copies right now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Off,
    /// The system's change counter.
    Counter,
    /// The text compared; on Android, what changed while away goes too.
    Text {
        since_away: bool,
    },
    /// iOS: the counter, and an offer to send.
    Offer,
}

fn settings() -> ClipboardSettings {
    engine::settings().with(|s| s.0.clipboard.clone())
}

fn mode() -> Mode {
    if !settings().enabled {
        return Mode::Off;
    }
    let active = lifecycle() == Lifecycle::Active;
    match os() {
        Os::Ios if active => Mode::Offer,
        Os::Android if active => Mode::Text { since_away: true },
        _ if desktop_platform() && has_change_count() => Mode::Counter,
        _ if desktop_platform() => Mode::Text { since_away: false },
        _ => Mode::Off,
    }
}

/// What a test says the system's change counter reads: headless runs have
/// none (`u64::MAX`: the system's).
static FAKE_COUNT: AtomicU64 = AtomicU64::new(u64::MAX);

/// Tests: the system clipboard's change counter from now on (`None`: the
/// system's), as Windows, macOS and iOS keep one.
#[doc(hidden)]
pub fn set_clipboard_count_for_tests(count: Option<u64>) {
    FAKE_COUNT.store(count.unwrap_or(u64::MAX), Ordering::SeqCst);
}

fn fake_count() -> Option<u64> {
    let n = FAKE_COUNT.load(Ordering::SeqCst);
    (n != u64::MAX).then_some(n)
}

fn has_change_count() -> bool {
    if fake_count().is_some() {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    return dexdrop_net::clipwatch::has_change_count();
    #[cfg(target_arch = "wasm32")]
    false
}

fn change_count() -> Option<u64> {
    if let Some(n) = fake_count() {
        return Some(n);
    }
    #[cfg(not(target_arch = "wasm32"))]
    return dexdrop_net::clipwatch::change_count();
    #[cfg(target_arch = "wasm32")]
    None
}

/// Starts watching; called once by the app (it keeps watching while the
/// window is closed). Each change of mode stops the last one's clock with
/// the effect's run.
pub fn watch() {
    let mode = computed(mode);
    effect(move || {
        let m = mode.get();
        untracked(move || start(m));
    });
}

fn start(m: Mode) {
    match m {
        Mode::Off => {}
        Mode::Counter => {
            // What the clipboard held before is not a copy to send now.
            seen(|s| s.count = change_count());
            set_interval(COUNTER_EVERY, counter_tick);
        }
        Mode::Text { since_away } => {
            compare_text(since_away);
            set_interval(READ_EVERY, || compare_text(false));
        }
        Mode::Offer => {
            offer_tick();
            set_interval(COUNTER_EVERY, offer_tick);
        }
    }
}

/// Whether a change now is DexDrop's own write.
fn own_write() -> bool {
    seen(|s| s.own_until.is_some_and(|until| now() < until))
}

/// Whether the counter moved since it was read last.
fn counter_moved() -> bool {
    let Some(n) = change_count() else {
        return false;
    };
    seen(|s| {
        let before = s.count.replace(n);
        before.is_some() && before != Some(n)
    })
}

fn counter_tick() {
    if counter_moved() && !own_write() {
        share_current();
    }
}

/// iOS: the counter moved (copied elsewhere, while DexDrop was away or
/// not): Home offers to send it when the clipboard holds something it can.
fn offer_tick() {
    let Some(n) = change_count() else {
        return;
    };
    let moved = seen(|s| {
        let before = s.count.replace(n);
        before.is_some() && before != Some(n)
    });
    if !moved || own_write() {
        return;
    }
    let images = settings().images;
    spawn(async move {
        let has = clipboard_has_string().await || (images && clipboard_has_image().await);
        if has {
            offer().set(Offer(true));
        }
    });
}

/// Linux and Android: the text compared with the last seen; a change is a
/// copy. The first look only notes it, unless what changed while DexDrop
/// was away counts (`since_away`, Android coming back to the front).
fn compare_text(since_away: bool) {
    if seen(|s| std::mem::replace(&mut s.reading, true)) {
        return;
    }
    spawn(async move {
        let text = clipboard_string().await;
        seen(|s| s.reading = false);
        // An empty clipboard is seen too: the first copy after it goes.
        let hash = ClipContent::Text(text.clone()).hash();
        let before = seen(|s| s.hash.replace(hash));
        if text.is_empty()
            || before == Some(hash)
            || (before.is_none() && !since_away)
            || own_write()
        {
            return;
        }
        share(ClipContent::Text(text));
    });
}

/// Reads what the clipboard holds and sends it.
fn share_current() {
    if seen(|s| std::mem::replace(&mut s.reading, true)) {
        return;
    }
    let images = settings().images;
    spawn(async move {
        let content = read(images).await;
        seen(|s| s.reading = false);
        if let Some(content) = content {
            seen(|s| s.hash = Some(content.hash()));
            share(content);
        }
    });
}

fn share(content: ClipContent) {
    bridge::send(Command::ShareClipboard(content));
}

/// What the clipboard holds that goes to devices: its text, else its image
/// (where the clipboard carries images); nothing for files copied in a
/// file manager.
async fn read(images: bool) -> Option<ClipContent> {
    let fake = crate::paste::fake();
    let files = match &fake {
        Some((files, _)) => files.clone(),
        None if desktop_platform() => clipboard_files().await,
        None => Vec::new(),
    };
    if !files.is_empty() {
        return None;
    }
    let text = clipboard_string().await;
    if !text.is_empty() {
        return Some(ClipContent::Text(text));
    }
    if !images || os() == Os::Android {
        return None;
    }
    let (mime, bytes) = match fake {
        Some((_, image)) => image?,
        None => {
            if !clipboard_has_image().await {
                return None;
            }
            let image = clipboard_image().await?;
            let (mime, bytes) = nsh_core::platform::clipboard::decode_data_uri(&image.url)?;
            (mime.to_owned(), bytes)
        }
    };
    Some(ClipContent::Image { mime, bytes })
}

/// iOS: Home's offer pressed: what was copied goes (iOS may ask to allow
/// the paste first).
pub fn send_offered() {
    offer().set(Offer(false));
    let images = settings().images;
    crate::ui::in_window(|| {
        spawn(async move {
            match read(images).await {
                Some(content) => {
                    seen(|s| s.hash = Some(content.hash()));
                    share(content);
                    toast(NoticeKind::Info, "Sending what you copied to your devices.");
                }
                None => toast(NoticeKind::Info, "Nothing to send on the clipboard."),
            }
        });
    });
}

/// An item copied on a device came in: on this clipboard, as it came,
/// unless it is old news (a replay) or this device cannot hold it.
pub fn arrived(item: ClipArrival) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if now_ms.saturating_sub(item.received_ms) > FRESH_MS {
            return;
        }
    }
    if seen(|s| s.applied.replace(item.item_id)) == Some(item.item_id) {
        return;
    }
    if item.content.is_image() && os() == Os::Android {
        return;
    }
    seen(|s| {
        s.hash = Some(item.content.hash());
        s.own_until = Some(now() + OWN_WRITE);
    });
    offer().set(Offer(false));
    // A link can be opened from its toast in one tap.
    let action = openable(&item.content).map(crate::state::ToastAction::OpenLink);
    let words = if item.content.is_image() {
        format!("Image copied from {}.", item.from_name)
    } else if item.content.is_link() {
        format!("Link copied from {}.", item.from_name)
    } else {
        format!("Copied from {}.", item.from_name)
    };
    crate::ui::in_window(move || {
        match item.content {
            ClipContent::Text(text) => {
                // The write happens whatever becomes of its answer (NSH).
                drop(set_clipboard(text));
            }
            ClipContent::Html { text, html } => {
                let mut item = ClipboardItem::default();
                item.text = text;
                item.html = Some(html);
                drop(set_clipboard_item(item));
            }
            image @ ClipContent::Image { .. } => {
                if !crate::paste::set_fake_image(&image)
                    && let Some(uri) = image.image_data_uri()
                {
                    set_clipboard_image(uri);
                }
            }
        }
        // Seen while the window shows; on phones the app is in front.
        if !desktop_platform() || crate::tray::window_open() {
            toast_with(NoticeKind::Info, words, action);
        }
    });
}

/// The link a copy is, if it is one that opens in another app: a web
/// address, an email address or a phone number (not `ftp:`, which
/// browsers no longer open).
fn openable(content: &ClipContent) -> Option<String> {
    let ClipContent::Text(text) = content else {
        return None;
    };
    let link = text.trim();
    let opens = content.is_link()
        && ["http://", "https://", "mailto:", "tel:"]
            .iter()
            .any(|p| link.len() > p.len() && link[..p.len()].eq_ignore_ascii_case(p));
    opens.then(|| link.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_that_open_elsewhere() {
        let text = |t: &str| ClipContent::Text(t.into());
        for (copied, link) in [
            ("https://dexdrop.dev/a", Some("https://dexdrop.dev/a")),
            ("  HTTP://example.com\n", Some("HTTP://example.com")),
            ("mailto:ana@example.com", Some("mailto:ana@example.com")),
            ("tel:+15551234", Some("tel:+15551234")),
            ("ftp://files.example.com", None),
            ("see https://dexdrop.dev", None),
            ("https://", None),
            ("Meeting at 4", None),
        ] {
            assert_eq!(openable(&text(copied)).as_deref(), link, "{copied}");
        }
        assert_eq!(
            crate::shell::link_host("https://ana@github.com:443/x?y#z"),
            "github.com:443"
        );
        assert_eq!(
            crate::shell::link_host("mailto:ana@example.com"),
            "ana@example.com"
        );
    }
}
