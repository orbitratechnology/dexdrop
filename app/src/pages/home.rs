//! Home: send or receive, nearby devices (centered), and what is moving
//! now. Past transfers are in History.

use dexdrop_core::{
    api::{Command, PeerInfo, TransferSnapshot},
    format,
    store::{Direction, HistoryEntry},
};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::state::engine;
use crate::{
    bridge,
    pages::{body, send, transfer},
    state::{Picked, Route, Tab, picked, push, set_tab},
    ui::{self, Icon, Tone, Variant, muted, space},
};

pub fn page() -> impl IntoElement {
    view()
        .flex_1()
        .child(body(
            view()
                .gap(px(space::XXL))
                .child(status())
                .child(when(
                    move || {
                        engine::transfers().with(|engine::Transfers(transfers)| {
                            transfers.iter().any(|t| !t.state.is_finished())
                        })
                    },
                    active,
                ))
                .child(nearby())
                .child(far_devices())
                // Room for the actions floating over the bottom.
                .child(view().h(move || -> Length { px(actions_height()).into() })),
        ))
        .child(actions())
}

/// The height the floating actions take: both side by side, or one above
/// the other with large text.
fn actions_height() -> f32 {
    if ui::large_text() {
        2.0 * ACTION + space::M
    } else {
        ACTION
    }
}

/// The height of Send and Receive: a big target for a thumb.
const ACTION: f32 = ui::HERO;

/// "Visible as Pixel 8": this device, and whether others can see it.
fn status() -> impl IntoElement {
    let line = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            engine::offline().with(|engine::Offline(offline)| match (&status, &offline) {
                (_, Some(_)) => "Preview — open the app to share".to_owned(),
                (Some(s), _) if s.visible => format!("Visible as {}", s.device_name),
                (Some(s), _) => format!("{} · hidden", s.device_name),
                (None, _) => "Starting…".to_owned(),
            })
        })
    };
    let tone = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            engine::offline().with(|engine::Offline(offline)| match &status {
                Some(s) if s.visible && offline.is_none() => Tone::Success,
                _ => Tone::Neutral,
            })
        })
    };
    ui::pressable()
        .test_id("status")
        .accessibility_label(move || Some(SharedString::from(format!("This device: {}", line()))))
        .on_press(|| set_tab(Tab::Settings))
        // A pill as wide as its words, centered (its words end in a thin
        // space, `ui::fit`, so a rounded measure does not cut the name).
        .self_center()
        .max_w(px(360.0))
        .min_h(px(ui::hit()))
        .flex_row()
        .items_center()
        .gap(px(space::S))
        .px(px(space::L))
        .rounded(px(ui::radius::FULL))
        .bg(ui::surface)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| {
            s.bg(move || theme().accent)
                .scale(ui::pressed(ui::motion::PRESS))
        })
        .child(ui::dot(tone))
        .child(
            text(move || ui::fit(&line()))
                .flex_shrink(1.0)
                .number_of_lines(1)
                .text_size(px(ui::size::SMALL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || theme().muted_foreground),
        )
}

/// Send and Receive, floating at the bottom where a thumb rests: above
/// the tab bar (phones, narrow windows), else at the window's foot. Two big
/// buttons sharing the width (one above the other with large text).
fn actions() -> impl IntoElement {
    view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || -> Length { px(ui::page_bottom(true)).into() })
        .px(px(space::L))
        .pb(px(space::L))
        .items_center()
        .child(
            view()
                .w_full()
                .max_w(px(520.0))
                .flex_row()
                .gap(px(space::M))
                .style_when(ui::large_text, |s| s.flex_col())
                .child(
                    when(choosing, || {
                        // Choosing devices: put the choice away, or send
                        // to them (now, with files chosen; else choose).
                        view()
                            .flex_1()
                            .flex_row()
                            .gap(px(space::M))
                            .style_when(ui::large_text, |s| s.flex_col())
                            .child(action(Icon::ArrowRight, "Cancel", false, || {
                                picked().set(Picked::default())
                            }))
                            .child(
                                ui::hero_btn_with(Icon::Send, send_to_chosen_label, true)
                                    .test_id("send-chosen")
                                    .on_press(send_to_chosen)
                                    .flex_1(),
                            )
                    })
                    .otherwise(|| {
                        view()
                            .flex_1()
                            .flex_row()
                            .gap(px(space::M))
                            .style_when(ui::large_text, |s| s.flex_col())
                            .child(action(Icon::Send, "Send", true, || push(Route::Send)))
                            .child(action(Icon::Receive, "Receive", false, || {
                                push(Route::Receive)
                            }))
                    }),
                ),
        )
}

