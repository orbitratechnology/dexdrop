//! The app's state: what the engine last reported, and what the user is
//! doing. Pages read it through these functions; only the bridge writes the
//! engine's part.

use std::path::PathBuf;

use dexdrop_core::{PeerId, api::NoticeKind, store::HistoryEntry};
use nsh_core::prelude::*;

/// The engine's view of the world, one signal per concern (NSH's Coding
/// Guides: one signal holding unrelated state wakes everything that reads
/// any of it). A transfer's progress, several times a second, wakes only
/// what reads transfers; peers, status and settings wake their readers.
/// Only the bridge writes them.
pub mod engine {
    use dexdrop_core::{
        api::{
            DeviceLink, IncomingRequest, InvitationView, PairRequest, Pairing, PeerInfo,
            RadioState, Status, TransferSnapshot, WebShare,
        },
        store::{Settings, TrustedPeer},
    };
    use nsh_core::prelude::*;

    macro_rules! concern {
        ($(#[doc = $doc:literal])* $name:ident($ty:ty), $get:ident) => {
            $(#[doc = $doc])*
            #[derive(Clone, Default, PartialEq)]
            pub struct $name(pub $ty);

            pub fn $get() -> Signal<$name> {
                global::<$name>()
            }
        };
    }

    concern!(
        /// What the engine says about itself (none until it runs).
        EngineStatus(Option<Status>), status
    );
    concern!(
        /// The user's settings, as the engine saved them.
        SettingsState(Settings),
        settings
    );
    concern!(
        /// Devices nearby and known.
        Peers(Vec<PeerInfo>), peers
    );
    concern!(
        /// Transfers, newest first.
        Transfers(Vec<TransferSnapshot>), transfers
    );
    concern!(
        /// Requests waiting for an answer.
        Requests(Vec<IncomingRequest>), requests
    );
    concern!(
        /// The invitation Receive shows.
        Invitation(Option<InvitationView>), invitation
    );
    concern!(
        /// The pairing code Receive shows, and when it expires.
        Code(Option<(String, u64)>), code
    );
    concern!(
        /// Trusted devices.
        Trusted(Vec<TrustedPeer>), trusted
    );
    concern!(
        /// Why the engine is not running (the web preview, a startup error).
        Offline(Option<String>), offline
    );
    concern!(
        /// What Bluetooth (and Wi-Fi Aware) does (none: no radio here).
        Radio(Option<RadioState>), radio
    );
    concern!(
        /// Adding one of my devices, on this device (ADR-026).
        PairingState(Pairing),
        pairing
    );
    concern!(
        /// A device asking to be one of mine.
        PairAsk(Option<PairRequest>), pair_request
    );
    concern!(
        /// How each of my devices is connected (the connected ones).
        Links(Vec<DeviceLink>), links
    );
    concern!(
        /// Sharing with a browser on the local network (ADR-029).
        WebShareState(Option<WebShare>),
        web_share
    );
}

/// This device's chosen avatar.
pub fn my_avatar() -> Option<String> {
    engine::settings().with(|engine::SettingsState(settings)| settings.avatar.clone())
}

/// The transfer history, newest first: a signal of its own, so what reads
/// it does not run again on every change of the model (a transfer's
/// progress, several times a second).
#[derive(Clone, Default, PartialEq)]
pub struct HistoryList(pub Vec<HistoryEntry>);

pub fn history() -> Signal<HistoryList> {
    global::<HistoryList>()
}

/// The past transfer shown beside History's list on a wide window (its
/// split view, ADR-023), by its hex id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PastShown(pub Option<String>);

pub fn past_shown() -> Signal<PastShown> {
    global::<PastShown>()
}

/// A section of the app (PRD 7.1): the system's tab bar on phones, the
/// sidebar on desktops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Share,
    History,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Share, Tab::History, Tab::Settings];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Share => "Share",
            Tab::History => "History",
            Tab::Settings => "Settings",
        }
    }

    fn index(self) -> usize {
        match self {
            Tab::Share => 0,
            Tab::History => 1,
            Tab::Settings => 2,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct CurrentTab(Tab);

pub fn tab() -> Tab {
    global::<CurrentTab>().get().0
}

/// The tab shown now, without subscribing.
/// Whether `route` is the page showing on `tab` and `tab` is the one
/// shown: keyboard shortcuts of a page act only then (visited tabs stay
/// mounted behind the one shown).
pub fn showing(tab: Tab, route: impl Fn(&Route) -> bool) -> bool {
    tab_untracked() == tab
        && global::<Stacks>().with_untracked(|s| s.0[tab.index()].last().is_some_and(&route))
        && engine::requests().with_untracked(|engine::Requests(requests)| requests.is_empty())
}

pub fn tab_untracked() -> Tab {
    global::<CurrentTab>().get_untracked().0
}

/// Shows `tab`. Choosing the tab already shown does what the system's tab
/// bars do (UIKit's `UITabBarController`, Material's reselection): back to
/// its root from a page above it, and at the root, scrolled to its top.
/// It rebuilds nothing else.
pub fn set_tab(tab: Tab) {
    let current = global::<CurrentTab>();
    if current.get_untracked().0 != tab {
        current.set(CurrentTab(tab));
    } else if global::<Stacks>().with_untracked(|s| s.0[tab.index()].len()) > 1 {
        truncate(tab, 1);
    } else if let Some(scroll) = ROOT_SCROLLS.with_borrow(|r| r[tab.index()]) {
        scroll.scroll_to(nsh_core::geometry::point(px(0.0), px(0.0)), true);
    }
}

thread_local! {
    /// Each tab's root page's scroll view (`pages::body`), which pressing
    /// the tab again scrolls to its top.
    static ROOT_SCROLLS: std::cell::RefCell<[Option<ElementRef>; 3]> =
        const { std::cell::RefCell::new([None; 3]) };
}

/// `scroll` is `tab`'s root page's scroll view.
pub fn set_root_scroll(tab: Tab, scroll: ElementRef) {
    ROOT_SCROLLS.with_borrow_mut(|r| r[tab.index()] = Some(scroll));
}

/// A page of a tab's navigation stack.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    /// The root of a tab.
    Root,
    /// Choosing what to send.
    Send,
    /// Choosing who to send it to.
    Devices,
    /// Send: text typed or pasted, sent as a `.txt` file (FR-037).
    Text,
    /// Showing this device to others: radar, code and QR.
    Receive,
    /// A transfer's progress; `None`: the newest outgoing one.
    Transfer(Option<dexdrop_core::protocol::TransferId>),
    /// Settings: trusted devices.
    Trusted,
    /// Settings: this device's avatar.
    Avatar,
    /// Send: apps installed on this phone (Android).
    Apps,
    /// Send: the phone's photos, videos and audio, browsed in the app
    /// (`pages::library`).
    Library(Category),
    /// A video playing, or a photo shown, in the app.
    Viewer(std::path::PathBuf),
    /// History: a past transfer, by its hex ID.
    Past(String),
}

/// What Send's media browser shows (`pages::library`; none on the web).
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Photos,
    Videos,
    Audio,
    /// Photos, videos and audio of 100 MB or more, largest first.
    Large,
}

