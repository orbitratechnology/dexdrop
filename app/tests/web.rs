//! DexDrop in a browser (FR-083), headless: the web build's page, shown
//! where the app runs on the web, with a link of the test's own in place
//! of Iroh (the real one is tested against the engine in
//! crates/dexdrop-web/tests/browser.rs). The invitation is pasted, files
//! chosen, and the page shows the number to compare, the progress and how
//! it ended.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use dexdrop_app::web::{Link, Receiving, Sending, Update, use_link};
use dexdrop_core::{
    PeerId,
    invitation::{Invitation, RemoteHint},
    protocol::RejectReason,
};
use dexdrop_web::{InFile, OutFile, Received, Sent};
use nsh_core::{element::Os, geometry::size, image::ImageData, picker::PickedFile, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

#[path = "common/shot.rs"]
mod shot;

#[path = "common/shared.rs"]
mod shared;

/// What the page asked the link to send, by device.
#[derive(Clone, Debug)]
struct Asked {
    device: String,
    browser: String,
    files: Vec<(String, usize)>,
}

/// The test's link. What happens depends on the device's name, so tests
/// running at once share it: "Desk" accepts, "Busy" declines and "Slow"
/// never answers.
#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<Asked>>,
    /// Files saved, by name.
    saved: Mutex<Vec<String>>,
}

fn in_file(path: &str, len: usize) -> InFile {
    InFile {
        name: path.rsplit('/').next().unwrap().to_owned(),
        path: path.to_owned(),
        data: vec![1; len],
        mtime: None,
    }
}

impl Link for Fake {
    fn send(
        &self,
        _key: [u8; 32],
        invitation: Invitation,
        name: String,
        files: Vec<OutFile>,
        update: Rc<dyn Fn(Update)>,
    ) -> Sending {
        self.asked.lock().unwrap().push(Asked {
            device: invitation.name.clone(),
            browser: name,
            files: files
                .iter()
                .map(|f| (f.name.clone(), f.bytes().len()))
                .collect(),
        });
        let total: u64 = files.iter().map(|f| f.bytes().len() as u64).sum();
        Box::pin(async move {
            update(Update::Connected {
                sas: "482913".into(),
            });
            match invitation.name.as_str() {
                "Busy" => Ok(Sent::Declined(RejectReason::Declined)),
                "Slow" => std::future::pending().await,
                // Half sent, then sending on: the progress ring stays.
                "Steady" => {
                    update(Update::Sent(total / 2));
                    std::future::pending().await
                }
                _ => {
                    update(Update::Sent(total / 2));
                    update(Update::Sent(total));
                    Ok(Sent::Completed {
                        files: files.len() as u64,
                        failed: 0,
                    })
                }
            }
        })
    }

    /// Receiving: "Laptop" sends two files, "Huge" offers too much.
    fn receive(
        &self,
        _key: [u8; 32],
        invitation: Invitation,
        _name: String,
        update: Rc<dyn Fn(Update)>,
    ) -> Receiving {
        Box::pin(async move {
            update(Update::Connected {
                sas: "731406".into(),
            });
            match invitation.name.as_str() {
                "Huge" => Ok(Received::TooLarge {
                    total_bytes: 5 << 30,
                }),
                _ => {
                    update(Update::Offered {
                        files: 2,
                        total_bytes: 1_300_000,
                    });
                    update(Update::Got(1_300_000));
                    Ok(Received::Completed {
                        files: vec![
                            in_file("Trip/map.png", 1_200_000),
                            in_file("Trip/notes.txt", 100_000),
                        ],
                        failed: 0,
                    })
                }
            }
        })
    }

    fn save(&self, file: &InFile) {
        self.saved.lock().unwrap().push(file.name.clone());
    }
}

fn fake() -> Arc<Fake> {
    static FAKE: std::sync::OnceLock<Arc<Fake>> = std::sync::OnceLock::new();
    FAKE.get_or_init(|| {
        let fake = Arc::new(Fake::default());
        use_link(fake.clone());
        fake
    })
    .clone()
}

