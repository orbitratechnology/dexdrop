//! Sharing with a browser on the local network (docs/ARCHITECTURE.md
//! ADR-028), as Xender Web does: this device serves the page and the files
//! itself, so a computer's browser opens `http://192.168.1.23:8080` with no
//! internet. Started from Send (the selection to download) or Receive (only
//! to receive); the internet page (ADR-012) stays the way when there is no
//! network in common.
//!
//! The sheet shows the address to type (and a QR code for a phone's
//! browser), each browser that opened it with Allow / Not now, a network
//! to make when there is no Wi-Fi in common (its name, password and Wi-Fi
//! QR code), the internet instead, and Stop.

use dexdrop_core::api::{Command, DirectState, WebBrowser, WebShare};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    bridge,
    state::engine,
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// Where the sheet is: closed, asked for (the engine reads the files and
/// binds its port), or showing what the engine shares.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Opened(pub bool);

fn opened() -> Signal<Opened> {
    global::<Opened>()
}

/// The page this build serves, or a test's (`set_web_page_for_tests`).
#[cfg(not(target_arch = "wasm32"))]
pub fn page() -> &'static [dexdrop_net::webbundle::Asset] {
    PAGE.get()
        .copied()
        .unwrap_or(dexdrop_net::webbundle::BUNDLE)
}

#[cfg(not(target_arch = "wasm32"))]
static PAGE: std::sync::OnceLock<&'static [dexdrop_net::webbundle::Asset]> =
    std::sync::OnceLock::new();

/// Tests: the page served (headless builds have none).
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub fn set_web_page_for_tests(page: &'static [dexdrop_net::webbundle::Asset]) {
    let _ = PAGE.set(page);
}

/// Whether this build can share with a browser (it has the page).
pub fn available() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return page().iter().any(|a| a.path == "/index.html");
    #[cfg(target_arch = "wasm32")]
    false
}

/// Starts sharing `paths` (none: only receiving) and shows the sheet.
pub fn start(paths: Vec<std::path::PathBuf>) {
    opened().set(Opened(true));
    bridge::send(Command::StartWebShare { paths });
}

fn stop() {
    opened().set(Opened(false));
    bridge::send(Command::StopWebShare);
}

/// Whether the sheet shows (the shell's keys stay off the page meanwhile).
pub fn showing() -> bool {
    opened().get().0
}

fn share() -> Option<WebShare> {
    engine::web_share().with(|engine::WebShareState(s)| s.clone())
}

/// The row that starts it, for Send's and Receive's groups: "A browser on
/// this network", where the build has the page.
pub fn row(
    id: &'static str,
    subtitle: &'static str,
    on_press: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    when(available, move || {
        ui::nav_row(
            ui::glyph(Icon::Monitor, 30.0),
            "A browser on this network",
            subtitle,
            on_press.clone(),
        )
        .test_id(id)
    })
}

/// The sheet, mounted by the shell.
pub fn sheet() -> impl IntoElement {
    // Stopped by the engine (half an hour with no request, or it could not
    // start): the sheet goes too.
    let was = signal(false);
    effect(move || {
        let on = engine::web_share().with(|engine::WebShareState(s)| s.is_some());
        if was.get_untracked() && !on {
            opened().set(Opened(false));
        }
        was.set(on);
    });
    ui::panel_sheet(
        "Share with a browser",
        "webshare-close",
        move || opened().get().0,
        stop,
        dynamic(move || match share() {
            None => view()
                .items_center()
                .py(px(space::XL))
                .child(ui::spinner(24.0))
                .into_element(),
            Some(s) => content(s).into_element(),
        }),
    )
}

fn content(s: WebShare) -> impl IntoElement {
    let url = s.urls.first().cloned().unwrap_or_default();
    let others: Vec<String> = s.urls.iter().skip(1).take(2).cloned().collect();
    let waiting: Vec<WebBrowser> = s
        .browsers
        .iter()
        .filter(|b| b.allowed.is_none())
        .cloned()
        .collect();
    let allowed: Vec<WebBrowser> = s
        .browsers
        .iter()
        .filter(|b| b.allowed == Some(true))
        .cloned()
        .collect();
    let what = if s.files == 0 {
        "It can send you files.".to_string()
    } else {
        format!(
            "It can download {} and send you files.",
            dexdrop_core::format::item_count(s.files, 0)
        )
    };
    view()
        .gap(px(space::L))
        // Someone opened the page: asked first.
        .children(waiting.into_iter().map(|b| asking(b, what.clone())))
        .child(address(url.clone(), others, s.urls.is_empty()))
        .children(network(&s))
        .child(when(
            move || !allowed.is_empty(),
            {
                let allowed = s
                    .browsers
                    .iter()
                    .filter(|b| b.allowed == Some(true))
                    .map(|b| b.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::S))
                        .child(ui::dot(|| Tone::Success))
                        .child(
                            muted(format!("Connected: {allowed}"))
                                .text_size(px(ui::size::SMALL))
                                .number_of_lines(2),
                        )
                }
            },
        ))
        .child(
            muted(
                "Files move over this Wi\u{2011}Fi without encryption. On DexDrop's own Wi\u{2011}Fi, its password protects them.",
            )
            .text_size(px(ui::size::CAPTION)),
        )
        .child(fallback(s.files > 0))
        .child(
            ui::icon_btn(Icon::X, "Stop sharing", Variant::Secondary)
                .test_id("webshare-stop")
                .on_press(stop),
        )
}

