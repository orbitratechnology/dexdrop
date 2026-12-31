//! The layout the app promises, headless: Send and Receive within a
//! thumb's reach, where received files go, segmented choices.

#[path = "common/window.rs"]
mod window;

use std::time::Duration;

use nsh_core::{element::Os, geometry::size, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

fn start(env: impl FnOnce(&mut EngineConfig)) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    env(&mut config);
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    (app, dir)
}

fn as_mac(config: &mut EngineConfig) {
    config.viewport = size(px(1100.0), px(800.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::MacOs;
    config.environment.platform = Some("macos");
}

fn as_android(config: &mut EngineConfig) {
    config.viewport = size(px(360.0), px(760.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
}

/// (x, y, width, height) of the one view `selector` matches.
fn frame(app: &mut Headless, selector: &str) -> (f32, f32, f32, f32) {
    let id = app
        .screen()
        .id(selector)
        .unwrap_or_else(|e| panic!("{selector}: {e}"));
    let b = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.id == id)
        .expect("laid out")
        .bounds;
    (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
}

/// On a phone (the default 390 × 844 iPhone), Send and Receive float at
/// the bottom, side by side, big enough for a thumb, clear of the tab bar
/// that floats over the last 96 pt.
#[test]
fn send_and_receive_are_within_a_thumbs_reach() {
    let (mut app, _dir) = start(|_| {});
    let send = frame(&mut app, "id:send");
    let receive = frame(&mut app, "id:receive");
    assert_eq!(send.1, receive.1, "side by side");
    for (name, f) in [("Send", send), ("Receive", receive)] {
        assert!(f.3 >= 56.0, "{name} is {} pt tall", f.3);
        assert!(f.2 >= 120.0, "{name} is {} pt wide", f.2);
        let bottom = f.1 + f.3;
        assert!(
            bottom > 844.0 - 200.0 && bottom <= 844.0 - 96.0,
            "{name} ends at {bottom} pt: not in the thumb's zone above the tab bar"
        );
    }
}

/// In a narrow window on a computer (Windows, 600 × 800) the tabs are drawn
/// along the bottom: Send and Receive sit above them, not under them (CI's
/// Windows run clicked Receive there and got Settings).
#[test]
fn send_and_receive_clear_the_drawn_tab_bar() {
    let (mut app, _dir) = start(|c| {
        c.viewport = size(px(600.0), px(800.0));
        c.environment.window = c.viewport;
        c.environment.os = Os::Windows;
        c.environment.platform = Some("windows");
    });
    let tabs = frame(&mut app, "label:History");
    for name in ["id:send", "id:receive"] {
        let f = frame(&mut app, name);
        assert!(
            f.1 + f.3 <= tabs.1,
            "{name} ends at {} pt, under the tabs at {} pt",
            f.1 + f.3,
            tabs.1
        );
    }
    app.press("id:receive").unwrap();
    app.wait_for_within("text:Ready to receive", Duration::from_secs(5))
        .unwrap();
}

/// Settings says where received files go: the Downloads folder by default
/// on a computer; on an iPhone, where the Files app shows them.
#[test]
fn settings_shows_where_files_go() {
    let (mut app, _dir) = start(as_mac);
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:save-to", Duration::from_secs(5))
        .unwrap();
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|t| t.ends_with("Downloads")),
        "no Downloads folder in {:?}",
        app.screen().texts()
    );

    let (mut app, _dir) = start(|_| {});
    app.press_key("mod+3").unwrap();
    app.wait_for_within(
        "text:Files › On My iPhone › DexDrop",
        Duration::from_secs(5),
    )
    .unwrap();
}

/// Outside iOS (no system control there), History's All / Sent / Received
/// is NSH's toggle group: one toolbar, the choice pressed; each segment
/// has its icon before its words, both in its row.
#[test]
fn history_filter_is_a_toggle_group_outside_ios() {
    let (mut app, _dir) = start(as_android);
    app.press_key("mod+2").unwrap();
    app.wait_for_within("role:toolbar", Duration::from_secs(5))
        .unwrap();
    let sent = frame(&mut app, "label:Sent");
    let images = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.kind == nsh_core::ViewKind::Image && !n.hidden)
        .filter(|n| {
            let b = n.bounds;
            let (x, y) = (
                b.origin.x.0 + b.size.width.0 / 2.0,
                b.origin.y.0 + b.size.height.0 / 2.0,
            );
            x > sent.0 && x < sent.0 + sent.2 && y > sent.1 && y < sent.1 + sent.3
        })
        .count();
    assert_eq!(images, 1, "Sent's icon");
    app.press("label:Sent").unwrap();
    app.wait_for("label:Sent").unwrap();
}

/// The Mac's pages, right of its sidebar: their left edge and width.
fn pages(app: &mut Headless) -> (f32, f32) {
    let p = frame(app, "id:pages");
    (p.0, p.2)
}

/// Home's header is the app's icon and name, centered, and so are
/// "Nearby" and the radar looking for devices: on an iPhone and an
/// Android phone. A Mac names the app in its sidebar (its logo and name)
/// and Home has no header: the radar starts near the top of the page.
#[test]
fn home_header_and_nearby_are_centered() {
    type Setup = (&'static str, fn(&mut EngineConfig), f32);
    let setups: [Setup; 3] = [
        ("iPhone", |_| {}, 390.0),
        ("Android", as_android, 360.0),
        ("Mac", as_mac, 1100.0),
    ];
    for (name, env, width) in setups {
        let (mut app, _dir) = start(env);
        // The Mac's sidebar takes the left; the page is centered right of it.
        let page = if name == "Mac" {
            pages(&mut app)
        } else {
            (0.0, width)
        };
        let middle = page.0 + page.1 / 2.0;
        let centered: &[&str] = if name == "Mac" {
            assert!(app.screen().id("id:brand").is_err(), "Mac: Home's header");
            let brand = frame(&mut app, "id:sidebar-brand");
            assert!(brand.0 < page.0, "Mac: the logo is in the sidebar");
            let nearby = frame(&mut app, "text:Nearby");
            assert!(nearby.1 < 120.0, "Mac: Nearby starts at {} pt", nearby.1);
            &["text:Nearby", "id:radar"]
        } else {
            &["id:brand", "text:Nearby", "id:radar"]
        };
        for selector in centered.iter().copied() {
            let f = frame(&mut app, selector);
            let centre = f.0 + f.2 / 2.0;
            assert!(
                (centre - middle).abs() <= 2.0,
                "{name}: {selector} is centered at {centre} pt, the page at {middle} pt"
            );
        }
    }
}

/// With less motion asked for (CI's Android emulator turns animations off),
/// the radar keeps its rings and this device in the middle, still: no
/// sweep. With motion it turns while it looks; no waves go out of the
/// middle either way.
#[test]
fn the_radar_keeps_still_with_less_motion() {
    let (mut app, _dir) = start(|c| {
        as_android(c);
        c.environment.reduce_motion = true;
    });
    let radar = frame(&mut app, "id:radar");
    let me = frame(&mut app, "id:me");
    assert!(
        ((me.0 + me.2 / 2.0) - (radar.0 + radar.2 / 2.0)).abs() < 1.0,
        "this device is not in the middle"
    );
    assert!(app.screen().id("id:radar-motion").is_err(), "it moves");

    let (app, _dir) = start(as_android);
    assert!(
        app.screen().id("id:radar-motion").is_ok(),
        "it stands still"
    );
}

/// On Android the tabs are the system's own (Material 3's bar, which the
/// app paints in its background on the device): no tabs drawn by the app,
/// Send and Receive clear of the system bar's 64 dp; a tab opens its page.
#[test]
fn android_tabs_are_the_systems() {
    let (mut app, _dir) = start(as_android);
    assert!(
        app.screen().id("id:tab-bar").is_err(),
        "the app drew its own tab bar"
    );
    for name in ["id:send", "id:receive"] {
        let f = frame(&mut app, name);
        assert!(f.1 + f.3 <= 760.0 - 64.0, "{name} is under the tabs");
    }
    app.press_key("mod+3").unwrap();
    app.wait_for_within("id:save-to", Duration::from_secs(5))
        .unwrap();
}

/// Android's tabs are the system's bar itself, on the pages along the
/// bottom edge as NSH's guide shows, the window's width (no wrapper: since
/// NSH 0.8.1 a touch on its items is the bar's, #4056). Headless lays it
/// out without height: the system sizes it on the device.
#[test]
fn android_tab_bar_is_the_systems_at_the_bottom() {
    let (app, _dir) = start(as_android);
    let bar = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("native-tab-bar"))
        .expect("the system's tab bar")
        .bounds;
    assert_eq!(
        (bar.origin.x.0, bar.size.width.0),
        (0.0, 360.0),
        "not the window's width"
    );
    assert!(
        (bar.origin.y.0 + bar.size.height.0 - 760.0).abs() < 1.0,
        "not along the bottom edge: {bar:?}"
    );
}

/// The system's tab bar as NSH draws it: on Android in the pages'
/// background (the theme's, light and dark; no bridge of DexDrop's paints
/// it) with the app's own SVG icons, which the bar tints; on an iPhone in
/// the system's material (no background) with SF Symbols, filled while
/// selected. Read from what the app mounts: the bar's `items` and
/// `background` props.
#[test]
fn the_tab_bars_icons_and_color_are_the_platforms() {
    use nsh_core::MountItem;
    use std::sync::{Arc, Mutex};
    for (os, w, h, dark) in [
        (Os::Android, 360.0, 760.0, false),
        (Os::Android, 360.0, 760.0, true),
        (Os::Ios, 390.0, 844.0, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        for state in [dir.path().to_path_buf(), dir.path().join("state")] {
            std::fs::create_dir_all(&state).unwrap();
            std::fs::write(
                state.join("settings.json"),
                r#"{"local_network_explained":true,"device_name":"Test"}"#,
            )
            .unwrap();
        }
        // SAFETY: every test sets the same values before starting the app.
        unsafe {
            std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
            std::env::set_var("DEXDROP_KEY_STORE", "file");
        }
        let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
        config.data_dir = Some(dir.path().to_path_buf());
        config.viewport = size(px(w), px(h));
        config.environment.window = config.viewport;
        config.environment.os = os;
        config.environment.platform = Some(if os == Os::Ios { "ios" } else { "android" });
        if dark {
            config.environment.color_scheme = nsh_core::platform::ColorScheme::Dark;
        }
        let mut app = window::start(config).unwrap();
        type Props = Arc<Mutex<std::collections::HashMap<String, serde_json::Value>>>;
        let props: Props = Arc::default();
        let seen = props.clone();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::ComponentProps { props, .. } = item {
                    for (name, value) in props {
                        if let Some(value) = value
                            && matches!(&**name, "items" | "background")
                        {
                            seen.lock()
                                .unwrap()
                                .insert(name.to_string(), serde_json::to_value(value).unwrap());
                        }
                    }
                }
            }
        });
        app.wait_for("Nearby").unwrap();
        app.settle();
        let props = props.lock().unwrap().clone();
        let items = props
            .get("items")
            .unwrap_or_else(|| panic!("{os:?}: the bar's items were not mounted"));
        let tabs = items.as_array().expect("a list of tabs");
        assert_eq!(tabs.len(), 3, "{os:?}: {items}");
        let background = props.get("background").and_then(|b| b.as_str());
        if os == Os::Android {
            for tab in tabs {
                let svg = tab["svg"].as_str().unwrap_or_default();
                assert!(svg.starts_with("<svg"), "{tab}: not the app's SVG icon");
                assert!(tab.get("icon").is_none(), "{tab}: a system drawable");
            }
            // theme.json's `background`: #0a0a0c in dark; in light an
            // oklch near white (#f6f7f9).
            let color = background
                .expect("Android's bar has the pages' background")
                .to_ascii_lowercase();
            if dark {
                assert_eq!(color, "#0a0a0c", "not the dark pages' background");
            } else {
                assert!(
                    color.starts_with("#f"),
                    "not the light pages' background: {color}"
                );
            }
        } else {
            let icons: Vec<(&str, &str)> = tabs
                .iter()
                .map(|t| {
                    (
                        t["icon"].as_str().unwrap_or_default(),
                        t["selectedIcon"].as_str().unwrap_or_default(),
                    )
                })
                .collect();
            assert_eq!(
                icons,
                [
                    ("paperplane", "paperplane.fill"),
                    ("clock", "clock.fill"),
                    ("gearshape", "gearshape.fill")
                ]
            );
            assert_eq!(background, None, "iOS's bar keeps the system's material");
        }
    }
}