/// Each tab's pages, root first.
#[derive(Clone, Debug, PartialEq)]
struct Stacks([Vec<Route>; 3]);

impl Default for Stacks {
    fn default() -> Self {
        Stacks([vec![Route::Root], vec![Route::Root], vec![Route::Root]])
    }
}

/// How many pages `tab` holds now (1: its root), not tracked.
pub fn depth_untracked(tab: Tab) -> usize {
    global::<Stacks>().with_untracked(|s| s.0[tab.index()].len())
}

/// The pages of `tab`, root first.
pub fn stack(tab: Tab) -> Vec<Route> {
    global::<Stacks>().with(|s| s.0[tab.index()].clone())
}

/// Pages gone back from on each tab, the nearest last: Forward (→, Alt+→,
/// Cmd+]) opens them again, as a browser's Forward does. Opening another
/// page forgets them.
#[derive(Clone, Default, PartialEq)]
struct Forward([Vec<Route>; 3]);

/// Opens `route` on top of the current tab.
pub fn push(route: Route) {
    let t = global::<CurrentTab>().get_untracked().0;
    global::<Forward>().update(|f| f.0[t.index()].clear());
    global::<Stacks>().update(|s| s.0[t.index()].push(route));
}

/// Goes back one page on the current tab.
pub fn pop() {
    let t = global::<CurrentTab>().get_untracked().0;
    let mut gone = None;
    global::<Stacks>().update(|s| {
        let stack = &mut s.0[t.index()];
        if stack.len() > 1 {
            gone = stack.pop();
        }
    });
    if let Some(route) = gone {
        global::<Forward>().update(|f| f.0[t.index()].push(route));
    }
}