/// Several devices are being chosen (a long press on one started it).
fn choosing() -> bool {
    picked().with(|p| p.choosing)
}

fn send_to_chosen_label() -> String {
    match picked().with(|p| p.ids.len()) {
        1 => "Send to 1 device".to_owned(),
        n => format!("Send to {n} devices"),
    }
}

/// Sends to the chosen devices: at once when files are chosen already,
/// else on to choose them (Send's button then sends to all).
fn send_to_chosen() {
    let ids = picked().with_untracked(|p| p.ids.clone());
    if send::has_selection() {
        send::send_to_many(ids);
    } else {
        picked().update(|p| p.choosing = false);
        push(Route::Send);
    }
}

/// Adds a device to the devices being chosen, or takes it out (starting
/// the choice with it); none left ends the choice.
fn toggle_chosen(id: dexdrop_core::identity::PeerId) {
    crate::device::buzz(crate::device::Buzz::Tap);
    picked().update(|p| {
        if !p.choosing {
            p.ids.clear();
            p.choosing = true;
        }
        match p.ids.iter().position(|x| *x == id) {
            Some(i) => {
                p.ids.remove(i);
            }
            None => p.ids.push(id),
        }
        if p.ids.is_empty() {
            p.choosing = false;
        }
    });
}

/// One of the two actions: a hero button, filled (Send) or on the card
/// color (Receive).
fn action(
    i: Icon,
    label: &'static str,
    filled: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    ui::hero_btn(i, label, filled)
        .test_id(&label.to_ascii_lowercase())
        .on_press(on_press)
        .flex_1()
}

/// Transfers running now, each a tap away from its progress.
fn active() -> impl IntoElement {
    let running = move || {
        engine::transfers().with(|engine::Transfers(transfers)| {
            transfers
                .iter()
                .filter(|t| !t.state.is_finished())
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    view()
        .gap(px(space::M))
        .child(ui::section("Now"))
        .child(ui::group().child(each(
            running,
            |t: &TransferSnapshot| t.id,
            |t, _| active_row(t),
        )))
}

fn active_row(t: ReadSignal<TransferSnapshot>) -> impl IntoElement {
    let s = move || t.get();
    ui::pressable()
        .accessibility_label(t.with_untracked(|t| t.label.clone()))
        .on_press(move || push(Route::Transfer(Some(t.with_untracked(|t| t.id)))))
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::L))
        .py(px(space::M))
        .hover(move |st| st.bg(move || theme().muted.opacity(0.5)))
        .active(move |st| st.bg(move || theme().muted))
        .child(ui::progress_ring(
            move || s().progress(),
            move || transfer::tone_of(&s().state),
            40.0,
        ))
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(ui::strong(move || s().label).number_of_lines(1))
                .child(muted(move || transfer::one_line(&s())).number_of_lines(1)),
        )
        .child(ui::icon(Icon::ChevronRight, 18.0, move || {
            theme().muted_foreground
        }))
}

// ---------------------------------------------------------------- nearby