/// Home on a phone: "Nearby" takes its row (a word measured narrower than
/// the system font draws it showed as "Nearb"), the status is a pill as
/// wide as its words, centered, and the radar looking for devices is on
/// the page, no card under it. Past transfers are in History, not on Home.
#[test]
fn home_centers_its_status_pill_and_shows_no_card_or_recent() {
    let (mut app, _dir) = start(as_android);
    app.wait_for_within("text:/^Visible as /", Duration::from_secs(5))
        .unwrap();
    let nearby = frame(&mut app, "text:Nearby");
    assert!(nearby.2 >= 200.0, "Nearby is only {} pt wide", nearby.2);
    let pill = frame(&mut app, "id:status");
    let middle = pill.0 + pill.2 / 2.0;
    assert!(
        (middle - 180.0).abs() < 1.0,
        "the pill is not centered: {pill:?}"
    );
    assert!(pill.2 < 300.0, "the pill takes the row: {pill:?}");
    let looking = app
        .screen()
        .view_style("id:looking")
        .unwrap()
        .expect("the radar's box");
    assert!(
        looking.background_color.is_none_or(|c| c & 0xff == 0),
        "a card under the radar: {:?}",
        looking.background_color
    );
    assert!(app.screen().id("text:Recent").is_err(), "Recent on Home");
    let title = app.screen().id("text:DexDrop");
    assert!(
        title.is_ok() || app.screen().id("id:brand").is_ok(),
        "the header's name"
    );
}

