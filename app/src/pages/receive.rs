//! Receiving: this device's pass (its avatar, name and readiness, with the
//! QR code and the code for devices that cannot see it, FR-020), the
//! invitation to copy, and the other ways round, all on one screen.

use dexdrop_core::{
    api::{Command, DirectState},
    invitation::Band,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::state::engine;
use crate::{
    bridge,
    pages::{body, send},
    ui::{self, Icon, Variant, muted, space},
};

/// What a screen reader says for the code: "Pairing code: 9 S V Y, W F X Y".
pub fn spoken_code(shown: &str) -> String {
    if !shown.chars().any(|c| c.is_ascii_alphanumeric()) {
        return "Pairing code: not ready yet".into();
    }
    let halves: Vec<String> = shown
        .split('-')
        .map(|half| half.chars().map(String::from).collect::<Vec<_>>().join(" "))
        .collect();
    format!("Pairing code: {}", halves.join(", "))
}

/// The QR code's side where it is not as wide as its card (a shown
/// invitation), and Receive's until its card is measured.
pub fn qr_side() -> f32 {
    let height = nsh_core::element::window().height.0;
    if height < 700.0 {
        148.0
    } else if height < 800.0 {
        168.0
    } else {
        196.0
    }
}

/// This device's name, as others see it.
fn my_name() -> String {
    engine::status().with(|engine::EngineStatus(status)| {
        status
            .as_ref()
            .map(|s| s.device_name.clone())
            .unwrap_or_default()
    })
}

/// A pass for this device (Receive, a shown invitation): its avatar on the
/// card's edge, its name, `status` under it, then `content` (the QR code).
pub fn my_pass(status: impl IntoElement, content: impl IntoElement) -> View {
    let platform = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.platform.clone())
                .unwrap_or_default()
        })
    };
    let side = 72.0;
    ui::pass(
        ui::avatar(my_name, platform, crate::state::my_avatar, side),
        side,
        view()
            .self_stretch()
            .items_center()
            .gap(px(space::M))
            .child(
                view()
                    .self_stretch()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        text(my_name)
                            .w_full()
                            .text_center()
                            .number_of_lines(1)
                            .text_size(px(ui::size::SECTION))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
                    )
                    .child(status),
            )
            .child(content),
    )
}

/// A status line under a pass's name: a mark, then a few words.
pub fn status_line(
    mark: impl IntoElement,
    words: impl IntoReactive<SharedString> + 'static,
) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(mark)
        .child(
            muted(words)
                .text_size(px(ui::size::SMALL))
                .number_of_lines(1),
        )
}

pub fn page() -> impl IntoElement {
    // A fresh code and invitation whenever the page shows (coming back to
    // it from another tab too); they end when the user leaves it. Asked for
    // after this update, so a page shown again in place gets its new code
    // after the old one closed.
    spawn(async {
        bridge::send(Command::CreateCode);
        bridge::send(Command::CreateInvitation);
    });
    // Others find this device over Bluetooth and Wi-Fi: what is off is
    // asked for (not what the user said no to since the app came to the
    // front; ADR-021).
    crate::radios::need(false);
    cleanup(|| {
        bridge::send(Command::CloseInvitations);
        take_sheet().set(TakeSheet(false));
    });
    let visible = move || {
        engine::status()
            .with(|engine::EngineStatus(status)| status.as_ref().is_some_and(|s| s.visible))
    };
    body(
        view()
            .gap(px(space::L))
            .items_center()
            .child(my_pass(
                status_line(
                    ui::dot(move || {
                        if visible() {
                            ui::Tone::Success
                        } else {
                            ui::Tone::Neutral
                        }
                    }),
                    move || {
                        if visible() {
                            "Ready to receive".to_owned()
                        } else {
                            "Hidden · others can still use the code".to_owned()
                        }
                    },
                ),
                code_and_qr(),
            ))
            .child(actions())
            .child(link_options())
            // A computer's browser sends here with no internet (ADR-028).
            .child(when(super::webshare::available, || {
                ui::group()
                    .self_stretch()
                    .max_w(px(380.0))
                    .self_center()
                    .child(super::webshare::row(
                        "receive-local-browser",
                        "From a computer, no internet",
                        || super::webshare::start(Vec::new()),
                    ))
            }))
            .child(take_overlay()),
    )
}

