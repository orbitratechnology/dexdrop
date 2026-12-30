//! A computer's presence beyond the window (ADR-022), headless on a Mac:
//! opening at login (a fake of the system's login item, NSH's
//! `LoginItemBackend`), the global shortcut to Send (registered, pressed,
//! changed and refused, as the desktop commands and events a platform
//! would get), and quitting while a transfer runs, the system's logout or
//! shutdown included (`QuitRequestOptions::system`).

#[path = "common/window.rs"]
mod window;

use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use dexdrop_core::identity::PeerId;
use dexdrop_net::ble::{self, Radio};
use nsh_core::{
    Command, EventKind, EventPayload, PayloadValue, ROOT_ID,
    desktop::{DesktopCommand, LoginItemBackend, LoginItemStatus},
    element::Os,
    geometry::size,
    prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DialogAnswer, Headless};

const WAIT: Duration = Duration::from_secs(5);

/// The system's login item: on or off, refusing changes while `refuse`.
#[derive(Default)]
struct LoginItem {
    on: Mutex<bool>,
    refuse: Mutex<bool>,
    calls: Mutex<Vec<bool>>,
}

impl LoginItemBackend for LoginItem {
    fn status(&self) -> io::Result<LoginItemStatus> {
        Ok(if *self.on.lock().unwrap() {
            LoginItemStatus::Enabled
        } else {
            LoginItemStatus::Disabled
        })
    }

    fn set(&self, enabled: bool) -> io::Result<LoginItemStatus> {
        self.calls.lock().unwrap().push(enabled);
        if *self.refuse.lock().unwrap() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not allowed",
            ));
        }
        *self.on.lock().unwrap() = enabled;
        self.status()
    }
}

fn start_with(login: Option<Arc<LoginItem>>, settings: &str) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            format!(r#"{{"local_network_explained":true,"device_name":"Desk"{settings}}}"#),
        )
        .unwrap();
    }
    // SAFETY: every test here sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "loopback");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
    if let Some(login) = login {
        config.login_item = Some(login);
    }
    let mut app = window::start(config).unwrap();
    app.wait_for_within("Nearby", Duration::from_secs(10))
        .unwrap();
    (app, dir)
}

fn desktop_commands(app: &Headless) -> Vec<DesktopCommand> {
    app.screen()
        .commands()
        .iter()
        .filter_map(|(_, c)| match c {
            Command::Desktop(d) => Some(d.as_ref().clone()),
            _ => None,
        })
        .collect()
}

/// The id and keystroke of the global shortcut registered last.
fn shortcut(app: &Headless) -> Option<(u32, String)> {
    desktop_commands(app)
        .into_iter()
        .rev()
        .find_map(|c| match c {
            DesktopCommand::RegisterGlobalShortcut { id, shortcut } => {
                Some((id, format!("{shortcut:?}")))
            }
            _ => None,
        })
}

/// Waits for Settings' "Open at login" switch to be `on`.
fn login_switch(app: &mut Headless, on: bool) {
    app.wait_until("the switch", WAIT, |s| {
        s.accessibility_state("label:Open at login")
            .is_ok_and(|a| a.checked.map(|c| c == nsh_core::Checked::True) == Some(on))
    })
    .unwrap();
}

