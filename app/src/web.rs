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
pub(crate) const COLUMN: f32 = 520.0;

/// Which sheet is up over the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sheet {
    Closed,
    /// What to send: files or text.
    Add,
    /// The other device's invitation. `then_send`: Send was pressed with
    /// files chosen, so a usable invitation sends them at once.
    Invite {
        then_send: bool,
    },
}

/// The page: served by a device on the local network (its address an IP,
/// ADR-029: [`crate::web_local`]), or the one on the internet (ADR-012):
/// the apps' Home in a browser. The icon and name, which browser this is,
/// the radar with this browser in its middle and the device on a ring once
/// its invitation is pasted, the files, and Send and Receive floating where
/// a thumb rests. What to send and the invitation come up in sheets, as the
/// apps' *Enter a code* does; a transfer shows its steps on the page itself,
/// as the apps' transfer page.
pub fn page() -> impl IntoElement {
    // `None` until the page knows where it is.
    let served = signal(None::<Option<String>>);
    spawn(async move {
        let url = app_url().await.unwrap_or_default();
        served.set(Some(crate::web_local::device_at(&url).await));
    });
    dynamic(move || match served.get() {
        None => view().into_element(),
        Some(Some(origin)) => crate::web_local::page(origin).into_element(),
        Some(None) => internet_page().into_element(),
    })
}