/// A computer's open dialog closed without a choice, for files and for folders:
/// nothing is chosen and nothing is sent, and the next choice works.
#[test]
fn a_cancelled_open_dialog_chooses_nothing() {
    let (mut app, dir) = start(as_mac);
    app.on_open_dialog(Vec::new()).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    for (asked, pick) in [(1, "id:pick-files"), (2, "id:pick-folder")] {
        app.press(pick).unwrap();
        app.wait_until("the dialog", Duration::from_secs(5), |s| {
            s.file_requests().len() == asked
        })
        .unwrap();
        app.settle();
        assert!(
            app.screen().id("id:next").is_err(),
            "{pick} chose something"
        );
    }

    let file = dir.path().join("plan.pdf");
    std::fs::write(&file, vec![1u8; 2048]).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.wait_for("text:plan.pdf").unwrap();
}

/// A phone's picker hands over copies of picked files (NSH's `nsh-picker`
/// in the app's cache): one taken out of the selection is deleted at
/// once, not left to fill the app's storage.
#[test]
fn a_picked_copy_goes_when_taken_out_of_the_selection() {
    let (mut app, dir) = start(as_android);
    let picker = dir.path().join("cache/nsh-picker/pick1");
    std::fs::create_dir_all(&picker).unwrap();
    let copy = picker.join("clip.mp4");
    std::fs::write(&copy, vec![5u8; 64 * 1024]).unwrap();
    app.on_open_dialog(vec![copy.clone()]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("label:Remove clip.mp4", Duration::from_secs(5))
        .unwrap();
    // A video is a tile with its picture and the play mark, as photos are
    // tiles: pressing it plays it.
    assert!(
        app.screen().id("label:Play clip.mp4").is_ok(),
        "a video tile"
    );
    // The app moves the picker's copy into its staging folder.
    let staged = find(dir.path(), "clip.mp4").expect("the copy, somewhere");
    app.press("label:Remove clip.mp4").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while staged.exists() && std::time::Instant::now() < deadline {
        app.wait_for_within("id:pick-files", Duration::from_millis(100))
            .unwrap();
    }
    assert!(!staged.exists(), "the copy stayed after it was taken out");
}

/// The file named `name` under `dir`, if any.
fn find(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(found) = find(&p, name) {
                return Some(found);
            }
        } else if e.file_name() == name {
            return Some(p);
        }
    }
    None
}

