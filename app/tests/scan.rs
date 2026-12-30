//! Live QR scanning (docs/SCANNING.md), headless: `dexdrop_scan` answered
//! by a fake scanner (`set_backend`) that "sees" codes in turn, as the real
//! ones see frames, and gives the first the app wants. One test: the
//! backend is process-wide. (`tests/camera.rs` covers the photo the app
//! takes where nothing scans live.)
//!
//! - Send's code page: Scan QR passes over another QR code, and the
//!   invitation it then sees sends what was chosen at once.
//! - Cancelling the scanner leaves the page as it was, with nothing said.
//! - A refused camera says how to allow it.
//! - Receive's Scan QR takes a sender's invitation.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use dexdrop_core::{PeerId, invitation::Invitation};
use dexdrop_scan::{Backend, ScanError};
use nsh_core::{geometry::size, platform::Os, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// What the next scan sees.
#[derive(Clone)]
enum Next {
    /// These codes, in turn.
    Codes(Vec<String>),
    /// The user cancels.
    Cancel,
    /// The user does not let DexDrop use the camera.
    Deny,
}

#[derive(Default)]
struct Fake {
    next: Mutex<Option<Next>>,
    /// The codes seen and passed over.
    passed: Mutex<Vec<String>>,
}

impl Backend for Fake {
    fn available(&self) -> bool {
        true
    }

    fn scan(&self, wanted: &(dyn Fn(&str) -> bool + Sync)) -> Result<Option<String>, ScanError> {
        match self.next.lock().unwrap().take() {
            Some(Next::Codes(codes)) => {
                for code in codes {
                    if wanted(&code) {
                        return Ok(Some(code));
                    }
                    self.passed.lock().unwrap().push(code);
                }
                Ok(None)
            }
            Some(Next::Deny) => Err(ScanError::Denied),
            Some(Next::Cancel) | None => Ok(None),
        }
    }
}

/// An Android phone on Home.
fn phone(dir: &tempfile::TempDir) -> Headless {
    // SAFETY: every app in this test sets the same values before it starts.
    unsafe {
        std::env::set_var("DEXDROP_NO_DISCOVERY", "1");
        std::env::set_var("DEXDROP_KEY_STORE", "file");
        std::env::set_var("DEXDROP_DIRECT_LINK", "none");
    }
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().join("data"));
    config.viewport = size(px(390.0), px(844.0));
    config.environment.window = config.viewport;
    config.environment.os = Os::Android;
    config.environment.platform = Some("android");
    let mut app = Headless::start(config).unwrap();
    app.wait_for("Nearby").unwrap();
    app
}

/// From Home with a file picked to Send's "Use a code" page.
fn code_page(dir: &tempfile::TempDir) -> Headless {
    let mut app = phone(dir);
    let file = dir.path().join("talk.pdf");
    std::fs::write(&file, vec![7u8; 4096]).unwrap();
    app.on_open_dialog(vec![file]).unwrap();
    app.press("id:send").unwrap();
    app.wait_for("id:pick-files").unwrap();
    app.press("id:pick-files").unwrap();
    app.wait_for_within("id:next", Duration::from_secs(5))
        .unwrap();
    app.press("id:next").unwrap();
    app.wait_for_within("text:Use a code", Duration::from_secs(5))
        .unwrap();
    app.press("text:Use a code").unwrap();
    app.wait_for_within("id:scan-qr", Duration::from_secs(5))
        .unwrap();
    app
}

#[test]
fn scanning_live_sends_to_the_invitation_it_sees() {
    let fake = Arc::new(Fake::default());
    dexdrop_scan::set_backend(Some(fake.clone()));

    // Another QR code first (a menu's link), then the invitation: the menu
    // is passed over and what was chosen goes to the invitation at once.
    let dir = tempfile::tempdir().unwrap();
    let mut app = code_page(&dir);
    let invitation = "DEXDROP1:TESTINVITATION".to_owned();
    *fake.next.lock().unwrap() = Some(Next::Codes(vec![
        "https://example.com/menu".into(),
        invitation.clone(),
    ]));
    app.press("id:scan-qr").unwrap();
    app.wait_for_gone("label:Code or invitation", Duration::from_secs(10))
        .unwrap();
    assert_eq!(
        *fake.passed.lock().unwrap(),
        vec!["https://example.com/menu".to_owned()]
    );
    drop(app);

    // Cancelled: the page stays as it was, and nothing is said.
    let dir = tempfile::tempdir().unwrap();
    let mut app = code_page(&dir);
    *fake.next.lock().unwrap() = Some(Next::Cancel);
    app.press("id:scan-qr").unwrap();
    app.settle();
    assert!(app.screen().matches("label:Code or invitation").unwrap());
    assert!(
        !app.screen().matches("text:/camera/").unwrap(),
        "a cancel said something"
    );

    // The camera refused: say how to allow it.
    *fake.next.lock().unwrap() = Some(Next::Deny);
    app.press("id:scan-qr").unwrap();
    app.wait_for_within("text:/may not use the camera/", Duration::from_secs(5))
        .unwrap();
    assert!(app.screen().matches("label:Code or invitation").unwrap());
    drop(app);

    // Receive: a sender's invitation scanned is taken.
    let dir = tempfile::tempdir().unwrap();
    let mut app = phone(&dir);
    let sender = Invitation {
        peer_id: PeerId([3; 32]),
        name: "Pixel".into(),
        addrs: vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9)],
        token: [5; 16],
        expires: u64::MAX / 2,
        remote: None,
        direct: None,
        for_browser: true,
    };
    *fake.next.lock().unwrap() = Some(Next::Codes(vec![sender.encode()]));
    app.press("id:receive").unwrap();
    app.wait_for_within("id:take-open", Duration::from_secs(10))
        .unwrap();
    app.press("id:take-open").unwrap();
    app.wait_for_within("id:take-scan", Duration::from_secs(5))
        .unwrap();
    app.press("id:take-scan").unwrap();
    app.wait_for_within("text:Connecting to Pixel…", Duration::from_secs(10))
        .unwrap();
    dexdrop_scan::set_backend(None);
}
