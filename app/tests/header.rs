//! iOS's navigation-bar actions (ADR-023), headless on an iPhone: History
//! shows UIKit's More button with Clear History (the page's own Clear
//! button left out), a past transfer More with Remove from History; the
//! menu's items run when the platform reports them. A Mac keeps the
//! page's Clear button and no bar items. The bar items are read from the
//! screens' configuration as the platform gets it (mount items).

#[path = "common/window.rs"]
mod window;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_core::{
    EventKind, EventPayload, MountItem, PayloadValue, ROOT_ID, desktop::MenuItem, element::Os,
    geometry::size, prelude::px,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DialogAnswer, Headless};

const WAIT: Duration = Duration::from_secs(5);

/// The bar items seen last, by key: their menu items' labels and ids.
type Bar = Arc<Mutex<Vec<(String, Vec<(String, u32)>)>>>;

fn history() -> String {
    let entries: Vec<String> = (0..2)
        .map(|i| {
            format!(
                r#"{{"transfer_id":"{i:032x}","direction":"Incoming","peer_name":"Desk {i}","peer_platform":"linux","label":"Report {i}.pdf","files":1,"bytes":1000,"outcome":"Completed","finished":{finished},"saved_to":null,"items":[{{"path":"Report {i}.pdf","size":1000,"local":null}}]}}"#,
                finished = 1_700_000_000 + i,
            )
        })
        .collect();
    format!(r#"{{"entries":[{}]}}"#, entries.join(","))
}

fn start(os: Os) -> (Headless, tempfile::TempDir, Bar) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("history.json"), history()).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Phone"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test here sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
        std::env::set_var("DEXDROP_BLE", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    let phone = os == Os::Ios;
    config.viewport = if phone {
        size(px(390.0), px(844.0))
    } else {
        size(px(900.0), px(800.0))
    };
    config.environment.window = config.viewport;
    config.environment.os = os;
    config.environment.platform = Some(if phone { "ios" } else { "macos" });
    let mut app = window::start(config).unwrap();
    let bar: Bar = Arc::default();
    let seen = bar.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ScreenConfig { config, .. } = item {
                for b in &config.right_items {
                    let Some(key) = b.key.as_deref() else {
                        continue;
                    };
                    let menu = b
                        .menu
                        .iter()
                        .flatten()
                        .filter_map(|m| match m {
                            MenuItem::Action(a) => Some((a.label.clone(), a.id)),
                            _ => None,
                        })
                        .collect();
                    let mut seen = seen.lock().unwrap();
                    seen.retain(|(k, _)| k != key);
                    seen.push((key.to_owned(), menu));
                }
            }
        }
    });
    app.wait_for("Nearby").unwrap();
    (app, dir, bar)
}

/// The id of `label` in the menu of the bar item `key`.
fn menu_item(bar: &Bar, key: &str, label: &str) -> Option<u32> {
    bar.lock()
        .unwrap()
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, menu)| menu.iter().find(|(l, _)| l == label).map(|(_, id)| *id))
}

/// The platform reports the menu item `id` chosen; the app's alert, once
/// it shows.
fn choose(app: &mut Headless, id: u32) -> Option<String> {
    app.engine().control().dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
    );
    for _ in 0..100 {
        if let Some(dialog) = app.pending_dialog() {
            return dialog.title.clone();
        }
        let _ = app.wait_for_within("id:never-shown", Duration::from_millis(50));
    }
    None
}

#[test]
fn history_has_ios_bar_actions() {
    let (mut app, _dir, bar) = start(Os::Ios);
    app.press_key("mod+2").unwrap();
    app.wait_for_within("label:/^Report 1\\.pdf, /", WAIT)
        .unwrap();
    assert!(
        app.screen().id("id:clear-history").is_err(),
        "the page's own Clear on iOS"
    );
    app.wait_until("History's More", WAIT, |_| {
        menu_item(&bar, "history-more", "Clear History").is_some()
    })
    .unwrap();
    let clear = menu_item(&bar, "history-more", "Clear History").unwrap();
    app.answer_dialogs_myself();
    assert_eq!(
        choose(&mut app, clear).as_deref(),
        Some("Clear History?"),
        "Clear asks first"
    );
    app.answer_dialog(DialogAnswer::Press("Cancel".into()))
        .unwrap();

    // A past transfer: More with Remove from History.
    app.press("label:/^Report 1\\.pdf, /").unwrap();
    app.wait_for_within("text:Received from", WAIT).unwrap();
    app.wait_until("its More", WAIT, |_| {
        menu_item(&bar, "past-more", "Remove from History").is_some()
    })
    .unwrap();
    let remove = menu_item(&bar, "past-more", "Remove from History").unwrap();
    assert_eq!(
        choose(&mut app, remove).as_deref(),
        Some("Remove Report 1.pdf from History?"),
        "Remove asks first"
    );
}

#[test]
fn a_mac_keeps_the_pages_own_clear() {
    let (mut app, _dir, bar) = start(Os::MacOs);
    app.press_key("mod+2").unwrap();
    app.wait_for_within("id:clear-history", WAIT).unwrap();
    assert!(bar.lock().unwrap().is_empty(), "bar items on a Mac");
}
