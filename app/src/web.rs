//! DexDrop in a browser (FR-083, docs/ARCHITECTURE.md ADR-012): the web
//! build's one page. A browser cannot find nearby devices or open
//! connections of its own, so it sends to a device with that device's
//! invitation, through the device's Iroh relay, end-to-end encrypted: paste
//! the invitation (or open a link that carries it), choose files, check
//! the number both screens show, and the device accepts.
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
use dexdrop_web::{OutFile, Sent};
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
}

/// A sending in progress, to its end.
pub type Sending = Pin<Box<dyn Future<Output = Result<Sent, String>>>>;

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
            "This is not a DexDrop invitation. On the device, open Receive and copy its invitation."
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

/// The page.
pub fn page() -> impl IntoElement {
    let entry = signal(String::new());
    let files = signal(Vec::<Held>::new());
    let phase = signal(Phase::Ready);
    let running = signal(Running::default());
    // An invitation in the page's address (`…/#DEXDROP1:…`) fills it in.
    spawn(async move {
        if let Some(text) = app_url().await.as_deref().and_then(invitation_in)
            && entry.with_untracked(|e| e.is_empty())
        {
            entry.set(text);
        }
    });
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
    let cancel = move || {
        if let Some(task) = running.with_untracked(|r| r.0.as_ref().and_then(|c| c.take())) {
            task.cancel();
        }
        running.set(Running::default());
        phase.set(Phase::Ready);
    };

    scroll().flex_1().bg(move || theme().background).child(
        view()
            .w_full()
            .max_w(px(560.0))
            .self_center()
            .px(px(space::L))
            .py(px(space::XXL))
            .gap(px(space::XL))
            .child(heading())
            .child(dynamic(move || match phase.get() {
                Phase::Ready => choose(entry, pasted, files, total, start).into_element(),
                other => progress(other, total, phase, cancel).into_element(),
            })),
    )
}

fn heading() -> impl IntoElement {
    view()
        .gap(px(space::S))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(ui::soft_glyph(Icon::Send, Tone::Accent, 40.0))
                .child(ui::title("Send to a device").test_id("web-title")),
        )
        .child(
            muted(
                "From this browser to a phone or computer with DexDrop, over the internet. \
                 Encrypted end to end: only that device can read what you send.",
            )
            .w_full(),
        )
}