/// The QR code to scan, the code to type under it, and what to do.
fn code_and_qr() -> impl IntoElement {
    let code = move || {
        engine::code().with(|engine::Code(code)| {
            code.as_ref()
                .map(|(c, _)| dexdrop_core::invitation::display_code(c))
                .unwrap_or_else(|| "····-····".into())
        })
    };
    // The QR code as wide as the pass: measured, the usual side until then.
    let width = signal(0.0_f32);
    view()
        .self_stretch()
        .items_center()
        .gap(px(space::M))
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0.floor();
            if (w - width.get_untracked()).abs() >= 1.0 {
                width.set(w);
            }
        })
        .child(dynamic(move || {
            let side = match width.get() {
                w if w > 0.0 => w,
                _ => qr_side(),
            };
            match engine::invitation().with(|engine::Invitation(i)| i.clone()) {
                Some(inv) => view()
                    .test_id("receive-qr")
                    .child(ui::qr(inv.qr_width, inv.qr_modules, side))
                    .into_element(),
                None => ui::skeleton_qr(side).into_element(),
            }
        }))
        .child(
            view()
                .items_center()
                .gap(px(2.0))
                .child(
                    text(code)
                        .test_id("receive-code")
                        .text_center()
                        .text_size(px(ui::size::HEADLINE))
                        .font_weight(FontWeight::BOLD)
                        .letter_spacing(px(3.0))
                        .text_color(move || theme().foreground)
                        .selectable(true)
                        // Spelled out, so screen readers read the code itself.
                        .label(move || spoken_code(&code())),
                )
                // A code works once: after it is used, offer a fresh one.
                .child(when(
                    move || engine::code().with(|engine::Code(code)| code.is_none()),
                    || {
                        ui::small_btn("New code", Variant::Secondary)
                            .on_press(|| bridge::send(Command::CreateCode))
                    },
                )),
        )
        .child(
            muted("Scan the QR or type the code on the other device")
                .text_size(px(ui::size::SMALL))
                .w_full()
                .text_center(),
        )
        // A phone held to this one reads the invitation (Android).
        .child(super::tap::share_line())
}

/// Under the pass: the invitation to copy, its link for a browser, and the
/// other way round (their QR).
fn actions() -> impl IntoElement {
    let invitation = move || engine::invitation().with(|engine::Invitation(i)| i.clone());
    let none = move || invitation().is_none();
    ui::icon_row(vec![
        ui::icon_action(Icon::Copy, "Copy invitation", Variant::Primary)
            .test_id("copy-invitation")
            .disabled(none)
            .on_press(move || {
                if let Some(inv) = invitation() {
                    crate::state::copy(inv.text, "Invitation copied.");
                }
            })
            .into_element(),
        // For a browser: the web page opens with it filled in, and sends to
        // this device.
        ui::icon_action(Icon::Globe, "Copy browser link", Variant::Plain)
            .test_id("copy-link")
            .disabled(none)
            .on_press(move || {
                if let Some(inv) = invitation() {
                    let link = dexdrop_core::invitation::link(&inv.text);
                    crate::state::copy(link, "Link copied.");
                }
            })
            .into_element(),
        ui::icon_action(Icon::Qr, "Take from their QR", Variant::Plain)
            .test_id("take-open")
            .on_press(|| take_sheet().set(TakeSheet(true)))
            .into_element(),
    ])
}

/// Whether *Take from their QR* shows its choices.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct TakeSheet(pub bool);

pub fn take_sheet() -> Signal<TakeSheet> {
    global::<TakeSheet>()
}

/// The other way round (ADR-011 phase 5): the other device shows an
/// invitation (Send › Show an invitation) and this one takes its files,
/// scanned, read by tapping, pasted or read from a picture. It is how a
/// device that cannot host a direct link receives with no network in
/// common: the sender hosts, and its invitation carries the network.
fn take_overlay() -> impl IntoElement {
    let camera = signal(false);
    spawn(async move { camera.set(send::can_scan().await) });
    let nfc = super::tap::can_read();
    let close = || take_sheet().set(TakeSheet(false));
    // Each choice closes the sheet first, then does its part, outside the
    // sheet's content (which goes with it): a read or a scan keeps going.
    let choice = move |i: Icon, label: &'static str, id: &'static str, run: fn()| {
        ui::action_row(i, label).test_id(id).on_press(move || {
            close();
            Owner::detached().run(run);
        })
    };
    ui::panel_sheet(
        "Take from their QR",
        "take-close",
        move || take_sheet().get().0,
        close,
        view()
            .gap(px(space::L))
            .child(
                muted("When the other device shows an invitation for you")
                    .text_size(px(ui::size::SMALL)),
            )
            .child(
                ui::flat_group()
                    .bg(move || theme().muted.opacity(0.5))
                    .child(when(
                        move || camera.get(),
                        move || {
                            view()
                                .child(choice(Icon::Camera, "Scan QR", "take-scan", || {
                                    send::scan_qr(|text| send::take(&text))
                                }))
                                .child(ui::separator(64.0))
                        },
                    ))
                    // An Android phone's sender invitation, read by tapping.
                    .child(when(nfc, move || {
                        view()
                            .child(choice(
                                Icon::Nfc,
                                super::tap::take_label(),
                                "take-tap",
                                || super::tap::read_take(|text| send::take(&text)),
                            ))
                            .child(ui::separator(64.0))
                    }))
                    .child(choice(
                        Icon::Copy,
                        "Paste invitation",
                        "take-paste",
                        paste_take,
                    ))
                    .child(ui::separator(64.0))
                    .child(choice(
                        Icon::Photo,
                        "Choose a QR picture",
                        "take-picture",
                        || send::read_qr_picture(|text| send::take(&text)),
                    )),
            ),
    )
}