/// A Mac window too narrow for History's split view (`tests/split.rs`).
fn as_mac_900(config: &mut EngineConfig) {
    as_mac(config);
    config.viewport = size(px(900.0), px(800.0));
    config.environment.window = config.viewport;
}

/// History's and Settings' titles are centered in their headers, bold
/// (as Home's), on an iPhone, an Android phone and a Mac (its window
/// narrower than the width History shows side by side at).
#[test]
fn history_and_settings_titles_are_centered() {
    type Setup = (&'static str, fn(&mut EngineConfig), f32);
    let setups: [Setup; 3] = [
        ("iPhone", |_| {}, 390.0),
        ("Android", as_android, 360.0),
        ("Mac", as_mac_900, 900.0),
    ];
    for (name, env, width) in setups {
        let (mut app, _dir) = start(env);
        // The page's middle, right of the Mac's sidebar.
        let page_middle = if name == "Mac" {
            let (x, w) = pages(&mut app);
            x + w / 2.0
        } else {
            width / 2.0
        };
        for (key, title) in [("mod+2", "History"), ("mod+3", "Settings")] {
            app.press_key(key).unwrap();
            app.wait_for_within("id:header-title", Duration::from_secs(5))
                .unwrap();
            let f = frame(&mut app, "id:header-title");
            let middle = if name == "Mac" {
                page_middle
            } else {
                width / 2.0
            };
            let centre = f.0 + f.2 / 2.0;
            assert!(
                (centre - middle).abs() <= 2.0,
                "{name}: {title} is centered at {centre} pt, not {middle} pt"
            );
        }
    }
}

/// Empty states and the first launch show the app's illustrations: an
/// empty History, no trusted devices, a computer's drop area on Send, and
/// on first launch the picture of devices finding each other.
#[test]
fn empty_states_show_illustrations() {
    let (mut app, _dir) = start(as_mac);
    app.press_key("mod+2").unwrap();
    app.wait_for_within("id:art-history", Duration::from_secs(5))
        .unwrap();
    app.press_key("mod+3").unwrap();
    app.wait_for_within("text:Trusted devices", Duration::from_secs(5))
        .unwrap();
    app.press("text:Trusted devices").unwrap();
    app.wait_for_within("id:art-trusted", Duration::from_secs(5))
        .unwrap();
    app.press_key("mod+1").unwrap();
    app.press("id:send").unwrap();
    app.wait_for_within("id:art-drop", Duration::from_secs(5))
        .unwrap();

    // First launch on a Mac: the local network explained, with its picture.
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    as_mac(&mut config);
    let mut first = window::start(config).unwrap();
    first
        .wait_for_within("id:art-devices", Duration::from_secs(10))
        .unwrap();
    assert!(first.screen().id("id:local-network-continue").is_ok());
}

/// On the desktops the window hides the system's title bar and the app
/// draws its own (Design Guides, Finishing checklist: Platforms): a narrow
/// Mac window shows the app's bar, with its name, above the pages; a phone
/// has none. (The bar's height is the platform's title bar area, which a
/// real window reports: `scripts/macos-ui-check.sh` sees it.)
#[test]
fn desktops_draw_their_own_title_bar() {
    let (mut app, _dir) = start(|config| {
        as_mac(config);
        config.viewport = size(px(600.0), px(800.0));
        config.environment.window = config.viewport;
    });
    app.wait_for_within("id:narrow-bar", Duration::from_secs(5))
        .unwrap();
    let bar = frame(&mut app, "id:narrow-bar");
    let send = frame(&mut app, "id:send");
    assert!(bar.1 + bar.3 <= send.1, "the pages start under the bar");
    drop(app);

    let (mut phone, _dir) = start(as_android);
    phone
        .wait_for_within("id:send", Duration::from_secs(5))
        .unwrap();
    assert!(
        phone.screen().id("id:narrow-bar").is_err(),
        "a phone has no window bar"
    );
}

/// History on `env` with `n` past transfers, open.
fn start_on_history(env: fn(&mut EngineConfig)) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let entries: Vec<String> = (0..3)
        .map(|i| {
            format!(
                r#"{{"transfer_id":"{i:032x}","direction":"Incoming","peer_name":"Desk","peer_platform":"linux","label":"Report {i}.pdf","files":1,"bytes":1000,"outcome":"Completed","finished":{f},"saved_to":null,"items":[{{"path":"Report {i}.pdf","size":1000,"local":null}}]}}"#,
                f = 1_700_000_000 + i,
            )
        })
        .collect();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("history.json"),
            format!(r#"{{"entries":[{}]}}"#, entries.join(",")),
        )
        .unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    env(&mut config);
    let mut app = window::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app.press_key("mod+2").unwrap();
    app.wait_for_within("id:history-list", Duration::from_secs(5))
        .unwrap();
    (app, dir)
}