fn asked(device: &str) -> Vec<Asked> {
    fake()
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|a| a.device == device)
        .cloned()
        .collect()
}

/// An invitation from `device`, reachable through a relay or not.
fn invitation(device: &str, relay: bool) -> String {
    invitation_with(device, relay, false)
}

/// An invitation from `device` to send to a browser.
fn invitation_to_receive(device: &str) -> String {
    invitation_with(device, true, true)
}

fn invitation_with(device: &str, relay: bool, for_browser: bool) -> String {
    let key = [9u8; 32];
    Invitation {
        peer_id: PeerId::from_ed25519_key(&key),
        name: device.into(),
        addrs: vec!["192.168.1.20:5000".parse().unwrap()],
        token: [3; 16],
        expires: 4_000_000_000,
        remote: Some(RemoteHint {
            key,
            relay: relay.then(|| "https://relay.example/".into()),
        }),
        direct: None,
        for_browser,
    }
    .encode()
}

fn start(w: f32, h: f32) -> (Headless, tempfile::TempDir) {
    let (app, dir, _) = start_shot(w, h);
    (app, dir)
}

fn start_shot(w: f32, h: f32) -> (Headless, tempfile::TempDir, shot::Camera) {
    fake();
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(w), px(h));
    config.environment.window = config.viewport;
    config.environment.os = Os::Web;
    config.environment.platform = Some("web");
    let mut app = Headless::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("Send and receive").unwrap();
    (app, dir, camera)
}

fn picked(name: &str, len: usize) -> PickedFile {
    let mut file = PickedFile::new(
        name,
        "application/octet-stream",
        ImageData::from(vec![7u8; len]),
    );
    file.len = len as u64;
    file
}

const WAIT: Duration = Duration::from_secs(5);

/// Where the pictures go: `DEXDROP_SHOTS`, else `target/shots/web`.
fn shots() -> std::path::PathBuf {
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/web")
        });
    std::fs::create_dir_all(&out).unwrap();
    out
}

/// Send first: the files, then the device's invitation, which sends them
/// at once (Send was the tap). The page names the device, sends as this
/// browser, and says what arrived; the spent invitation and the files are
/// cleared for the next sending.
#[test]
fn a_browser_sends_chosen_files_with_a_pasted_invitation() {
    let (mut app, _dir, camera) = start_shot(1100.0, 800.0);
    let out = shots();
    camera.shoot(&mut app, &out, "desktop-empty");
    // Nothing chosen: Send asks what to send.
    app.press("id:web-send").unwrap();
    app.wait_for_within("id:web-choose", WAIT).unwrap();
    camera.shoot(&mut app, &out, "desktop-add");
    app.on_pick(|_| vec![picked("notes.txt", 70_000), picked("photo.jpg", 1_200_000)]);
    app.press("id:web-choose").unwrap();
    app.wait_for_within("photo.jpg", WAIT).unwrap();
    assert!(app.shows("notes.txt"));
    // No device yet: its invitation comes next.
    app.wait_for_within("id:web-invitation", WAIT).unwrap();
    camera.shoot(&mut app, &out, "desktop-invitation");
    app.set_clipboard(Some(invitation("Desk", true)));
    app.press("id:web-paste").unwrap();
    app.wait_for_within("Sent 2 files to Desk", WAIT).unwrap();
    camera.shoot(&mut app, &out, "desktop-done");
    let asked = asked("Desk");
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].files,
        vec![
            ("notes.txt".to_owned(), 70_000),
            ("photo.jpg".to_owned(), 1_200_000)
        ]
    );
    // Outside a browser there is no user agent to name it by.
    assert_eq!(asked[0].browser, "Web browser");

    app.press("id:web-again").unwrap();
    app.wait_for_within("id:web-receive", WAIT).unwrap();
    assert!(app.shows("Send and receive"));
    assert!(!app.shows("photo.jpg"));
}

