//! My Devices (docs/ARCHITECTURE.md ADR-025): the user's own devices,
//! added once like Bluetooth accessories, then always connected, sharing
//! the clipboard and sending files without asking.
//!
//! - **Home**: *My devices* first, each with how it is connected now.
//! - **Settings › My devices**: the same list, *Add a device*, and Remove.
//! - **Add a device** (a sheet): a nearby device pressed, or the code the
//!   other device shows on Receive; both screens then show the same number
//!   and the other device confirms.
//! - **Asked** (a sheet on the other device): "Add Mac as your device?",
//!   the number, Share clipboard, Not now or Add.

use dexdrop_core::{
    api::{Command, Pairing, PeerInfo, Route, Target},
    identity::PeerId,
    store::TrustedPeer,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::Edge as _;
use crate::{
    bridge,
    state::engine,
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// My devices, as the engine keeps them.
pub fn my_devices() -> Vec<TrustedPeer> {
    engine::trusted().with(|engine::Trusted(t)| t.iter().filter(|p| p.mine).cloned().collect())
}

/// Whether `id` is one of my devices.
pub fn is_mine(id: &PeerId) -> bool {
    engine::trusted().with(|engine::Trusted(t)| t.iter().any(|p| p.mine && p.peer_id == *id))
}

fn has_devices() -> bool {
    engine::trusted().with(|engine::Trusted(t)| t.iter().any(|p| p.mine))
}

/// How one of my devices is connected now, in a few words, and whether it
/// is.
pub fn status(id: PeerId) -> (String, bool) {
    let link = engine::links()
        .with(|engine::Links(l)| l.iter().find(|l| l.peer_id == id).map(|l| l.route));
    if let Some(route) = link {
        let how = match route {
            Route::Nearby => "Connected · Wi\u{2011}Fi",
            Route::PeerToPeer => "Connected · directly over Wi\u{2011}Fi",
            Route::Direct => "Connected · over the internet",
            Route::Relayed => "Connected · through a relay",
            Route::LocalBrowser => "Connected · Wi\u{2011}Fi",
        };
        return (how.to_owned(), true);
    }
    let nearby = engine::peers()
        .with(|engine::Peers(peers)| peers.iter().find(|p| p.peer_id == id && p.nearby).cloned());
    match nearby {
        Some(p) => (
            format!("In reach · {}", ui::via_label(p.via).unwrap_or("nearby")),
            false,
        ),
        None => ("Not connected".to_owned(), false),
    }
}

/// A row of one of my devices: its avatar, name and how it is connected,
/// with `trailing` at the end.
fn device_row(peer: TrustedPeer, trailing: impl IntoElement) -> View {
    let id = peer.peer_id;
    let name = peer.name.clone();
    let p = signal(peer);
    ui::row(
        ui::avatar(
            move || p.with(|p| p.name.clone()),
            move || p.with(|p| p.platform.clone()),
            move || p.with(|p| p.avatar.clone()),
            40.0,
        ),
        name,
        move || status(id).0,
        view()
            .flex_row()
            .items_center()
            .gap(px(space::M))
            .child(ui::dot(move || {
                if status(id).1 {
                    Tone::Success
                } else {
                    Tone::Neutral
                }
            }))
            .child(trailing),
    )
}

/// Home: *My devices*, while there are any. A press sends to it (or picks
/// it for the files to choose), as a nearby device's does.
pub fn home_section() -> impl IntoElement {
    when(has_devices, || {
        view()
            .gap(px(space::M))
            .child(ui::section("My devices"))
            .child(ui::bleed(ui::group()).test_id("my-devices").child(each(
                my_devices,
                |p: &TrustedPeer| p.peer_id,
                |p, i| {
                    let peer = p.get_untracked();
                    let id = peer.peer_id;
                    let label = format!("Send to {}", peer.name);
                    view()
                        .child(when(move || i.get() > 0, || ui::separator(68.0)))
                        .child(
                            ui::pressable()
                                .test_id("my-device")
                                .accessibility_label(label)
                                .on_press(move || super::home::send_or_choose(id, false))
                                .child(device_row(peer, view())),
                        )
                },
            )))
    })
}

/// Settings: *My devices*: the list with Remove, and Add a device.
pub fn settings_section() -> impl IntoElement {
    view()
        .gap(px(space::S))
        .child(ui::section("My devices"))
        .child(
            ui::group()
                .child(each(
                    my_devices,
                    |p: &TrustedPeer| p.peer_id,
                    |p, _| {
                        let peer = p.get_untracked();
                        let (id, name) = (peer.peer_id, peer.name.clone());
                        view()
                            .child(device_row(
                                peer,
                                ui::round_btn(
                                    Icon::Trash,
                                    format!("Remove {name}"),
                                    Variant::Destructive,
                                    34.0,
                                )
                                .on_press(move || {
                                    ui::confirm(
                                        format!("Remove {name} from your devices?"),
                                        "It stays trusted, but is no longer kept connected, and \
                                     asks before sending.",
                                        "Remove",
                                        move || bridge::send(Command::RemoveMyDevice(id)),
                                    )
                                }),
                            ))
                            .child(ui::separator(68.0))
                    },
                ))
                .child(
                    ui::action_row(Icon::Plus, "Add a device")
                        .test_id("add-my-device")
                        .on_press(open_add),
                ),
        )
        .child(
            muted(
                "Your own devices stay connected: what you copy on one, you paste on the other, \
                 and files between them arrive without asking. Add each once.",
            )
            .px(px(space::L))
            .text_size(px(ui::size::CAPTION)),
        )
}

// ------------------------------------------------------------ adding one

#[derive(Clone, Copy, Default, PartialEq)]
struct AddOpen(bool);

fn add_open() -> Signal<AddOpen> {
    global::<AddOpen>()
}

/// Opens *Add a device*.
pub fn open_add() {
    bridge::send(Command::CancelPairing);
    add_open().set(AddOpen(true));
}

/// Closes it; an asking still under way stops.
fn close_add() {
    add_open().set(AddOpen(false));
    let pairing = engine::pairing().with_untracked(|p| p.0.clone());
    if matches!(
        pairing,
        Pairing::Connecting { .. } | Pairing::Confirming { .. }
    ) {
        bridge::send(Command::CancelPairing);
    }
}

/// Whether *Add a device* or a device's question shows (keys go to it).
pub fn showing() -> bool {
    add_open().get().0 || engine::pair_request().with(|r| r.0.is_some())
}

/// Nearby devices that are not mine yet.
fn candidates() -> Vec<PeerInfo> {
    engine::peers().with(|engine::Peers(peers)| {
        peers
            .iter()
            .filter(|p| p.nearby && !is_mine(&p.peer_id))
            .cloned()
            .collect()
    })
}

/// *Add a device*: what to add, then the number to compare while the
/// other device confirms, then that it is added.
pub fn add_sheet() -> impl IntoElement {
    let code = signal(String::new());
    // The clipboard is shared from the start: the device asked chooses for
    // itself, and Trusted devices turns it off for one device.
    let add = move |target: Target, name: String| {
        bridge::send(Command::AddMyDevice {
            target,
            name,
            clipboard: true,
        });
    };
    let stage = computed(|| {
        engine::pairing().with(|p| match &p.0 {
            Pairing::Idle | Pairing::Failed(_) => 0,
            Pairing::Connecting { .. } => 1,
            Pairing::Confirming { .. } => 2,
            Pairing::Added { .. } => 3,
        })
    });
    ui::panel_sheet(
        "Add a device",
        "add-close",
        move || add_open().get().0,
        close_add,
        dynamic(move || match stage.get() {
            1 => connecting().into_element(),
            2 => confirming().into_element(),
            3 => added().into_element(),
            _ => choose(code, add).into_element(),
        }),
    )
}

/// What to add: a nearby device, or a code.
fn choose(code: Signal<String>, add: impl Fn(Target, String) + Copy + 'static) -> impl IntoElement {
    let failed = move || {
        engine::pairing().with(|p| match &p.0 {
            Pairing::Failed(why) => Some(why.clone()),
            _ => None,
        })
    };
    let ready = move || code.with(|c| dexdrop_core::invitation::normalize_code(c).is_some());
    let by_code = move || {
        let typed = code.get_untracked();
        if let Some(normal) = dexdrop_core::invitation::normalize_code(&typed) {
            add(Target::Code(normal.clone()), normal);
        }
    };
    view()
        .gap(px(space::M))
        .child(
            muted("Open DexDrop on your other device, then choose it.")
                .text_size(px(ui::size::SMALL)),
        )
        .child(when(
            move || failed().is_some(),
            move || {
                muted(failed().unwrap_or_default())
                    .test_id("add-failed")
                    .text_color(move || theme().destructive)
                    .text_size(px(ui::size::SMALL))
            },
        ))
        .child(
            when(
                || !candidates().is_empty(),
                move || {
                    ui::flat_group()
                        .bg(move || theme().muted.opacity(0.5))
                        .child(each(
                            candidates,
                            |p: &PeerInfo| p.peer_id,
                            move |p, i| {
                                let peer = p.get_untracked();
                                let (id, name) = (peer.peer_id, peer.name.clone());
                                let label = format!("Add {name}");
                                let shown = name.clone();
                                view()
                                    .child(when(move || i.get() > 0, || ui::separator(64.0)))
                                    .child(
                                        ui::pressable()
                                            .test_id("add-nearby")
                                            .accessibility_label(label)
                                            .on_press(move || add(Target::Peer(id), name.clone()))
                                            .child(ui::row(
                                                ui::avatar(
                                                    move || p.with(|p| p.name.clone()),
                                                    move || p.with(|p| p.platform.clone()),
                                                    move || p.with(|p| p.avatar.clone()),
                                                    36.0,
                                                ),
                                                shown,
                                                move || p.with(super::home::detail),
                                                ui::icon(Icon::Plus, 18.0, move || theme().primary),
                                            )),
                                    )
                            },
                        ))
                },
            )
            .otherwise(|| {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::S))
                    .child(ui::spinner(16.0))
                    .child(muted("Looking for your devices nearby…"))
            }),
        )
        .child(muted("Not nearby? Type the code its Receive shows.").text_size(px(ui::size::SMALL)))
        .child(
            view()
                .flex_row()
                .gap(px(space::S))
                .items_center()
                .child(
                    ui::field("Code", ui::FieldSize::Regular)
                        .test_id("add-code")
                        .flex_1()
                        .value(move || code.get())
                        .on_change(move |v: &str| code.set(v.to_owned()))
                        .on_submit(move |_: &str| by_code())
                        .placeholder("K7P2-QX9M")
                        .auto_capitalize(AutoCapitalize::Characters)
                        .auto_correct(false)
                        .return_key_type(ReturnKeyType::Go),
                )
                .child(
                    ui::small_btn("Add", Variant::Primary)
                        .test_id("add-code-go")
                        .disabled(move || !ready())
                        .on_press(by_code),
                ),
        )
}

