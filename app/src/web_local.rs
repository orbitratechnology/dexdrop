//! The browser page served by a device on the local network (ADR-029):
//! opened at `http://<the device>:<port>`, with no internet. The device
//! lets this browser in first; then its files download as the browser's
//! own downloads (to disk, any size), and files chosen here go to it as
//! uploads, each the device's user accepts as a request.
//!
//! What it does goes through a [`Local`]: the page's own origin over HTTP
//! in a browser ([`Http`]), a stand-in in headless tests ([`use_local`]).

use std::{future::Future, pin::Pin, rc::Rc};

use dexdrop_core::{api::NoticeKind, format};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    state::toast,
    ui::{self, Icon, Tone, Variant, muted, space},
};

pub type Fut<T> = Pin<Box<dyn Future<Output = T>>>;

/// Who the device is and whether this browser is let in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hello {
    pub name: String,
    pub platform: String,
    pub avatar: Option<String>,
    /// `None` until the device's user answers.
    pub allowed: Option<bool>,
    pub files: u64,
    pub bytes: u64,
}

/// A file the device shares.
#[derive(Clone, Debug, PartialEq)]
pub struct Shared {
    pub path: String,
    pub size: u64,
}

/// A file chosen here to send: its name and size, and the browser's own
/// handle to it (a `File`, read as it uploads).
#[derive(Clone)]
pub struct Picked {
    pub name: String,
    pub size: u64,
    pub handle: Rc<dyn std::any::Any>,
}

impl PartialEq for Picked {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.size == other.size
            && Rc::ptr_eq(&self.handle, &other.handle)
    }
}

/// How the page reaches the device that served it.
pub trait Local {
    fn hello(&self, browser: &str) -> Fut<Result<Hello, String>>;
    fn files(&self, browser: &str) -> Fut<Result<Vec<Shared>, String>>;
    /// Starts the browser's download of file `index`.
    fn download(&self, browser: &str, index: usize, path: &str);
    /// The browser's file picker: the files chosen (none when cancelled).
    fn pick(&self) -> Fut<Vec<Picked>>;
    /// Offers `files`; the offer's id.
    fn offer(&self, browser: &str, files: &[(String, u64)]) -> Fut<Result<String, String>>;
    /// Where an offer stands: `waiting`, `accepted`, `declined`, `ended`
    /// (waits a while for it to change).
    fn offer_state(&self, browser: &str, offer: &str) -> Fut<Result<String, String>>;
    /// Sends one file of an accepted offer, saying how much went.
    fn upload(
        &self,
        browser: &str,
        offer: &str,
        index: usize,
        file: &Picked,
        progress: Rc<dyn Fn(u64)>,
    ) -> Fut<Result<(), String>>;
}

type MakeLocal = Box<dyn Fn() -> Rc<dyn Local> + Send + Sync>;

static LOCAL: std::sync::Mutex<Option<MakeLocal>> = std::sync::Mutex::new(None);

/// Puts what `make` makes in place of HTTP (headless tests; the page may
/// run on another thread than the test's).
pub fn use_local(make: impl Fn() -> Rc<dyn Local> + Send + Sync + 'static) {
    *LOCAL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(make));
}

fn local(origin: &str) -> Rc<dyn Local> {
    match LOCAL.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(make) => make(),
        None => Rc::new(Http(origin.trim_end_matches('/').to_string())),
    }
}

/// The page's origin when a device on the local network served it (its
/// host is an address): `http://192.168.1.23:8080`.
pub fn served_by_device(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let host_port = rest.split(['/', '?', '#']).next()?;
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        host_port.rsplit_once(':').map_or(host_port, |(h, _)| h)
    };
    let local = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok();
    local.then(|| format!("http://{host_port}"))
}

