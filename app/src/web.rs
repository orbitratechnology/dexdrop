//! DexDrop in a browser (FR-083, docs/ARCHITECTURE.md ADR-012): the web
//! build's one page. A browser cannot find nearby devices or open
//! connections of its own, so it reaches a device with that device's
//! invitation, through the device's Iroh relay, end-to-end encrypted: paste
//! the invitation (or open a link that carries it), then either choose
//! files to send (the device's Receive invitation), or take what the
//! device sends (its Send to a browser invitation) and save it; both
//! screens show the same number.
//!
//! The page is chosen by the platform the app runs on (`os()` is the web),
//! not by the build, so headless tests show it natively too (`tests/web.rs`)
//! with a [`Link`] of their own in place of Iroh.

use std::{
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
};

use dexdrop_core::{
    api::NoticeKind,
    format,
    invitation::{Invitation, InviteError},
};
use dexdrop_web::{InFile, OutFile, Received, Sent};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    state::toast,
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// What a [`Link`] tells the page while it sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// The device answered; both screens show this number.
    Connected { sas: String },
    /// Bytes sent so far.
    Sent(u64),
    /// Receiving: what the device offers, accepted.
    Offered { files: u64, total_bytes: u64 },
    /// Bytes received so far.
    Got(u64),
}

/// A sending in progress, to its end.
pub type Sending = Pin<Box<dyn Future<Output = Result<Sent, String>>>>;
/// A receiving in progress, to its end.
pub type Receiving = Pin<Box<dyn Future<Output = Result<Received, String>>>>;

/// How the page reaches a device: Iroh through the device's relay
/// ([`dexdrop_web`]); tests put one of their own in its place
/// ([`use_link`]).
pub trait Link: Send + Sync {
    fn send(
        &self,
        key: [u8; 32],
        invitation: Invitation,
        name: String,
        files: Vec<OutFile>,
        update: Rc<dyn Fn(Update)>,
    ) -> Sending;
    /// Takes what the device of a `for_browser` invitation sends.
    fn receive(
        &self,
        key: [u8; 32],
        invitation: Invitation,
        name: String,
        update: Rc<dyn Fn(Update)>,
    ) -> Receiving;
    /// Saves a received file where the browser saves downloads.
    fn save(&self, file: &InFile);
}

static LINK: Mutex<Option<Arc<dyn Link>>> = Mutex::new(None);

/// Puts `link` in place of Iroh (headless tests).
pub fn use_link(link: Arc<dyn Link>) {
    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
}

fn link() -> Arc<dyn Link> {
    LINK.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| Arc::new(Iroh))
}

/// The real link: the device's relay, over the browser's WebSockets.
struct Iroh;