/// Opens again the page the current tab last went back from; whether
/// there was one.
pub fn forward() -> bool {
    let t = global::<CurrentTab>().get_untracked().0;
    let mut next = None;
    global::<Forward>().update(|f| next = f.0[t.index()].pop());
    let Some(route) = next else {
        return false;
    };
    global::<Stacks>().update(|s| s.0[t.index()].push(route));
    true
}

/// Keeps the first `len` pages of `tab` (the system went back): the pages
/// it left can be opened again with Forward.
pub fn truncate(tab: Tab, len: usize) {
    let mut gone = Vec::new();
    global::<Stacks>().update(|s| {
        let stack = &mut s.0[tab.index()];
        let keep = len.max(1).min(stack.len());
        gone = stack.split_off(keep);
    });
    if !gone.is_empty() {
        global::<Forward>().update(|f| f.0[tab.index()].extend(gone.into_iter().rev()));
    }
}

/// Shows `route` right above the current tab's root (a flow that ends).
pub fn reset_to(route: Route) {
    let t = global::<CurrentTab>().get_untracked().0;
    global::<Forward>().update(|f| f.0[t.index()].clear());
    global::<Stacks>().update(|s| {
        let stack = &mut s.0[t.index()];
        stack.truncate(1);
        if route != Route::Root {
            stack.push(route);
        }
    });
}

/// Switches to `tab` and shows `route` on top of its root.
pub fn open(tab: Tab, route: Route) {
    global::<Forward>().update(|f| f.0[tab.index()].clear());
    global::<Stacks>().update(|s| {
        let stack = &mut s.0[tab.index()];
        stack.truncate(1);
        if route != Route::Root {
            stack.push(route);
        }
    });
    // Not `set_tab`: on the tab already shown it goes back to the root,
    // as a second tap on a tab does, which would undo the push.
    global::<CurrentTab>().set(CurrentTab(tab));
}

/// Files the user chose to send, before choosing a device.
#[derive(Clone, Default, PartialEq)]
pub struct Selection {
    pub paths: Vec<PathBuf>,
    /// `(files, folders, bytes)` once counted.
    pub summary: Option<(u64, u64, u64)>,
    /// Each path's `(is a folder, size)`, read off the engine thread.
    pub stats: std::collections::HashMap<PathBuf, (bool, u64)>,
}

pub fn selection() -> Signal<Selection> {
    global::<Selection>()
}

/// The overlay sheet open, if any.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Sheet {
    #[default]
    None,
    /// The diagnostics report.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Diagnostics(String),
}

pub fn sheet() -> Signal<Sheet> {
    global::<Sheet>()
}

/// Short-lived messages (PRD 7.5): what [`toast`] asked to show, waiting
/// for the shell's toast stack (NSH's `ToastManager` and `ToastStack`),
/// which takes them in, times them out and lays them out.
#[derive(Clone, Default, PartialEq)]
pub struct Toasts {
    pub next: u64,
    /// Asked for, not yet in the stack.
    pub items: Vec<(u64, NoticeKind, String, Option<ToastAction>)>,
}

/// A toast's one button, at its end (NSH's toast: the icon and the words,
/// then the action).
#[derive(Clone, Debug, PartialEq)]
pub enum ToastAction {
    /// Opens a link outside the app (the browser, mail, the phone): one
    /// that came on the clipboard from another device.
    OpenLink(String),
}

pub fn toasts() -> Signal<Toasts> {
    global::<Toasts>()
}

/// How many toasts the stack shows now (Escape dismisses the newest
/// first): a signal of its own, so the stack's updates do not run the
/// effect that takes new toasts in (docs/coding guides: unrelated state
/// in one signal).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct ToastsShowing(pub usize);