/// The page's picture is one shared pair from step to step (docs/animation,
/// "Shared elements"): sending, Home's radar gives way to the progress
/// ring in place, the ring starting where the radar was.
#[test]
fn the_radar_gives_way_to_the_progress_ring_in_place() {
    let (mut app, _dir) = start(390.0, 760.0);
    let moves = shared::Moves::watch(&mut app);
    app.press("id:web-send").unwrap();
    app.on_pick(|_| vec![picked("a.bin", 10_000)]);
    app.press("id:web-choose").unwrap();
    app.wait_for_within("a.bin", WAIT).unwrap();
    app.wait_for_within("id:web-invitation", WAIT).unwrap();
    app.set_clipboard(Some(invitation("Steady", true)));
    app.press("id:web-paste").unwrap();
    app.wait_for_within("id:web-hero-sending", WAIT).unwrap();
    app.settle();
    assert!(
        moves.moved("web-hero-sending"),
        "the ring did not take the radar's place"
    );

    app.press("id:web-cancel").unwrap();
    app.wait_for_within("id:web-send", WAIT).unwrap();
}

/// The device first (its invitation pasted from Receive's sheet), then
/// the files; Send sends. While the device asks its user, the page shows
/// the number to compare, and Cancel goes back with the device and the
/// files kept.
#[test]
fn the_page_shows_the_number_to_compare_and_can_cancel() {
    let (mut app, _dir, camera) = start_shot(390.0, 760.0);
    let out = shots();
    app.press("id:web-receive").unwrap();
    app.type_text(
        "id:web-invitation",
        &format!("{}\n", invitation("Slow", true)),
    )
    .unwrap();
    app.wait_for_within("To Slow", WAIT).unwrap();
    app.wait_until("the sheet to go", WAIT, |s| {
        !s.matches("id:web-invitation").unwrap_or(true)
    })
    .unwrap();
    assert!(app.shows("Encrypted end to end"));
    app.press("id:web-send").unwrap();
    app.on_pick(|_| vec![picked("a.bin", 10)]);
    app.press("id:web-choose").unwrap();
    app.wait_for_within("a.bin", WAIT).unwrap();
    camera.shoot(&mut app, &out, "phone-ready");
    app.press("id:web-send").unwrap();
    app.wait_for_within("482913", WAIT).unwrap();
    camera.shoot(&mut app, &out, "phone-waiting");
    assert!(app.shows("Waiting for Slow to accept…"));
    assert!(app.shows("Check that Slow shows this number"));

    app.press("id:web-cancel").unwrap();
    app.wait_for_within("id:web-send", WAIT).unwrap();
    assert!(app.shows("To Slow"));
    assert!(app.shows("a.bin"));
}

/// A device that declines says so, and its invitation is spent.
#[test]
fn a_declined_sending_says_why() {
    let (mut app, _dir) = start(1100.0, 800.0);
    app.press("id:web-send").unwrap();
    app.on_pick(|_| vec![picked("b.bin", 10)]);
    app.press("id:web-choose").unwrap();
    app.wait_for_within("id:web-invitation", WAIT).unwrap();
    app.type_text(
        "id:web-invitation",
        &format!("{}\n", invitation("Busy", true)),
    )
    .unwrap();
    app.wait_for_within("Busy did not accept", WAIT).unwrap();
    assert!(app.shows("The other device declined the transfer."));
    app.press("id:web-again").unwrap();
    app.wait_for_within("id:web-send", WAIT).unwrap();
    // The device is gone; the files stay for another one.
    assert!(app.shows("Send and receive"));
    assert!(app.shows("b.bin"));
}

/// Text that is not an invitation, or one with no relay (the device has
/// transfers over the internet off), says what to do, and the sheet stays.
#[test]
fn an_unusable_invitation_says_what_to_do() {
    let (mut app, _dir) = start(1100.0, 800.0);
    app.press("id:web-receive").unwrap();
    app.type_text("id:web-invitation", "hello").unwrap();
    app.wait_for_within("id:web-invitation-error", WAIT)
        .unwrap();
    assert!(app.screen().matches("id:web-invitation").unwrap());

    app.clear("id:web-invitation").unwrap();
    app.type_text(
        "id:web-invitation",
        &format!("{}\n", invitation("Offline", false)),
    )
    .unwrap();
    app.wait_for_within(
        "Offline cannot be reached from a browser: turn on transfers over the internet on it, \
         then copy a new invitation.",
        WAIT,
    )
    .unwrap();
    assert!(app.screen().matches("id:web-invitation").unwrap());
}

