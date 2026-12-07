//! Bringing devices close (ADR-019): with files chosen, a device held to
//! this one (the engine's [`Proximity::Closest`]: close, and clearly closer
//! than any other) is sent to without choosing it, after a moment to
//! cancel. Every device stays in the lists as before; a close one is
//! marked and listed first, and with two held close neither is guessed.
//!
//! The engine looks harder for a device brought close while there is
//! something to send and the app is in front (`Command::Seeking`).

use std::time::Duration;

use dexdrop_core::{
    PeerId,
    api::{Command, Proximity, Target},
};
use nsh_core::{
    platform::Lifecycle,
    prelude::*,
    time::{Instant, now},
};

use crate::ui::Edge as _;
use crate::{
    bridge,
    device::{Buzz, buzz},
    state::{engine, selection},
    ui::{self, Variant, space},
};

/// How long the user has to cancel before the files go.
pub const WAIT: Duration = Duration::from_secs(3);

/// How long the device about to be sent to may stop being the closest (a
/// reading dipping, someone walking past with a phone) before the send is
/// called off, or moves to the device that is the closest now.
pub const GRACE: Duration = Duration::from_millis(400);

/// The device about to be sent to, its name, and since when.
#[derive(Clone, Default, PartialEq)]
pub struct Pending(pub Option<(PeerId, String, Instant)>);

pub fn pending() -> Signal<Pending> {
    global::<Pending>()
}

/// Devices whose send was cancelled (or done) while they were held close:
/// not offered again until moved away.
#[derive(Clone, Default, PartialEq)]
struct Declined(Vec<PeerId>);

fn declined() -> Signal<Declined> {
    global::<Declined>()
}

/// Since when the pending device has not been the closest.
#[derive(Clone, Default, PartialEq)]
struct Lapsed(Option<Instant>);

fn lapsed() -> Signal<Lapsed> {
    global::<Lapsed>()
}

/// The device to offer (the closest, unless declined, when there are files
/// and the setting is on) and every device that is close.
fn candidates() -> (Option<(PeerId, String)>, Vec<PeerId>) {
    let (closest, close) = engine::peers().with(|engine::Peers(peers)| {
        let closest = peers
            .iter()
            .find(|p| p.proximity == Proximity::Closest)
            .map(|p| (p.peer_id, p.name.clone()));
        let close: Vec<PeerId> = peers
            .iter()
            .filter(|p| p.proximity != Proximity::Far)
            .map(|p| p.peer_id)
            .collect();
        (closest, close)
    });
    let wanted = has_files() && enabled();
    let offer =
        closest.filter(|(id, _)| wanted && !declined().with_untracked(|d| d.0.contains(id)));
    (offer, close)
}

/// Offers `id`: the countdown starts.
fn offer(id: PeerId, name: String) {
    buzz(Buzz::Close);
    lapsed().set(Lapsed(None));
    pending().set(Pending(Some((id, name, now()))));
}

/// Nothing is offered.
fn clear() {
    lapsed().set(Lapsed(None));
    pending().set(Pending(None));
}

fn has_files() -> bool {
    selection().with(|s| !s.paths.is_empty())
}

fn enabled() -> bool {
    engine::settings().with(|engine::SettingsState(s)| s.close_send)
}

/// Follows the devices' proximity for as long as the window shows: offers
/// the closest one when there are files to send, and keeps the engine
/// looking while there are. Called once, by the shell.
pub fn watch() {
    let seeking = computed(|| has_files() && enabled() && lifecycle() == Lifecycle::Active);
    effect(move || bridge::send(Command::Seeking(seeking.get())));
    effect(move || {
        let (candidate, close) = candidates();
        // Moved away: offered again next time it comes close.
        if declined().with_untracked(|d| d.0.iter().any(|id| !close.contains(id))) {
            declined().update(|d| d.0.retain(|id| close.contains(id)));
        }
        let wanted = has_files() && enabled();
        let current = pending().with_untracked(|p| p.0.as_ref().map(|(id, ..)| *id));
        match (current, candidate) {
            (None, Some((id, name))) => offer(id, name),
            // The one again: its moment away is forgotten.
            (Some(id), Some((o, _))) if o == id => {
                if lapsed().with_untracked(|l| l.0.is_some()) {
                    lapsed().set(Lapsed(None));
                }
            }
            // The files were sent another way or the setting turned off.
            (Some(_), _) if !wanted => clear(),
            // No longer the one (moved away, another came as close): given
            // [`GRACE`] to come back, on the banner's clock.
            (Some(_), _) if lapsed().with_untracked(|l| l.0.is_none()) => {
                lapsed().set(Lapsed(Some(now())));
            }
            _ => {}
        }
    });
}

/// The pending device stayed away for [`GRACE`]: called off, and the
/// closest now, if any, offered instead.
fn lapse() {
    clear();
    if let (Some((id, name)), _) = candidates() {
        offer(id, name);
    }
}

/// The send goes now.
fn send_now() {
    let Some((id, ..)) = pending().with_untracked(|p| p.0.clone()) else {
        return;
    };
    clear();
    declined().update(|d| d.0.push(id));
    crate::pages::send::send_to(Target::Peer(id));
}

