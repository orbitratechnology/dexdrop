//! Receiving: this device on a radar, ready for nearby devices, with a
//! code and a QR code for devices that cannot see it (FR-020).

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

pub fn page() -> impl IntoElement {
    // A fresh code and invitation whenever the page shows (coming back to
    // it from another tab too); they end when the user leaves it. Asked for
    // after this update, so a page shown again in place gets its new code
    // after the old one closed.
    spawn(async {
        bridge::send(Command::CreateCode);
        bridge::send(Command::CreateInvitation);
    });
    cleanup(|| bridge::send(Command::CloseInvitations));
    let me = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.device_name.clone())
                .unwrap_or_default()
        })
    };
    let platform = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.platform.clone())
                .unwrap_or_default()
        })
    };
    let visible = move || {
        engine::status()
            .with(|engine::EngineStatus(status)| status.as_ref().is_some_and(|s| s.visible))
    };
    body(
        view()
            .gap(px(space::XL))
            .items_center()
            .child(ui::radar(
                if nsh_core::element::window().height.0 < 760.0 {
                    180.0
                } else {
                    240.0
                },
                ui::avatar(me, platform, crate::state::my_avatar, 84.0),
            ))
            .child(
                view()
                    .items_center()
                    .gap(px(space::XS))
                    .child(
                        ui::title(move || {
                            if visible() {
                                "Ready to receive".to_owned()
                            } else {
                                "Hidden".to_owned()
                            }
                        })
                        .w_full()
                        .text_center(),
                    )
                    .child(
                        muted(move || {
                            if visible() {
                                format!("Nearby devices see “{}”", me())
                            } else {
                                "Others can still send with the code".to_owned()
                            }
                        })
                        .w_full()
                        .text_center(),
                    ),
            )
            .child(code_card())
            .child(take_card()),
    )
}

/// The other way round (ADR-011 phase 5): the other device shows an
/// invitation (Send › Show an invitation) and this one takes its files,
/// scanned, pasted or read from a picture. It is how a device that cannot
/// host a direct link receives with no network in common: the sender
/// hosts, and its invitation carries the network.
fn take_card() -> impl IntoElement {
    let camera = signal(false);
    spawn(async move { camera.set(send::can_scan().await) });
    ui::tile()
        .self_stretch()
        .items_center()
        .gap(px(space::M))
        .py(px(space::L))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .child(ui::icon(Icon::Qr, 18.0, move || theme().muted_foreground))
                .child(muted("Take from their QR")),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap(px(space::S))
                .child(when(
                    move || camera.get(),
                    || {
                        ui::icon_btn(Icon::Camera, "Scan QR", Variant::Secondary)
                            .test_id("take-scan")
                            .on_press(|| send::scan_qr(|text| send::take(&text)))
                    },
                ))
                // An Android phone's sender invitation, read by tapping.
                .child(super::tap::read_button("take-tap", |text| {
                    send::take(&text)
                }))
                .child(
                    ui::icon_btn(Icon::Copy, "Paste", Variant::Secondary)
                        .test_id("take-paste")
                        .on_press(|| {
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
                        }),
                )
                .child(
                    ui::icon_btn(Icon::Qr, "QR picture", Variant::Secondary)
                        .test_id("take-picture")
                        .on_press(|| send::read_qr_picture(|text| send::take(&text))),
                ),
        )
}