/// Text written in the sheet goes as a text file named by its first line.
#[test]
fn written_text_goes_as_a_text_file() {
    let (mut app, _dir) = start(1100.0, 800.0);
    app.press("id:web-send").unwrap();
    app.press("id:web-text").unwrap();
    app.wait_for_within("id:web-text-entry", WAIT).unwrap();
    app.type_text("id:web-text-entry", "Gate code 4821\nsee you")
        .unwrap();
    app.press("id:web-add-text").unwrap();
    app.wait_for_within("Gate code 4821.txt", WAIT).unwrap();
    app.wait_for_within("id:web-invitation", WAIT).unwrap();
    app.type_text(
        "id:web-invitation",
        &format!("{}\n", invitation("Notes", true)),
    )
    .unwrap();
    app.wait_for_within("Sent 1 file to Notes", WAIT).unwrap();
}

/// The device's invitation to send to a browser, pasted: the page
/// receives at once (no files to choose), and then shows each file to
/// save, or all of them.
#[test]
fn a_browser_receives_from_a_device_and_saves_the_files() {
    let (mut app, _dir, camera) = start_shot(1100.0, 800.0);
    let out = shots();
    app.press("id:web-receive").unwrap();
    app.type_text(
        "id:web-invitation",
        &format!("{}\n", invitation_to_receive("Laptop")),
    )
    .unwrap();
    app.wait_for_within("Received 2 files from Laptop", WAIT)
        .unwrap();
    assert!(app.shows("map.png"));
    assert!(app.shows("notes.txt"));
    camera.shoot(&mut app, &out, "desktop-received");

    app.press("id:web-save-1").unwrap();
    app.press("id:web-save-all").unwrap();
    let saved: Vec<String> = fake().saved.lock().unwrap().clone();
    let mine: Vec<&str> = saved
        .iter()
        .map(String::as_str)
        .filter(|n| ["map.png", "notes.txt"].contains(n))
        .collect();
    assert_eq!(mine, ["notes.txt", "map.png", "notes.txt"]);

    // Spent: the page is back to its start.
    app.press("id:web-again").unwrap();
    app.wait_for_within("id:web-receive", WAIT).unwrap();
    assert!(!app.shows("map.png"));
}

/// Opened from a device's link to take its files, the page receives at
/// once: the link was the tap, there is no Receive to press.
#[test]
fn a_link_to_take_files_receives_at_once() {
    fake();
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(390.0), px(760.0));
    config.environment.window = config.viewport;
    config.environment.platform = Some("web");
    let link = format!(
        "{}#{}",
        dexdrop_core::invitation::WEB_PAGE,
        invitation_to_receive("Laptop")
    );
    let mut app = Headless::start_at_page(config, &link).unwrap();
    app.wait_for_within("Received 2 files from Laptop", WAIT)
        .unwrap();
    assert!(!app.screen().matches("id:web-receive").unwrap());
}

/// More than a browser holds is refused, and the page says why.
#[test]
fn too_much_for_a_browser_says_so() {
    let (mut app, _dir) = start(390.0, 760.0);
    app.press("id:web-receive").unwrap();
    app.type_text(
        "id:web-invitation",
        &format!("{}\n", invitation_to_receive("Huge")),
    )
    .unwrap();
    app.wait_for_within("Too much to take from Huge", WAIT)
        .unwrap();
}

