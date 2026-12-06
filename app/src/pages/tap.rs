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
//!
//! **What people see.** Every failure ends in one plain sentence saying
//! what happened and what to do, worded for where it happened (a phone
//! read on Send is asked to receive; on Receive, to send). A cancel says
//! nothing, nor does a read that ended because DexDrop left the screen.
//! What the platform said is in the log only (`dexdrop_nfc`). On iOS the
//! words follow Apple's HIG: "hold near" and "scan", never "tap" or "NFC".

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use dexdrop_core::{
    api::{NoticeKind, Target},
    invitation::{Invitation, InviteError},
    nfc::NfcError,
    unix_now,
};
use dexdrop_nfc::{ReadError, State};
use nsh_base::theme;
use nsh_core::{platform::Lifecycle, prelude::*};

use crate::ui::Edge as _;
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

/// Bumped whenever NFC is switched on or off while DexDrop runs (Android's
/// quick settings leave the app in front), so what shows is asked again.
#[derive(Clone, Copy, Default, PartialEq)]
struct Switched(u64);

fn switched() -> Signal<Switched> {
    global::<Switched>()
}

/// A side of NFC, asked again whenever the app comes back to the front
/// (NFC may have been switched on in the system's settings meanwhile) and
/// whenever NFC is switched on or off.
fn watch(side: fn() -> State) -> impl Fn() -> State + Copy {
    let state = computed(move || {
        let _ = lifecycle();
        let _ = switched().get();
        side()
    });
    move || state.get()
}

/// Whether DexDrop is on screen now. Read outside any tracking.
fn in_front() -> bool {
    untracked(lifecycle) == Lifecycle::Active
}

/// How long a slice of waiting for NFC to be switched lasts.
const SWITCH_WAIT: Duration = Duration::from_secs(30);

/// Follows NFC being switched on or off for as long as the shell lives,
/// where the device says (Android); elsewhere it ends at once.
fn follow_switches() {
    spawn(async move {
        loop {
            match bridge::off_thread(|| dexdrop_nfc::wait_for_change(SWITCH_WAIT)).await {
                Some(Some(true)) => switched().update(|s| s.0 += 1),
                Some(Some(false)) => {}
                // The device never says, or the wait failed: what shows is
                // still asked again when the app comes to the front.
                Some(None) | None => break,
            }
        }
    });
}

/// Opens the system's NFC settings, or says where to find them.
fn open_settings() {
    if let Err(err) = dexdrop_nfc::open_settings() {
        toast(NoticeKind::Info, err.to_string());
    }
}

// ---------------------------------------------------------------- what to say

/// Where a phone was read, which decides what its invitation should be and
/// what to say when it is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// Send: the phone read should receive.
    Send,
    /// Receive's *Take*: the phone read should be offering files.
    Take,
}

/// What to say about a read that failed, for `purpose`. `None`: nothing.
fn say_failed(err: &ReadError, purpose: Purpose) -> Option<String> {
    if !err.worth_saying() {
        return None;
    }
    Some(match (err, purpose) {
        (ReadError::Failed(NfcError::NotSharing), Purpose::Send) => {
            "The other phone isn't ready to receive. Open DexDrop on it, then hold the phones \
             together again."
                .into()
        }
        (ReadError::Failed(NfcError::NotSharing), Purpose::Take) => {
            "The other phone isn't offering files. On it, choose files and press \u{201c}Sending \
             to an iPhone?\u{201d}, then hold the phones together again."
                .into()
        }
        (err, _) => err.to_string(),
    })
}

/// What a read invitation is good for here: the text to act on, or what
/// to say instead (its expiry checked against this phone's clock, as the
/// engine does).
fn usable(text: &str, purpose: Purpose) -> Result<String, &'static str> {
    let text = text.trim();
    match (Invitation::decode(text, unix_now()), purpose) {
        (Ok(inv), Purpose::Send) if !inv.for_browser => Ok(text.to_owned()),
        (Ok(inv), Purpose::Take) if inv.for_browser => Ok(text.to_owned()),
        (Ok(_), Purpose::Send) => Err(
            "That phone is sending, not receiving. On it, cancel sending and open DexDrop, then \
             hold the phones together again.",
        ),
        (Ok(_), Purpose::Take) => Err(
            "That phone is ready to receive, not send. To send it files, choose them in Send, \
             then hold the phones together.",
        ),
        (Err(InviteError::Expired), _) => {
            Err("The other phone's invitation had just expired. Hold the phones together again.")
        }
        (Err(InviteError::Unknown), _) => {
            Err("That invitation was already used. Hold the phones together again.")
        }
        (Err(err), _) => {
            log::info!("nfc: read something that is not an invitation: {err:?}");
            Err(
                "That phone isn't sharing a DexDrop invitation. Open DexDrop on it, then try again.",
            )
        }
    }
}