/// The code to type and the QR to scan.
fn code_card() -> impl IntoElement {
    let code = move || {
        engine::code().with(|engine::Code(code)| {
            code.as_ref()
                .map(|(c, _)| dexdrop_core::invitation::display_code(c))
                .unwrap_or_else(|| "····-····".into())
        })
    };
    let invitation =
        move || engine::invitation().with(|engine::Invitation(invitation)| invitation.clone());
    ui::tile()
        .self_stretch()
        .items_center()
        .gap(px(space::L))
        .py(px(space::XL))
        // The keypad says what the code is for: typed on the other device.
        .child(ui::icon(Icon::Keypad, 22.0, move || {
            theme().muted_foreground
        }))
        .child(
            text(code)
                .test_id("receive-code")
                .w_full()
                .text_center()
                .text_size(px(ui::size::DISPLAY))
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
                ui::icon_btn(Icon::Refresh, "New code", Variant::Secondary)
                    .on_press(|| bridge::send(Command::CreateCode))
            },
        ))
        // Before the QR code, which it then explains, and above the fold.
        .child(direct_link())
        // A phone held to this one reads the invitation (Android).
        .child(super::tap::share_line())
        .child(dynamic(move || {
            invitation().map(|inv| {
                // The link first: on a short phone the QR code may need a
                // scroll, the button should not.
                let text = inv.text.clone();
                let link = dexdrop_core::invitation::link(&inv.text);
                view()
                    .items_center()
                    .gap(px(space::M))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .justify_center()
                            .gap(px(space::S))
                            .child(
                                ui::icon_btn(Icon::Link, "Copy invitation", Variant::Plain)
                                    .test_id("copy-invitation")
                                    .on_press(move || {
                                        crate::state::copy(text.clone(), "Invitation copied.");
                                    }),
                            )
                            // For a browser: the web page opens with it
                            // filled in, and sends to this device.
                            .child(
                                ui::icon_btn(Icon::Globe, "Copy browser link", Variant::Plain)
                                    .test_id("copy-link")
                                    .on_press(move || {
                                        crate::state::copy(link.clone(), "Link copied.");
                                    }),
                            ),
                    )
                    .child(ui::qr(inv.qr_width, inv.qr_modules.clone(), 188.0))
            })
        }))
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

/// A network this device hosts for one transfer (docs/CONNECTIVITY.md
/// 4.3), for a device with no network in common: its QR code then carries
/// the network, and the other device joins it when it scans the code. Only
/// where this device can host one; nothing changes elsewhere.
pub fn direct_link() -> impl IntoElement {
    let state = computed(move || {
        engine::status().with(|engine::EngineStatus(status)| {
            status
                .as_ref()
                .map(|s| s.direct.clone())
                .unwrap_or_default()
        })
    });
    dynamic(move || match state.get() {
        DirectState::Unavailable => None,
        DirectState::Off => Some(
            view()
                .items_center()
                .gap(px(space::XS))
                .child(muted("Not on the same Wi-Fi?"))
                .child(
                    ui::icon_btn(Icon::Wifi, "Start a direct link", Variant::Plain)
                        .test_id("direct-link")
                        .on_press(start_direct_link),
                )
                .into_element(),
        ),
        DirectState::Starting => Some(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .child(ui::spinner(16.0))
                .child(muted("Starting a direct link…"))
                .into_element(),
        ),
        DirectState::Hosting { band, .. } => Some(
            view()
                .self_stretch()
                .items_center()
                .gap(px(space::S))
                .child(
                    view()
                        .test_id("direct-link-on")
                        .flex_row()
                        .items_center()
                        .gap(px(space::S))
                        .child(ui::icon(Icon::Wifi, 16.0, move || {
                            ui::tone_color(ui::Tone::Success)
                        }))
                        .child(
                            muted(format!(
                                "Direct link on{}. The other device joins it when it scans \
                                 this QR code.",
                                band_words(band)
                            ))
                            .flex_1(),
                        ),
                )
                .child(
                    ui::icon_btn(Icon::X, "Stop the direct link", Variant::Plain)
                        .test_id("direct-link-stop")
                        .on_press(|| bridge::send(Command::StopDirectLink)),
                )
                .into_element(),
        ),
        DirectState::Failed(why) => Some(
            view()
                .self_stretch()
                .items_center()
                .gap(px(space::S))
                .child(
                    muted(format!(
                        "The direct link could not start. {}",
                        crate::errors::plain(&why, "Try again.")
                    ))
                    .text_color(move || theme().destructive)
                    .w_full()
                    .text_center(),
                )
                .child(
                    ui::icon_btn(Icon::Refresh, "Try again", Variant::Plain)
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