/// The origin of the device that served this page, when one did: the page's
/// host is an address, it carries no invitation, and `/dexdrop/hello`
/// answers there (a page served some other way from an address, a test's
/// server, is the internet one).
pub async fn device_at(url: &str) -> Option<String> {
    if url.contains("#DEXDROP1:") {
        return None;
    }
    let origin = served_by_device(url)?;
    local(&origin).hello(&browser_id()).await.ok()?;
    Some(origin)
}

/// This browser's id with the device: kept, so a device that let it in
/// knows it again while it shares.
fn browser_id() -> String {
    use nsh_core::storage::Storage;
    const ITEM: &str = "local-browser";
    if let Some(id) = Storage::get_item(ITEM).filter(|id| id.len() >= 8) {
        return id;
    }
    let id = dexdrop_core::hex(&dexdrop_web::new_secret()[..12]);
    let _ = Storage::set_item(ITEM, id.clone());
    id
}

#[derive(Clone, Debug, PartialEq)]
enum Sending {
    Chosen,
    Asking,
    Uploading { sent: u64, total: u64 },
    Done,
    Declined,
    Failed(String),
}

/// The page.
pub fn page(origin: String) -> impl IntoElement {
    let link = local(&origin);
    let id = browser_id();
    let hello = signal(None::<Result<Hello, String>>);
    let files = signal(Vec::<Shared>::new());
    // Asked until the device's user answers.
    {
        let (link, id) = (link.clone(), id.clone());
        spawn(async move {
            loop {
                let got = link.hello(&id).await;
                let answered = matches!(&got, Ok(h) if h.allowed.is_some()) || got.is_err();
                if let Ok(Hello {
                    allowed: Some(true),
                    files: n,
                    ..
                }) = &got
                    && *n > 0
                    && let Ok(list) = link.files(&id).await
                {
                    files.set(list);
                }
                hello.set(Some(got));
                if answered {
                    break;
                }
                timer(std::time::Duration::from_millis(1200)).await;
            }
        });
    }
    let body = move || match hello.get() {
        None => view()
            .items_center()
            .py(px(space::XXL))
            .child(ui::spinner(28.0))
            .into_element(),
        Some(Err(why)) => note(
            ui::Art::Failed,
            "This device stopped sharing",
            format!("Open the address it shows again. ({why})"),
        )
        .into_element(),
        Some(Ok(h)) => match h.allowed {
            None => note(
                ui::Art::Waiting,
                &format!("Waiting for {}", h.name),
                "Allow this browser on the device.".to_string(),
            )
            .test_id("local-waiting")
            .into_element(),
            Some(false) => note(
                ui::Art::Failed,
                &format!("{} did not allow this browser", h.name),
                "Ask again from the device.".to_string(),
            )
            .into_element(),
            Some(true) => ready(link.clone(), id.clone(), h, files).into_element(),
        },
    };
    view()
        .flex_1()
        .items_center()
        .px(px(space::L))
        .py(px(space::XL))
        .child(
            scroll().flex_1().w_full().child(
                view()
                    .w_full()
                    .max_w(px(crate::web::COLUMN))
                    .self_center()
                    .gap(px(space::L))
                    // The internet page's head: the icon and name, and which
                    // browser this is, as the device will see it.
                    .child(crate::web::header(crate::web::this_browser_name()))
                    .child(dynamic(body)),
            ),
        )
}

fn note(art: ui::Art, title: &str, line: String) -> View {
    view()
        .items_center()
        .gap(px(space::M))
        .py(px(space::XL))
        .child(ui::art(art, 160.0))
        .child(ui::title(title.to_string()).text_center())
        .child(muted(line).text_center())
}

fn ready(link: Rc<dyn Local>, id: String, h: Hello, files: Signal<Vec<Shared>>) -> View {
    let name = h.name.clone();
    view()
        .gap(px(space::L))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(ui::dot(|| Tone::Success))
                .child(muted(format!("Connected to {name} on this network"))),
        )
        .child(when(move || !files.with(|f| f.is_empty()), {
            let (link, id, name) = (link.clone(), id.clone(), h.name.clone());
            move || take(link.clone(), id.clone(), name.clone(), files)
        }))
        .child(give(link, id, h.name))
}