/// The invitation, the files and Send.
fn choose(
    entry: Signal<String>,
    pasted: Memo<Pasted>,
    files: Signal<Vec<Held>>,
    total: impl Fn() -> u64 + Copy + 'static,
    start: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let ready = move || matches!(pasted.get(), Pasted::Ready(_)) && files.with(|f| !f.is_empty());
    let writing = signal(false);
    view()
        .gap(px(space::XL))
        .child(
            view()
                .gap(px(space::S))
                .child(ui::section("Device"))
                .child(
                    ui::field("Invitation", ui::FieldSize::Regular)
                        .test_id("web-invitation")
                        .value(move || entry.get())
                        .on_change(move |v: &str| entry.set(v.to_owned()))
                        .placeholder("DEXDROP1:…")
                        .self_stretch(),
                )
                .child(dynamic(move || match pasted.get() {
                    Pasted::Empty => muted(
                        "On the device, open Receive and choose Copy invitation, then paste it here.",
                    )
                    .w_full()
                    .into_element(),
                    Pasted::Ready(inv) => view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::S))
                        .child(ui::soft_glyph(Icon::Check, Tone::Success, 24.0))
                        .child(
                            ui::body(format!("To {}", inv.name))
                                .test_id("web-device")
                                .number_of_lines(1),
                        )
                        .into_element(),
                    Pasted::Unusable(why) => text(why)
                        .test_id("web-invitation-error")
                        .text_size(px(ui::size::SMALL))
                        .text_color(move || theme().destructive)
                        .w_full()
                        .into_element(),
                }))
                .child(
                    ui::icon_btn(Icon::Copy, "Paste", Variant::Secondary)
                        .test_id("web-paste")
                        .self_start()
                        .on_press(move || {
                            let pasted = clipboard_string();
                            spawn(async move {
                                let text = pasted.await;
                                if text.trim().is_empty() {
                                    toast(NoticeKind::Info, "The clipboard has no text.");
                                } else {
                                    entry.set(text.trim().to_owned());
                                }
                            });
                        }),
                ),
        )
        .child(
            view()
                .gap(px(space::S))
                .child(ui::section("Files"))
                .child(dynamic(move || {
                    let held = files.get();
                    if held.is_empty() {
                        return muted("Up to 512 MB per file.").into_element();
                    }
                    ui::group()
                        .children(held.into_iter().enumerate().map(|(i, h)| {
                            let name = h.0.name.clone();
                            let len = h.0.bytes().len() as u64;
                            ui::row(
                                ui::file_badge(&name, 32.0),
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
                        .into_element()
                }))
                .child(when(
                    move || files.with(|f| f.len() > 1),
                    move || muted(move || format!("{} in all", format::bytes(total()))),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(space::S))
                        .child(
                            ui::icon_btn(Icon::Plus, "Choose files", Variant::Secondary)
                                .test_id("web-choose")
                                .on_press(move || choose_files(files)),
                        )
                        .child(
                            ui::icon_btn(Icon::Pencil, "Write text", Variant::Secondary)
                                .test_id("web-text")
                                .on_press(move || writing.update(|w| *w = !*w)),
                        ),
                )
                .child(when(move || writing.get(), move || write_text(files, writing))),
        )
        .child(
            ui::icon_btn(Icon::Send, "Send", Variant::Primary)
                .test_id("web-send")
                .self_stretch()
                .disabled(move || !ready())
                .on_press(start),
        )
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
    view()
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
            ui::icon_btn(Icon::Plus, "Add the text", Variant::Secondary)
                .test_id("web-add-text")
                .self_start()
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

/// Connecting, the number to compare, the progress, and how it ended.
fn progress(
    now: Phase,
    total: impl Fn() -> u64 + Copy + 'static,
    phase: Signal<Phase>,
    cancel: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let card = ui::group()
        .p(px(space::XL))
        .gap(px(space::L))
        .items_center();
    match now {
        Phase::Ready => card,
        Phase::Connecting { device } => card
            .child(ui::spinner(32.0))
            .child(ui::body(format!("Reaching {device}…")).test_id("web-connecting"))
            .child(cancel_btn(cancel)),
        Phase::Waiting { device, sas } => card
            .child(muted(format!("Check that {device} shows this number")).text_center())
            .child(sas_text(&sas))
            .child(
                muted(format!("Waiting for {device} to accept…"))
                    .test_id("web-waiting")
                    .text_center(),
            )
            .child(cancel_btn(cancel)),
        Phase::Sending { device, sas, .. } => {
            let all = total();
            let sent = move || match phase.get() {
                Phase::Sending { sent, .. } => sent,
                _ => all,
            };
            card.child(sas_text(&sas))
                .child(ui::body(format!("Sending to {device}")).test_id("web-sending"))
                .child(view().self_stretch().child(ui::progress(
                    move || {
                        if all == 0 {
                            1.0
                        } else {
                            sent() as f64 / all as f64
                        }
                    },
                    true,
                )))
                .child(muted(move || {
                    format!("{} of {}", format::bytes(sent()), format::bytes(all))
                }))
                .child(cancel_btn(cancel))
        }
        Phase::Done {
            device,
            files,
            failed,
        } => card
            .child(ui::soft_glyph(Icon::Check, Tone::Success, 48.0))
            .child(
                ui::strong(match files - failed.min(files) {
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
                ui::btn("Send more", Variant::Secondary)
                    .test_id("web-again")
                    .on_press(move || phase.set(Phase::Ready)),
            ),
        Phase::Failed { title, why } => card
            .child(ui::soft_glyph(Icon::Alert, Tone::Danger, 48.0))
            .child(ui::strong(title).test_id("web-failed").text_center())
            .child(muted(why).text_center())
            .child(
                ui::btn("Back", Variant::Secondary)
                    .test_id("web-again")
                    .on_press(move || phase.set(Phase::Ready)),
            ),
    }
}

/// The verification number, large, as the device shows it (FR-023).
fn sas_text(sas: &str) -> impl IntoElement {
    text(sas.to_owned())
        .test_id("web-sas")
        .text_size(px(ui::size::DISPLAY))
        .font_weight(FontWeight::BOLD)
        .letter_spacing(px(3.0))
        .text_color(move || theme().foreground)
        .label(format!("Verification number {sas}"))
}

fn cancel_btn(cancel: impl Fn() + 'static) -> impl IntoElement {
    ui::btn("Cancel", Variant::Plain)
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