/// On phones a list runs the screen's full width (`ui::bleed`): History's
/// rows are pressable edge to edge, while the page's headings keep their
/// margin. On a Mac the list stays a card inside the page's margins.
#[test]
fn lists_run_edge_to_edge_on_phones() {
    type Setup = (&'static str, fn(&mut EngineConfig), f32);
    let phones: [Setup; 2] = [("iPhone", |_| {}, 390.0), ("Android", as_android, 360.0)];
    for (name, env, width) in phones {
        let (mut app, _dir) = start_on_history(env);
        let list = frame(&mut app, "id:history-list");
        assert!(
            list.0.abs() < 0.5 && (list.2 - width).abs() < 0.5,
            "{name}: History's list spans {list:?}, not the screen's {width} pt"
        );
        let heading = frame(&mut app, "text:Earlier");
        assert!(
            (heading.0 - 16.0).abs() < 0.5,
            "{name}: the heading keeps the page's margin: {heading:?}"
        );
    }
    let (mut app, _dir) = start_on_history(as_mac);
    let list = frame(&mut app, "id:history-list");
    let heading = frame(&mut app, "text:Earlier");
    assert!(
        (list.0 - heading.0).abs() < 0.5 && list.2 < 1100.0 - 200.0,
        "a Mac keeps the card inside the page: {list:?}"
    );
}

/// Starts the app as `env` sets it up, `observer` seeing every batch from
/// the first one on (attached before the app's first page is applied).
fn start_observed(
    env: impl FnOnce(&mut EngineConfig),
    observer: impl FnMut(&str, &nsh_core::MountBatch) + Send + 'static,
) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    for state in [dir.path().to_path_buf(), dir.path().join("state")] {
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("settings.json"),
            r#"{"local_network_explained":true,"device_name":"Test"}"#,
        )
        .unwrap();
    }
    // SAFETY: every test sets the same values before starting the app.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    env(&mut config);
    let mut app = Headless::start(config).unwrap();
    app.observe(observer);
    app.wait_for("Nearby").unwrap();
    app.settle();
    (app, dir)
}

