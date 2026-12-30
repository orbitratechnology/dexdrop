//! DexDrop: fast, private, local file transfer between your devices.
//!
//! A Rust-only Native Shell app (no QuickJS). `nsh.json` names [`App`] as
//! the root; `nsh run` / `nsh package` build it for each platform, and
//! `cargo run -p dexdrop-app` starts it on this machine's desktop backend.
//!
//! The UI never owns sockets or files: it sends commands to the transfer
//! engine (`dexdrop-net`) and renders the events it sends back.

#[cfg(target_os = "android")]
mod android;
mod bridge;
mod clipboard;
pub use clipboard::set_clipboard_count_for_tests;
#[cfg(not(target_arch = "wasm32"))]
pub use pages::webshare::set_web_page_for_tests;
mod device;
#[cfg(target_arch = "wasm32")]
mod entropy;
mod errors;
mod files;
mod hotkey;
mod pages;
mod panel;
mod paste;
mod radios;
mod shell;
mod sounds;
mod state;
mod tray;
mod ui;
pub mod web;
pub mod web_local;

#[doc(hidden)]
pub use paste::{clipboard_image_for_tests, set_clipboard_for_tests};

use nsh_base::theme;
use nsh_core::{element::desktop::window as app_window, prelude::*};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("dexdrop/native")]
fn native(registry: &mut Registry) {
    // The app's icons (assets/), shipped with it.
    registry.assets(assets!());
    registry.register::<App>();
}

/// For `cargo run` on a computer: the app's assets laid out as packages
/// ship them (`@dexdrop-app/icons/…`), copied from the sources, for the
/// runner's asset folder. `nsh run` and `nsh package` do this themselves.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub fn dev_assets() -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("dexdrop-dev-assets");
    for file in assets!() {
        // The source file is known only where the app was built.
        let Some(source) = file.source else {
            continue;
        };
        let to = dir.join(file.path());
        std::fs::create_dir_all(to.parent()?).ok()?;
        std::fs::copy(source, &to).ok()?;
    }
    Some(dir)
}

/// The main window's width at first launch. On Linux a quarter point more:
/// NSH's GTK backend (0.9.0, the same in 0.10.0) skips laying the root out
/// at a window's size when it believes the core already did
/// (`core_laid_out_at_content_size`, a whole-point default size); when the window's first allocation is
/// exactly that size (Wayland with DexDrop's hidden title bar; X11 with the
/// system's), nothing corrects it and the root stays at the runner's
/// phone-sized viewport (390 x 844: Send and Receive below the window's
/// edge). A size GTK must round takes the backend's explicit resize.
/// Remove once NSH lays the root out at the size it opens with.
const MAIN_WIDTH: f32 = if cfg!(target_os = "linux") {
    1040.25
} else {
    1040.0
};

/// The main window's attributes: its title, the least size its layouts
/// fit, and on the desktops no system title bar: the app draws its own
/// (`ui::window_bar`), the system's window controls staying where they are.
fn window_attributes() -> nsh_core::desktop::WindowAttributes {
    use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
    let mut attributes = WindowAttributes::default();
    // On the web the root window titles the browser's tab and its history:
    // the page's own descriptive title, not the app's name alone.
    attributes.title = Some(if os() == nsh_core::platform::Os::Web {
        web::TITLE.to_owned()
    } else {
        "DexDrop".to_owned()
    });
    attributes.min_size = Some(Some(nsh_core::geometry::size(px(360.0), px(560.0))));
    if ui::own_title_bar() {
        let mut bar = TitleBarOptions::default();
        bar.style = TitleBarStyle::Hidden;
        attributes.title_bar = Some(bar);
    }
    attributes
}

/// The app's root: on computers the window it declares (closing it quits,
/// `nsh.json` `application.quitMode`); on phones and the web `window()`
/// shows the same content in the app's one surface.
#[component]
pub fn App() -> impl IntoElement {
    // The theme of nsh.json, applied by the app itself so every runner
    // (`cargo run`, embedding hosts, tests) draws the same tokens.
    match nsh_base::tokens_of(Some(include_str!("../theme.json"))) {
        Ok(tokens) => set_tokens(tokens),
        Err(err) => log::warn!("theme: {err}"),
    }
    // In a browser, the page that sends to a device (`web`): a browser
    // finds no devices and runs no engine.
    let browser = os() == nsh_core::platform::Os::Web;
    if !browser {
        bridge::start();
        // The menu-bar extra, when Settings keep it: it outlives the window.
        tray::watch();
        // The system-wide keystroke to Send (ADR-022).
        hotkey::watch();
        // Universal Clipboard (ADR-024): copies go to trusted devices.
        clipboard::watch();
        // The app's, not the window's: they keep working while the window
        // is closed and the menu-bar extra keeps the app running, and start
        // once, not again each time the window opens.
        shell::application_menu();
        shell::quit_guard();
        device::watch();
        pages::send::take_opened_files();
        pages::send::take_second_launches();
        pages::send::take_launch_arguments();
    }
    // Its size at first launch (the packaged runners' own default is a
    // phone's on Linux), then where the user left it.
    app_window()
        .id("main")
        .default_size(nsh_core::geometry::size(px(MAIN_WIDTH), px(720.0)))
        .restore_bounds(true)
        .attributes(window_attributes())
        // Closed with the menu-bar extra on, the app stays; the icon opens
        // it again (`tray`). Phones and the web never close it.
        .open(tray::window_open)
        .on_open_change(|change| tray::set_window_open(change.open))
        .content(move || {
            tray::remember(nsh_core::element::desktop::current_window());
            view()
                .flex_1()
                .bg(move || theme().background)
                .text_color(move || theme().foreground)
                .child(if browser {
                    view()
                        .flex_1()
                        .child(web::page())
                        .child(shell::toast_stack())
                        .into_element()
                } else {
                    shell::shell().into_element()
                })
        })
}