/// Takes the invitation on the clipboard.
fn paste_take() {
    let pasted = clipboard_string();
    spawn(async move {
        let text = pasted.await;
        if text.trim().is_empty() {
            crate::state::toast(
                dexdrop_core::api::NoticeKind::Info,
                "The clipboard is empty.",
            );
        } else {
            send::take(&text);
        }
    });
}

/// The ways to reach a device not on this Wi-Fi, as one group of rows: the
/// direct link this device can host, and NFC when it is off. Nothing where
/// neither applies (computers).
pub fn link_options() -> impl IntoElement {
    let state = direct_state();
    let nfc_off = super::tap::card_off();
    let direct = move || state() != DirectState::Unavailable;
    when(
        move || direct() || nfc_off(),
        move || {
            ui::group()
                .self_stretch()
                .max_w(px(380.0))
                .self_center()
                .child(direct_link())
                .child(when(move || direct() && nfc_off(), || ui::separator(64.0)))
                .child(when(nfc_off, super::tap::off_row))
        },
    )
}

/// Starts hosting; on Android once the system allows nearby Wi-Fi devices
/// (location before Android 13), which it asks for the first time.
fn start_direct_link() {
    #[cfg(target_os = "android")]
    Owner::detached().run(|| {
        spawn(async {
            if crate::android::ask_direct_link().await {
                bridge::send(Command::HostDirectLink);
            } else {
                crate::state::toast(
                    dexdrop_core::api::NoticeKind::Error,
                    "A direct link needs Nearby devices allowed for DexDrop.",
                );
            }
        });
    });
    #[cfg(not(target_os = "android"))]
    bridge::send(Command::HostDirectLink);
}

/// The band's name, as the hosted network says it.
fn band_words(band: Band) -> &'static str {
    match band {
        Band::Ghz5 => " (5 GHz)",
        Band::Ghz2_4 => " (2.4 GHz)",
        Band::Auto => "",
        Band::Aware => " (Wi-Fi Aware)",
    }
}

/// This device's direct link, as the engine says it is. Tracked.
fn direct_state() -> impl Fn() -> DirectState + Copy {
    let state = computed(move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.direct.clone())
                .unwrap_or_default()
        })
    });
    move || state.get()
}

/// A network this device hosts for one transfer (docs/CONNECTIVITY.md
/// 4.3), for a device with no network in common: its QR code then carries
/// the network, and the other device joins it when it scans the code. A
/// row of [`link_options`], only where this device can host one.
fn direct_link() -> impl IntoElement {
    let state = direct_state();
    let glyph = |tone| ui::soft_glyph(Icon::Wifi, tone, 36.0);
    let detail = |words: String| {
        muted(words)
            .text_size(px(ui::size::SMALL))
            .number_of_lines(2)
    };
    dynamic(move || match state() {
        DirectState::Unavailable => None,
        DirectState::Off => Some(
            ui::option_row(
                glyph(ui::Tone::Accent),
                "Direct link",
                detail("For a device not on this Wi\u{2011}Fi".into()),
                ui::small_btn("Start", Variant::Secondary)
                    .accessibility_label("Start a direct link")
                    .test_id("direct-link")
                    .on_press(start_direct_link),
            )
            .into_element(),
        ),
        DirectState::Starting => Some(
            ui::option_row(
                glyph(ui::Tone::Accent),
                "Direct link",
                detail("Starting…".into()),
                ui::spinner(18.0),
            )
            .into_element(),
        ),
        DirectState::Hosting { band, .. } => Some(
            ui::option_row(
                glyph(ui::Tone::Success),
                format!("Direct link on{}", band_words(band)),
                detail("In the QR code: they join it when they scan".into()),
                ui::small_btn("Stop", Variant::Secondary)
                    .accessibility_label("Stop the direct link")
                    .test_id("direct-link-stop")
                    .on_press(|| bridge::send(Command::StopDirectLink)),
            )
            .test_id("direct-link-on")
            .into_element(),
        ),
        DirectState::Failed(why) => Some(
            ui::option_row(
                glyph(ui::Tone::Danger),
                "Direct link",
                detail(format!(
                    "The direct link could not start. {}",
                    crate::errors::plain(&why, "Try again.")
                ))
                .text_color(move || theme().destructive),
                ui::small_btn("Retry", Variant::Secondary)
                    .accessibility_label("Try again")
                    .test_id("direct-link")
                    .on_press(start_direct_link),
            )
            .into_element(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::spoken_code;

    #[test]
    fn screen_readers_get_the_code_itself() {
        assert_eq!(spoken_code("9SVY-WFXY"), "Pairing code: 9 S V Y, W F X Y");
        assert_eq!(spoken_code("········"), "Pairing code: not ready yet");
    }
}