pub fn toasts_showing() -> Signal<ToastsShowing> {
    global::<ToastsShowing>()
}

/// Puts `text` on the clipboard and says so with `done`, or that it
/// failed where the system says it refused (NSH answers whether the
/// clipboard took it on Windows, macOS and the web; elsewhere it hands it
/// over and cannot tell).
pub fn copy(text: String, done: &'static str) {
    let written = nsh_core::prelude::set_clipboard_text(text);
    nsh_core::prelude::spawn(async move {
        match written.await {
            nsh_core::prelude::ClipboardWrite::Failed => toast(
                NoticeKind::Error,
                "Could not copy: the clipboard refused it.",
            ),
            _ => toast(NoticeKind::Success, done),
        }
    });
}

/// Shows a short message: an error 8 s, anything else 4 s (longer while
/// the pointer or a finger is on the stack; swiped away at once).
pub fn toast(kind: NoticeKind, text: impl Into<String>) {
    toast_with(kind, text, None);
}

/// [`toast`] with a button at its end; it stays 8 s, time to reach it.
pub fn toast_with(kind: NoticeKind, text: impl Into<String>, action: Option<ToastAction>) {
    let text = text.into();
    toasts().update(|t| {
        let id = t.next;
        t.next += 1;
        t.items.push((id, kind, text, action));
    });
}

/// "Received X from Y." replaces a "Receiving X from Y." still on screen.
pub fn supersedes(new: &str, old: &str) -> bool {
    new.strip_prefix("Received ")
        .is_some_and(|rest| old.strip_prefix("Receiving ") == Some(rest))
}

#[cfg(test)]
mod toast_tests {
    use super::supersedes;

    #[test]
    fn received_replaces_receiving() {
        let old = "Receiving photo.bin and 1 more from Linux PC 5JTV.";
        assert!(supersedes(
            "Received photo.bin and 1 more from Linux PC 5JTV.",
            old
        ));
        assert!(!supersedes("Received notes.txt from Linux PC 5JTV.", old));
        assert!(!supersedes("Invitation copied.", old));
    }
}

/// The devices picked before choosing files: a tap on a nearby device
/// picks it alone; a long press (Shift-, Ctrl- or Cmd-click on a computer)
/// starts choosing several (`choosing`), and taps then add or take one out.
#[derive(Clone, Default, PartialEq)]
pub struct Picked {
    pub ids: Vec<PeerId>,
    pub choosing: bool,
}

impl Picked {
    /// One device, picked alone.
    pub fn one(id: PeerId) -> Self {
        Picked {
            ids: vec![id],
            choosing: false,
        }
    }
}

pub fn picked() -> Signal<Picked> {
    global::<Picked>()
}

/// Files are being dragged over the window (desktops): Send's drop zone
/// lights up, other pages show the drop hint.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Dragging(pub bool);

pub fn dragging() -> Signal<Dragging> {
    global::<Dragging>()
}

/// A code or invitation entered before choosing files (Home's "Enter a
/// code"): Send's button sends to it once something is chosen.
#[derive(Clone, Default, PartialEq)]
pub struct PickedCode(pub Option<String>);

pub fn picked_code() -> Signal<PickedCode> {
    global::<PickedCode>()
}

/// Whether the window is wide enough for the desktop layout (PRD 7.3).
pub fn wide() -> bool {
    window().width >= if is_desktop() { px(720.0) } else { px(900.0) }
}

/// Whether History shows its list and a transfer's details side by side
/// (a split view, ADR-023): the desktop layout with room for both, as an
/// iPad's landscape window and a wide computer window have.
pub fn history_split() -> bool {
    wide() && window().width >= px(960.0)
}

/// Whether this platform uses pointer-and-keyboard conventions.
pub fn desktop_platform() -> bool {
    matches!(os().name(), "macos" | "windows" | "linux")
}

/// The user-facing name of a platform key.
pub fn platform_label(key: &str) -> &'static str {
    match key {
        "android" => "Android",
        "ios" => "iOS",
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        "web" => "Browser",
        _ => "Device",
    }
}
