//! Computers: a system-wide keystroke that opens DexDrop at Send from any
//! app (docs/ARCHITECTURE.md ADR-022): ⌥⇧⌘D on a Mac, Ctrl+Alt+Shift+D on
//! Windows and Linux unless the user picks another or none in Settings ›
//! This computer (`Settings::shortcut`).

use nsh_core::prelude::*;

use crate::state::{Route, Tab, engine};

/// Whether the system gave DexDrop its keystroke: `None` while it is asked
/// (or there is none), `Some(false)` when another app holds it (Settings
/// says so).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Registered(pub Option<bool>);

pub fn registered() -> Signal<Registered> {
    global::<Registered>()
}

/// The choices Settings offers, in NSH's words, with what each is called
/// on this computer.
pub fn choices() -> [(&'static str, Option<&'static str>); 3] {
    let mac = os() == nsh_core::platform::Os::MacOs;
    [
        ("Off", None),
        (
            if mac {
                "\u{2325}\u{21e7}\u{2318}D"
            } else {
                "Ctrl+Alt+Shift+D"
            },
            Some("mod+alt+shift+d"),
        ),
        (
            if mac {
                "\u{2325}\u{21e7}\u{2318}X"
            } else {
                "Ctrl+Alt+Shift+X"
            },
            Some("mod+alt+shift+x"),
        ),
    ]
}

/// Starts following the setting; called once by the app on computers. The
/// keystroke is registered in the effect's run, so changing the setting
/// lets the old one go with it (NSH removes a shortcut with its owner).
pub fn watch() {
    if !crate::state::desktop_platform() {
        return;
    }
    let keys = computed(move || engine::settings().with(|s| s.0.shortcut.clone()));
    effect(move || {
        let Some(keys) = keys.get() else {
            untracked(|| registered().set(Registered(None)));
            return;
        };
        untracked(|| {
            registered().set(Registered(None));
            let answer = nsh_core::element::desktop::register_global_shortcut(&keys, open_send);
            spawn(async move {
                registered().set(Registered(Some(answer.await)));
            });
        });
    });
}

/// The window comes forward (opened again if it was closed), at Send.
fn open_send() {
    crate::tray::show();
    crate::state::open(Tab::Share, Route::Send);
}