/// What the device shares: each file a row with Download; Download all.
fn take(link: Rc<dyn Local>, id: String, device: String, files: Signal<Vec<Shared>>) -> View {
    let all = {
        let (link, id) = (link.clone(), id.clone());
        move || {
            let list = files.get_untracked();
            for (i, f) in list.iter().enumerate() {
                link.download(&id, i, &f.path);
            }
            toast(NoticeKind::Info, "Your browser is downloading the files.");
        }
    };
    view()
        .gap(px(space::S))
        .child(ui::section(format!("From {device}")))
        .child(ui::group().test_id("local-files").children(
            files.get_untracked().into_iter().enumerate().map(|(i, f)| {
                let (link, id, path) = (link.clone(), id.clone(), f.path.clone());
                let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::M))
                    .px(px(space::L))
                    .min_h(px(56.0))
                    .child(ui::file_badge(&name, 28.0))
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                text(name)
                                    .number_of_lines(1)
                                    .text_color(move || theme().foreground),
                            )
                            .child(muted(format::bytes(f.size)).text_size(px(ui::size::CAPTION))),
                    )
                    .child(
                        ui::small_btn("Download", Variant::Secondary)
                            .test_id(&format!("local-download-{i}"))
                            .on_press(move || link.download(&id, i, &path)),
                    )
            }),
        ))
        .child(when(
            move || files.with(|f| f.len() > 1),
            move || {
                ui::icon_btn(Icon::Receive, "Download all", Variant::Primary)
                    .test_id("local-download-all")
                    .on_press(all.clone())
            },
        ))
}

/// Files chosen here, sent to the device once it accepts.
fn give(link: Rc<dyn Local>, id: String, device: String) -> View {
    let chosen = signal(Vec::<Picked>::new());
    let state = signal(Sending::Chosen);
    let pick = {
        let link = link.clone();
        move || {
            let link = link.clone();
            spawn(async move {
                let more = link.pick().await;
                if !more.is_empty() {
                    chosen.update(|c| c.extend(more));
                    state.set(Sending::Chosen);
                }
            });
        }
    };
    let send = {
        let (link, id) = (link.clone(), id.clone());
        move || {
            let files = chosen.get_untracked();
            if files.is_empty() {
                return;
            }
            let (link, id) = (link.clone(), id.clone());
            state.set(Sending::Asking);
            spawn(async move {
                let listed: Vec<(String, u64)> =
                    files.iter().map(|f| (f.name.clone(), f.size)).collect();
                let offer = match link.offer(&id, &listed).await {
                    Ok(o) => o,
                    Err(why) => return state.set(Sending::Failed(why)),
                };
                loop {
                    match link.offer_state(&id, &offer).await.as_deref() {
                        Ok("waiting") => continue,
                        Ok("accepted") => break,
                        Ok("declined") => return state.set(Sending::Declined),
                        Ok(_) => return state.set(Sending::Failed("The device stopped.".into())),
                        Err(why) => return state.set(Sending::Failed(why.to_string())),
                    }
                }
                let total: u64 = files.iter().map(|f| f.size).sum();
                let mut before = 0u64;
                state.set(Sending::Uploading { sent: 0, total });
                for (i, f) in files.iter().enumerate() {
                    let base = before;
                    let progress: Rc<dyn Fn(u64)> = Rc::new(move |n| {
                        state.set(Sending::Uploading {
                            sent: base + n,
                            total,
                        })
                    });
                    if let Err(why) = link.upload(&id, &offer, i, f, progress).await {
                        return state.set(Sending::Failed(why));
                    }
                    before += f.size;
                }
                chosen.set(Vec::new());
                state.set(Sending::Done);
            });
        }
    };
    let asking = device.clone();
    let words = move || match state.get() {
        Sending::Chosen => None,
        Sending::Asking => Some(format!("Waiting for {asking} to accept…")),
        Sending::Uploading { sent, total } => Some(format!(
            "Sending · {} of {}",
            format::bytes(sent),
            format::bytes(total)
        )),
        Sending::Done => Some("Sent.".into()),
        Sending::Declined => Some("They said no.".into()),
        Sending::Failed(why) => Some(format!("Not sent: {why}")),
    };
    let busy = move || matches!(state.get(), Sending::Asking | Sending::Uploading { .. });
    view()
        .gap(px(space::S))
        .child(ui::section(format!("Send to {device}")))
        .child(dynamic(move || {
            let list = chosen.get();
            if list.is_empty() {
                return muted("Choose files on this computer to send.")
                    .text_size(px(ui::size::SMALL))
                    .into_element();
            }
            ui::group()
                .test_id("local-chosen")
                .children(list.into_iter().map(|f| {
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::M))
                        .px(px(space::L))
                        .min_h(px(48.0))
                        .child(ui::file_badge(&f.name, 24.0))
                        .child(
                            text(f.name.clone())
                                .flex_1()
                                .min_w(px(0.0))
                                .number_of_lines(1),
                        )
                        .child(muted(format::bytes(f.size)).text_size(px(ui::size::CAPTION)))
                }))
                .into_element()
        }))
        .child(dynamic(move || {
            words().map(|w| {
                muted(w)
                    .test_id("local-sending")
                    .text_size(px(ui::size::SMALL))
                    .into_element()
            })
        }))
        .child(
            view()
                .flex_row()
                .gap(px(space::M))
                .child(
                    ui::icon_btn(Icon::Plus, "Choose files", Variant::Secondary)
                        .test_id("local-choose")
                        .flex_1()
                        .disabled(busy)
                        .on_press(pick),
                )
                .child(
                    ui::icon_btn(Icon::Paperplane, "Send", Variant::Primary)
                        .test_id("local-send")
                        .flex_1()
                        .disabled(move || busy() || chosen.with(|c| c.is_empty()))
                        .on_press(send),
                ),
        )
}