fn internet_page() -> impl IntoElement {
    let entry = signal(String::new());
    let files = signal(Vec::<Held>::new());
    let phase = signal(Phase::Ready);
    let running = signal(Running::default());
    let sheet = signal(Sheet::Closed);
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
    // An invitation that reads, in its sheet: the sheet goes down. A
    // device's invitation to take its files receives at once (taking it in
    // was the tap), and so does one taken after Send with files chosen.
    let accept = move || {
        let Pasted::Ready(inv) = pasted.get_untracked() else {
            return;
        };
        let Sheet::Invite { then_send } = sheet.get_untracked() else {
            return;
        };
        sheet.set(Sheet::Closed);
        if inv.for_browser || (then_send && files.with_untracked(|f| !f.is_empty())) {
            start();
        }
    };
    // It is taken at once when it arrived whole (Paste, or pasted into the
    // field), not while it is typed: a part of one can read as a shorter
    // invitation. Typed, Return takes it.
    let whole = signal(false);
    effect(move || {
        if matches!(pasted.get(), Pasted::Ready(_)) && whole.get_untracked() {
            accept();
        }
    });
    // Send: what to send first, then the device, then it goes.
    let send = move || {
        if files.with_untracked(|f| f.is_empty()) {
            sheet.set(Sheet::Add);
        } else if !matches!(pasted.get_untracked(), Pasted::Ready(_)) {
            sheet.set(Sheet::Invite { then_send: true });
        } else {
            start();
        }
    };
    let cancel = move || {
        if let Some(task) = running.with_untracked(|r| r.0.as_ref().and_then(|c| c.take())) {
            task.cancel();
        }
        running.set(Running::default());
        phase.set(Phase::Ready);
    };

    // Which step the page is on: progress ticks do not change it, so a
    // step's view is built (and rises in) once.
    let step = computed(move || phase.with(step_of));
    // The insets as they are now: read in bindings, so rotating a phone or
    // its browser's bars moving keep the page clear of them (docs/safe
    // area); the paddings themselves are NSH's native safe-area styles.
    let insets = nsh_core::element::safe_area;
    let me = this_browser_name();

    view()
        .flex_1()
        .child(
            scroll().flex_1().bg(move || theme().background).child(
                view()
                    .w_full()
                    .max_w(move || -> Length {
                        let insets = insets();
                        px(COLUMN + insets.left.0 + insets.right.0).into()
                    })
                    // At least the window's height, so the footer rests at
                    // its foot, above the actions.
                    .min_h(move || -> Length { px(window().height.0).into() })
                    .self_center()
                    // The page's main content (`<main>` on the web).
                    .web_element(nsh_core::WebElement::Main)
                    .pl_safe_area_plus(px(space::L))
                    .pr_safe_area_plus(px(space::L))
                    .pt_safe_area_plus(px(space::L))
                    .gap(px(space::XL))
                    .child(header(me))
                    .child(dynamic(move || match step.get() {
                        Phase::Ready => home(me, pasted, entry, files, total, sheet).into_element(),
                        now => {
                            let all = files.with_untracked(|f| {
                                f.iter().map(|h| h.0.bytes().len() as u64).sum::<u64>()
                            });
                            progress(me, now, all, phase).into_element()
                        }
                    }))
                    .child(view().flex_1())
                    .child(footer())
                    // Room for the actions floating over the bottom.
                    .child(view().h(move || -> Length {
                        px(actions_height() + space::L + insets().bottom.0).into()
                    })),
            ),
        )
        .child(dynamic(move || {
            actions(step.get(), pasted, files, phase, send, cancel, sheet).into_element()
        }))
        .child(add_sheet(sheet, files, pasted))
        .child(invite_sheet(sheet, entry, pasted, whole, accept))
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

/// This browser's name, as a device will see it ("Chrome on Android"),
/// held for the page's parts that show it.
pub(crate) fn this_browser_name() -> ReadSignal<String> {
    signal(browser_name(&user_agent())).read_only()
}

/// The page's head, as the apps' Home on a phone: the icon and name
/// (the page's one `<h1>`), and under it which browser this is, on Home's
/// status capsule.
pub(crate) fn header(me: ReadSignal<String>) -> impl IntoElement {
    view()
        .items_center()
        .gap(px(space::M))
        .child(brand())
        .child(this_browser(me))
}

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

/// "Chrome on Android", the name the device sees, on the capsule Home's
/// "Visible as …" sits on, as wide as its words.
fn this_browser(me: ReadSignal<String>) -> impl IntoElement {
    view()
        .test_id("web-browser")
        .label(format!("This browser: {}", me.get_untracked()))
        .self_center()
        .max_w(px(360.0))
        .min_h(px(32.0))
        .flex_row()
        .items_center()
        .gap(px(space::S))
        .px(px(space::M))
        .rounded(px(ui::radius::FULL))
        .bg(ui::surface)
        .child(ui::dot(|| Tone::Success))
        .child(
            text(move || ui::fit(&me.get()))
                .flex_shrink(1.0)
                .number_of_lines(1)
                .accessible(false)
                .text_size(px(ui::size::SMALL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
}

/// This browser, in the middle of the radar, as Home's device: its avatar
/// (its initial, the web's globe on its badge) on a ring of the card's
/// color.
fn me_mark(me: ReadSignal<String>) -> impl IntoElement {
    view()
        .test_id("web-me")
        .p(px(4.0))
        .rounded(px(ui::radius::FULL))
        .bg(ui::surface)
        .shadow_md()
        .accessible(false)
        .child(ui::avatar(
            move || me.get(),
            || "web".to_owned(),
            || None,
            56.0,
        ))
}

/// The radar of the page: this browser in its middle, the device on its
/// middle ring once there is one (`device`), the sweep turning while
/// `looking`.
fn radar(
    me: ReadSignal<String>,
    device: impl Fn() -> Option<String> + 'static,
    looking: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let side = ui::radar_side();
    let name = computed(device);
    ui::radar_field(
        side,
        looking,
        me_mark(me),
        ui::orbiting(
            side,
            ui::ORBITER,
            move || {
                name.get().map(|_| ui::Orbit {
                    ring: 1,
                    angle: ui::spread(1, 0, 1),
                })
            },
            dynamic(move || match name.get() {
                Some(name) => view()
                    .test_id("web-device-mark")
                    .accessible(false)
                    .child(ui::face(&name, None, ui::ORBITER))
                    .into_element(),
                None => view().into_element(),
            }),
        ),
    )
}

/// Home, before anything is sent: the radar, what the page does (or the
/// device the invitation names), and the files chosen.
fn home(
    me: ReadSignal<String>,
    pasted: Memo<Pasted>,
    entry: Signal<String>,
    files: Signal<Vec<Held>>,
    total: impl Fn() -> u64 + Copy + 'static,
    sheet: Signal<Sheet>,
) -> impl IntoElement {
    // The device to send to: only an invitation that reads names one.
    let device = move || match pasted.get() {
        Pasted::Ready(inv) if !inv.for_browser => Some(inv.name.clone()),
        _ => None,
    };
    let none = move || device().is_none();
    view()
        .gap(px(space::XL))
        .child(hero("home", radar(me, device, none)))
        .child(heading(pasted, entry, sheet))
        .child(when(
            move || files.with(|f| !f.is_empty()),
            move || chosen_files(files, total, sheet),
        ))
}

/// What the page does, centered under the radar as Home's words are: the
/// device it sends to (and that only it can read what goes, and a way to
/// change it), else what to do.
fn heading(pasted: Memo<Pasted>, entry: Signal<String>, sheet: Signal<Sheet>) -> impl IntoElement {
    let named = computed(move || match pasted.get() {
        Pasted::Ready(inv) if !inv.for_browser => Some(inv.name.clone()),
        _ => None,
    });
    view()
        .items_center()
        .gap(px(space::XS))
        .child(
            ui::title(move || -> SharedString {
                match named.get() {
                    Some(name) => format!("To {name}").into(),
                    None => "Send and receive".into(),
                }
            })
            .test_id("web-title")
            .role(nsh_core::element::AccessibilityRole::Header)
            .accessibility_level(2u32)
            .number_of_lines(2)
            .text_center(),
        )
        .child(dynamic(move || match named.get() {
            Some(_) => view()
                .items_center()
                .gap(px(space::M))
                .child(
                    view()
                        .test_id("web-summary")
                        .web_element(nsh_core::WebElement::P)
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .child(ui::icon(Icon::Lock, 14.0, || ui::tone_color(Tone::Success)))
                        .child(
                            text("Encrypted end to end")
                                .text_size(px(ui::size::SMALL))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(|| ui::tone_color(Tone::Success)),
                        ),
                )
                .child(
                    ui::small_btn("Change", Variant::Secondary)
                        .test_id("web-change")
                        .accessibility_label("Change the device")
                        .on_press(move || {
                            entry.set(String::new());
                            sheet.set(Sheet::Invite { then_send: false });
                        }),
                )
                .into_element(),
            None => muted("With DexDrop on any phone or computer.")
                .test_id("web-summary")
                .web_element(nsh_core::WebElement::P)
                .text_center()
                .w_full()
                .max_w(px(320.0))
                .into_element(),
        }))
}

/// The files chosen, as the apps list a selection: each on a row with its
/// size and Remove, and Add more at the end.
fn chosen_files(
    files: Signal<Vec<Held>>,
    total: impl Fn() -> u64 + Copy + 'static,
    sheet: Signal<Sheet>,
) -> impl IntoElement {
    view()
        .gap(px(space::M))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .child(ui::section("Files").flex_1())
                .child(muted(move || match files.with(|f| f.len()) {
                    1 => format::bytes(total()),
                    n => format!("{n} files · {}", format::bytes(total())),
                })),
        )
        .child(
            ui::group()
                .test_id("web-files")
                .child(dynamic(move || {
                    let held = files.get();
                    view().children(held.into_iter().enumerate().map(|(i, h)| {
                        let name = h.0.name.clone();
                        let len = h.0.bytes().len() as u64;
                        view()
                            .child(when(move || i > 0, || ui::separator(64.0)))
                            .child(ui::row(
                                ui::file_badge(&name, 36.0),
                                name.clone(),
                                move || format::bytes(len),
                                ui::round_btn(
                                    Icon::X,
                                    format!("Remove {name}"),
                                    Variant::Secondary,
                                    28.0,
                                )
                                .test_id(&format!("web-remove-{i}"))
                                .on_press(move || {
                                    files.update(|f| {
                                        if i < f.len() {
                                            f.remove(i);
                                        }
                                    })
                                }),
                            ))
                    }))
                }))
                .child(ui::separator(64.0))
                .child(
                    ui::nav_row(
                        view()
                            .size(px(36.0))
                            .items_center()
                            .justify_center()
                            .child(ui::icon(Icon::Plus, 20.0, move || theme().primary)),
                        "Add more",
                        "",
                        move || sheet.set(Sheet::Add),
                    )
                    .test_id("web-add-more"),
                ),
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

/// The height of the actions at the bottom: one row of hero buttons, or
/// two above each other with large text.
fn actions_height() -> f32 {
    if ui::large_text() {
        2.0 * ui::HERO + space::M
    } else {
        ui::HERO
    }
}

/// What the step offers, floating at the bottom where a thumb rests, as
/// Home's Send and Receive do: Send and Receive before anything is chosen,
/// then Send alone; Cancel while it runs; Done (and Save) at its end.
fn actions(
    step: Phase,
    pasted: Memo<Pasted>,
    files: Signal<Vec<Held>>,
    phase: Signal<Phase>,
    send: impl Fn() + Copy + 'static,
    cancel: impl Fn() + Copy + 'static,
    sheet: Signal<Sheet>,
) -> impl IntoElement {
    let again = move || phase.set(Phase::Ready);
    let buttons: Vec<AnyElement> = match step {
        Phase::Ready => {
            let fresh = computed(move || {
                files.with(|f| f.is_empty()) && !matches!(pasted.get(), Pasted::Ready(_))
            });
            vec![
                dynamic(move || {
                    let send_btn = ui::hero_btn(Icon::Send, "Send", true)
                        .test_id("web-send")
                        .on_press(send);
                    if fresh.get() {
                        view()
                            .flex_1()
                            .flex_row()
                            .gap(px(space::M))
                            .style_when(ui::large_text, |s| s.flex_col())
                            .child(view().flex_1().child(send_btn))
                            .child(
                                view().flex_1().child(
                                    ui::hero_btn(Icon::Receive, "Receive", false)
                                        .test_id("web-receive")
                                        .on_press(move || {
                                            sheet.set(Sheet::Invite { then_send: false })
                                        }),
                                ),
                            )
                            .into_element()
                    } else {
                        view().flex_1().child(send_btn).into_element()
                    }
                })
                .into_element(),
            ]
        }
        Phase::Connecting { .. }
        | Phase::Waiting { .. }
        | Phase::Sending { .. }
        | Phase::Receiving { .. } => vec![
            ui::hero_btn(Icon::X, "Cancel", false)
                .test_id("web-cancel")
                .on_press(cancel)
                .into_element(),
        ],
        Phase::Done { .. } => vec![
            ui::hero_btn(Icon::Check, "Done", false)
                .test_id("web-again")
                .on_press(again)
                .into_element(),
        ],
        Phase::Failed { .. } => vec![
            ui::hero_btn(Icon::Refresh, "Try again", false)
                .test_id("web-again")
                .on_press(again)
                .into_element(),
        ],
        Phase::Received { files: got, .. } => {
            let n = got.0.len();
            vec![
                ui::hero_btn(Icon::Check, "Done", false)
                    .test_id("web-again")
                    .on_press(again)
                    .into_element(),
                ui::hero_btn(Icon::Receive, if n > 1 { "Save all" } else { "Save" }, true)
                    .test_id("web-save-all")
                    .on_press(move || {
                        let link = link();
                        for f in got.0.iter() {
                            link.save(f);
                        }
                    })
                    .into_element(),
            ]
        }
    };
    view()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .px(px(space::L))
        .pt(px(space::M))
        .pb_safe_area_plus(px(space::L))
        // On the page's own color: what scrolls under the bar goes out of
        // sight there rather than showing between the buttons.
        .bg(move || theme().background)
        // Above the software keyboard while it shows, as a bar at the
        // bottom outside a scroll view (docs/keyboard).
        .mb_keyboard()
        .items_center()
        .child(
            view()
                .w_full()
                .max_w(px(COLUMN - 2.0 * space::L))
                .flex_row()
                .gap(px(space::M))
                .style_when(ui::large_text, |s| s.flex_col())
                .children(
                    buttons
                        .into_iter()
                        .map(|b| view().flex_1().min_w(px(0.0)).child(b)),
                ),
        )
}

/// *What to send*: Files (the browser's picker) and Text, two tiles, as
/// the apps' sheets offer their ways. What is added goes on the page, and
/// with no device yet the invitation's sheet comes up next.
fn add_sheet(
    sheet: Signal<Sheet>,
    files: Signal<Vec<Held>>,
    pasted: Memo<Pasted>,
) -> impl IntoElement {
    // Added: on to the device, unless there is one.
    let next = move || {
        sheet.set(if matches!(pasted.get_untracked(), Pasted::Ready(_)) {
            Sheet::Closed
        } else {
            Sheet::Invite { then_send: true }
        })
    };
    ui::panel_sheet(
        "What to send",
        "web-add-close",
        move || sheet.get() == Sheet::Add,
        move || sheet.set(Sheet::Closed),
        add_form(sheet, files, next),
    )
}

fn add_form(
    sheet: Signal<Sheet>,
    files: Signal<Vec<Held>>,
    next: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let writing = signal(false);
    dynamic(move || {
        if writing.get() {
            return write_text(files, next).into_element();
        }
        view()
            .gap(px(space::M))
            .child(ui::tile_row(vec![
                ui::action_tile(Icon::File, "Files", Variant::Plain)
                    .bg(move || theme().muted)
                    .test_id("web-choose")
                    .on_press(move || {
                        // The sheet goes down first; the picker's answer
                        // arrives outside it.
                        sheet.set(Sheet::Closed);
                        Owner::detached().run(|| {
                            choose_files(files, move |added| {
                                if added > 0 {
                                    next();
                                }
                            })
                        });
                    })
                    .into_element(),
                ui::action_tile(Icon::Pencil, "Text", Variant::Plain)
                    .bg(move || theme().muted)
                    .test_id("web-text")
                    .on_press(move || writing.set(true))
                    .into_element(),
            ]))
            .child(
                muted("Up to 512 MB per file")
                    .text_size(px(ui::size::CAPTION))
                    .self_center(),
            )
            .into_element()
    })
}

/// *Invitation*: the field the other device's invitation goes in, Paste
/// inside its end, as the apps' *Enter a code*; why it will not do, under
/// it. One that reads takes the sheet down (`page`'s effect).
fn invite_sheet(
    sheet: Signal<Sheet>,
    entry: Signal<String>,
    pasted: Memo<Pasted>,
    whole: Signal<bool>,
    accept: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    ui::panel_sheet(
        "Invitation",
        "web-invite-close",
        move || matches!(sheet.get(), Sheet::Invite { .. }),
        move || sheet.set(Sheet::Closed),
        invite_form(entry, pasted, whole, accept),
    )
}

fn invite_form(
    entry: Signal<String>,
    pasted: Memo<Pasted>,
    whole: Signal<bool>,
    accept: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let unusable = move || matches!(pasted.get(), Pasted::Unusable(_));
    view()
        .gap(px(space::M))
        .child(muted("Copy it from DexDrop on the other device.").text_size(px(ui::size::SMALL)))
        .child(
            view()
                .self_stretch()
                .child(
                    ui::field("Invitation", ui::FieldSize::Regular)
                        .test_id("web-invitation")
                        // A phone's keyboard would cover the page: Paste is
                        // the way there. A computer types or pastes at once.
                        .auto_focus(!ui::mobile())
                        .value(move || entry.get())
                        .on_change(move |v: &str| {
                            // More than a character at once: pasted.
                            let was = entry.with_untracked(|e| e.chars().count());
                            whole.set(v.chars().count() > was + 1);
                            entry.set(v.to_owned());
                        })
                        .on_submit(move |_: &str| accept())
                        .return_key_type(ReturnKeyType::Go)
                        .placeholder("DEXDROP1:… or a link")
                        // An invitation, not words.
                        .auto_correct(false)
                        .auto_capitalize(AutoCapitalize::None)
                        .min_h(px(56.0))
                        // Room for Paste at its end.
                        .pr(px(56.0))
                        .self_stretch(),
                )
                .child(
                    view()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(space::S))
                        .justify_center()
                        .child(
                            ui::round_btn(Icon::Paste, "Paste", Variant::Primary, 40.0)
                                .test_id("web-paste")
                                .on_press(move || paste(entry, whole)),
                        ),
                ),
        )
        .child(when(unusable, move || {
            view()
                .flex_row()
                .gap(px(space::S))
                .child(ui::icon(Icon::Alert, 18.0, move || theme().destructive))
                .child(
                    text(move || match pasted.get() {
                        Pasted::Unusable(why) => why,
                        _ => String::new(),
                    })
                    .test_id("web-invitation-error")
                    .flex_1()
                    .text_size(px(ui::size::SMALL))
                    .text_color(move || theme().destructive),
                )
        }))
}

/// The clipboard's text into the field, whole.
fn paste(entry: Signal<String>, whole: Signal<bool>) {
    let pasted = clipboard_text();
    spawn(async move {
        let text = pasted.await;
        if text.trim().is_empty() {
            toast(NoticeKind::Info, "The clipboard has no text.");
        } else {
            whole.set(true);
            entry.set(text.trim().to_owned());
        }
    });
}

/// The side of the progress ring, as a transfer's page draws it on a
/// phone.
const RING: f32 = 200.0;

/// The step a transfer is on, on the page as the apps' transfer page shows
/// it: the radar while it reaches the device and while it asks (with the
/// number to compare), the progress ring while files go, and how it ended.
/// Each step's words rise in; its picture (radar, ring or outcome) does
/// not: it is one shared pair with the step's before it, and Home's radar,
/// so it stays or crossfades in place ([`hero`]).
fn progress(
    me: ReadSignal<String>,
    now: Phase,
    all: u64,
    phase: Signal<Phase>,
) -> impl IntoElement {
    let rise = motion().entering(MotionPreset::FadeInUp);
    let words = view()
        .bind_motion(&rise)
        .self_stretch()
        .items_center()
        .gap(px(space::M));
    let stage = |picture: View, words: View| {
        view()
            .items_center()
            .gap(px(space::M))
            .child(picture)
            .child(words)
    };
    let lines = |title: SharedString, id: &str| {
        ui::title(title)
            .test_id(id)
            .role(nsh_core::element::AccessibilityRole::Header)
            .accessibility_level(2u32)
            .number_of_lines(2)
            .text_center()
    };
    match now {
        Phase::Ready => view(),
        Phase::Connecting { device } => {
            let name = device.clone();
            stage(
                hero("connecting", radar(me, move || Some(name.clone()), || true)),
                words
                    .child(lines(
                        format!("Reaching {device}…").into(),
                        "web-connecting",
                    ))
                    .child(muted("Encrypted end to end").text_center()),
            )
        }
        Phase::Waiting { device, sas } => {
            let name = device.clone();
            stage(
                hero("waiting", radar(me, move || Some(name.clone()), || false)),
                words
                    .child(muted(format!("Check that {device} shows this number")).text_center())
                    .child(sas_text(&sas))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::S))
                            .child(ui::spinner(16.0))
                            .child(
                                muted(format!("Waiting for {device} to accept…"))
                                    .test_id("web-waiting"),
                            ),
                    ),
            )
        }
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
            stage(
                hero("sending", ring(value)),
                words
                    .child(lines(format!("Sending to {device}").into(), "web-sending"))
                    .child(muted(move || {
                        format!("{} of {}", format::bytes(sent()), format::bytes(all))
                    }))
                    .child(
                        muted(format!("Verification number {sas}"))
                            .text_size(px(ui::size::CAPTION)),
                    ),
            )
        }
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
            stage(
                hero("receiving", ring(value)),
                words
                    .child(lines(
                        format!("Receiving from {device}").into(),
                        "web-receiving",
                    ))
                    .child(
                        muted(move || match got() {
                            (n, Some(all)) => {
                                format!("{} of {}", format::bytes(n), format::bytes(all))
                            }
                            _ => format!("Waiting for {device} to send…"),
                        })
                        .text_center(),
                    )
                    .child(
                        muted(format!("Verification number {sas}"))
                            .text_size(px(ui::size::CAPTION)),
                    ),
            )
        }
        Phase::Done {
            device,
            files,
            failed,
        } => stage(
            hero("done", outcome(ui::Art::Done)),
            words
                .child(lines(
                    match files - failed.min(files) {
                        1 => format!("Sent 1 file to {device}"),
                        n => format!("Sent {n} files to {device}"),
                    }
                    .into(),
                    "web-done",
                ))
                .child(when(
                    move || failed > 0,
                    move || {
                        muted(format!("{failed} could not be saved on {device}.")).text_center()
                    },
                )),
        ),
        Phase::Received {
            device,
            files,
            failed,
        } => stage(
            hero("received", outcome(ui::Art::Done)),
            received(words, lines, device, files, failed),
        ),
        Phase::Failed { title, why } => stage(
            hero("failed", outcome(ui::Art::Failed)),
            words
                .child(lines(title.into(), "web-failed"))
                .child(muted(why).text_center().w_full().max_w(px(360.0))),
        ),
    }
}

