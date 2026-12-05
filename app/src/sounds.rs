//! A sound when a request comes in and when a transfer finishes
//! (docs/ARCHITECTURE.md ADR-023), as Settings › Sounds says: short chimes
//! bundled with the app (`assets/sounds`), loaded once and played by NSH's
//! audio engine while DexDrop is in front; in the background the system's
//! notification plays the same sound instead, so one plays, never both.

use std::cell::RefCell;

use nsh_core::{notifications::Notification, platform::Lifecycle, prelude::*};

use crate::state::engine;

/// What a sound says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    /// Someone wants to send something.
    Request,
    /// A transfer finished.
    Done,
}

impl Cue {
    /// Its sound's bytes, in the app itself: played without reading a
    /// file (a runner's assets, a test's none).
    fn bytes(self) -> &'static [u8] {
        match self {
            Cue::Request => include_bytes!("../assets/sounds/request.wav"),
            Cue::Done => include_bytes!("../assets/sounds/done.wav"),
        }
    }

    /// The bundled sound, which the system's notifications play.
    pub fn asset(self) -> &'static str {
        match self {
            Cue::Request => asset!("sounds/request.wav").uri,
            Cue::Done => asset!("sounds/done.wav").uri,
        }
    }
}

thread_local! {
    /// The sounds loaded so far: loaded once, played any number of times.
    static LOADED: RefCell<Vec<(Cue, Sound)>> = const { RefCell::new(Vec::new()) };
}

/// Whether Settings let DexDrop make sounds.
pub fn enabled() -> bool {
    engine::settings().with_untracked(|engine::SettingsState(s)| s.sounds)
}

/// Whether the app plays the sound itself: DexDrop in front. In the
/// background the notification plays it.
fn in_front() -> bool {
    lifecycle() == Lifecycle::Active
}

/// Plays `cue` while DexDrop is in front, if Settings let it.
pub fn play(cue: Cue) {
    if !enabled() || !in_front() {
        return;
    }
    if let Some(sound) =
        LOADED.with_borrow(|l| l.iter().find(|(c, _)| *c == cue).map(|(_, s)| s.clone()))
    {
        sound.play(VOLUME, 1.0);
        return;
    }
    crate::ui::in_window(|| {
        spawn(async move {
            match load_sound(cue.bytes()).await {
                Ok(sound) => {
                    sound.play(VOLUME, 1.0);
                    LOADED.with_borrow_mut(|l| l.push((cue, sound)));
                }
                Err(err) => log::warn!("sound: {err}"),
            }
        });
    });
}

/// How loud: a notice, not an alarm.
const VOLUME: f32 = 0.8;

/// A notification for `cue`: DexDrop's sound in the background, silent
/// in front (the app plays it) or when Settings say no sounds.
pub fn notify(cue: Cue, notification: Notification) -> Notification {
    if !enabled() || in_front() {
        notification.silent(true)
    } else {
        notification.sound(cue.asset())
    }
}