fn connecting() -> impl IntoElement {
    let name = move || {
        engine::pairing().with(|p| match &p.0 {
            Pairing::Connecting { name } => name.clone(),
            _ => String::new(),
        })
    };
    view()
        .items_center()
        .gap(px(space::L))
        .py(px(space::XL))
        .child(ui::spinner(32.0))
        .child(muted(move || format!("Connecting to {}…", name())).text_center())
}

fn confirming() -> impl IntoElement {
    let (name, sas) = {
        let p = engine::pairing().with_untracked(|p| p.0.clone());
        match p {
            Pairing::Confirming { name, sas, .. } => (name, sas),
            _ => (String::new(), String::new()),
        }
    };
    view()
        .items_center()
        .gap(px(space::L))
        .py(px(space::L))
        .child(muted(format!("Confirm on {name}")).text_center())
        .child(number(&sas).test_id("add-number"))
        .child(
            muted(format!(
                "Check that {name} shows the same number, and press Add there."
            ))
            .text_center()
            .w_full(),
        )
        .child(
            ui::btn("Cancel", Variant::Secondary)
                .test_id("add-cancel")
                .self_stretch()
                .on_press(|| bridge::send(Command::CancelPairing)),
        )
}

fn added() -> impl IntoElement {
    let name = engine::pairing().with_untracked(|p| match &p.0 {
        Pairing::Added { name, .. } => name.clone(),
        _ => String::new(),
    });
    view()
        .items_center()
        .gap(px(space::L))
        .child(ui::art(ui::Art::Done, 160.0))
        .child(ui::strong(format!("{name} is one of your devices")).text_center())
        .child(
            muted("It stays connected, shares what you copy, and sends files without asking.")
                .text_center()
                .w_full(),
        )
        .child(
            ui::btn("Done", Variant::Primary)
                .test_id("add-done")
                .self_stretch()
                .on_press(close_add),
        )
}