impl Link for Iroh {
    fn send(
        &self,
        key: [u8; 32],
        invitation: Invitation,
        name: String,
        files: Vec<OutFile>,
        update: Rc<dyn Fn(Update)>,
    ) -> Sending {
        Box::pin(async move {
            let mut session = dexdrop_web::connect(&key, &invitation)
                .await
                .map_err(|e| e.to_string())?;
            update(Update::Connected {
                sas: session.sas.clone(),
            });
            session
                .send_files(&name, &files, |n| update(Update::Sent(n)))
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn receive(
        &self,
        key: [u8; 32],
        invitation: Invitation,
        name: String,
        update: Rc<dyn Fn(Update)>,
    ) -> Receiving {
        Box::pin(async move {
            let mut session = dexdrop_web::connect(&key, &invitation)
                .await
                .map_err(|e| e.to_string())?;
            update(Update::Connected {
                sas: session.sas.clone(),
            });
            session
                .receive_files(
                    &name,
                    |o| {
                        update(Update::Offered {
                            files: o.files,
                            total_bytes: o.total_bytes,
                        })
                    },
                    |n| update(Update::Got(n)),
                )
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn save(&self, file: &InFile) {
        #[cfg(target_arch = "wasm32")]
        if let Err(err) = download(&file.name, &file.data) {
            toast(
                NoticeKind::Error,
                format!("{} could not be saved: {err}", file.name),
            );
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = file;
    }
}

/// Hands `data` to the browser as a download named `name`: a Blob behind
/// an object URL, and a click on a link to it (NSH has no save dialog on
/// the web).
#[cfg(target_arch = "wasm32")]
fn download(name: &str, data: &[u8]) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    let fail = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let bytes = js_sys::Uint8Array::from(data);
    let parts = js_sys::Array::of1(&bytes);
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).map_err(fail)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(fail)?;
    let link: web_sys::HtmlAnchorElement = document
        .create_element("a")
        .map_err(fail)?
        .dyn_into()
        .map_err(|_| "not a link".to_owned())?;
    link.set_href(&url);
    link.set_download(name);
    link.click();
    // The download has its bytes once it starts: the URL can go then.
    set_timeout(std::time::Duration::from_secs(60), move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    Ok(())
}

/// Where the page's key is kept between visits (NSH's storage: the
/// browser's `localStorage`). Its key is this browser's device ID, so a
/// device that trusted it knows it again.
const KEY_ITEM: &str = "browser-key";

/// This browser's key: the one kept, or a new one, kept from now on.
fn browser_key() -> [u8; 32] {
    use nsh_core::storage::Storage;
    if let Some(key) = Storage::get_item(KEY_ITEM).and_then(|hex| key_from_hex(&hex)) {
        return key;
    }
    let key = dexdrop_web::new_secret();
    if Storage::set_item(KEY_ITEM, dexdrop_core::hex(&key)).is_err() {
        log::warn!("the browser's key could not be kept: it is new on each visit");
    }
    key
}

fn key_from_hex(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, pair) in bytes.chunks(2).enumerate() {
        key[i] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(key)
}

/// The name the device sees for this browser: "Firefox on Windows".
pub fn browser_name(user_agent: &str) -> String {
    let ua = user_agent;
    let browser = if ua.contains("Edg/") || ua.contains("EdgiOS") || ua.contains("EdgA/") {
        Some("Edge")
    } else if ua.contains("OPR/") || ua.contains("Opera") {
        Some("Opera")
    } else if ua.contains("Firefox/") || ua.contains("FxiOS") {
        Some("Firefox")
    } else if ua.contains("SamsungBrowser") {
        Some("Samsung Internet")
    } else if ua.contains("Chrome/") || ua.contains("CriOS") || ua.contains("Chromium") {
        Some("Chrome")
    } else if ua.contains("Safari/") {
        Some("Safari")
    } else {
        None
    };
    let system = if ua.contains("iPhone") {
        Some("iPhone")
    } else if ua.contains("iPad") {
        Some("iPad")
    } else if ua.contains("Android") {
        Some("Android")
    } else if ua.contains("CrOS") {
        Some("ChromeOS")
    } else if ua.contains("Windows") {
        Some("Windows")
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        Some("Mac")
    } else if ua.contains("Linux") {
        Some("Linux")
    } else {
        None
    };
    match (browser, system) {
        (Some(b), Some(s)) => format!("{b} on {s}"),
        (Some(b), None) => b.to_owned(),
        (None, Some(s)) => format!("Browser on {s}"),
        (None, None) => "Web browser".to_owned(),
    }
}

/// This browser's user agent; none outside a browser.
fn user_agent() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.navigator().user_agent().ok())
            .unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    String::new()
}

/// The invitation a page address carries after `#` (`…/#DEXDROP1:…`).
pub fn invitation_in(url: &str) -> Option<String> {
    let (_, fragment) = url.split_once('#')?;
    let fragment = fragment.trim();
    fragment
        .get(..dexdrop_core::invitation::PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(dexdrop_core::invitation::PREFIX))
        .then(|| fragment.to_owned())
}

fn now() -> u64 {
    (nsh_core::time::unix_ms() / 1000.0) as u64
}

/// What the pasted text is: nothing yet, an invitation this page can use,
/// or why not.
#[derive(Clone, Debug, PartialEq)]
enum Pasted {
    Empty,
    Ready(Box<Invitation>),
    Unusable(String),
}

fn read_invitation(text: &str, now: u64) -> Pasted {
    if text.trim().is_empty() {
        return Pasted::Empty;
    }
    // A link to this page carries the invitation after its `#`.
    let carried = invitation_in(text);
    let text = carried.as_deref().unwrap_or(text);
    match Invitation::decode(text, now) {
        Ok(inv) if inv.remote.as_ref().is_some_and(|r| r.relay.is_some()) => {
            Pasted::Ready(Box::new(inv))
        }
        Ok(inv) => Pasted::Unusable(format!(
            "{} cannot be reached from a browser: turn on transfers over the internet on it, \
             then copy a new invitation.",
            inv.name
        )),
        Err(InviteError::Malformed) => Pasted::Unusable(
            "This is not a DexDrop invitation. Copy one on the device: in Receive to send it \
             files, or in Send, Show an invitation, to get files from it."
                .into(),
        ),
        Err(err) => Pasted::Unusable(err.to_string()),
    }
}

/// Where the page is.
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// Choosing the device and the files.
    Ready,
    Connecting {
        device: String,
    },
    /// The device asks its user; both screens show `sas`.
    Waiting {
        device: String,
        sas: String,
    },
    Sending {
        device: String,
        sas: String,
        sent: u64,
    },
    Done {
        device: String,
        files: u64,
        failed: u64,
    },
    /// Receiving from the device: once it offered, `total` bytes.
    Receiving {
        device: String,
        sas: String,
        got: u64,
        total: Option<u64>,
    },
    /// Received: the files, held until the page leaves, to save.
    Received {
        device: String,
        files: Got,
        failed: u64,
    },
    /// It did not go: why, in words for the user.
    Failed {
        title: String,
        why: String,
    },
}

/// A picked file, held by the page until it is sent.
#[derive(Clone)]
struct Held(OutFile);

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        self.0.name == other.0.name && Arc::ptr_eq(&self.0.data, &other.0.data)
    }
}

/// Files received, compared by identity (they can be large).
#[derive(Clone)]
struct Got(Rc<Vec<InFile>>);

impl PartialEq for Got {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Got {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} files", self.0.len())
    }
}

/// The sending running, to cancel.
#[derive(Clone, Default)]
struct Running(Option<Rc<std::cell::Cell<Option<Spawned<()>>>>>);