/// The user stopped it: the files stay chosen, and the device is not
/// offered again until it is moved away and back.
pub fn cancel() {
    let Some((id, ..)) = pending().with_untracked(|p| p.0.clone()) else {
        return;
    };
    clear();
    declined().update(|d| d.0.push(id));
}

/// Whether a send to a device held close is waiting to go.
pub fn showing() -> bool {
    pending().with(|p| p.0.is_some())
}

/// "Sending to …" with Cancel, where toasts show (above the tab bar on
/// phones, in the bottom corner on computers), counting down [`WAIT`].
pub fn banner() -> impl IntoElement {
    when(showing, || {
        // The share of the wait left, run on the UI thread: the bar empties
        // every frame with no commit. The seconds left, for screen readers,
        // change once a second (a write of the same value notifies nobody).
        let left = animated_value(1.0);
        let seconds = signal(WAIT.as_secs() as u32);
        // Whether the bar runs, from when (a new offer starts it again).
        let running = std::cell::Cell::new(None::<Instant>);
        // Its clock decides (sends, calls off) and runs only while it shows
        // (it goes with it); it writes nothing while nothing changes.
        set_interval(Duration::from_millis(50), move || {
            let Some(started) = pending().with_untracked(|p| p.0.as_ref().map(|(.., at)| *at))
            else {
                return;
            };
            // Not the closest for a moment: nothing goes meanwhile, and
            // the bar waits where it is.
            if let Some(since) = lapsed().with_untracked(|l| l.0) {
                if running.take().is_some() {
                    left.stop();
                }
                if now().saturating_duration_since(since) >= GRACE {
                    lapse();
                }
                return;
            }
            let gone = now().saturating_duration_since(started);
            if gone >= WAIT {
                send_now();
                return;
            }
            let rest = WAIT - gone;
            let share = rest.as_secs_f32() / WAIT.as_secs_f32();
            let whole = rest.as_secs_f32().ceil() as u32;
            if reduce_motion() {
                // A step a second, no movement.
                if seconds.get_untracked() != whole {
                    left.set(whole as f32 / WAIT.as_secs_f32());
                }
            } else if running.get() != Some(started) {
                run_down(left, share, rest);
            }
            running.set(Some(started));
            seconds.set(whole);
        });
        on_key("escape", |_| cancel());
        let name = move || {
            pending().with(|p| {
                p.0.as_ref()
                    .map(|(_, name, _)| name.clone())
                    .unwrap_or_default()
            })
        };
        let phone = !nsh_core::element::is_desktop();
        let placed = overlay()
            .absolute()
            .pointer_events(PointerEvents::BoxNone)
            .bottom(move || {
                if phone {
                    px(ui::floating_bottom() + space::S)
                } else {
                    px(space::XL)
                }
            });
        let placed = if phone {
            placed.left(px(space::L)).right(px(space::L)).items_center()
        } else {
            placed.right(px(space::XL)).w(px(360.0)).items_end()
        };
        placed.child(undo_card(
            move || format!("Sending to {}", name()),
            "Held close",
            ui::countdown_bar(left, move || seconds.get(), "Time to cancel"),
        ))
    })
}

/// Runs the countdown's bar from `share` to empty in `rest`, linearly, on
/// the UI thread, then holds it empty. The app ends the countdown, not the
/// bar: the send goes (the banner with it), or the device moves away for a
/// moment (the bar stops where it is). So the bar runs as a loop longer
/// than any countdown, which the app stops, rather than as an animation
/// that ends by itself (NSH's headless steps run those to their end at
/// once on a manual clock, and a loop along with the clock).
fn run_down(left: AnimatedValue, share: f32, rest: Duration) {
    const HOLD: Duration = Duration::from_secs(60);
    let at = rest.as_secs_f32() / (rest + HOLD).as_secs_f32();
    let _ = left.keyframes(
        [
            Keyframe::at(0.0, share),
            Keyframe::at(at, 0.0),
            Keyframe::at(1.0, 0.0),
        ],
        KeyframeTiming::new((rest + HOLD).as_secs_f32() * 1000.0)
            .easing(Easing::Linear)
            .infinite(),
    );
}

/// The card: what is about to happen, why, a countdown and Cancel.
fn undo_card(
    title: impl Fn() -> String + Copy + 'static,
    why: &'static str,
    countdown: View,
) -> View {
    let rise = motion().entering(MotionPreset::FadeInUp);
    view()
        .bind_motion(&rise)
        .test_id("close-send-banner")
        .label(move || format!("{}. {why}.", title()))
        .w_full()
        .max_w(px(420.0))
        .rounded(px(ui::radius::lg()))
        .bg(ui::surface)
        .shadow_lg()
        .edge()
        .px(px(space::L))
        .py(px(space::M))
        .gap(px(space::S))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::M))
                .child(ui::soft_glyph(ui::Icon::Paperplane, ui::Tone::Accent, 36.0))
                .child(
                    view()
                        .flex_1()
                        .gap(px(2.0))
                        .child(ui::strong(title).number_of_lines(1))
                        .child(ui::muted(why).number_of_lines(1)),
                )
                .child(
                    ui::btn("Cancel", Variant::Secondary)
                        .test_id("close-cancel")
                        .on_press(cancel),
                ),
        )
        .child(countdown)
}
