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
use crate::ui::Edge as _;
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
                // iPhones and iPads: something copied elsewhere, sent with
                // one tap (ADR-024).
                .child(when(
                    || {
                        crate::clipboard::offer().get().0
                            && engine::settings().with(|s| s.0.clipboard.enabled)
                    },
                    clipboard_offer,
                ))
                .child(when(
                    move || {
                        engine::transfers().with(|engine::Transfers(transfers)| {
                            transfers.iter().any(|t| !t.state.is_finished())
                        })
                    },
                    active,
                ))
                // My own devices first: always connected (ADR-026).
                .child(super::mine::home_section())
                .child(nearby())
                .child(far_devices())
                // Room for the actions floating over the bottom.
                .child(view().h(move || -> Length { px(actions_height()).into() })),
        ))
        .child(actions())
}

/// iOS: "Send what you copied", while something new is on the clipboard
/// and Universal Clipboard is on; the read follows the tap.
fn clipboard_offer() -> impl IntoElement {
    ui::group().child(
        ui::nav_row(
            ui::glyph(Icon::Copy, 30.0),
            "Send what you copied",
            "To your devices",
            crate::clipboard::send_offered,
        )
        .test_id("clipboard-send"),
    )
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
/// What the status says ("Visible as Pixel 8"); Home and the menu-bar
/// panel show it.
pub(crate) fn status_words() -> String {
    engine::status().with(|engine::EngineStatus(status)| {
        engine::offline().with(|engine::Offline(offline)| match (&status, &offline) {
            (_, Some(_)) => "Preview — open the app to share".to_owned(),
            (Some(s), _) if s.visible => format!("Visible as {}", s.device_name),
            (Some(s), _) => format!("{} · hidden", s.device_name),
            (None, _) => "Starting…".to_owned(),
        })
    })
}

/// The status's dot: green while others can see this device.
pub(crate) fn status_tone() -> Tone {
    engine::status().with(|engine::EngineStatus(status)| {
        engine::offline().with(|engine::Offline(offline)| match &status {
            Some(s) if s.visible && offline.is_none() => Tone::Success,
            _ => Tone::Neutral,
        })
    })
}

fn status() -> impl IntoElement {
    let line = status_words;
    let tone = status_tone;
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
        .on_layout(ui::foot_bar(Some(Tab::Share)))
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
                        // Choosing devices: put the choice away, how many
                        // are chosen, and send to them (now, with files
                        // chosen; else on to choose them). Icons alone, so
                        // no words overflow at any width.
                        view()
                            .flex_1()
                            .min_h(px(ACTION))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(space::S))
                            .child(
                                ui::icon_action(Icon::X, "Cancel", Variant::Plain)
                                    .test_id("cancel-chosen")
                                    .on_press(|| picked().set(Picked::default())),
                            )
                            .child(
                                view()
                                    .px(px(space::L))
                                    .min_h(px(36.0))
                                    .justify_center()
                                    .rounded(px(ui::radius::FULL))
                                    .bg(ui::surface)
                                    .shadow_md()
                                    .edge()
                                    .child(
                                        text(chosen_count_label)
                                            .number_of_lines(1)
                                            .text_size(px(ui::size::SMALL))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || theme().foreground),
                                    ),
                            )
                            .child(
                                ui::icon_action_live(
                                    Icon::Send,
                                    "Send",
                                    send_to_chosen_label,
                                    Variant::Primary,
                                )
                                .test_id("send-chosen")
                                .on_press(send_to_chosen),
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

fn chosen_count_label() -> String {
    format!("{} chosen", picked().with(|p| p.ids.len()))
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

/// The nearby devices, in the engine's order (held close first).
pub(crate) fn nearby_peers() -> Vec<PeerInfo> {
    engine::peers().with(|engine::Peers(peers)| {
        peers
            .iter()
            .filter(|p| p.nearby)
            .cloned()
            .collect::<Vec<_>>()
    })
}

/// The ring a nearby device belongs on: held close, heard well (in the
/// room), or further (heard faintly, or found on the network only).
fn ring_of(p: &PeerInfo) -> usize {
    use dexdrop_core::api::{Proximity, Reach};
    match (p.proximity, p.reach) {
        (Proximity::Close | Proximity::Closest, _) => 0,
        (_, Reach::Strong) => 1,
        _ => 2,
    }
}

/// Where `id` sits on a radar `side` across: on its ring, spread among
/// the devices sharing it; a full ring sends the rest outwards, and past
/// the outer ring a device is only in the list.
fn orbit_of(id: dexdrop_core::identity::PeerId, side: f32) -> Option<ui::Orbit> {
    let peers = nearby_peers();
    let mut rings: [Vec<dexdrop_core::identity::PeerId>; 3] = Default::default();
    for p in &peers {
        let mut ring = ring_of(p);
        while ring < 3 && rings[ring].len() >= ui::ring_room(side, ring) {
            ring += 1;
        }
        if ring < 3 {
            rings[ring].push(p.peer_id);
        }
    }
    rings.iter().enumerate().find_map(|(ring, ids)| {
        let index = ids.iter().position(|x| *x == id)?;
        Some(ui::Orbit {
            ring,
            angle: ui::spread(ring, index, ids.len()),
        })
    })
}

fn nearby() -> impl IntoElement {
    let empty =
        move || engine::peers().with(|engine::Peers(peers)| !peers.iter().any(|p| p.nearby));
    let side = ui::radar_side();
    view()
        .gap(px(space::L))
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
        // This device in the middle, the nearby ones around it by how
        // close they are; the sweep turns while nobody is there yet.
        .child(ui::radar_field(
            side,
            empty,
            me(),
            view().size_full().child(each(
                nearby_peers,
                |p: &PeerInfo| p.peer_id,
                move |p, _| {
                    let id = p.with_untracked(|p| p.peer_id);
                    ui::orbiting(
                        side,
                        ui::ORBITER,
                        move || orbit_of(id, side),
                        radar_device(p),
                    )
                },
            )),
        ))
        // Nobody yet: the words and the two ways with a code, under the
        // radar, still on the first screen.
        .child(
            when(empty, || {
                view()
                    .gap(px(space::M))
                    .child(looking())
                    .child(open_settings())
            })
            .otherwise(move || {
                ui::bleed(ui::group()).test_id("devices").child(each(
                    nearby_peers,
                    |p: &PeerInfo| p.peer_id,
                    |p, i| {
                        view()
                            .child(when(move || i.get() > 0, || ui::separator(68.0)))
                            .child(row(p))
                    },
                ))
            }),
        )
}

/// This device, in the middle of the radar: its avatar on a ring of the
/// card's color.
fn me() -> impl IntoElement {
    let name = move || {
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
    view()
        .test_id("me")
        .p(px(4.0))
        .rounded(px(ui::radius::FULL))
        .bg(ui::surface)
        .shadow_md()
        .edge()
        .accessible(false)
        .child(ui::avatar(name, platform, crate::state::my_avatar, 56.0))
}

/// Devices this one exchanged files with, not on this network: reached over
/// the internet.
fn far_devices() -> impl IntoElement {
    // My devices have their own section (ADR-026).
    let far = move || {
        engine::peers().with(|engine::Peers(peers)| {
            peers
                .iter()
                .filter(|p| !p.nearby && !super::mine::is_mine(&p.peer_id))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    when(
        move || !far().is_empty(),
        move || {
            view()
                .gap(px(space::M))
                .child(ui::section("Recent devices"))
                .child(ui::bleed(ui::group()).child(each(
                    far,
                    |p: &PeerInfo| p.peer_id,
                    |p, i| {
                        view()
                            .child(when(move || i.get() > 0, || ui::separator(68.0)))
                            .child(known_row(p))
                    },
                )))
        },
    )
}

/// What tapping a device does: in a choice of several, adds it or takes it
/// out; with files chosen, sends them to it; else on to choose files for
/// it. A Shift-, Ctrl- or Cmd-click on a nearby device starts a choice.
fn press_device(id: dexdrop_core::identity::PeerId, choosable: bool, e: &PressEvent) {
    let m = e.modifiers;
    if choosable && (choosing() || m.shift || m.ctrl || m.cmd) {
        toggle_chosen(id);
    } else {
        send_or_choose(id, false);
    }
}

/// With files chosen, sends them to `id`; else on to choose files for it.
/// `open`: Send opens on its tab from wherever the app is (the menu-bar
/// panel), rather than on top of the current page.
pub(crate) fn send_or_choose(id: dexdrop_core::identity::PeerId, open: bool) {
    if send::has_selection() {
        send::send_to(dexdrop_core::api::Target::Peer(id));
        return;
    }
    picked().set(Picked::one(id));
    crate::state::picked_code().set(crate::state::PickedCode(None));
    if open {
        crate::state::open(Tab::Share, Route::Send);
    } else {
        push(Route::Send);
    }
}

/// A device on the radar: its avatar, ringed when chosen, glowing when
/// held close. The list under the radar names it to screen readers; this
/// is the same device for the eye and the finger.
fn radar_device(peer: ReadSignal<PeerInfo>) -> impl IntoElement {
    let id = peer.with_untracked(|p| p.peer_id);
    let chosen = move || picked().with(|p| p.choosing && p.ids.contains(&id));
    let close = move || peer.with(|p| p.proximity != dexdrop_core::api::Proximity::Far);
    view()
        .test_id("radar-device")
        .accessible(false)
        .size(px(ui::ORBITER))
        .on_press(move |e: &PressEvent| press_device(id, true, e))
        .on_long_press(move || toggle_chosen(id))
        .active(|s| s.scale(ui::pressed(ui::motion::PRESS_ICON)))
        .rounded(px(ui::radius::FULL))
        .border(px(2.0))
        .border_color(move || {
            if chosen() {
                theme().primary
            } else if close() {
                ui::tone_color(Tone::Accent)
            } else {
                ui::surface()
            }
        })
        .bg(ui::surface)
        .shadow_md()
        .items_center()
        .justify_center()
        .child(ui::avatar(
            move || peer.with(|p| p.name.clone()),
            move || peer.with(|p| p.platform.clone()),
            move || peer.with(|p| p.avatar.clone()),
            ui::ORBITER - 6.0,
        ))
        .child(when(chosen, || {
            view()
                .absolute()
                .right(px(-4.0))
                .top(px(-4.0))
                .size(px(20.0))
                .rounded(px(ui::radius::FULL))
                .items_center()
                .justify_center()
                .bg(move || theme().primary)
                .border(px(2.0))
                .border_color(ui::surface)
                .child(ui::icon(Icon::Check, 11.0, move || {
                    theme().primary_foreground
                }))
        }))
}

/// A nearby device's row under the radar: tap to send to it. A long press
/// (Shift-, Ctrl- or Cmd-click on a computer) starts choosing several: taps
/// then add or take one out, each chosen with a tick.
fn row(peer: ReadSignal<PeerInfo>) -> impl IntoElement {
    let id = peer.with_untracked(|p| p.peer_id);
    device_row(peer, true).on_long_press(move || toggle_chosen(id))
}

/// What a device's row says under its name: held close, how it was found,
/// or that it is reached over the internet.
pub(crate) fn detail(p: &PeerInfo) -> String {
    use dexdrop_core::api::Reach;
    if p.proximity != dexdrop_core::api::Proximity::Far {
        return ui::CLOSE_BY.to_owned();
    }
    if !p.nearby {
        return "Over the internet".to_owned();
    }
    let how = ui::via_label(p.via).unwrap_or("Nearby");
    match p.reach {
        Reach::Strong => format!("In the room · {how}"),
        _ => how.to_owned(),
    }
}

/// A device's row; `choosable`: a nearby device, which a long press or a
/// modified click adds to the devices being chosen (a device known from
/// before keeps its long press for its menu).
fn device_row(peer: ReadSignal<PeerInfo>, choosable: bool) -> View {
    let name = move || peer.with(|p| p.name.clone());
    let platform = move || peer.with(|p| p.platform.clone());
    let id = peer.with_untracked(|p| p.peer_id);
    let chosen = move || picked().with(|p| p.choosing && p.ids.contains(&id));
    let close = move || peer.with(|p| p.proximity != dexdrop_core::api::Proximity::Far);
    view()
        .test_id("device")
        .role(nsh_core::element::AccessibilityRole::Button)
        .focusable(true)
        .focus_visible(ui::ring)
        .label(move || {
            let name = name();
            let label = match (choosing() && choosable, chosen()) {
                (true, true) => format!("{name}, chosen"),
                (true, false) => format!("Choose {name}"),
                _ => format!("Send to {name}"),
            };
            if close() {
                format!("{label}, {}", ui::CLOSE_BY.to_lowercase())
            } else {
                label
            }
        })
        .accessibility_state(move || AccessibilityState {
            selected: chosen(),
            ..Default::default()
        })
        .on_press(move |e: &PressEvent| press_device(id, choosable, e))
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .min_h(px(ui::hit() + 16.0))
        .px(px(space::L))
        .py(px(space::S))
        .hover(move |s| s.bg(move || theme().muted.opacity(0.6)))
        .active(move |s| s.bg(move || theme().muted))
        .child(ui::far_avatar(
            name,
            platform,
            move || peer.with(|p| p.avatar.clone()),
            40.0,
            move || !peer.with(|p| p.nearby),
        ))
        .child(
            view()
                .flex_1()
                .gap(px(2.0))
                .child(
                    ui::body(name)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1),
                )
                // Held close (ADR-019): said in the accent color.
                .child(
                    when(close, || {
                        view().test_id("close-by").child(
                            text(ui::CLOSE_BY)
                                .number_of_lines(1)
                                .text_size(px(ui::size::SMALL))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || ui::tone_color(Tone::Accent)),
                        )
                    })
                    .otherwise(move || {
                        text(move || peer.with(detail))
                            .number_of_lines(1)
                            .text_size(px(ui::size::SMALL))
                            .text_color(move || theme().muted_foreground)
                    }),
                ),
        )
        .child(
            when(
                move || choosing() && choosable,
                move || ui::tick(chosen, ui::TickOn::Row),
            )
            .otherwise(|| ui::icon(Icon::ChevronRight, 18.0, move || theme().muted_foreground)),
        )
}

/// A device known from before (Your devices): its context menu (a right
/// click, a held finger, Shift+F10 or the Menu key) offers Forget.
fn known_row(peer: ReadSignal<PeerInfo>) -> impl IntoElement {
    let forget = ui::Action::new("Forget", move || ask_forget(peer.get_untracked())).destructive();
    ui::context_menu(device_row(peer, false), vec![forget])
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

/// No device yet, under the radar: a few words while discovery looks. When
/// this network keeps devices apart, or nobody turned up after a while, the
/// two ways that need no discovery are right there: this device's code
/// (for the other to send here), and the other's code (to send there).
fn looking() -> impl IntoElement {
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
    let off = move || crate::radios::off().with(|crate::radios::Off(off)| off.clone());
    view()
        .test_id("looking")
        .items_center()
        .gap(px(space::M))
        .px(px(space::L))
        // Bluetooth or Wi-Fi off (and not turned on when asked): one press
        // asks again, the system's own way (ADR-021).
        .child(dynamic(move || {
            let words = crate::radios::turn_on_words(&off());
            when(
                move || !offline() && !words.is_empty() && !crate::radios::asking(),
                move || {
                    ui::small_btn(words, Variant::Primary)
                        .test_id("turn-on")
                        .on_press(|| crate::radios::need(true))
                },
            )
        }))
        .child(
            text(line)
                .text_center()
                .number_of_lines(2)
                .text_size(px(ui::size::SMALL))
                .text_color(move || theme().muted_foreground),
        )
        .child(when(stuck, || {
            view()
                .flex_row()
                .justify_center()
                .gap(px(space::S))
                .child(
                    ui::small_btn("My code", Variant::Secondary)
                        .accessibility_label("Show my code")
                        .test_id("show-code")
                        .on_press(|| push(Route::Receive)),
                )
                .child(
                    ui::small_btn("Enter code", Variant::Secondary)
                        .accessibility_label("Enter a code")
                        .test_id("enter-code")
                        .on_press(crate::pages::send::open_code),
                )
        }))
}

/// A phone that refused the local network turns it back on in the
/// system's settings (FR-014): under the radar while nobody is found.
fn open_settings() -> impl IntoElement {
    let can_open = crate::device::can_open_settings();
    let blocked = move || {
        engine::status().with(|engine::EngineStatus(status)| {
            matches!(
                status.as_ref().map(|s| &s.discovery),
                Some(dexdrop_core::api::DiscoveryStatus::Unavailable(_))
            )
        })
    };
    view().items_center().child(when(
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
