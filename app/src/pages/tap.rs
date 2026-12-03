//! Tapping phones (docs/NFC.md, ADR-015): Send › choose files › hold the
//! phones together. The tapped phone's invitation names it (its peer ID,
//! name, addresses, relay), so nothing else is chosen: what was chosen goes
//! to it at once.
//!
//! - **Being read** (Android, [`keep_sharing`]): while DexDrop is in front,
//!   on any page but Send with files chosen, the phone shares an invitation
//!   to send to it, kept fresh; a sender's invitation instead while one
//!   shows ([`offer`]). In the background it shares nothing.
//! - **Reading to send** ([`send_tap`], on Send with files chosen): Android
//!   reads by itself while the page shows; an iPhone has one button, as
//!   iOS starts reading only when asked (and shows its own sheet).
//! - **Reading to receive** ([`read`], Receive's *Take from their QR*
//!   sheet): a sender's invitation, the way an iPhone takes an Android phone's
//!   files (an iPhone can read but not be read).
//!
//! What the device can do comes from `dexdrop_nfc`, a fake's in headless
//! tests (`tests/nfc.rs`). Where there is no NFC nothing shows.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use dexdrop_core::api::{NoticeKind, Target};
use dexdrop_nfc::{ReadError, State};
use nsh_base::theme;
use nsh_core::{platform::Lifecycle, prelude::*};

use crate::{
    bridge,
    pages::send,
    state::{engine, toast},
    ui::{self, Icon, Tone, Variant, muted, space},
};

/// Whether a read the user asked for waits, with the app's own sheet up
/// (Android; iOS shows its own).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Reading(pub bool);

pub fn reading() -> Signal<Reading> {
    global::<Reading>()
}

/// Whether Send reads by itself (Android, files chosen): the phone is not
/// read meanwhile (Android's reader mode turns its card off anyway).
#[derive(Clone, Copy, Default, PartialEq)]
struct Passive(bool);

fn passive() -> Signal<Passive> {
    global::<Passive>()
}

/// A sender's invitation on screen (Send › Show an invitation), shared
/// instead of the invitation to send to this phone.
#[derive(Clone, Default, PartialEq)]
struct Offer(Option<String>);

fn offered() -> Signal<Offer> {
    global::<Offer>()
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

// ---------------------------------------------------------------- being read

/// How long before its expiry an invitation shared by tapping is replaced.
const RENEW_BEFORE_SECS: u64 = 30;

/// Android: whatever DexDrop shows, a phone held to this one can send to
/// it. Shares an invitation while the app is in front and not reading, asks
/// the engine for one when there is none (closed with Receive, used, or
/// about to expire), and shares nothing in the background. Call once, from
/// the shell.
pub fn keep_sharing() {
    let card = watch(dexdrop_nfc::card);
    // Bumped shortly before the shared invitation expires.
    let renew = signal(0u32);
    // When an invitation was asked for and not given yet, so an engine
    // that cannot make one (no network) is not asked on every change.
    let asked = Rc::new(Cell::new(None::<u64>));
    effect(move || {
        let _ = renew.get();
        let active = lifecycle() == Lifecycle::Active;
        let reading = passive().get().0 || reading().get().0;
        let wanted = active && card() == State::Ready && !reading;
        let offer = offered().with(|o| o.0.clone());
        let mine = engine::invitation().with(|engine::Invitation(i)| i.clone());
        let now = dexdrop_core::unix_now();
        let text = match (wanted, offer, mine) {
            (false, ..) => None,
            (true, Some(offer), _) => Some(offer),
            (true, None, Some(inv)) if inv.expires > now + RENEW_BEFORE_SECS => {
                // Answered: the next one (after this is used) is asked at once.
                asked.set(None);
                let left = inv.expires - now - RENEW_BEFORE_SECS;
                set_timeout(std::time::Duration::from_secs(left), move || {
                    renew.update(|n| *n += 1)
                });
                Some(inv.text)
            }
            (true, None, _) => {
                let reachable = engine::status().with(|engine::EngineStatus(s)| {
                    s.as_ref()
                        .is_some_and(|s| !s.addrs.is_empty() || s.internet)
                });
                let recently = asked.get().is_some_and(|at| now < at + 10);
                if reachable && !recently {
                    asked.set(Some(now));
                    bridge::send(dexdrop_core::api::Command::CreateInvitation);
                }
                None
            }
        };
        if let Err(err) = dexdrop_nfc::share(text.as_deref()) {
            log::warn!("nfc: {err}");
        }
    });
}

/// While it shows, a phone held to this one reads `invitation` (a
/// sender's: Send › Show an invitation) rather than one to send here.
pub fn offer(invitation: String) {
    offered().set(Offer(Some(invitation)));
    cleanup(|| offered().set(Offer(None)));
}

/// One line under a pass's QR code saying a phone held to this one reads
/// it (Android, NFC on); nothing elsewhere ([`off_row`] says NFC is off).
pub fn share_line() -> impl IntoElement {
    let card = watch(dexdrop_nfc::card);
    when(
        move || card() == State::Ready,
        || {
            view()
                .test_id("tap-share")
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(space::XS))
                .child(ui::icon(Icon::Nfc, 14.0, move || theme().muted_foreground))
                .child(
                    muted("Or hold the phones back to back")
                        .text_size(px(ui::size::SMALL))
                        .number_of_lines(1),
                )
        },
    )
}

/// Whether this device's NFC card is switched off (so it cannot be read by
/// tapping). Tracked; asked again as the app comes back to the front.
pub fn card_off() -> impl Fn() -> bool + Copy {
    let card = watch(dexdrop_nfc::card);
    move || card() == State::Off
}