/// The Design Guides' "Scroll edges" (NSH 0.10): under the app's own
/// header, which no line parts from the page, a page's content fades out
/// over 12 pt (`ui::SCROLL_FADE`) as it scrolls up instead of being cut at
/// a hard edge; never at its foot, where the tab bar or a foot bar floats.
/// iOS and Android keep their system headers' own treatment: no fade.
/// Read from what the app mounts: each scroll view's `fadingEdgeLength`.
#[test]
fn pages_fade_out_under_the_apps_own_header() {
    use nsh_core::MountItem;
    use std::sync::{Arc, Mutex};
    for (env, fades) in [(as_mac as fn(&mut EngineConfig), true), (as_android, false)] {
        let edges: Arc<Mutex<Vec<(f32, f32)>>> = Arc::default();
        let seen = edges.clone();
        let (_app, _dir) = start_observed(env, move |_, batch| {
            for item in &batch.items {
                if let MountItem::ScrollBehavior { behavior, .. } = item {
                    let f = behavior.fading_edge;
                    seen.lock().unwrap().push((f.start.0, f.end.0));
                }
            }
        });
        let edges = edges.lock().unwrap().clone();
        assert!(
            edges.iter().all(|&(_, end)| end == 0.0),
            "a page's foot fades: {edges:?}"
        );
        if fades {
            assert!(
                edges.contains(&(12.0, 0.0)),
                "no page fades under the header: {edges:?}"
            );
        } else {
            assert!(
                edges.iter().all(|&(start, _)| start == 0.0),
                "a page fades under the system's header: {edges:?}"
            );
        }
    }
}

/// The Design Guides' "Transparency and materials" (NSH 0.10): the hint
/// files dragged over the window show is a see-through card over the page,
/// so it blurs what is behind it (a backdrop blur, 20 pt) rather than
/// letting the page show through sharp. Read from the hint's mounted style.
#[test]
fn the_drop_hint_is_frosted() {
    use nsh_core::{EventKind, EventPayload, Filter, MountItem, NodeId};
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };
    #[derive(Default)]
    struct Seen {
        hint: Option<NodeId>,
        /// Each view's backdrop filters, as last mounted.
        backdrops: HashMap<NodeId, Vec<Filter>>,
    }
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let into = seen.clone();
    let (mut app, _dir) = start_observed(as_mac, move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ViewProps { id, props }
                    if props.test_id.as_deref() == Some("drop-hint") =>
                {
                    seen.hint = Some(*id);
                }
                MountItem::ViewStyle { id, style } => {
                    let filters = style
                        .effects
                        .as_ref()
                        .map(|e| e.backdrop_filters.clone())
                        .unwrap_or_default();
                    seen.backdrops.insert(*id, filters);
                }
                _ => {}
            }
        }
    });
    let target = app.screen().id("id:drop-target").unwrap();
    app.engine().control().dispatch_event(
        target,
        EventKind::FileDragEnter,
        EventPayload::FileDrop(vec!["file:///tmp/photo.jpg".into()]),
    );
    app.wait_for_within("Drop to send", Duration::from_secs(5))
        .unwrap();
    app.settle();
    let seen = seen.lock().unwrap();
    let hint = seen.hint.expect("no hint mounted");
    let filters = seen.backdrops.get(&hint).cloned().unwrap_or_default();
    assert!(
        filters.contains(&Filter::Blur(px(20.0))),
        "the hint does not blur the page behind it: {filters:?}"
    );
}