// ---------------------------------------------------------------- HTTP

/// The device that served the page, over HTTP at its origin.
struct Http(String);

impl Http {
    fn url(&self, path: &str, browser: &str) -> String {
        format!("{}{path}?b={browser}", self.0)
    }
}

fn read_json(body: &[u8]) -> Result<serde_json::Value, String> {
    serde_json::from_slice(body).map_err(|e| e.to_string())
}

async fn get_json(url: String) -> Result<serde_json::Value, String> {
    let res = fetch(nsh_core::platform::HttpRequest::get(url)).await?;
    if !res.ok() {
        return Err(String::from_utf8_lossy(&res.body).into_owned());
    }
    read_json(&res.body)
}

impl Local for Http {
    fn hello(&self, browser: &str) -> Fut<Result<Hello, String>> {
        let url = self.url("/dexdrop/hello", browser);
        Box::pin(async move {
            let v = get_json(url).await?;
            let Some(name) = v["name"].as_str() else {
                return Err("not a device".into());
            };
            Ok(Hello {
                name: name.to_string(),
                platform: v["platform"].as_str().unwrap_or("").to_string(),
                avatar: v["avatar"].as_str().map(str::to_string),
                allowed: v["allowed"].as_bool(),
                files: v["files"].as_u64().unwrap_or(0),
                bytes: v["bytes"].as_u64().unwrap_or(0),
            })
        })
    }

    fn files(&self, browser: &str) -> Fut<Result<Vec<Shared>, String>> {
        let url = self.url("/dexdrop/files", browser);
        Box::pin(async move {
            let v = get_json(url).await?;
            Ok(v.as_array()
                .map(|a| {
                    a.iter()
                        .map(|f| Shared {
                            path: f["path"].as_str().unwrap_or("").to_string(),
                            size: f["size"].as_u64().unwrap_or(0),
                        })
                        .collect()
                })
                .unwrap_or_default())
        })
    }

