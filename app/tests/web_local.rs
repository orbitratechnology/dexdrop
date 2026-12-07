//! The browser page served by a device on the local network (ADR-029),
//! headless as the web build (`Os::Web`), opened at the device's address,
//! with a stand-in for the device (`dexdrop_app::web_local::use_local`):
//!
//! - Before the device lets it in: "Waiting for Studio" (`local-waiting`).
//! - Let in: the device's files (`local-files`), each downloaded with its
//!   Download (`local-download-0`), or all (`local-download-all`), as the
//!   browser's own downloads.
//! - Files chosen here (`local-choose`, `local-chosen`) go with Send
//!   (`local-send`): offered, accepted, each uploaded, "Sent.".
//!
//! Pictures in `target/shots/web-local`.

#[path = "common/shot.rs"]
mod shot;

use std::{
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use dexdrop_app::web_local::{Fut, Hello, Local, Picked, Shared, use_local};
use nsh_core::{element::Os, geometry::size, platform::ColorScheme, prelude::px};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

/// What the stand-in device saw, read by the test.
#[derive(Default)]
struct Seen {
    allowed: AtomicBool,
    downloads: Mutex<Vec<(usize, String)>>,
    offered: Mutex<Vec<(String, u64)>>,
    uploaded: Mutex<Vec<usize>>,
}

struct Device(Arc<Seen>);

impl Local for Device {
    fn hello(&self, _: &str) -> Fut<Result<Hello, String>> {
        let allowed = self.0.allowed.load(Ordering::SeqCst).then_some(true);
        Box::pin(async move {
            Ok(Hello {
                name: "Studio".into(),
                platform: "android".into(),
                avatar: None,
                allowed,
                files: 2,
                bytes: 3_200_000,
            })
        })
    }

    fn files(&self, _: &str) -> Fut<Result<Vec<Shared>, String>> {
        Box::pin(async {
            Ok(vec![
                Shared {
                    path: "notes.txt".into(),
                    size: 1_200,
                },
                Shared {
                    path: "Trip/harbour.jpg".into(),
                    size: 3_198_800,
                },
            ])
        })
    }

    fn download(&self, _: &str, index: usize, path: &str) {
        self.0
            .downloads
            .lock()
            .unwrap()
            .push((index, path.to_string()));
    }

    fn pick(&self) -> Fut<Vec<Picked>> {
        Box::pin(async {
            vec![
                Picked {
                    name: "report.pdf".into(),
                    size: 40_000,
                    handle: Rc::new(()),
                },
                Picked {
                    name: "slides.key".into(),
                    size: 900_000,
                    handle: Rc::new(()),
                },
            ]
        })
    }

    fn offer(&self, _: &str, files: &[(String, u64)]) -> Fut<Result<String, String>> {
        *self.0.offered.lock().unwrap() = files.to_vec();
        Box::pin(async { Ok("offer-1".into()) })
    }

    fn offer_state(&self, _: &str, _: &str) -> Fut<Result<String, String>> {
        Box::pin(async { Ok("accepted".into()) })
    }

    fn upload(
        &self,
        _: &str,
        _: &str,
        index: usize,
        file: &Picked,
        progress: Rc<dyn Fn(u64)>,
    ) -> Fut<Result<(), String>> {
        self.0.uploaded.lock().unwrap().push(index);
        let size = file.size;
        Box::pin(async move {
            progress(size / 2);
            progress(size);
            Ok(())
        })
    }
}

fn start(w: f32, h: f32, dark: bool) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EngineConfig::new(Root::of::<dexdrop_app::App>());
    config.data_dir = Some(dir.path().to_path_buf());
    config.viewport = size(px(w), px(h));
    config.environment.window = config.viewport;
    config.environment.os = Os::Web;
    config.environment.platform = Some("web");
    if dark {
        config.environment.color_scheme = ColorScheme::Dark;
    }
    let app = Headless::start_at_page(config, "http://192.168.1.23:8080/").unwrap();
    (app, dir)
}

#[test]
fn a_page_served_by_a_device_downloads_and_sends() {
    let out = std::env::var_os("DEXDROP_SHOTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/shots/web-local")
        });
    std::fs::create_dir_all(&out).unwrap();
    let device = Arc::new(Seen::default());
    let seen = device.clone();
    use_local(move || Rc::new(Device(seen.clone())));

    let (mut app, _dir) = start(390.0, 760.0, false);
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("id:local-waiting").unwrap();
    assert!(app.shows("Waiting for Studio"));
    assert!(!app.shows("Send and receive"), "not the internet page");
    // The internet page's head: the brand and this browser's capsule.
    app.wait_for("id:brand").unwrap();
    app.wait_for("id:web-browser").unwrap();
    camera.shoot(&mut app, &out, "waiting");

    // Let in: the files, downloaded.
    device.allowed.store(true, Ordering::SeqCst);
    app.wait_for_within("id:local-files", std::time::Duration::from_secs(10))
        .unwrap();
    assert!(app.shows("From Studio"));
    assert!(app.shows("harbour.jpg"));
    app.press("id:local-download-0").unwrap();
    assert_eq!(
        *device.downloads.lock().unwrap(),
        vec![(0, "notes.txt".to_string())]
    );
    app.press("id:local-download-all").unwrap();
    assert_eq!(device.downloads.lock().unwrap().len(), 3);

    // Chosen here, sent.
    app.press("id:local-choose").unwrap();
    app.wait_for("id:local-chosen").unwrap();
    assert!(app.shows("report.pdf") && app.shows("slides.key"));
    camera.shoot(&mut app, &out, "ready");
    app.press("id:local-send").unwrap();
    app.wait_for("text:Sent.").unwrap();
    assert_eq!(
        *device.offered.lock().unwrap(),
        vec![
            ("report.pdf".to_string(), 40_000),
            ("slides.key".to_string(), 900_000)
        ]
    );
    assert_eq!(*device.uploaded.lock().unwrap(), vec![0, 1]);
    drop(app);

    // Wide and dark.
    device.allowed.store(true, Ordering::SeqCst);
    let (mut app, _dir) = start(1280.0, 800.0, true);
    let camera = shot::Camera::attach(&mut app);
    app.wait_for("id:local-files").unwrap();
    camera.shoot(&mut app, &out, "wide-dark");
}