impl PartialEq for Running {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// The column's widest, as the apps' pages on a phone: centered, the rest
/// of a wide window left to the page's background.
const COLUMN: f32 = 560.0;

/// The column's widest with the device and the files side by side.
const WIDE_COLUMN: f32 = 960.0;

/// Whether the window is wide enough for the device and the files side
/// by side (a computer's, a tablet's across).
fn side_by_side() -> bool {
    window().width >= px(WIDE_COLUMN)
}

/// The page: as the apps' Home, centered and focused. The app's icon and
/// name, which browser this is, the device the invitation names (or a
/// field for the invitation), the files, and Send or Receive floating where
/// a thumb rests; then, while it runs, one card with its progress.
pub fn page() -> impl IntoElement {
    let entry = signal(String::new());
    let files = signal(Vec::<Held>::new());
    let phase = signal(Phase::Ready);
    let running = signal(Running::default());
    let pasted = computed(move || entry.with(|e| read_invitation(e, now())));
    let total = move || files.with(|f| f.iter().map(|h| h.0.bytes().len() as u64).sum::<u64>());

    // The page's owner: the sending outlives the part of the page that
    // started it, which its first step replaces.
    let owner = Owner::current();
    let start = move || {
        owner.run(|| {
            let Pasted::Ready(inv) = pasted.get_untracked() else {
                return;
            };
            if inv.for_browser {
                let task = receive(*inv, entry, phase, running);
                running.set(Running(Some(Rc::new(std::cell::Cell::new(Some(task))))));
                return;
            }
            let out: Vec<OutFile> =
                files.with_untracked(|f| f.iter().map(|h| h.0.clone()).collect());
            if out.is_empty() {
                return;
            }
            let device = inv.name.clone();
            phase.set(Phase::Connecting {
                device: device.clone(),
            });
            let update: Rc<dyn Fn(Update)> = {
                let device = device.clone();
                Rc::new(move |u| match u {
                    Update::Connected { sas } => phase.set(Phase::Waiting {
                        device: device.clone(),
                        sas,
                    }),
                    Update::Sent(n) => phase.update(|p| match p {
                        Phase::Waiting { device, sas } => {
                            *p = Phase::Sending {
                                device: device.clone(),
                                sas: sas.clone(),
                                sent: n,
                            }
                        }
                        Phase::Sending { sent, .. } => *sent = n,
                        _ => {}
                    }),
                    Update::Offered { .. } | Update::Got(_) => {}
                })
            };
            let sending = link().send(
                browser_key(),
                *inv,
                browser_name(&user_agent()),
                out,
                update,
            );
            let task = spawn(async move {
                let ended = sending.await;
                running.set(Running::default());
                phase.set(match ended {
                    Ok(Sent::Completed { files: n, failed }) => {
                        // The invitation is spent: the next sending needs a new one.
                        entry.set(String::new());
                        files.set(Vec::new());
                        Phase::Done {
                            device,
                            files: n,
                            failed,
                        }
                    }
                    Ok(Sent::Declined(reason)) => {
                        entry.set(String::new());
                        Phase::Failed {
                            title: format!("{device} did not accept"),
                            why: reason.explain().to_owned(),
                        }
                    }
                    Ok(Sent::Stopped) => Phase::Failed {
                        title: format!("{device} stopped the transfer"),
                        why: "Ask for a new invitation on the device to send again.".to_owned(),
                    },
                    Err(why) => Phase::Failed {
                        title: format!("Could not send to {device}"),
                        why,
                    },
                });
            });
            running.set(Running(Some(Rc::new(std::cell::Cell::new(Some(task))))));
        })
    };
    // An invitation in the page's address (`…/#DEXDROP1:…`) fills it in. A
    // device's invitation to take its files starts receiving at once:
    // opening its link was the tap.
    spawn(async move {
        if let Some(text) = app_url().await.as_deref().and_then(invitation_in)
            && entry.with_untracked(|e| e.is_empty())
        {
            entry.set(text);
            if matches!(pasted.get_untracked(), Pasted::Ready(inv) if inv.for_browser) {
                start();
            }
        }
    });
    let cancel = move || {
        if let Some(task) = running.with_untracked(|r| r.0.as_ref().and_then(|c| c.take())) {
            task.cancel();
        }
        running.set(Running::default());
        phase.set(Phase::Ready);
    };

    // Which step the page is on: progress ticks do not change it, so a
    // step's card is built (and rises in) once.
    let step = computed(move || phase.with(step_of));
    let choosing = computed(move || step.get() == Phase::Ready);
    // The device's invitation sends to this browser: nothing to choose.
    let receiving = computed(move || matches!(pasted.get(), Pasted::Ready(inv) if inv.for_browser));
    // The insets as they are now: read in bindings, so rotating a phone or
    // its browser's bars moving keep the page clear of them (docs/safe
    // area); the paddings themselves are NSH's native safe-area styles.
    let insets = nsh_core::element::safe_area;

    view()
        .flex_1()
        .child(
            scroll().flex_1().bg(move || theme().background).child(
                view()
                    .w_full()
                    .max_w(move || -> Length {
                        let column = if choosing.get() && side_by_side() && !receiving.get() {
                            WIDE_COLUMN
                        } else {
                            COLUMN
                        };
                        let insets = insets();
                        px(column + insets.left.0 + insets.right.0).into()
                    })
                    .self_center()
                    // The page's main content (`<main>` on the web).
                    .web_element(nsh_core::WebElement::Main)
                    .pl_safe_area_plus(px(space::L))
                    .pr_safe_area_plus(px(space::L))
                    .pt_safe_area_plus(px(space::XL))
                    .gap(px(space::XL))
                    .child(brand())
                    .child(this_browser())
                    .child(heading(pasted, phase))
                    .child(dynamic(move || match step.get() {
                        Phase::Ready => {
                            choose(entry, pasted, files, total, receiving).into_element()
                        }
                        now => {
                            let all = files.with_untracked(|f| {
                                f.iter().map(|h| h.0.bytes().len() as u64).sum::<u64>()
                            });
                            progress(now, all, phase, cancel).into_element()
                        }
                    }))
                    .child(footer())
                    // Room for the action floating over the bottom.
                    .child(view().h(move || -> Length {
                        let bottom = insets().bottom.0;
                        px(if choosing.get() {
                            ui::HERO + 2.0 * space::L + bottom
                        } else {
                            space::XXL + bottom
                        })
                        .into()
                    })),
            ),
        )
        .child(when(
            move || choosing.get(),
            move || action(pasted, files, receiving, start),
        ))
}

/// `phase` without its progress counts: the step the page is on.
fn step_of(phase: &Phase) -> Phase {
    match phase {
        Phase::Sending { device, sas, .. } => Phase::Sending {
            device: device.clone(),
            sas: sas.clone(),
            sent: 0,
        },
        Phase::Receiving { device, sas, .. } => Phase::Receiving {
            device: device.clone(),
            sas: sas.clone(),
            got: 0,
            total: None,
        },
        other => other.clone(),
    }
}

/// The page's title, for the browser's tab and its history while the app
/// runs (the root window's title titles the document on the web): the
/// same as `deploy/web/finish.py` writes in the page's `<title>` for
/// crawlers and link previews (`tests/web.rs` checks they agree).
pub const TITLE: &str = "DexDrop: send files to your phone or computer from a browser";

/// Where the site is published (`deploy/web`, vercel.json), for the links
/// that leave the page: the privacy policy beside it.
pub const SITE: &str = "https://dexdrop.vercel.app/";

/// Where DexDrop's source and its apps are.
pub const SOURCE: &str = "https://github.com/orbitratechnology/dexdrop";

/// The app's icon and name, centered, as the apps' Home heads its page:
/// the page's one first-level heading (`<h1>` on the web).
fn brand() -> impl IntoElement {
    view()
        .test_id("brand")
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(space::S))
        .role(nsh_core::element::AccessibilityRole::Header)
        .accessibility_level(1u32)
        .label("DexDrop")
        .child(
            image(asset!("brand/icon.png"))
                .size(px(28.0))
                .accessible(false),
        )
        .child(
            text("DexDrop")
                .text_size(px(ui::size::SECTION))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().foreground),
        )
}

