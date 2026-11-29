//! The menu-bar extra (macOS), notification-area icon (Windows) or panel
//! icon (Linux), when Settings keep it (`menu_bar`): DexDrop's mark, the
//! progress of what moves beside it in macOS's menu bar, and a menu to open
//! the window, send or receive. With it, closing the window leaves the app
//! running there, receiving (`QuitMode::Explicit`); the icon, the menu, a
//! request that needs an answer or the system's reopen bring the window
//! back. Without it, closing the window quits, as `nsh.json` says
//! (ADR-006).

use nsh_core::{
    desktop::{QuitMode, TrayTitleRun},
    element::desktop::{MenuItem, on_reopen, quit, set_quit_mode, set_tray, tray},
    prelude::*,
};

use crate::{
    device,
    state::{Route, Tab, engine},
};

/// Whether the main window is open.
#[derive(Clone, Copy, PartialEq)]
struct WindowOpen(bool);

impl Default for WindowOpen {
    fn default() -> Self {
        WindowOpen(true)
    }
}

/// Whether the main window is open (the root's `window().open(..)`).
pub fn window_open() -> bool {
    global::<WindowOpen>().get().0
}

/// The main window closed (or opened) by the user or the system.
pub fn set_window_open(open: bool) {
    global::<WindowOpen>().set(WindowOpen(open));
}

thread_local! {
    /// The main window, while it is open: its content keeps it here.
    static MAIN: std::cell::RefCell<Option<nsh_core::element::desktop::WindowRef>> =
        const { std::cell::RefCell::new(None) };
}

/// The main window's content keeps its window here, to bring it forward.
pub fn remember(window: nsh_core::element::desktop::WindowRef) {
    MAIN.with(|m| *m.borrow_mut() = Some(window));
    cleanup(|| MAIN.with(|m| *m.borrow_mut() = None));
}

/// Opens the main window, or brings it forward.
pub fn show() {
    set_window_open(true);
    MAIN.with(|m| {
        if let Some(window) = m.borrow().as_ref() {
            window.focus();
        }
    });
}

/// What the icon says: a short title for the menu bar (the progress, while
/// something moves) and its tooltip.
pub fn label(transfers: &[dexdrop_core::api::TransferSnapshot]) -> (String, String) {
    match device::service_status(transfers) {
        Some(status) => (
            status.percent.map(|p| format!("{p}%")).unwrap_or_default(),
            format!("{}: {}", status.title, status.text),
        ),
        None => (String::new(), "DexDrop".to_owned()),
    }
}

/// Keeps the icon as Settings say, on the desktops. Call it once, from the
/// app's root (it outlives the window).
pub fn watch() {
    if !crate::state::desktop_platform() {
        return;
    }
    let on = computed(|| engine::settings().with(|engine::SettingsState(s)| s.menu_bar));
    let shown =
        computed(|| engine::transfers().with(|engine::Transfers(transfers)| label(transfers)));
    effect(move || {
        if !on.get() {
            set_quit_mode(QuitMode::LastWindowClosed);
            set_tray(None);
            return;
        }
        set_quit_mode(QuitMode::Explicit);
        let (title, tooltip) = shown.get();
        let title = if title.is_empty() {
            Vec::new()
        } else {
            vec![TrayTitleRun::new(title)]
        };
        set_tray(
            tray()
                .icon(asset!("icons/paperplane.svg"))
                .tooltip(tooltip)
                .title(title)
                .on_click(|_| show())
                .menu([
                    MenuItem::new("Open DexDrop").on_select(show),
                    MenuItem::separator(),
                    MenuItem::new("Send Files…").on_select(|| {
                        show();
                        crate::state::open(Tab::Share, Route::Send);
                        crate::pages::send::choose(nsh_core::file_dialog::OpenDialog::files());
                    }),
                    MenuItem::new("Receive").on_select(|| {
                        show();
                        crate::state::open(Tab::Share, Route::Receive);
                    }),
                    MenuItem::separator(),
                    MenuItem::new("Quit DexDrop").on_select(quit),
                ]),
        );
    });
    // A request needs an answer in the window.
    effect(move || {
        let asking = engine::requests().with(|engine::Requests(r)| !r.is_empty());
        if asking && !window_open() {
            set_window_open(true);
        }
    });
    // The Dock icon, Finder, or a later launch.
    on_reopen(show);
}

#[cfg(test)]
mod tests {
    use dexdrop_core::api::{TransferSnapshot, TransferState};

    use super::label;

    #[test]
    fn the_icon_says_what_moves() {
        assert_eq!(label(&[]), (String::new(), "DexDrop".to_owned()));
        let t = TransferSnapshot {
            state: TransferState::Transferring,
            direction: dexdrop_core::store::Direction::Outgoing,
            label: "Talk.pdf".into(),
            peer_name: "Desk".into(),
            bytes_done: 1 << 20,
            total_bytes: 4 << 20,
            ..Default::default()
        };
        let (title, tooltip) = label(std::slice::from_ref(&t));
        assert_eq!(title, "25%");
        assert_eq!(
            tooltip,
            "Sending Talk.pdf to Desk: 25% · 1.05 MB of 4.19 MB"
        );
    }
}
