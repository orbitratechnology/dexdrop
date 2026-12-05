//! The menu-bar extra (macOS), notification-area icon (Windows) or panel
//! icon (Linux), when Settings keep it (`menu_bar`): DexDrop's mark, the
//! progress of what moves beside it in macOS's menu bar; a click opens the
//! menu-bar panel at the icon (`panel`, ADR-022), or the window where the
//! system does not say where the icon is (Linux), and its menu opens the
//! window, sends or receives. With it, closing the window leaves the app
//! running there, receiving (`QuitMode::Explicit`); the icon, the menu, a
//! request that needs an answer or the system's reopen bring the window
//! back. Without it, closing the window quits, as `nsh.json` says
//! (ADR-006).

use nsh_core::{
    desktop::{QuitMode, TrayTitleRun, WindowKind, WindowPosition},
    element::desktop::{
        MenuItem, TrayClickEvent, WindowRef, displays, on_reopen, open_window, quit, set_quit_mode,
        set_tray, tray, window,
    },
    geometry::{Bounds, Points, point},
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

thread_local! {
    /// The menu-bar panel, while it is open.
    static PANEL: std::cell::RefCell<Option<WindowRef>> = const { std::cell::RefCell::new(None) };
}

/// The panel's id among the app's windows.
pub const PANEL_ID: &str = "tray-panel";

/// A press on the icon: the panel at the icon where the system says where
/// it is (macOS, Windows), else the window (Linux).
fn clicked(event: &TrayClickEvent) {
    match event.bounds {
        Some(icon) => open_panel(icon),
        None => show(),
    }
}

/// Opens the panel by the icon at `icon` (brings it forward when open).
pub fn open_panel(icon: Bounds<Points>) {
    let at = panel_position(icon);
    let opened = open_window(
        window()
            .id(PANEL_ID)
            .kind(WindowKind::Popup)
            .title("DexDrop")
            .default_size(nsh_core::geometry::size(
                px(crate::panel::WIDTH),
                px(crate::panel::HEIGHT),
            ))
            .default_position(WindowPosition::At(point(px(at.0), px(at.1))))
            .on_open_change(|change| {
                if !change.open {
                    PANEL.with(|p| *p.borrow_mut() = None);
                }
            })
            .content(crate::panel::content),
    );
    PANEL.with(|p| *p.borrow_mut() = opened);
}

/// Closes the panel, if it is open.
pub fn close_panel() {
    if let Some(panel) = PANEL.with(|p| p.borrow_mut().take()) {
        panel.close();
    }
}

/// Where the panel's top left corner goes for an icon at `icon`: centered
/// on the icon, under it when the icon is in the upper half of its display
/// (the macOS menu bar), above it otherwise (the Windows taskbar), 6 pt
/// away, and kept on the display's usable area.
pub fn panel_position(icon: Bounds<Points>) -> (f32, f32) {
    let (w, h) = (crate::panel::WIDTH, crate::panel::HEIGHT);
    let (ix, iy, iw, ih) = (
        icon.origin.x.0,
        icon.origin.y.0,
        icon.size.width.0,
        icon.size.height.0,
    );
    let (cx, cy) = (ix + iw / 2.0, iy + ih / 2.0);
    let inside = |b: &Bounds<Points>| {
        cx >= b.origin.x.0
            && cx <= b.origin.x.0 + b.size.width.0
            && cy >= b.origin.y.0
            && cy <= b.origin.y.0 + b.size.height.0
    };
    let screens = displays();
    let display = screens
        .iter()
        .find(|d| inside(&d.bounds))
        .or_else(|| screens.iter().find(|d| d.primary))
        .or(screens.first());
    let (area, upper) = match display {
        Some(d) => (
            d.visible_bounds,
            cy < d.bounds.origin.y.0 + d.bounds.size.height.0 / 2.0,
        ),
        None => (icon, true),
    };
    let (ax, ay, aw, ah) = (
        area.origin.x.0,
        area.origin.y.0,
        area.size.width.0,
        area.size.height.0,
    );
    const GAP: f32 = 6.0;
    let x = (cx - w / 2.0).clamp(ax + GAP, (ax + aw - w - GAP).max(ax + GAP));
    let y = if upper { iy + ih + GAP } else { iy - h - GAP };
    let y = y.clamp(ay + GAP, (ay + ah - h - GAP).max(ay + GAP));
    (x.round(), y.round())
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
                .on_click(clicked)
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