/// What arrived: the files, each with Save when there are several (Save
/// all is at the bottom), under the outcome. A browser keeps them in
/// memory until the page leaves; saving hands them to its downloads.
fn received(
    words: View,
    lines: impl Fn(SharedString, &str) -> Text,
    device: String,
    files: Got,
    failed: u64,
) -> View {
    let n = files.0.len();
    words
        .child(lines(
            match n {
                1 => format!("Received 1 file from {device}"),
                n => format!("Received {n} files from {device}"),
            }
            .into(),
            "web-received",
        ))
        .child(when(
            move || failed > 0,
            move || muted(format!("{failed} did not arrive whole.")).text_center(),
        ))
        .child(ui::group().self_stretch().mt(px(space::S)).children(
            files.0.iter().enumerate().map(|(i, f)| {
                let file = f.clone();
                let len = f.data.len() as u64;
                view()
                    .child(when(move || i > 0, || ui::separator(64.0)))
                    .child(ui::row(
                        ui::file_badge(&f.name, 36.0),
                        f.name.clone(),
                        move || format::bytes(len),
                        when(
                            move || n > 1,
                            move || {
                                let file = file.clone();
                                ui::round_btn(
                                    Icon::Receive,
                                    format!("Save {}", file.name),
                                    Variant::Secondary,
                                    32.0,
                                )
                                .test_id(&format!("web-save-{i}"))
                                .on_press(move || link().save(&file))
                            },
                        ),
                    ))
            }),
        ))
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
/// as from the apps. `added` runs once it is on the list.
fn write_text(files: Signal<Vec<Held>>, added: impl Fn() + Copy + 'static) -> impl IntoElement {
    let entry = signal(String::new());
    let add = move || {
        let text = entry.with_untracked(|e| e.clone());
        if text.trim().is_empty() {
            return;
        }
        let name = crate::pages::send::text_file_name(&text);
        files.update(|f| f.push(Held(OutFile::new(name, text.into_bytes(), Some(now())))));
        added();
    };
    view()
        .gap(px(space::M))
        .child(
            ui::field("Text", ui::FieldSize::Regular)
                .test_id("web-text-entry")
                .multiline(true)
                .min_h(px(140.0))
                .py(px(space::M))
                .auto_focus(true)
                .value(move || entry.get())
                .on_change(move |v: &str| entry.set(v.to_owned()))
                .placeholder("Write or paste text")
                .self_stretch(),
        )
        .child(
            ui::icon_btn(Icon::Plus, "Add", Variant::Primary)
                .test_id("web-add-text")
                .self_stretch()
                .disabled(move || entry.with(|e| e.trim().is_empty()))
                .on_press(add),
        )
}

/// The browser's file picker: whole files in memory, up to NSH's 512 MB
/// each (a larger one comes with its name and size only). `then` hears how
/// many were added.
fn choose_files(files: Signal<Vec<Held>>, then: impl Fn(usize) + 'static) {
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
        let added = read.len();
        files.update(|held| {
            for f in read {
                let mtime = f
                    .last_modified
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                held.push(Held(OutFile::new(f.name, f.data, mtime)));
            }
        });
        then(added);
    });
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

/// The picture of Home and of each step (the radar, the progress ring, how
/// it ended), across the column: one shared pair from step to step
/// (`ui::shared_bounds`, docs/animation "Shared elements"). Across the
/// column and centered at both ends, so the old picture fades out and the
/// new one fades in where each is drawn while the space under them
/// changes to the new one's height: the radar gives way to the progress
/// ring so. NSH moves a pair only when its frames differ, so the radar
/// from Home to reaching and waiting (the same radar) stays where it is
/// rather than rising in again, and the ring gives way to the outcome (as
/// tall) at once, which pops in (`outcome`). `step` names it
/// (`ui::shared_bounds`'s `end`), each step's differing from the one
/// before, and its test id (`web-hero-sending`).
fn hero(step: &'static str, picture: impl IntoElement + 'static) -> View {
    ui::shared_bounds("web-hero", step)
        .test_id(&format!("web-hero-{step}"))
        .self_stretch()
        .items_center()
        .child(picture)
}

/// How it ended, in the apps' illustration, popping in.
fn outcome(art: ui::Art) -> impl IntoElement {
    let pop = motion().entering(MotionPreset::ZoomIn);
    view().bind_motion(&pop).child(ui::art(art, 200.0))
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
