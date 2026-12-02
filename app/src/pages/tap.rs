//! One-tap sharing over NFC (docs/NFC.md, ADR-015): an invitation goes from
//! one phone to the other when they are held together, as if its QR code
//! had been scanned.
//!
//! - **Being read** (Android): while Receive or a shown invitation is on
//!   screen, the phone shares that invitation ([`share_line`]), and says so.
//! - **Reading** (Android, iPhone): *Tap phones* beside *Scan QR*
//!   ([`read_button`]) reads the other phone's invitation and hands it on as
//!   a scanned one. Android draws [`overlay`] while it waits; iOS shows its
//!   own sheet.
//!
//! What the device can do comes from `dexdrop_nfc`, a fake's in headless
//! tests (`tests/nfc.rs`). Where there is no NFC nothing shows.

use dexdrop_core::api::NoticeKind;
use dexdrop_nfc::{ReadError, State};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    bridge,
    state::toast,
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// Whether a read waits, with the app's own sheet up (Android).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Reading(pub bool);

pub fn reading() -> Signal<Reading> {
    global::<Reading>()
}

/// A side of NFC, asked again whenever the app comes back to the front
/// (NFC may have been switched on in the system's settings meanwhile).
fn watch(side: fn() -> State) -> impl Fn() -> State + Copy {
    let state = computed(move || {
        let _ = lifecycle();
        side()
    });
    move || state.get()
}

/// *Tap phones*: reads the other phone's invitation and gives it to
/// `then`, as Scan QR does. Only where this device reads NFC.
pub fn read_button(
    test_id: &'static str,
    then: impl Fn(String) + Copy + 'static,
) -> impl IntoElement {
    let reader = watch(dexdrop_nfc::reader);
    when(
        move || reader() != State::Unavailable,
        move || {
            ui::icon_btn(Icon::Nfc, "Tap phones", Variant::Secondary)
                .test_id(test_id)
                .on_press(move || read(then))
        },
    )
}

/// Reads the other phone's invitation; says what went wrong, if anything.
pub fn read(then: impl FnOnce(String) + 'static) {
    if dexdrop_nfc::reader() == State::Off {
        ui::ask(
            "NFC is off",
            "Switch on NFC to read the other phone by tapping.",
            "Open settings",
            dexdrop_nfc::open_settings,
        );
        return;
    }
    if reading().get_untracked().0 {
        return;
    }
    reading().set(Reading(!dexdrop_nfc::system_sheet()));
    spawn(async move {
        let read = bridge::off_thread(dexdrop_nfc::read).await;
        reading().set(Reading(false));
        match read {
            Some(Ok(text)) => {
                toast(NoticeKind::Success, "Invitation read.");
                then(text);
            }
            Some(Err(ReadError::Cancelled)) | None => {}
            Some(Err(err)) => toast(NoticeKind::Error, err.to_string()),
        }
    });
}

/// The sheet over everything while Android waits for the other phone: what
/// to do, and Cancel. Back and Escape cancel too.
pub fn overlay() -> impl IntoElement {
    ui::sheet(
        "Tap phones",
        move || reading().get().0,
        dexdrop_nfc::cancel,
        view()
            .w_full()
            .max_w(px(520.0))
            .p(px(space::XL))
            .pb(px(if ui::mobile() { 40.0 } else { space::XL }))
            .gap(px(space::L))
            .items_center()
            .rounded_t(px(ui::radius::xxl()))
            .rounded_b(px(if ui::mobile() { 0.0 } else { ui::radius::xxl() }))
            .mb(px(if ui::mobile() { 0.0 } else { space::XL }))
            .bg(move || theme().card)
            .shadow_lg()
            .child(ui::radar(
                160.0,
                ui::soft_glyph(Icon::Nfc, Tone::Accent, 56.0),
            ))
            .child(
                ui::title("Hold the phones together")
                    .test_id("tap-waiting")
                    .w_full()
                    .text_center(),
            )
            .child(
                muted(
                    "Back to back, their middles touching. Keep them still until the \
                     invitation is read.",
                )
                .w_full()
                .text_center(),
            )
            .child(
                ui::btn("Cancel", Variant::Secondary)
                    .test_id("tap-cancel")
                    .self_stretch()
                    .on_press(dexdrop_nfc::cancel),
            ),
    )
}

/// While it shows, shares `invitation` with a phone held to this one, and
/// says so; where NFC is off, says how to switch it on. Nothing where this
/// device cannot be read (iPhones, computers).
pub fn share_line(invitation: impl Fn() -> Option<String> + 'static) -> impl IntoElement {
    let card = watch(dexdrop_nfc::card);
    effect(move || {
        let text = (card() == State::Ready).then(&invitation).flatten();
        if let Err(err) = dexdrop_nfc::share(text.as_deref()) {
            log::warn!("nfc: {err}");
        }
    });
    cleanup(|| {
        let _ = dexdrop_nfc::share(None);
    });
    dynamic(move || match card() {
        State::Unavailable => None,
        State::Ready => Some(
            // As the direct link's line: the mark, then words that wrap.
            view()
                .test_id("tap-share")
                .self_stretch()
                .flex_row()
                .items_center()
                .gap(px(space::S))
                .child(ui::icon(Icon::Nfc, 16.0, move || theme().muted_foreground))
                .child(muted("Or hold the other phone to the back of this one").flex_1())
                .into_element(),
        ),
        State::Off => Some(
            view()
                .items_center()
                .gap(px(space::XS))
                .child(muted("Switch on NFC to share by tapping phones"))
                .child(
                    ui::icon_btn(Icon::Nfc, "NFC settings", Variant::Plain)
                        .test_id("tap-settings")
                        .on_press(dexdrop_nfc::open_settings),
                )
                .into_element(),
        ),
    })
}