/// A browser asking to come in, as a request card: its name and address,
/// what it can do, Not now / Allow.
fn asking(b: WebBrowser, what: String) -> impl IntoElement {
    let (deny, allow) = (b.id.clone(), b.id.clone());
    view()
        .test_id("webshare-asking")
        .gap(px(space::M))
        .p(px(space::L))
        .rounded(px(ui::radius::lg()))
        .bg(move || theme().muted)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(ui::soft_glyph(Icon::Globe, Tone::Accent, 40.0))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            text(format!("{} wants to connect", b.name))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(ui::size::BODY))
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            muted(format!("{} · {what}", b.addr)).text_size(px(ui::size::CAPTION)),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .gap(px(space::M))
                .child(
                    ui::btn("Not now", Variant::Secondary)
                        .test_id("webshare-deny")
                        .flex_1()
                        .on_press(move || {
                            bridge::send(Command::AllowBrowser {
                                id: deny.clone(),
                                allow: false,
                            })
                        }),
                )
                .child(
                    ui::btn("Allow", Variant::Primary)
                        .test_id("webshare-allow")
                        .flex_1()
                        .on_press(move || {
                            bridge::send(Command::AllowBrowser {
                                id: allow.clone(),
                                allow: true,
                            })
                        }),
                ),
        )
}

/// What to type in the browser, large, with Copy, and a QR code for a
/// phone's browser.
fn address(url: String, others: Vec<String>, none: bool) -> impl IntoElement {
    if none {
        return view()
            .child(
                muted("This device is not on a network. Make one below, or turn on Wi\u{2011}Fi.")
                    .text_size(px(ui::size::SMALL)),
            )
            .into_element();
    }
    let shown = url.trim_start_matches("http://").to_string();
    let copied = url.clone();
    let qr = dexdrop_core::invitation::qr_matrix(&url);
    view()
        .gap(px(space::M))
        .child(muted("On the computer, open this in a browser:").text_size(px(ui::size::SMALL)))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(
                    text(shown)
                        .test_id("webshare-url")
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(ui::size::HEADLINE))
                        .font_weight(FontWeight::BOLD)
                        .tabular_nums()
                        .selectable(true)
                        .text_color(move || theme().foreground),
                )
                .child(
                    ui::round_btn(Icon::Copy, "Copy address", Variant::Secondary, 40.0)
                        .test_id("webshare-copy")
                        .on_press(move || crate::state::copy(copied.clone(), "Address copied.")),
                ),
        )
        .children(others.into_iter().map(|o| {
            muted(format!("or {}", o.trim_start_matches("http://")))
                .text_size(px(ui::size::CAPTION))
                .selectable(true)
        }))
        .children(qr.map(|(width, modules)| {
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(
                    view()
                        .test_id("webshare-qr")
                        .child(ui::qr(width, modules, 96.0)),
                )
                .child(
                    muted("On a phone, scan this to open it.")
                        .flex_1()
                        .text_size(px(ui::size::CAPTION)),
                )
        }))
        .into_element()
}

/// The network to join when there is no Wi-Fi in common: the one this
/// device hosts (its name, password and Wi-Fi QR code), or the row that
/// makes one where it can.
fn network(s: &WebShare) -> Option<View> {
    if let Some(n) = &s.network {
        let qr = dexdrop_core::invitation::qr_matrix(&n.wifi_qr());
        let (ssid, pass) = (n.ssid.clone(), n.passphrase.clone());
        return Some(
            view()
                .test_id("webshare-network")
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .p(px(space::M))
                .rounded(px(ui::radius::lg()))
                .bg(move || theme().muted)
                .children(qr.map(|(w, m)| ui::qr(w, m, 88.0)))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            muted("First, join this Wi\u{2011}Fi:")
                                .text_size(px(ui::size::CAPTION)),
                        )
                        .child(
                            text(ssid)
                                .font_weight(FontWeight::SEMIBOLD)
                                .selectable(true)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            muted(format!("Password: {pass}"))
                                .text_size(px(ui::size::SMALL))
                                .selectable(true),
                        ),
                ),
        );
    }
    let can_host = engine::status().with(|engine::EngineStatus(st)| {
        st.as_ref()
            .is_some_and(|st| !matches!(st.direct, DirectState::Unavailable))
    });
    can_host.then(|| {
        ui::group().child(
            ui::nav_row(
                ui::glyph(Icon::Wifi, 30.0),
                "No Wi\u{2011}Fi in common? Make one",
                "",
                || bridge::send(Command::HostDirectLink),
            )
            .test_id("webshare-make-network"),
        )
    })
}

/// The internet page instead (ADR-012), for a computer on another network:
/// what Send's "Show an invitation" does.
fn fallback(sending: bool) -> impl IntoElement {
    let internet = move || {
        engine::status().with(|engine::EngineStatus(st)| st.as_ref().is_some_and(|st| st.internet))
    };
    when(
        move || sending && internet(),
        || {
            ui::group().child(
                ui::nav_row(
                    ui::glyph(Icon::Globe, 30.0),
                    "On another network? Send over the internet",
                    "",
                    || {
                        opened().set(Opened(false));
                        bridge::send(Command::StopWebShare);
                        crate::pages::send::send_to(dexdrop_core::api::Target::Browser);
                    },
                )
                .test_id("webshare-internet"),
            )
        },
    )
}