fn nearby() -> impl IntoElement {
    let peers = move || {
        engine::peers().with(|engine::Peers(peers)| {
            peers
                .iter()
                .filter(|p| p.nearby)
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let empty =
        move || engine::peers().with(|engine::Peers(peers)| !peers.iter().any(|p| p.nearby));
    view()
        .gap(px(space::M))
        // "Nearby" centered, over the centered radar; Look again (computers)
        // at the end, out of the way of the centering.
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_center()
                .min_h(px(32.0))
                .child(ui::section("Nearby").flex_1().text_center())
                .child(when(
                    move || !ui::mobile(),
                    || {
                        // An icon alone: its name shows as a tooltip too.
                        view()
                            .absolute()
                            .right_0()
                            .tooltip(ui::tooltip("Look again"))
                            .child(
                                ui::round_btn(
                                    Icon::Refresh,
                                    "Look again",
                                    Variant::Secondary,
                                    32.0,
                                )
                                .on_press(|| bridge::send(Command::RefreshDiscovery)),
                            )
                    },
                )),
        )
        .child(
            when(empty, looking).otherwise(move || {
                devices(each(peers, |p: &PeerInfo| p.peer_id, |p, _| bubble(p)))
            }),
        )
}

/// Devices this one exchanged files with, not on this network: reached over
/// the internet.
fn far_devices() -> impl IntoElement {
    let far = move || {
        engine::peers().with(|engine::Peers(peers)| {
            peers
                .iter()
                .filter(|p| !p.nearby)
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    when(
        move || engine::peers().with(|engine::Peers(peers)| peers.iter().any(|p| !p.nearby)),
        move || {
            view()
                .gap(px(space::M))
                .child(ui::section("Your devices").w_full().text_center())
                .child(devices(each(
                    far,
                    |p: &PeerInfo| p.peer_id,
                    |p, _| known_bubble(p),
                )))
        },
    )
}

/// Devices, centered under their heading, in rows that wrap: one device
/// sits in the middle, more spread from it.
fn devices(each: impl IntoElement) -> impl IntoElement {
    view()
        .test_id("devices")
        .w_full()
        .flex_row()
        .flex_wrap()
        .justify_center()
        .gap(px(space::L))
        .py(px(space::XS))
        .child(each)
}

/// A nearby device: tap to send to it. A long press (Shift-, Ctrl- or
/// Cmd-click on a computer) starts choosing several: taps then add or take
/// one out, each chosen with a ring and a check.
fn bubble(peer: ReadSignal<PeerInfo>) -> impl IntoElement {
    let b = device_bubble(peer, true);
    let id = peer.with_untracked(|p| p.peer_id);
    b.on_long_press(move || toggle_chosen(id))
}

/// A device's bubble; `choosable`: a nearby device, which a long press or
/// a modified click adds to the devices being chosen (a device known from
/// before keeps its long press for its menu).
fn device_bubble(peer: ReadSignal<PeerInfo>, choosable: bool) -> View {
    let name = move || peer.with(|p| p.name.clone());
    let platform = move || peer.with(|p| p.platform.clone());
    let id = peer.with_untracked(|p| p.peer_id);
    let chosen = move || picked().with(|p| p.choosing && p.ids.contains(&id));
    view()
        .test_id("device")
        .role(nsh_core::element::AccessibilityRole::Button)
        .focusable(true)
        .focus_visible(ui::ring)
        .label(move || {
            let name = peer.with(|p| p.name.clone());
            let close = peer.with(|p| p.proximity != dexdrop_core::api::Proximity::Far);
            let label = match (choosing(), chosen()) {
                (true, true) => format!("{name}, chosen"),
                (true, false) => format!("Choose {name}"),
                _ => format!("Send to {name}"),
            };
            if close {
                format!("{label}, {}", ui::CLOSE_BY.to_lowercase())
            } else {
                label
            }
        })
        .accessibility_state(move || AccessibilityState {
            selected: chosen(),
            ..Default::default()
        })
        .on_press(move |e: &PressEvent| {
            let m = e.modifiers;
            if choosable && (choosing() || m.shift || m.ctrl || m.cmd) {
                toggle_chosen(id);
            } else if send::has_selection() {
                send::send_to(dexdrop_core::api::Target::Peer(id));
            } else {
                picked().set(Picked::one(id));
                crate::state::picked_code().set(crate::state::PickedCode(None));
                push(Route::Send);
            }
        })
        .w(px(84.0))
        .items_center()
        .gap(px(space::S))
        .active(|s| s.scale(ui::pressed(ui::motion::PRESS_ICON)))
        .child(
            view()
                .p(px(3.0))
                .rounded(px(ui::radius::FULL))
                .border(px(2.0))
                .border_color(move || {
                    if chosen() {
                        theme().primary
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .child(ui::far_avatar(
                    name,
                    platform,
                    move || peer.with(|p| p.avatar.clone()),
                    60.0,
                    move || !peer.with(|p| p.nearby),
                ))
                .child(when(chosen, || {
                    view()
                        .absolute()
                        .right(px(-2.0))
                        .top(px(-2.0))
                        .size(px(22.0))
                        .rounded(px(ui::radius::FULL))
                        .items_center()
                        .justify_center()
                        .bg(move || theme().primary)
                        .border(px(2.0))
                        .border_color(move || theme().background)
                        .child(ui::icon(Icon::Check, 12.0, move || {
                            theme().primary_foreground
                        }))
                })),
        )
        .child(
            text(name)
                .text_size(px(ui::size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(2)
                .text_center()
                .w_full()
                .text_color(move || theme().foreground),
        )
        // Held close (ADR-019): marked, and first in the list.
        .child(when(
            move || peer.with(|p| p.proximity != dexdrop_core::api::Proximity::Far),
            || {
                let pop = motion().entering(MotionPreset::ZoomIn);
                view()
                    .bind_motion(&pop)
                    .test_id("close-by")
                    .self_center()
                    .child(ui::pill(ui::CLOSE_BY, || ui::Tone::Accent))
            },
        ))
}

/// A device known from before (Your devices): its context menu (a right
/// click, a held finger, Shift+F10 or the Menu key) offers Forget.
fn known_bubble(peer: ReadSignal<PeerInfo>) -> impl IntoElement {
    let forget = ui::Action::new("Forget", move || ask_forget(peer.get_untracked())).destructive();
    ui::context_menu(device_bubble(peer, false), vec![forget])
}

/// Asks, then forgets a device known from before: it leaves Your devices
/// and the trusted ones. Nearby devices show while they are there, so
/// there is nothing to forget.
fn ask_forget(peer: PeerInfo) {
    if peer.nearby {
        return;
    }
    crate::device::buzz(crate::device::Buzz::Tap);
    ui::confirm(
        format!("Forget {}?", peer.name),
        "It leaves Your devices and is no longer trusted. You can send to it again when it is nearby, or with its code or invitation.",
        "Forget",
        move || bridge::send(Command::ForgetPeer(peer.peer_id)),
    );
}

/// No device yet: a small radar while discovery looks. When this network
/// keeps devices apart, or nobody turned up after a while, the two ways
/// that need no discovery are right there: this device's code (for the
/// other to send here), and the other's code (to send there).
fn looking() -> impl IntoElement {
    let can_open = crate::device::can_open_settings();
    let blocked = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            matches!(
                status.as_ref().map(|s| &s.discovery),
                Some(dexdrop_core::api::DiscoveryStatus::Unavailable(_))
            )
        })
    };
    let offline = move || engine::offline().with(|engine::Offline(offline)| offline.is_some());
    let waited = signal(false);
    set_timeout(std::time::Duration::from_secs(8), move || waited.set(true));
    let stuck = move || !offline() && (blocked() || waited.get());
    let line = move || {
        if offline() {
            "Nearby devices show up in the app"
        } else if blocked() {
            "Devices can't see each other here"
        } else if waited.get() {
            "Same Wi\u{2011}Fi? Or use a code"
        } else {
            "Looking for devices…"
        }
    };
    // The radar centered, the Wi‑Fi mark large in it (dimmed while this
    // network keeps devices apart), a few words below, on the page itself
    // (no card).
    view()
        .test_id("looking")
        .items_center()
        .gap(px(space::M))
        .py(px(space::XL))
        .child(ui::radar(
            120.0,
            ui::icon(Icon::Wifi, 44.0, move || {
                if blocked() {
                    theme().muted_foreground
                } else {
                    theme().foreground
                }
            }),
        ))
        .child(
            muted(line)
                .text_center()
                .w_full()
                .max_w(px(320.0))
                .self_center(),
        )
        .child(when(stuck, || {
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap(px(space::S))
                .child(
                    ui::icon_btn(Icon::Qr, "Show my code", Variant::Secondary)
                        .test_id("show-code")
                        .on_press(|| push(Route::Receive)),
                )
                .child(
                    ui::icon_btn(Icon::Keypad, "Enter a code", Variant::Secondary)
                        .test_id("enter-code")
                        .on_press(|| push(Route::Code)),
                )
        }))
        // A phone that refused the local network turns it back on in the
        // system's settings (FR-014).
        .child(when(
            move || blocked() && can_open.get(),
            || {
                ui::icon_btn(Icon::Gear, "Open Settings", Variant::Plain)
                    .test_id("open-settings")
                    .on_press(crate::device::open_settings)
            },
        ))
}

/// What a past transfer says in one line.
pub fn summary(e: &HistoryEntry) -> String {
    let dir = if e.direction == Direction::Outgoing {
        "To"
    } else {
        "From"
    };
    format!("{dir} {} · {}", e.peer_name, format::bytes(e.bytes))
}