/// "This browser: Firefox on Windows", the name the device sees, on the
/// capsule Home's "Visible as …" sits on.
fn this_browser() -> impl IntoElement {
    let name = browser_name(&user_agent());
    view()
        .test_id("web-browser")
        .self_center()
        .w_full()
        .max_w(px(360.0))
        .min_h(px(ui::hit()))
        .flex_row()
        .items_center()
        .gap(px(space::S))
        .px(px(space::L))
        .rounded(px(ui::radius::FULL))
        .bg(ui::surface)
        .child(ui::dot(|| Tone::Success))
        .child(
            text(format!("This browser: {name}"))
                .flex_1()
                .number_of_lines(1)
                .text_size(px(ui::size::SMALL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
}

/// What the page does, centered as Home's "Nearby": send to a device, or
/// receive from one once its invitation says so.
fn heading(pasted: Memo<Pasted>, phase: Signal<Phase>) -> impl IntoElement {
    // Receiving: the invitation says so, and the page says so until it is
    // back to the start (the spent invitation is gone by then).
    let receiving = computed(move || match phase.get() {
        Phase::Receiving { .. } | Phase::Received { .. } => true,
        _ => matches!(pasted.get(), Pasted::Ready(inv) if inv.for_browser),
    });
    view()
        .items_center()
        .gap(px(space::XS))
        .child(
            ui::title(move || -> SharedString {
                if receiving.get() {
                    "Receive from a device".into()
                } else {
                    "Send to a device".into()
                }
            })
            .test_id("web-title")
            .role(nsh_core::element::AccessibilityRole::Header)
            .accessibility_level(2u32)
            .text_center(),
        )
        .child(
            muted(move || -> SharedString {
                if receiving.get() {
                    "From a phone or computer with DexDrop, over the internet. Encrypted end to \
                     end: only this browser can read what it sends."
                        .into()
                } else {
                    "To a phone or computer with DexDrop, over the internet. Encrypted end to \
                     end: only that device can read what you send."
                        .into()
                }
            })
            .test_id("web-summary")
            .web_element(nsh_core::WebElement::P)
            .text_center()
            .w_full()
            .max_w(px(420.0)),
        )
}

/// The page's footer: its privacy policy and where the apps and the source
/// are, as links (`<footer>` with `<a href>`s on the web, which crawlers
/// follow).
fn footer() -> impl IntoElement {
    view()
        .test_id("web-footer")
        .web_element(nsh_core::WebElement::Footer)
        .flex_row()
        .flex_wrap()
        .justify_center()
        .gap(px(space::XS))
        .child(ui::text_link("Privacy", format!("{SITE}privacy.html")).test_id("privacy"))
        .child(ui::text_link("DexDrop on GitHub", SOURCE).test_id("source"))
}

/// The device and the files.
fn choose(
    entry: Signal<String>,
    pasted: Memo<Pasted>,
    files: Signal<Vec<Held>>,
    total: impl Fn() -> u64 + Copy + 'static,
    receiving: Memo<bool>,
) -> impl IntoElement {
    let rise = motion().entering(MotionPreset::FadeInUp);
    // Side by side in a wide window, so Send floats under both.
    let beside = move || side_by_side() && !receiving.get();
    view()
        .bind_motion(&rise)
        .gap(px(space::L))
        .style_when(beside, |s| s.flex_row().items_start())
        .child(device_card(entry, pasted).style_when(beside, |s| s.flex_1().min_w(px(0.0))))
        .child(when(
            move || !receiving.get(),
            move || files_card(files, total).style_when(beside, |s| s.flex_1().min_w(px(0.0))),
        ))
}

/// The device: the one the invitation names (else the radar and what to
/// do), and under it the field the invitation goes in, with Paste.
fn device_card(entry: Signal<String>, pasted: Memo<Pasted>) -> View {
    // Only whether there is a device decides the picture: what is typed
    // stays in the field.
    let named = computed(move || matches!(pasted.get(), Pasted::Ready(_)));
    ui::tile()
        .shadow_none()
        .items_center()
        .gap(px(space::L))
        .py(px(space::XL))
        .child(dynamic(move || {
            if named.get() {
                chosen_device(pasted).into_element()
            } else {
                no_device(pasted).into_element()
            }
        }))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .style_when(ui::large_text, |s| s.flex_col().items_stretch())
                .child(
                    ui::field("Invitation", ui::FieldSize::Regular)
                        .test_id("web-invitation")
                        .value(move || entry.get())
                        .on_change(move |v: &str| entry.set(v.to_owned()))
                        .placeholder("DEXDROP1:… or a link")
                        // An invitation, not words.
                        .auto_correct(false)
                        .auto_capitalize(AutoCapitalize::None)
                        .flex_1(),
                )
                .child(
                    ui::icon_btn(Icon::Copy, "Paste", Variant::Primary)
                        .test_id("web-paste")
                        .on_press(move || paste(entry)),
                ),
        )
}

/// No device yet: the radar, and what to do, or why the pasted text will
/// not do.
fn no_device(pasted: Memo<Pasted>) -> impl IntoElement {
    let unusable = move || matches!(pasted.get(), Pasted::Unusable(_));
    view()
        .w_full()
        .items_center()
        .gap(px(space::L))
        .child(ui::radar(
            120.0,
            ui::icon(Icon::Link, 40.0, move || theme().foreground),
        ))
        .child(
            when(unusable, move || {
                view()
                    .w_full()
                    .flex_row()
                    .justify_center()
                    .gap(px(space::S))
                    .child(ui::icon(Icon::Alert, 18.0, move || theme().destructive))
                    .child(
                        text(move || match pasted.get() {
                            Pasted::Unusable(why) => why,
                            _ => String::new(),
                        })
                        .test_id("web-invitation-error")
                        .max_w(px(380.0))
                        .text_size(px(ui::size::SMALL))
                        .text_color(move || theme().destructive),
                    )
            })
            .otherwise(|| {
                muted(
                    "Copy an invitation on the device and paste it here: in Receive to send it \
                     files, or in Send, Show an invitation, to get files from it.",
                )
                .text_center()
                .w_full()
                .max_w(px(380.0))
            }),
        )
}

/// The clipboard's text into the field.
fn paste(entry: Signal<String>) {
    let pasted = clipboard_string();
    spawn(async move {
        let text = pasted.await;
        if text.trim().is_empty() {
            toast(NoticeKind::Info, "The clipboard has no text.");
        } else {
            entry.set(text.trim().to_owned());
        }
    });
}

/// The device the invitation names, as the apps show a device: its
/// initial on its color, its name, and that only it can read what goes.
fn chosen_device(pasted: Memo<Pasted>) -> impl IntoElement {
    let Pasted::Ready(inv) = pasted.get_untracked() else {
        return view();
    };
    let pop = motion().entering(MotionPreset::ZoomIn);
    view()
        .w_full()
        .items_center()
        .gap(px(space::M))
        .child(
            view()
                .bind_motion(&pop)
                .child(ui::face(&inv.name, None, 72.0))
                .child(
                    view()
                        .absolute()
                        .right(px(-2.0))
                        .bottom(px(-2.0))
                        .child(ui::badge_disc(
                            26.0,
                            ui::icon(Icon::Check, 16.0, || ui::tone_color(Tone::Success)),
                        )),
                ),
        )
        .child(
            ui::title(if inv.for_browser {
                format!("From {}", inv.name)
            } else {
                format!("To {}", inv.name)
            })
            .test_id("web-device")
            .text_center()
            .number_of_lines(2),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .child(ui::icon(Icon::Lock, 14.0, || ui::tone_color(Tone::Success)))
                .child(
                    text("Encrypted end to end")
                        .text_size(px(ui::size::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(|| ui::tone_color(Tone::Success)),
                ),
        )
}

/// The files to send: each on a row, Choose files and Write text under
/// them.
fn files_card(files: Signal<Vec<Held>>, total: impl Fn() -> u64 + Copy + 'static) -> View {
    let writing = signal(false);
    let none = move || files.with(|f| f.is_empty());
    view()
        .rounded(px(ui::radius::xl()))
        .bg(ui::surface)
        .overflow_hidden()
        .py(px(space::L))
        .gap(px(space::M))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .px(px(space::L))
                .child(ui::section("Files").flex_1())
                .child(muted(move || match files.with(|f| f.len()) {
                    0 => "Up to 512 MB per file.".to_owned(),
                    1 => format::bytes(total()),
                    n => format!("{n} files, {}", format::bytes(total())),
                })),
        )
        // The picture only while there is nothing else: not with the
        // text field open.
        .child(when(
            move || none() && !writing.get(),
            || view().items_center().child(ui::art(ui::Art::Drop, 136.0)),
        ))
        .child(dynamic(move || {
            let held = files.get();
            view().children(held.into_iter().enumerate().map(|(i, h)| {
                let name = h.0.name.clone();
                let len = h.0.bytes().len() as u64;
                ui::row(
                    ui::file_badge(&name, 36.0),
                    name.clone(),
                    move || format::bytes(len),
                    ui::round_btn(Icon::X, format!("Remove {name}"), Variant::Secondary, 28.0)
                        .test_id(&format!("web-remove-{i}"))
                        .on_press(move || {
                            files.update(|f| {
                                if i < f.len() {
                                    f.remove(i);
                                }
                            })
                        }),
                )
            }))
        }))
        .child(when(
            move || writing.get(),
            move || view().px(px(space::L)).child(write_text(files, writing)),
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap(px(space::S))
                .px(px(space::L))
                .child(
                    ui::icon_btn(Icon::Plus, "Add files", Variant::Secondary)
                        .test_id("web-choose")
                        .on_press(move || choose_files(files)),
                )
                .child(
                    ui::icon_btn(Icon::Pencil, "Write text", Variant::Secondary)
                        .test_id("web-text")
                        .on_press(move || writing.update(|w| *w = !*w)),
                ),
        )
}

/// Send, or Receive, floating at the bottom where a thumb rests, as
/// Home's two actions do: the main action's gradient, as wide as a phone.
fn action(
    pasted: Memo<Pasted>,
    files: Signal<Vec<Held>>,
    receiving: Memo<bool>,
    start: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let ready = move || matches!(pasted.get(), Pasted::Ready(_)) && files.with(|f| !f.is_empty());
    view()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .px(px(space::L))
        .pb_safe_area_plus(px(space::L))
        // Above the software keyboard while it shows, as a bar at the
        // bottom outside a scroll view (docs/keyboard).
        .mb_keyboard()
        .items_center()
        .child(dynamic(move || {
            let button = if receiving.get() {
                ui::hero_btn(Icon::Receive, "Receive", true).test_id("web-receive")
            } else {
                ui::hero_btn(Icon::Send, "Send", true)
                    .test_id("web-send")
                    .disabled(move || !ready())
            };
            // On the page's own color, so a dimmed Send never shows what
            // scrolls under it.
            view()
                .w_full()
                .max_w(px(520.0))
                .rounded(px(ui::radius::FULL))
                .bg(move || theme().background)
                .child(button.w_full().on_press(start))
        }))
}

/// Takes what the device of `inv` sends, and shows it to save.
fn receive(
    inv: Invitation,
    entry: Signal<String>,
    phase: Signal<Phase>,
    running: Signal<Running>,
) -> Spawned<()> {
    let device = inv.name.clone();
    phase.set(Phase::Connecting {
        device: device.clone(),
    });
    let update: Rc<dyn Fn(Update)> = {
        let device = device.clone();
        Rc::new(move |u| match u {
            Update::Connected { sas } => phase.set(Phase::Receiving {
                device: device.clone(),
                sas,
                got: 0,
                total: None,
            }),
            Update::Offered { total_bytes, .. } => phase.update(|p| {
                if let Phase::Receiving { total, .. } = p {
                    *total = Some(total_bytes);
                }
            }),
            Update::Got(n) => phase.update(|p| {
                if let Phase::Receiving { got, .. } = p {
                    *got = n;
                }
            }),
            Update::Sent(_) => {}
        })
    };
    let receiving = link().receive(browser_key(), inv, browser_name(&user_agent()), update);
    spawn(async move {
        let ended = receiving.await;
        running.set(Running::default());
        // Spent either way: the device makes a new one to send again.
        entry.set(String::new());
        phase.set(match ended {
            Ok(Received::Completed { files, failed }) => Phase::Received {
                device,
                files: Got(Rc::new(files)),
                failed,
            },
            Ok(Received::TooLarge { total_bytes }) => Phase::Failed {
                title: format!("Too much to take from {device}"),
                why: format!(
                    "A browser holds what it receives until it saves it: {} at most, and {device} \
                     offered {}. Send less at a time, or use the DexDrop app.",
                    format::bytes(dexdrop_web::MAX_RECEIVE),
                    format::bytes(total_bytes)
                ),
            },
            Ok(Received::Declined(reason)) => Phase::Failed {
                title: format!("{device} did not send"),
                why: reason.explain().to_owned(),
            },
            Ok(Received::Stopped) => Phase::Failed {
                title: format!("{device} stopped the transfer"),
                why: "Send again from the device for a new invitation.".to_owned(),
            },
            Err(why) => Phase::Failed {
                title: format!("Could not receive from {device}"),
                why,
            },
        });
    })
}

/// Text to send (FR-037): it goes as a text file named by its first line,
/// as from the apps.
fn write_text(files: Signal<Vec<Held>>, writing: Signal<bool>) -> impl IntoElement {
    let entry = signal(String::new());
    let add = move || {
        let text = entry.with_untracked(|e| e.clone());
        if text.trim().is_empty() {
            return;
        }
        let name = crate::pages::send::text_file_name(&text);
        files.update(|f| f.push(Held(OutFile::new(name, text.into_bytes(), Some(now())))));
        writing.set(false);
    };
    let rise = motion().entering(MotionPreset::FadeInUp);
    view()
        .bind_motion(&rise)
        .gap(px(space::S))
        .child(
            ui::field("Text", ui::FieldSize::Regular)
                .test_id("web-text-entry")
                .multiline(true)
                .min_h(px(120.0))
                .py(px(space::M))
                .auto_focus(true)
                .value(move || entry.get())
                .on_change(move |v: &str| entry.set(v.to_owned()))
                .placeholder("Write or paste text")
                .self_stretch(),
        )
        .child(
            ui::icon_btn(Icon::Plus, "Add the text", Variant::Primary)
                .test_id("web-add-text")
                .self_end()
                .disabled(move || entry.with(|e| e.trim().is_empty()))
                .on_press(add),
        )
}

/// The browser's file picker: whole files in memory, up to NSH's 512 MB
/// each (a larger one comes with its name and size only).
fn choose_files(files: Signal<Vec<Held>>) {
    use nsh_core::picker::{FilePickRequest, PickedStatus};
    let picked = pick_files(FilePickRequest::new(true, 0));
    spawn(async move {
        let picked = picked.await;
        let (read, too_large): (Vec<_>, Vec<_>) = picked
            .into_iter()
            .partition(|f| f.status != PickedStatus::TooLarge);
        if !too_large.is_empty() {
            let names: Vec<String> = too_large
                .iter()
                .map(|f| format!("{} ({})", f.name, format::bytes(f.len)))
                .collect();
            toast(
                NoticeKind::Error,
                format!(
                    "Too large to send from a browser (512 MB at most per file): {}",
                    names.join(", ")
                ),
            );
        }
        files.update(|held| {
            for f in read {
                let mtime = f
                    .last_modified
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                held.push(Held(OutFile::new(f.name, f.data, mtime)));
            }
        });
    });
}

/// The side of the progress ring, as a transfer's page draws it on a
/// phone.
const RING: f32 = 168.0;

/// One card for the step the transfer is on: reaching the device, the
/// number to compare, the progress ring, and how it ended. Each step's
/// card rises in.
fn progress(
    now: Phase,
    all: u64,
    phase: Signal<Phase>,
    cancel: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let rise = motion().entering(MotionPreset::FadeInUp);
    let card = ui::tile()
        .shadow_none()
        .bind_motion(&rise)
        .items_center()
        .gap(px(space::L))
        .px(px(space::L))
        .py(px(space::XXL));
    match now {
        Phase::Ready => card,
        Phase::Connecting { device } => card
            .child(ui::radar(RING, ui::face(&device, None, 72.0)))
            .child(
                ui::strong(format!("Reaching {device}…"))
                    .test_id("web-connecting")
                    .text_center(),
            )
            .child(cancel_btn(cancel)),
        Phase::Waiting { device, sas } => card
            .child(ui::face(&device, None, 72.0))
            .child(muted(format!("Check that {device} shows this number")).text_center())
            .child(sas_text(&sas))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::S))
                    .child(ui::spinner(16.0))
                    .child(
                        muted(format!("Waiting for {device} to accept…")).test_id("web-waiting"),
                    ),
            )
            .child(cancel_btn(cancel)),
        Phase::Sending { device, sas, .. } => {
            let sent = move || match phase.get() {
                Phase::Sending { sent, .. } => sent,
                _ => all,
            };
            let value = move || {
                if all == 0 {
                    1.0
                } else {
                    sent() as f64 / all as f64
                }
            };
            card.child(ring(value))
                .child(
                    ui::strong(format!("Sending to {device}"))
                        .test_id("web-sending")
                        .text_center(),
                )
                .child(muted(move || {
                    format!("{} of {}", format::bytes(sent()), format::bytes(all))
                }))
                .child(muted(format!("Verification number {sas}")))
                .child(cancel_btn(cancel))
        }
        Phase::Done {
            device,
            files,
            failed,
        } => card
            .child(outcome(ui::Art::Done))
            .child(
                ui::title(match files - failed.min(files) {
                    1 => format!("Sent 1 file to {device}"),
                    n => format!("Sent {n} files to {device}"),
                })
                .test_id("web-done")
                .text_center(),
            )
            .child(when(
                move || failed > 0,
                move || muted(format!("{failed} could not be saved on {device}.")).text_center(),
            ))
            .child(
                ui::icon_btn(Icon::Send, "Send more", Variant::Secondary)
                    .test_id("web-again")
                    .on_press(move || phase.set(Phase::Ready)),
            ),
        Phase::Receiving { device, sas, .. } => {
            let got = move || match phase.get() {
                Phase::Receiving { got, total, .. } => (got, total),
                _ => (0, None),
            };
            let value = move || match got() {
                (n, Some(all)) if all > 0 => n as f64 / all as f64,
                (_, Some(_)) => 1.0,
                _ => 0.0,
            };
            card.child(muted(format!("Check that {device} shows this number")).text_center())
                .child(sas_text(&sas))
                .child(ring(value))
                .child(
                    ui::strong(format!("Receiving from {device}"))
                        .test_id("web-receiving")
                        .text_center(),
                )
                .child(
                    muted(move || match got() {
                        (n, Some(all)) => {
                            format!("{} of {}", format::bytes(n), format::bytes(all))
                        }
                        _ => format!("Waiting for {device} to send…"),
                    })
                    .text_center(),
                )
                .child(cancel_btn(cancel))
        }
        Phase::Received {
            device,
            files,
            failed,
        } => received(card, device, files, failed, phase),
        Phase::Failed { title, why } => card
            .child(outcome(ui::Art::Failed))
            .child(ui::title(title).test_id("web-failed").text_center())
            .child(muted(why).text_center().w_full().max_w(px(380.0)))
            .child(
                ui::btn("Back", Variant::Secondary)
                    .test_id("web-again")
                    .on_press(move || phase.set(Phase::Ready)),
            ),
    }
}

/// The progress ring with its percentage in the middle, as a transfer's
/// page shows it.
fn ring(value: impl Fn() -> f64 + Copy + 'static) -> impl IntoElement {
    view()
        .size(px(RING))
        .items_center()
        .justify_center()
        .child(
            view()
                .absolute()
                .size_full()
                .child(ui::progress_ring(value, || Tone::Accent, RING)),
        )
        .child(
            text(move || format!("{}%", (value().clamp(0.0, 1.0) * 100.0).floor()))
                .tabular_nums()
                .accessible(false)
                .text_size(px(ui::size::HEADLINE))
                .font_weight(FontWeight::BOLD)
                .text_color(move || theme().foreground),
        )
}

/// How it ended, in the apps' illustration, popping in.
fn outcome(art: ui::Art) -> impl IntoElement {
    let pop = motion().entering(MotionPreset::ZoomIn);
    view().bind_motion(&pop).child(ui::art(art, 200.0))
}

/// What arrived: each file to save, or all of them. A browser keeps them
/// in memory until the page leaves; saving hands them to its downloads.
fn received(card: View, device: String, files: Got, failed: u64, phase: Signal<Phase>) -> View {
    let n = files.0.len();
    let all = files.clone();
    card.child(outcome(ui::Art::Done))
        .child(
            ui::title(match n {
                1 => format!("Received 1 file from {device}"),
                n => format!("Received {n} files from {device}"),
            })
            .test_id("web-received")
            .text_center(),
        )
        .child(when(
            move || failed > 0,
            move || muted(format!("{failed} did not arrive whole.")).text_center(),
        ))
        .child(
            view()
                .self_stretch()
                .rounded(px(ui::radius::lg()))
                .bg(move || theme().background)
                .overflow_hidden()
                .children(files.0.iter().enumerate().map(|(i, f)| {
                    let file = f.clone();
                    let len = f.data.len() as u64;
                    ui::row(
                        ui::file_badge(&f.name, 36.0),
                        f.name.clone(),
                        move || format::bytes(len),
                        ui::icon_btn(Icon::Receive, "Save", Variant::Secondary)
                            .test_id(&format!("web-save-{i}"))
                            .accessibility_label(format!("Save {}", f.name))
                            .on_press(move || link().save(&file)),
                    )
                })),
        )
        .child(when(
            move || n > 1,
            move || {
                let all = all.clone();
                ui::hero_btn(Icon::Receive, "Save all", true)
                    .test_id("web-save-all")
                    .self_stretch()
                    .on_press(move || {
                        let link = link();
                        for f in all.0.iter() {
                            link.save(f);
                        }
                    })
            },
        ))
        .child(
            ui::btn("Done", Variant::Secondary)
                .test_id("web-again")
                .on_press(move || phase.set(Phase::Ready)),
        )
}

/// The verification number, large, as the device shows it (FR-023).
fn sas_text(sas: &str) -> impl IntoElement {
    let pop = motion().entering(MotionPreset::ZoomIn);
    view().bind_motion(&pop).child(
        text(sas.to_owned())
            .test_id("web-sas")
            .text_size(px(ui::size::DISPLAY))
            .font_weight(FontWeight::BOLD)
            .letter_spacing(px(3.0))
            .text_color(move || theme().foreground)
            .label(format!("Verification number {sas}")),
    )
}

fn cancel_btn(cancel: impl Fn() + 'static) -> impl IntoElement {
    ui::btn("Cancel", Variant::Secondary)
        .test_id("web-cancel")
        .on_press(cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_named_as_people_know_them() {
        let cases = [
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:132.0) Gecko/20100101 Firefox/132.0",
                "Firefox on Windows",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15",
                "Safari on Mac",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
                "Edge on Windows",
            ),
            (
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
                "Chrome on Android",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0 Mobile/15E148 Safari/604.1",
                "Chrome on iPhone",
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                "Chrome on Linux",
            ),
            ("", "Web browser"),
        ];
        for (ua, name) in cases {
            assert_eq!(browser_name(ua), name, "{ua}");
        }
    }

    #[test]
    fn a_link_carries_its_invitation_after_the_hash() {
        assert_eq!(
            invitation_in("https://dexdrop.example/#DEXDROP1:ABC").as_deref(),
            Some("DEXDROP1:ABC")
        );
        assert_eq!(
            invitation_in("https://dexdrop.example/#dexdrop1:abc").as_deref(),
            Some("dexdrop1:abc")
        );
        assert_eq!(invitation_in("https://dexdrop.example/"), None);
        assert_eq!(invitation_in("https://dexdrop.example/#about"), None);
    }

    #[test]
    fn a_kept_key_reads_back() {
        let key = [7u8; 32];
        assert_eq!(key_from_hex(&dexdrop_core::hex(&key)), Some(key));
        assert_eq!(key_from_hex("zz"), None);
        assert_eq!(key_from_hex(&"g".repeat(64)), None);
    }

    #[test]
    fn only_invitations_with_a_relay_reach_a_browser() {
        assert_eq!(read_invitation("  ", 0), Pasted::Empty);
        assert!(matches!(
            read_invitation("hello", 0),
            Pasted::Unusable(why) if why.contains("not a DexDrop invitation")
        ));
        let mut inv = Invitation {
            peer_id: dexdrop_core::PeerId::from_ed25519_key(&[1u8; 32]),
            name: "Desk".into(),
            addrs: vec!["192.168.1.2:1".parse().unwrap()],
            token: [0; 16],
            expires: 100,
            remote: None,
            direct: None,
            for_browser: false,
        };
        assert!(matches!(
            read_invitation(&inv.encode(), 10),
            Pasted::Unusable(why) if why.starts_with("Desk cannot be reached")
        ));
        assert!(matches!(
            read_invitation(&inv.encode(), 200),
            Pasted::Unusable(why) if why.contains("expired")
        ));
        inv.remote = Some(dexdrop_core::invitation::RemoteHint {
            key: [1u8; 32],
            relay: Some("https://relay.example/".into()),
        });
        assert!(matches!(
            read_invitation(&inv.encode(), 10),
            Pasted::Ready(_)
        ));
    }
}