/// The page in a configuration of the test's: a viewport, NSH's idiom
/// (a phone's, or the desktop's: a mouse and a wide window) and light or
/// dark.
fn start_as(
    w: f32,
    h: f32,
    desktop: bool,
    dark: bool,
) -> (Headless, tempfile::TempDir, shot::Camera) {
    fake();
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(w), px(h));
    config.environment.window = config.viewport;
    config.environment.os = Os::Web;
    config.environment.platform = Some("web");
    if desktop {
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    }
    if dark {
        config.environment.color_scheme = nsh_core::platform::ColorScheme::Dark;
    }
    let mut app = Headless::start(config).unwrap();
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("Send and receive").unwrap();
    (app, dir, camera)
}

/// Where `selector` is: left, top, width, height.
fn frame(app: &Headless, selector: &str) -> (f32, f32, f32, f32) {
    let b = app
        .screen()
        .layout(selector)
        .unwrap()
        .unwrap_or_else(|| panic!("{selector} is not on screen"))
        .bounds;
    (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
}

/// The page is the apps' Home on every screen: the icon and name, the
/// browser's capsule, the radar with this browser in its middle, and Send
/// and Receive side by side at the bottom, where a thumb rests. The
/// invitation and what to send come up in sheets. On a phone its targets
/// are a finger's and nothing is cut at 320 pt; on a computer the page is
/// a centered column. Pictures in light and dark (`phone-home`,
/// `phone-invitation`, `phone-add`, `wide-home`, and `dark/` of each).
#[test]
fn the_page_is_the_apps_home_on_every_screen() {
    let out = shots();
    for dark in [false, true] {
        let dir = if dark { out.join("dark") } else { out.clone() };
        let (mut app, _dir, camera) = start_as(390.0, 844.0, false, dark);
        assert!(app.screen().matches("id:brand").unwrap());
        assert!(app.screen().matches("id:radar").unwrap());
        assert!(app.shows("Web browser"));
        // Send and Receive share the width at the bottom, clear of the edge.
        let send = frame(&app, "id:web-send");
        let receive = frame(&app, "id:web-receive");
        assert!(send.3 >= 56.0 && receive.3 >= 56.0, "{send:?} {receive:?}");
        assert!(send.1 + send.3 <= 844.0 - 16.0 + 0.5, "{send:?}");
        assert!(
            (send.1 - receive.1).abs() < 0.5,
            "side by side: {send:?} {receive:?}"
        );
        assert!(
            send.2 + receive.2 >= 390.0 - 2.0 * 16.0 - 12.0 - 0.5,
            "{send:?} {receive:?}"
        );
        camera.shoot(&mut app, &dir, "phone-home");

        // The invitation in its sheet: the field and Paste a finger's.
        app.press("id:web-receive").unwrap();
        app.wait_for_within("id:web-paste", WAIT).unwrap();
        let field = frame(&app, "id:web-invitation");
        assert!(field.3 >= 44.0, "the field is a finger's target: {field:?}");
        assert!(frame(&app, "id:web-paste").3 >= 40.0);
        camera.shoot(&mut app, &dir, "phone-invitation");
        app.press("id:web-invite-close").unwrap();
        app.wait_until("the sheet to go", WAIT, |s| {
            !s.matches("id:web-invitation").unwrap_or(true)
        })
        .unwrap();

        // What to send in its sheet: Files and Text, side by side.
        app.press("id:web-send").unwrap();
        app.wait_for_within("id:web-text", WAIT).unwrap();
        let files = frame(&app, "id:web-choose");
        let text = frame(&app, "id:web-text");
        assert!(
            (files.1 - text.1).abs() < 0.5 && files.3 >= 72.0,
            "{files:?} {text:?}"
        );
        camera.shoot(&mut app, &dir, "phone-add");
        drop(app);
    }

    // The narrowest phone: nothing past either edge.
    let (app, _dir, _camera) = start_as(320.0, 640.0, false, false);
    for id in [
        "id:web-browser",
        "id:web-send",
        "id:web-receive",
        "id:radar",
    ] {
        let (x, _, w, _) = frame(&app, id);
        assert!(
            x >= 0.0 && x + w <= 320.0 + 0.5,
            "{id} is cut at 320 pt: {x} + {w}"
        );
    }
    drop(app);

    // A computer: the same page, a centered column.
    for dark in [false, true] {
        let dir = if dark { out.join("dark") } else { out.clone() };
        let (mut app, _dir, camera) = start_as(1280.0, 800.0, true, dark);
        let brand = frame(&app, "id:brand");
        assert!(
            ((brand.0 + brand.2 / 2.0) - 640.0).abs() < 1.0,
            "centered: {brand:?}"
        );
        let send = frame(&app, "id:web-send");
        let receive = frame(&app, "id:web-receive");
        assert!(
            receive.0 + receive.2 - send.0 <= 520.0,
            "{send:?} {receive:?}"
        );
        camera.shoot(&mut app, &dir, "wide-home");
    }
}

/// The page reads as a document where search engines and screen readers
/// look (docs/web#search-engines): one first-level heading (the app's
/// name), the page's heading under it, its summary a paragraph, the column
/// the page's `<main>`, a footer whose links crawlers follow, and the tab's
/// title the descriptive one `deploy/web/finish.py` writes for crawlers.
#[test]
fn the_page_reads_as_a_document_for_search_engines() {
    fake();
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Web;
    config.environment.platform = Some("web");
    let mut app = Headless::start(config).unwrap();
    // The markup is the web's alone: read it from what the page mounts.
    let mounted = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = mounted.clone();
    app.observe(move |_, batch| {
        let mut log = log.lock().unwrap();
        log.extend(batch.items.iter().map(|item| format!("{item:?}")));
    });
    app.wait_for("Send and receive").unwrap();
    app.settle();

    let screen = app.screen();
    assert_eq!(screen.accessibility_level("id:brand").unwrap(), Some(1));
    assert_eq!(screen.accessibility_level("id:web-title").unwrap(), Some(2));
    let mounted = mounted.lock().unwrap();
    let has = |what: &[&str]| mounted.iter().any(|m| what.iter().all(|w| m.contains(w)));
    assert!(has(&["web_element: Some(Main)"]), "the column is <main>");
    assert!(
        has(&["\"web-summary\"", "web_element: Some(P)"]),
        "the summary is a <p>"
    );
    assert!(
        has(&["\"web-footer\"", "web_element: Some(Footer)"]),
        "the footer is a <footer>"
    );
    let privacy = format!("{}privacy.html", dexdrop_app::web::SITE);
    for (id, href) in [
        ("privacy", privacy.as_str()),
        ("source", dexdrop_app::web::SOURCE),
    ] {
        assert!(
            has(&[&format!("\"{id}\""), &format!("Some({href:?})")]),
            "{id} links to {href}"
        );
    }
    drop(mounted);

    // The browser's tab says what the page is, as its <title> does.
    let finish = include_str!("../../deploy/web/finish.py");
    assert!(
        finish.contains(&format!("TITLE = {:?}", dexdrop_app::web::TITLE)),
        "finish.py's TITLE is the page's: {}",
        dexdrop_app::web::TITLE
    );

    // At the page's foot, above Send and Receive, a press on a link opens
    // it.
    app.press("id:privacy").unwrap();
    assert!(
        app.screen().opened_urls().contains(&privacy),
        "{:?}",
        app.screen().opened_urls()
    );
}

/// The internet page served from an address (a test's server, a computer's
/// own copy) where no device answers `/dexdrop/hello` stays the internet
/// page: not the local network's "this device stopped sharing" (ADR-029).
#[test]
fn an_address_with_no_device_is_the_internet_page() {
    fake();
    let dir = tempfile::tempdir().unwrap();
    // A port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(390.0), px(760.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Web;
    config.environment.platform = Some("web");
    let mut app = Headless::start_at_page(config, &format!("http://127.0.0.1:{port}/")).unwrap();
    // The internet page's radar, with this browser in its middle.
    app.wait_for_within("id:web-me", WAIT).unwrap();
    assert!(!app.shows("This device stopped sharing"));
}