    fn download(&self, browser: &str, index: usize, path: &str) {
        let name = path.rsplit('/').next().unwrap_or(path);
        let url = format!(
            "{}/dexdrop/f/{index}/{}?b={browser}",
            self.0,
            name.replace(['?', '#', '/', '%'], "_")
        );
        #[cfg(target_arch = "wasm32")]
        browser::download(&url);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = url;
    }

    fn pick(&self) -> Fut<Vec<Picked>> {
        #[cfg(target_arch = "wasm32")]
        return Box::pin(browser::pick());
        #[cfg(not(target_arch = "wasm32"))]
        Box::pin(async { Vec::new() })
    }

    fn offer(&self, browser: &str, files: &[(String, u64)]) -> Fut<Result<String, String>> {
        let url = self.url("/dexdrop/offer", browser);
        let body = serde_json::json!({
            "files": files.iter().map(|(p, s)| serde_json::json!({"path": p, "size": s})).collect::<Vec<_>>()
        });
        Box::pin(async move {
            let req = nsh_core::platform::HttpRequest::post(url, body.to_string())
                .header("Content-Type", "application/json");
            let res = fetch(req).await?;
            if !res.ok() {
                return Err(String::from_utf8_lossy(&res.body).into_owned());
            }
            read_json(&res.body)?["offer"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "no offer".to_string())
        })
    }

    fn offer_state(&self, browser: &str, offer: &str) -> Fut<Result<String, String>> {
        let url = self.url(&format!("/dexdrop/offer/{offer}"), browser);
        Box::pin(async move {
            Ok(get_json(url).await?["state"]
                .as_str()
                .unwrap_or("ended")
                .to_string())
        })
    }

    fn upload(
        &self,
        browser: &str,
        offer: &str,
        index: usize,
        file: &Picked,
        progress: Rc<dyn Fn(u64)>,
    ) -> Fut<Result<(), String>> {
        let url = self.url(&format!("/dexdrop/up/{offer}/{index}"), browser);
        #[cfg(target_arch = "wasm32")]
        return Box::pin(browser::upload(url, file.handle.clone(), progress));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (url, file, progress);
            Box::pin(async { Err("only in a browser".to_string()) })
        }
    }
}

/// The browser's own file input, downloads and uploads (`XMLHttpRequest`:
/// it sends a `File` from disk as it reads it, with progress; NSH's picker
/// and `fetch` hold the whole file in memory).
#[cfg(target_arch = "wasm32")]
mod browser {
    use std::{cell::RefCell, rc::Rc};

    use wasm_bindgen::{JsCast, closure::Closure};

    use super::Picked;