/// A row of an options group: NFC is switched off, with the way to its
/// settings. Put it in only while [`card_off`].
pub fn off_row() -> impl IntoElement {
    ui::option_row(
        ui::soft_glyph(Icon::Nfc, Tone::Accent, 36.0),
        "Tap phones",
        muted("NFC is off").number_of_lines(1),
        ui::small_btn("Turn on", Variant::Secondary)
            .accessibility_label("NFC settings")
            .test_id("tap-settings")
            .on_press(dexdrop_nfc::open_settings),
    )
    .test_id("tap-off")
}

/// NFC is switched off on Send: say so, with the way to its settings.
fn off_line() -> impl IntoElement {
    ui::group().self_stretch().child(off_row())
}

// ---------------------------------------------------------------- reading to send

/// What a phone read on Send gives: a receiver's invitation gets the files
/// at once; anything else says what to do.
fn send_to_read(text: String) {
    if send::sender_invitation(&text).is_some() {
        toast(
            NoticeKind::Error,
            "That phone is sending, not receiving. Open DexDrop on it, then tap again.",
        );
        return;
    }
    send::send_to(Target::Invitation(text));
}

/// Send with files chosen: the way to send by tapping. Android reads by
/// itself while this shows, and offers the sender's invitation for an
/// iPhone (which can only read); an iPhone has one button. Nothing where
/// this device cannot read.
pub fn send_tap() -> impl IntoElement {
    let reader = watch(dexdrop_nfc::reader);
    let by_itself = !dexdrop_nfc::system_sheet();
    if by_itself {
        read_by_itself(reader);
    }
    let card = watch(dexdrop_nfc::card);
    dynamic(move || match reader() {
        State::Unavailable => None,
        State::Off => Some(off_line().into_element()),
        State::Ready => Some(
            ui::tile()
                .test_id("tap-send")
                .self_stretch()
                .gap(px(space::M))
                .p(px(space::L))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::M))
                        .child(ui::soft_glyph(Icon::Nfc, Tone::Accent, 40.0))
                        .child(
                            view()
                                .flex_1()
                                .gap(px(space::XS))
                                .child(ui::strong("Tap to send"))
                                .child(muted(if by_itself {
                                    "Hold the back of this phone to the other one, with \
                                     DexDrop open on it."
                                } else {
                                    "Hold the top of this iPhone to the back of an Android \
                                     phone with DexDrop open."
                                })),
                        ),
                )
                .child((!by_itself).then(|| {
                    ui::icon_btn(Icon::Nfc, "Tap an Android phone", Variant::Secondary)
                        .test_id("tap-read")
                        .self_stretch()
                        .on_press(|| read(send_to_read))
                }))
                // An iPhone reads but is never read: this phone shows a
                // sender's invitation, and the iPhone takes it on Receive.
                .child((by_itself && card() == State::Ready).then(|| {
                    ui::icon_btn(Icon::Nfc, "Sending to an iPhone?", Variant::Plain)
                        .test_id("tap-to-iphone")
                        .on_press(|| send::send_to(Target::Browser))
                }))
                .into_element(),
        ),
    })
}

/// Android, while Send shows files chosen: reads whatever phone is held to
/// this one, in the app's front only, and sends to it. Leaving the page (or
/// the front) stops the read within a second, so reader mode never outlives
/// the page and this phone can be read again.
fn read_by_itself(reader: impl Fn() -> State + Copy + 'static) {
    let on = Arc::new(AtomicBool::new(false));
    let stop = {
        let on = on.clone();
        move || {
            if on.swap(false, Ordering::AcqRel) {
                passive().set(Passive(false));
                dexdrop_nfc::cancel();
            }
        }
    };
    let keep = on.clone();
    let stopping = stop.clone();
    effect(move || {
        let wanted =
            reader() == State::Ready && lifecycle() == Lifecycle::Active && !reading().get().0;
        if !wanted {
            stopping();
            return;
        }
        if keep.swap(true, Ordering::AcqRel) {
            return;
        }
        passive().set(Passive(true));
        let on = keep.clone();
        spawn(async move {
            while on.load(Ordering::Acquire) {
                let going = on.clone();
                let read = bridge::off_thread(move || {
                    dexdrop_nfc::read_while(|| going.load(Ordering::Acquire))
                })
                .await;
                match read {
                    Some(Ok(text)) if on.swap(false, Ordering::AcqRel) => {
                        passive().set(Passive(false));
                        send_to_read(text);
                    }
                    // Waited long enough or stopped: read on while wanted.
                    Some(Ok(_) | Err(ReadError::TimedOut | ReadError::Cancelled)) => {}
                    Some(Err(ReadError::Failed(err))) => toast(NoticeKind::Error, err.to_string()),
                    Some(Err(err)) => {
                        log::info!("nfc: {err}");
                        break;
                    }
                    None => break,
                }
            }
        });
    });
    cleanup(stop);
}

// ---------------------------------------------------------------- reading to receive

/// Whether this device reads NFC (on or off): *Tap phones* is offered.
/// Tracked.
pub fn can_read() -> impl Fn() -> bool + Copy {
    let reader = watch(dexdrop_nfc::reader);
    move || reader() != State::Unavailable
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
            Some(Ok(text)) => then(text),
            Some(Err(ReadError::Cancelled)) | None => {}
            Some(Err(err)) => toast(NoticeKind::Error, err.to_string()),
        }
    });
}

/// The sheet over everything while Android waits for the other phone after
/// *Tap phones*: what to do, and Cancel. Back and Escape cancel too.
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
