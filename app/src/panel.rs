//! Computers: the panel the menu-bar icon opens (macOS's menu bar, the
//! Windows notification area; docs/ARCHITECTURE.md ADR-022): this device's
//! status, what moves now, the devices nearby, and Send and Receive, without
//! opening the window. Every action shows the window and goes on there.
//! The panel is a popup window (`WindowKind::Popup`: no frame, floating,
//! closed by Escape and when it loses the focus), placed at the icon.

use dexdrop_core::api::{PeerInfo, TransferSnapshot};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    pages::{home, transfer},
    state::{Route, Tab, engine},
    ui::{self, Icon, Variant, muted, space},
};

/// The panel's size.
pub const WIDTH: f32 = 340.0;
pub const HEIGHT: f32 = 460.0;

/// What the panel shows at most of each.
const TRANSFERS: usize = 3;
const DEVICES: usize = 5;

/// Closes the panel, shows the main window and runs `then` there.
fn go(then: impl FnOnce() + 'static) {
    crate::tray::close_panel();
    crate::tray::show();
    ui::in_window(then);
}

/// The panel's content.
pub fn content() -> impl IntoElement {
    let running = move || {
        engine::transfers().with(|engine::Transfers(t)| {
            t.iter()
                .filter(|t| !t.state.is_finished())
                .take(TRANSFERS)
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let nearby = move || {
        home::nearby_peers()
            .into_iter()
            .take(DEVICES)
            .collect::<Vec<_>>()
    };
    view()
        .test_id("panel")
        .flex_1()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .p(px(space::L))
        .gap(px(space::L))
        .child(head())
        .child(
            scroll().flex_1().child(
                view()
                    .gap(px(space::L))
                    .child(when(
                        move || !running().is_empty(),
                        move || {
                            view().gap(px(space::S)).child(ui::section("Now")).child(
                                ui::flat_group().child(each(
                                    running,
                                    |t: &TransferSnapshot| t.id,
                                    |t, _| transfer_row(t),
                                )),
                            )
                        },
                    ))
                    .child(
                        view().gap(px(space::S)).child(ui::section("Nearby")).child(
                            when(
                                move || nearby().is_empty(),
                                || {
                                    muted("Looking for devices…")
                                        .test_id("panel-looking")
                                        .px(px(space::S))
                                },
                            )
                            .otherwise(move || {
                                ui::flat_group().child(each(
                                    nearby,
                                    |p: &PeerInfo| p.peer_id,
                                    |p, _| device_row(p),
                                ))
                            }),
                        ),
                    ),
            ),
        )
        .child(foot())
}

/// The logo and name, this device's status, and Open DexDrop.
fn head() -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .child(image(asset!("brand/icon.png")).size(px(36.0)))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text("DexDrop")
                        .text_size(px(ui::size::HEADING))
                        .font_weight(FontWeight::BOLD)
                        .text_color(move || theme().foreground),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(ui::dot(home::status_tone))
                        .child(
                            muted(home::status_words)
                                .test_id("panel-status")
                                .number_of_lines(1)
                                .text_size(px(ui::size::CAPTION)),
                        ),
                ),
        )
        .child(
            ui::small_btn("Open", Variant::Secondary)
                .accessibility_label("Open DexDrop")
                .test_id("panel-open")
                .on_press(|| go(|| {})),
        )
}

/// A transfer moving now: its progress and one line; opens it.
fn transfer_row(t: ReadSignal<TransferSnapshot>) -> impl IntoElement {
    let s = move || t.get();
    let id = t.with_untracked(|t| t.id);
    ui::pressable()
        .accessibility_label(t.with_untracked(|t| t.label.clone()))
        .on_press(move || go(move || crate::state::open(Tab::Share, Route::Transfer(Some(id)))))
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::M))
        .py(px(space::S))
        .hover(move |st| st.bg(move || theme().muted.opacity(0.5)))
        .active(move |st| st.bg(move || theme().muted))
        .child(ui::progress_ring(
            move || s().progress(),
            move || transfer::tone_of(&s().state),
            32.0,
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(ui::strong(move || s().label).number_of_lines(1))
                .child(
                    muted(move || transfer::one_line(&s()))
                        .number_of_lines(1)
                        .text_size(px(ui::size::CAPTION)),
                ),
        )
}

/// A device nearby: its avatar, name and how it was found; sends what is
/// chosen to it, else opens Send for it.
fn device_row(peer: ReadSignal<PeerInfo>) -> impl IntoElement {
    let name = move || peer.with(|p| p.name.clone());
    let platform = move || peer.with(|p| p.platform.clone());
    let id = peer.with_untracked(|p| p.peer_id);
    ui::pressable()
        .test_id("panel-device")
        .accessibility_label(move || Some(SharedString::from(format!("Send to {}", name()))))
        .on_press(move || go(move || home::send_or_choose(id, true)))
        .flex_row()
        .items_center()
        .gap(px(space::M))
        .px(px(space::M))
        .py(px(space::S))
        .hover(move |st| st.bg(move || theme().muted.opacity(0.5)))
        .active(move |st| st.bg(move || theme().muted))
        .child(ui::far_avatar(
            name,
            platform,
            move || peer.with(|p| p.avatar.clone()),
            32.0,
            move || !peer.with(|p| p.nearby),
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    ui::body(name)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1),
                )
                .child(
                    muted(move || peer.with(home::detail))
                        .number_of_lines(1)
                        .text_size(px(ui::size::CAPTION)),
                ),
        )
        .child(ui::icon(Icon::ChevronRight, 16.0, move || {
            theme().muted_foreground
        }))
}

/// Send Files… and Receive, side by side.
fn foot() -> impl IntoElement {
    view()
        .flex_row()
        .gap(px(space::S))
        .child(
            ui::icon_btn(Icon::Send, "Send Files…", Variant::Primary)
                .test_id("panel-send")
                .flex_1()
                .on_press(|| {
                    go(|| {
                        crate::state::open(Tab::Share, Route::Send);
                        crate::pages::send::choose(nsh_core::file_dialog::OpenDialog::files());
                    })
                }),
        )
        .child(
            ui::icon_btn(Icon::Receive, "Receive", Variant::Secondary)
                .test_id("panel-receive")
                .flex_1()
                .on_press(|| go(|| crate::state::open(Tab::Share, Route::Receive))),
        )
}