    pub fn download(url: &str) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        if let Ok(link) = document
            .create_element("a")
            .map(|e| e.unchecked_into::<web_sys::HtmlAnchorElement>())
        {
            link.set_href(url);
            link.set_download("");
            link.click();
        }
    }

    pub async fn pick() -> Vec<Picked> {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return Vec::new();
        };
        let Ok(input) = document
            .create_element("input")
            .map(|e| e.unchecked_into::<web_sys::HtmlInputElement>())
        else {
            return Vec::new();
        };
        input.set_type("file");
        input.set_multiple(true);
        let (tx, rx) = futures_channel::oneshot::channel::<()>();
        let tx = Rc::new(RefCell::new(Some(tx)));
        let done = {
            let tx = tx.clone();
            Closure::<dyn FnMut()>::new(move || {
                if let Some(tx) = tx.borrow_mut().take() {
                    let _ = tx.send(());
                }
            })
        };
        input.set_onchange(Some(done.as_ref().unchecked_ref()));
        input
            .add_event_listener_with_callback("cancel", done.as_ref().unchecked_ref())
            .ok();
        input.click();
        let _ = rx.await;
        drop(done);
        let mut out = Vec::new();
        if let Some(list) = input.files() {
            for i in 0..list.length() {
                if let Some(file) = list.get(i) {
                    out.push(Picked {
                        name: file.name(),
                        size: file.size() as u64,
                        handle: Rc::new(file),
                    });
                }
            }
        }
        out
    }

    pub async fn upload(
        url: String,
        handle: Rc<dyn std::any::Any>,
        progress: Rc<dyn Fn(u64)>,
    ) -> Result<(), String> {
        let Some(file) = handle.downcast_ref::<web_sys::File>() else {
            return Err("not a file".into());
        };
        let xhr = web_sys::XmlHttpRequest::new().map_err(|e| format!("{e:?}"))?;
        xhr.open("PUT", &url).map_err(|e| format!("{e:?}"))?;
        // The browser's callbacks run outside NSH's reactive runtime, so they
        // only note what happened and wake this future; `progress` (which
        // sets signals) is called from its poll, inside the page's task.
        #[derive(Default)]
        struct Seen {
            loaded: Option<u64>,
            result: Option<Result<(), String>>,
            waker: Option<std::task::Waker>,
        }
        let seen = Rc::new(RefCell::new(Seen::default()));
        let note = {
            let seen = seen.clone();
            move |f: &dyn Fn(&mut Seen)| {
                let mut s = seen.borrow_mut();
                f(&mut s);
                if let Some(w) = s.waker.take() {
                    w.wake();
                }
            }
        };
        let on_progress = {
            let note = note.clone();
            Closure::<dyn FnMut(web_sys::ProgressEvent)>::new(move |e: web_sys::ProgressEvent| {
                let n = e.loaded() as u64;
                note(&|s| s.loaded = Some(n))
            })
        };
        if let Ok(upload) = xhr.upload() {
            upload.set_onprogress(Some(on_progress.as_ref().unchecked_ref()));
        }
        let finished = {
            let (note, xhr) = (note.clone(), xhr.clone());
            Closure::<dyn FnMut()>::new(move || {
                let ok = xhr.status().is_ok_and(|s| (200..300).contains(&s));
                let result = if ok {
                    Ok(())
                } else {
                    Err(xhr
                        .response_text()
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "The device refused it.".into()))
                };
                note(&|s| {
                    s.result.get_or_insert_with(|| result.clone());
                })
            })
        };
        let failed = Closure::<dyn FnMut()>::new(move || {
            note(&|s| {
                s.result
                    .get_or_insert_with(|| Err("The connection to the device broke.".into()));
            })
        });
        xhr.set_onload(Some(finished.as_ref().unchecked_ref()));
        xhr.set_onerror(Some(failed.as_ref().unchecked_ref()));
        xhr.send_with_opt_blob(Some(file))
            .map_err(|e| format!("{e:?}"))?;
        let result = std::future::poll_fn(|cx| {
            let (loaded, result) = {
                let mut s = seen.borrow_mut();
                s.waker = Some(cx.waker().clone());
                (s.loaded.take(), s.result.take())
            };
            if let Some(n) = loaded {
                progress(n);
            }
            match result {
                Some(r) => std::task::Poll::Ready(r),
                None => std::task::Poll::Pending,
            }
        })
        .await;
        drop((on_progress, finished, failed));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::served_by_device;

    #[test]
    fn a_page_served_by_a_device_is_at_an_address() {
        assert_eq!(
            served_by_device("http://192.168.1.23:8080/").as_deref(),
            Some("http://192.168.1.23:8080")
        );
        assert_eq!(
            served_by_device("http://[fe80::1]:8080/x").as_deref(),
            Some("http://[fe80::1]:8080")
        );
        assert!(served_by_device("https://dexdrop.vercel.app/#DEXDROP1:abc").is_none());
        assert!(served_by_device("http://example.com:8080/").is_none());
    }
}