fn menu_event(app: &mut Headless, entries: Vec<(&'static str, PayloadValue)>) {
    app.engine()
        .control()
        .dispatch_event(ROOT_ID, EventKind::Menu, EventPayload::Map(entries));
    let _ = app.wait_for_within("id:never-shown", Duration::from_millis(200));
}

/// Settings' "Open at login" reads the system's login item and changes it;
/// a refusal puts the switch back and says why.
#[test]
fn open_at_login_follows_the_system() {
    let login = Arc::new(LoginItem::default());
    *login.on.lock().unwrap() = true;
    let (mut app, _dir) = start_with(Some(login.clone()), "");
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:open-at-login", WAIT).unwrap();
    login_switch(&mut app, true);

    app.press("label:Open at login").unwrap();
    login_switch(&mut app, false);
    // The switch moves at once and the login item changes after, off the
    // UI thread: CI's runner once looked before it had (run 49007167326).
    let asked = |login: &LoginItem| !login.calls.lock().unwrap().is_empty();
    for _ in 0..100 {
        if asked(&login) {
            break;
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    assert!(!*login.on.lock().unwrap());
    assert_eq!(login.calls.lock().unwrap().as_slice(), [false]);

    *login.refuse.lock().unwrap() = true;
    app.press("label:Open at login").unwrap();
    app.wait_for_within("text:/^DexDrop could not change its login item/", WAIT)
        .unwrap();
    login_switch(&mut app, false);
}

/// The global shortcut: ⌥⇧⌘D unless changed; a press shows the window at
/// Send, even after it was closed; Off lets it go; another keystroke that
/// another app holds is said in Settings.
#[test]
fn the_global_shortcut_opens_send() {
    let (mut app, _dir) = start_with(None, r#","menu_bar":true"#);
    app.wait_until("the shortcut", WAIT, |_| true).unwrap();
    let (id, keys) = shortcut(&app).expect("a global shortcut");
    for part in ["d", "alt", "shift"] {
        assert!(keys.to_lowercase().contains(part), "{part} in {keys}");
    }
    menu_event(
        &mut app,
        vec![
            ("id", PayloadValue::Number(id as f64)),
            ("registered", PayloadValue::Bool(true)),
        ],
    );

    // From another app, with the window closed (DexDrop in the menu bar).
    app.press_window_close("main").unwrap();
    assert!(!app.window_ids().unwrap().iter().any(|w| w == "main"));
    menu_event(&mut app, vec![("id", PayloadValue::Number(id as f64))]);
    app.wait_for_within("id:pick-files", WAIT).unwrap();
    assert!(app.window_ids().unwrap().iter().any(|w| w == "main"));

    // Off: it is let go, and none is registered again.
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:shortcut", WAIT).unwrap();
    let before = desktop_commands(&app).len();
    app.press("label:Off").unwrap();
    app.wait_until("let go", WAIT, |s| {
        s.commands().iter().any(|(_, c)| {
            matches!(c, Command::Desktop(d)
                if matches!(d.as_ref(), DesktopCommand::UnregisterGlobalShortcut(u) if *u == id))
        })
    })
    .unwrap();
    let after: Vec<_> = desktop_commands(&app).into_iter().skip(before).collect();
    assert!(
        !after
            .iter()
            .any(|c| matches!(c, DesktopCommand::RegisterGlobalShortcut { .. })),
        "registered again after Off: {after:?}"
    );

    // Another keystroke, which another app holds: Settings says so.
    app.press("label:\u{2325}\u{21e7}\u{2318}X").unwrap();
    app.wait_until("registered again", WAIT, |s| {
        s.commands().iter().any(|(_, c)| {
            matches!(c, Command::Desktop(d)
                if matches!(d.as_ref(), DesktopCommand::RegisterGlobalShortcut { id: n, .. } if *n != id))
        })
    })
    .unwrap();
    let (id, keys) = shortcut(&app).unwrap();
    assert!(keys.to_lowercase().contains('x'), "{keys}");
    menu_event(
        &mut app,
        vec![
            ("id", PayloadValue::Number(id as f64)),
            ("registered", PayloadValue::Bool(false)),
        ],
    );
    app.wait_for_within("text:In use by another app: choose another", WAIT)
        .unwrap();
}

/// A device in Bluetooth range that never answers: a send to it keeps
/// connecting.
fn silent_device() -> ble::Loopback {
    let radio = ble::Loopback::default();
    radio
        .start(&ble::Card {
            peer_id: PeerId([7; 32]),
            name: "Pixel".into(),
            platform: "android".into(),
            avatar: None,
        })
        .unwrap();
    radio
}

/// Quitting (Cmd+Q, or the computer logging out or shutting down) while a
/// transfer runs asks first; Cancel cancels the request (a logout too) and
/// the app stays; Quit quits. The app asks for the system's requests.
#[test]
fn quitting_while_sending_asks_and_cancel_cancels() {
    let _pixel = silent_device();
    let (mut app, dir) = start_with(None, "");
    assert!(
        desktop_commands(&app).iter().any(|c| matches!(c,
            DesktopCommand::SetQuitRequestOptions(o) if o.system)),
        "the system's quit requests are the app's to answer"
    );
    // A file chosen (pasted), then sent to Pixel, which never answers.
    let file = dir.path().join("plan.pdf");
    std::fs::write(&file, vec![9u8; 4096]).unwrap();
    dexdrop_app::set_clipboard_for_tests(Some((vec![format!("file://{}", file.display())], None)));
    app.press_key("mod+v").unwrap();
    app.wait_for_within("label:Remove plan.pdf", WAIT).unwrap();
    dexdrop_app::set_clipboard_for_tests(None);
    app.press_key("mod+1").unwrap();
    app.press_key("escape").ok();
    app.wait_for_within("label:/^Send to Pixel/", Duration::from_secs(10))
        .unwrap();
    app.press("label:/^Send to Pixel/").unwrap();

    // Running: quitting asks (with nothing running it quits at once).
    app.answer_dialogs_myself();
    app.quit_request().unwrap();
    let dialog = app.pending_dialog().expect("an alert").clone();
    assert_eq!(dialog.title.as_deref(), Some("Quit DexDrop?"));
    app.answer_dialog(DialogAnswer::Press("Cancel".into()))
        .unwrap();
    app.wait_until("the request cancelled", WAIT, |s| {
        s.commands().iter().any(|(_, c)| {
            matches!(c, Command::Desktop(d)
                if matches!(d.as_ref(), DesktopCommand::CancelQuitRequest))
        })
    })
    .unwrap();
    assert!(!app.quit(), "the app stays after Cancel");

    app.quit_request().unwrap();
    app.pending_dialog().expect("asked again");
    app.answer_dialog(DialogAnswer::Press("Quit".into()))
        .unwrap();
    assert!(app.quit(), "Quit quits");
}