/// The 6-digit number, large, in two groups ("123 456").
fn number(sas: &str) -> nsh_core::element::Text {
    let spaced = if sas.len() == 6 {
        format!("{} {}", &sas[..3], &sas[3..])
    } else {
        sas.to_owned()
    };
    ui::title(spaced).tabular_nums().text_center()
}

// --------------------------------------------------------- being asked

/// A device asking to be one of mine: its name and the number both show,
/// Share clipboard, Not now or Add. Escape and back say not now.
pub fn request_sheet() -> impl IntoElement {
    let shown = computed(|| engine::pair_request().with(|r| r.0.as_ref().map(|r| r.id)));
    ui::sheet(
        "Add a device",
        move || shown.get().is_some(),
        move || {
            if let Some(id) = shown.get_untracked() {
                answer(id, false, false);
            }
        },
        dynamic(move || {
            shown.get()?;
            let r = engine::pair_request().with_untracked(|r| r.0.clone())?;
            let clipboard = signal(r.clipboard);
            let id = r.id;
            let name = r.name.clone();
            let who = signal(r.clone());
            let over = (r.route != Route::Nearby).then(|| ui::route_label(r.route).0);
            Some(
                // The card the incoming files' sheet is (transfer.rs).
                view()
                    .w_full()
                    .max_w(px(520.0))
                    .p(px(space::L))
                    .pb(px(if ui::mobile() { 40.0 } else { space::L }))
                    .items_center()
                    .gap(px(space::M))
                    .rounded_t(px(ui::radius::xxl()))
                    .rounded_b(px(if ui::mobile() { 0.0 } else { ui::radius::xxl() }))
                    .mb(px(if ui::mobile() { 0.0 } else { space::XL }))
                    .bg(move || theme().card)
                    .shadow_lg()
                    .edge()
                    .child(ui::avatar(
                        move || who.with(|r| r.name.clone()),
                        move || who.with(|r| r.platform.clone()),
                        move || who.with(|r| r.avatar.clone()),
                        48.0,
                    ))
                    .child(ui::strong(format!("Add {name} as your device?")).text_center())
                    .child(number(&r.sas).test_id("pair-number"))
                    .child(
                        muted(format!("Check that {name} shows the same number."))
                            .text_center()
                            .w_full(),
                    )
                    .child(
                        over.map(|how| muted(how).text_color(ui::warning).text_center().w_full()),
                    )
                    .child(
                        ui::group().self_stretch().child(
                            ui::switch_row(
                                ui::glyph(Icon::Copy, 30.0),
                                "Share clipboard",
                                move || clipboard.get(),
                                move |on| clipboard.set(on),
                            )
                            .test_id("pair-clipboard"),
                        ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .gap(px(space::M))
                            .self_stretch()
                            .child(
                                ui::btn("Not now", Variant::Secondary)
                                    .test_id("pair-decline")
                                    .flex_1()
                                    .on_press(move || answer(id, false, false)),
                            )
                            .child(
                                ui::btn("Add", Variant::Primary)
                                    .test_id("pair-accept")
                                    .flex_1()
                                    .on_press(move || answer(id, true, clipboard.get_untracked())),
                            ),
                    ),
            )
        }),
    )
}

fn answer(id: u64, accept: bool, clipboard: bool) {
    engine::pair_request().set(engine::PairAsk(None));
    bridge::send(Command::RespondPair {
        id,
        accept,
        clipboard,
    });
}