// ---------------------------------------------------------------- being read

/// How long before its expiry an invitation shared by tapping is replaced.
const RENEW_BEFORE_SECS: u64 = 30;

/// Android: whatever DexDrop shows, a phone held to this one can send to
/// it. Shares an invitation while the app is in front and not reading, asks
/// the engine for one when there is none (closed with Receive, used, or
/// about to expire), and shares nothing in the background. Also follows
/// NFC being switched on or off. Call once, from the shell.
pub fn keep_sharing() {
    follow_switches();
    let card = watch(dexdrop_nfc::card);
    // Bumped shortly before the shared invitation expires.
    let renew = signal(0u32);
    // When an invitation was asked for and not given yet, so an engine
    // that cannot make one (no network) is not asked on every change.
    let asked = Rc::new(std::cell::Cell::new(None::<u64>));
    // What the card shares now: the same text is not handed over again
    // (each hand-over crosses into Java and rebuilds the card's table).
    let sharing: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    effect(move || {
        let _ = renew.get();
        let active = lifecycle() == Lifecycle::Active;
        let reading = passive().get().0 || reading().get().0;
        let wanted = active && card() == State::Ready && !reading;
        let offer = offered().with(|o| o.0.clone());
        let mine = engine::invitation().with(|engine::Invitation(i)| i.clone());
        let now = unix_now();
        let text = match (wanted, offer, mine) {
            (false, ..) => None,
            (true, Some(offer), _) => Some(offer),
            (true, None, Some(inv)) if inv.expires > now + RENEW_BEFORE_SECS => {
                // Answered: the next one (after this is used) is asked at once.
                asked.set(None);
                let left = inv.expires - now - RENEW_BEFORE_SECS;
                // Ends with this run of the effect: one timer at a time.
                set_timeout(Duration::from_secs(left), move || renew.update(|n| *n += 1));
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
        if sharing.borrow().as_ref() == Some(&text) {
            return;
        }
        match dexdrop_nfc::share(text.as_deref()) {
            Ok(()) => *sharing.borrow_mut() = Some(text),
            // Shared without being asked: nothing to tell the user, and
            // the next change tries again.
            Err(err) => {
                log::warn!("nfc: could not share: {err}");
                *sharing.borrow_mut() = None;
            }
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
            .on_press(open_settings),
    )
    .test_id("tap-off")
}

/// NFC is switched off on Send: say so, with the way to its settings.
fn off_line() -> impl IntoElement {
    ui::group().self_stretch().child(off_row())
}

// ---------------------------------------------------------------- reading to send

/// What a phone read on Send gives: a receiver's invitation gets the files
/// at once; anything else says what to do, and the files stay chosen.
fn send_to_read(text: String) {
    match usable(&text, Purpose::Send) {
        Ok(text) => send::send_to(Target::Invitation(text)),
        Err(say) => toast(NoticeKind::Error, say),
    }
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
                                .child(ui::strong(if by_itself {
                                    "Tap to send"
                                } else {
                                    "Hold near to send"
                                }))
                                .child(muted(if by_itself {
                                    "Hold the back of this phone to the other one, with \
                                     DexDrop open on it."
                                } else {
                                    "Hold the top of this iPhone near the back of an Android \
                                     phone with DexDrop open."
                                })),
                        ),
                )
                .child((!by_itself).then(|| {
                    ui::icon_btn(Icon::Nfc, "Scan an Android phone", Variant::Secondary)
                        .test_id("tap-read")
                        .self_stretch()
                        .on_press(|| read(Purpose::Send, send_to_read))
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

/// How long Send waits before reading again after a read could not start
/// or was interrupted (DexDrop not in front yet, the radio restarting).
const RETRY_AFTER: Duration = Duration::from_secs(3);

/// Android, while Send shows files chosen: reads whatever phone is held to
/// this one, in the app's front only, and sends to it. Leaving the page (or
/// the front) stops the read within a second, so reader mode never outlives
/// the page and this phone can be read again. A read that could not go on
/// lets the phone be read meanwhile and starts again a moment later; it
/// never stays stuck.
fn read_by_itself(reader: impl Fn() -> State + Copy + 'static) {
    // The page's owner, not the effect's: a run of the effect never ends
    // the read loop it did not mean to end.
    let owner = Owner::current();
    let on = Arc::new(AtomicBool::new(false));
    let retry = signal(0u32);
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
        let _ = retry.get();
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
        owner.run(|| {
            spawn(async move {
                let mut paused = None;
                while on.load(Ordering::Acquire) {
                    let going = on.clone();
                    let read = bridge::off_thread(move || {
                        dexdrop_nfc::read_while(|| going.load(Ordering::Acquire))
                    })
                    .await;
                    match read {
                        // A phone to send to: the files go, and the page
                        // gives way to the transfer.
                        Some(Ok(text)) => match usable(&text, Purpose::Send) {
                            Ok(text) => {
                                if on.swap(false, Ordering::AcqRel) {
                                    passive().set(Passive(false));
                                    send::send_to(Target::Invitation(text));
                                }
                                return;
                            }
                            // Not one to send to: say why, keep the files
                            // chosen and read on.
                            Err(say) => toast(NoticeKind::Error, say),
                        },
                        // Waited long enough or stopped: read on while wanted.
                        Some(Err(ReadError::TimedOut | ReadError::Cancelled)) => {}
                        // A phone was read but gave nothing to send to: say
                        // so, and read on (Android reads a phone once while it
                        // stays near).
                        Some(Err(err @ ReadError::Failed(_))) => {
                            if let Some(say) = say_failed(&err, Purpose::Send) {
                                toast(NoticeKind::Error, say);
                            }
                        }
                        // Switched off, not in front yet, interrupted: the
                        // page shows the switch, or the read starts again.
                        Some(Err(err)) => {
                            paused = Some(err);
                            break;
                        }
                        None => {
                            log::warn!("nfc: the read's thread ended");
                            paused = Some(ReadError::Cancelled);
                            break;
                        }
                    }
                }
                if let Some(err) = paused
                    && on.swap(false, Ordering::AcqRel)
                {
                    log::info!("nfc: reading paused: {err:?}");
                    passive().set(Passive(false));
                    set_timeout(RETRY_AFTER, move || retry.update(|n| *n += 1));
                }
            });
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

/// What Receive's *Take* calls reading the other phone: *Scan their phone*
/// on an iPhone (as the HIG words it), *Tap phones* on Android.
pub fn take_label() -> &'static str {
    if dexdrop_nfc::system_sheet() {
        "Scan their phone"
    } else {
        "Tap phones"
    }
}

/// Receive's *Take*: reads the other phone's sender invitation and gives it
/// to `then` once it is one to take from; says what is wrong otherwise.
pub fn read_take(then: impl Fn(String) + 'static) {
    read(Purpose::Take, move |text| {
        match usable(&text, Purpose::Take) {
            Ok(text) => then(text),
            Err(say) => toast(NoticeKind::Error, say),
        }
    })
}

/// Reads the other phone's invitation; says what went wrong, if anything,
/// in words for `purpose`.
fn read(purpose: Purpose, then: impl FnOnce(String) + 'static) {
    if dexdrop_nfc::reader() == State::Off {
        ui::ask(
            "NFC is off",
            "Switch on NFC to read the other phone by tapping.",
            "Open settings",
            open_settings,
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
            // The read ended because DexDrop left the screen (iOS ends
            // its sheet then): nothing to say on coming back.
            Some(Err(_)) if !in_front() => {}
            Some(Err(err)) => {
                if let Some(say) = say_failed(&err, purpose) {
                    toast(NoticeKind::Error, say);
                }
            }
            None => log::warn!("nfc: the read's thread ended"),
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
            .edge()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn invitation(for_browser: bool, expires: u64) -> String {
        Invitation {
            peer_id: dexdrop_core::identity::PeerId([3; 32]),
            name: "Pixel".into(),
            addrs: vec!["192.168.1.20:47820".parse().unwrap()],
            token: [5; 16],
            expires,
            remote: None,
            direct: None,
            for_browser,
        }
        .encode()
    }

    #[test]
    fn an_invitation_is_used_only_where_it_fits() {
        let later = unix_now() + 600;
        assert!(usable(&invitation(false, later), Purpose::Send).is_ok());
        assert!(usable(&invitation(true, later), Purpose::Take).is_ok());
        assert!(
            usable(&invitation(true, later), Purpose::Send)
                .unwrap_err()
                .contains("sending, not receiving")
        );
        assert!(
            usable(&invitation(false, later), Purpose::Take)
                .unwrap_err()
                .contains("ready to receive")
        );
        assert!(
            usable(&invitation(false, 1), Purpose::Send)
                .unwrap_err()
                .contains("expired")
        );
        assert!(
            usable("hello", Purpose::Send)
                .unwrap_err()
                .contains("isn't sharing a DexDrop invitation")
        );
    }

    #[test]
    fn failures_are_worded_for_where_they_happened() {
        assert_eq!(say_failed(&ReadError::Cancelled, Purpose::Send), None);
        let not_sharing = ReadError::Failed(NfcError::NotSharing);
        assert!(
            say_failed(&not_sharing, Purpose::Send)
                .unwrap()
                .contains("ready to receive")
        );
        assert!(
            say_failed(&not_sharing, Purpose::Take)
                .unwrap()
                .contains("Sending to an iPhone?")
        );
        assert_eq!(
            say_failed(&ReadError::TimedOut, Purpose::Take),
            Some(ReadError::TimedOut.to_string())
        );
    }
}
