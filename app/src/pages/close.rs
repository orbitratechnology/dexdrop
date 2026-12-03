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

use crate::{
    bridge,
    device::{Buzz, buzz},
    state::{engine, selection},
    ui::{self, Variant, space},
};

/// How long the user has to cancel before the files go.
pub const WAIT: Duration = Duration::from_secs(3);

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
        // Moved away: offered again next time it comes close.
        if declined().with_untracked(|d| d.0.iter().any(|id| !close.contains(id))) {
            declined().update(|d| d.0.retain(|id| close.contains(id)));
        }
        let offer =
            closest.filter(|(id, _)| wanted && !declined().with_untracked(|d| d.0.contains(id)));
        let current = pending().with_untracked(|p| p.0.as_ref().map(|(id, ..)| *id));
        match (current, offer) {
            (None, Some((id, name))) => {
                buzz(Buzz::Close);
                pending().set(Pending(Some((id, name, now()))));
            }
            // No longer the one (moved away, another came as close, the
            // files were sent another way, the setting turned off).
            (Some(id), offer) if offer.as_ref().map(|(o, _)| *o) != Some(id) => {
                pending().set(Pending(None));
            }
            _ => {}
        }
    });
}

/// The send goes now.
fn send_now() {
    let Some((id, ..)) = pending().with_untracked(|p| p.0.clone()) else {
        return;
    };
    pending().set(Pending(None));
    declined().update(|d| d.0.push(id));
    crate::pages::send::send_to(Target::Peer(id));
}

/// The user stopped it: the files stay chosen, and the device is not
/// offered again until it is moved away and back.
pub fn cancel() {
    let Some((id, ..)) = pending().with_untracked(|p| p.0.clone()) else {
        return;
    };
    pending().set(Pending(None));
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
        let left = signal(1.0f64);
        // Its clock runs only while it shows (it goes with it).
        set_interval(Duration::from_millis(50), move || {
            let Some(started) = pending().with_untracked(|p| p.0.as_ref().map(|(.., at)| *at))
            else {
                return;
            };
            let gone = now().saturating_duration_since(started);
            if gone >= WAIT {
                send_now();
            } else {
                left.set(1.0 - gone.as_secs_f64() / WAIT.as_secs_f64());
            }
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
                    px(ui::above_tab_bar().max(nsh_core::element::safe_area().bottom.0) + space::S)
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
            move || left.get(),
        ))
    })
}

/// The card: what is about to happen, why, a countdown and Cancel.
fn undo_card(
    title: impl Fn() -> String + Copy + 'static,
    why: &'static str,
    left: impl Fn() -> f64 + 'static,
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
        .child(ui::progress(left, false).accessibility_label("Time to cancel"))
}
