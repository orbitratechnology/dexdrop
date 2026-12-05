//! Bluetooth, Wi-Fi and (Android 11 and earlier) location turned on when
//! DexDrop needs them (docs/ARCHITECTURE.md ADR-021).
//!
//! The engine says what this device has and what is on
//! (`dexdrop_net::radios`); a radio it does not have is never asked for.
//! What is off is asked for when the app comes to the front (launch, or
//! back from the background), when Receive opens, and when Home's
//! "Turn on …" is pressed:
//!
//! - **Android**: the system's own prompts, one at a time (Bluetooth's
//!   "Allow" dialog, the location settings, the Wi-Fi panel), each waited
//!   for until the app is back in front; "Nearby devices" first, which
//!   Bluetooth's dialog needs.
//! - **Computers**: one system alert for all that is off ("Turn on
//!   Bluetooth and Wi-Fi?"), then turned on directly, as the system's own
//!   switches do.
//! - **iPhone, Mac Bluetooth**: the system asks by itself
//!   (CoreBluetooth's alert); an iPhone's Wi-Fi has no API.
//!
//! A radio the user said no to is not asked for again until the app has
//! been in the background, unless they press "Turn on …".

#[cfg(not(target_arch = "wasm32"))]
use std::cell::Cell;

use nsh_core::prelude::*;

/// The radios that are there and off, by name ("Bluetooth", "Wi-Fi"):
/// Home offers to turn them on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Off(pub Vec<&'static str>);

/// What is off (empty while it is not known, and on the web).
pub fn off() -> Signal<Off> {
    global::<Off>()
}

/// What Home's button says: "Turn on Bluetooth", "Turn on Bluetooth and
/// Wi-Fi" (`off` in the order [`Off`] keeps: Bluetooth, Location, Wi-Fi).
pub fn turn_on_words(off: &[&str]) -> &'static str {
    match off {
        [] => "",
        ["Bluetooth"] => "Turn on Bluetooth",
        ["Location"] => "Turn on Location",
        ["Wi-Fi"] => "Turn on Wi-Fi",
        ["Bluetooth", "Location"] => "Turn on Bluetooth and Location",
        ["Bluetooth", "Wi-Fi"] => "Turn on Bluetooth and Wi-Fi",
        ["Location", "Wi-Fi"] => "Turn on Location and Wi-Fi",
        _ => "Turn on Bluetooth, Location and Wi-Fi",
    }
}

/// A round of asking is on: Home's button waits for it.
pub fn asking() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return global::<native::Asking>().get().0;
    #[cfg(target_arch = "wasm32")]
    false
}

#[cfg(target_arch = "wasm32")]
pub fn watch() {}

#[cfg(target_arch = "wasm32")]
pub fn need(_explicit: bool) {}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{need, watch};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::time::Duration;

    use dexdrop_core::api::{Command, NoticeKind};
    use dexdrop_net::radios::{self, Power, Radio, Switch};
    use nsh_core::{element::timer, platform::Lifecycle};

    use super::*;
    use crate::{bridge, state::engine};

    /// Said no to since the app came to the front.
    #[derive(Clone, Default, PartialEq)]
    struct Declined(Vec<Radio>);

    /// A round of asking is on.
    #[derive(Clone, Copy, Default, PartialEq)]
    pub(super) struct Asking(pub(super) bool);

    /// How many times the app has left the front: a system prompt that
    /// showed and was answered moves it, however quickly.
    #[derive(Clone, Copy, Default, PartialEq)]
    struct Left(u32);

    thread_local! {
        /// The window's scope (`watch` runs in it): the asking outlives
        /// the page or effect that asked (the lifecycle changes while the
        /// system's prompt shows), and its alert shows in the window.
        static APP: Cell<Option<Owner>> = const { Cell::new(None) };
    }

    fn in_app<R>(f: impl FnOnce() -> R) -> R {
        APP.get().unwrap_or_else(Owner::detached).run(f)
    }

    /// How long a system prompt may take to show (the app leaves the
    /// front), and to be answered.
    const PROMPT_SHOWS: Duration = Duration::from_secs(3);
    const PROMPT_ANSWERED: Duration = Duration::from_secs(120);
    /// Bluetooth takes a moment to come on after "Allow".
    const COMING_ON: Duration = Duration::from_secs(2);
    const STEP: Duration = Duration::from_millis(250);

    /// Starts watching; called by the window's content (`shell::shell`),
    /// so its alert is the window's.
    pub fn watch() {
        APP.set(Some(Owner::current()));
        let away = Cell::new(true);
        effect(move || {
            let now = lifecycle();
            untracked(|| {
                if now != Lifecycle::Active {
                    global::<Left>().update(|l| l.0 += 1);
                }
                if global::<Asking>().get().0 {
                    // The app left for the system's own prompt.
                    return;
                }
                match now {
                    Lifecycle::Background => {
                        away.set(true);
                        global::<Declined>().set(Declined::default());
                    }
                    Lifecycle::Active if away.replace(false) => need(false),
                    _ => {}
                }
            });
        });
        // Bluetooth turned on or off elsewhere (the system's switches):
        // Home's button follows.
        effect(move || {
            let _ = engine::radio().with(|engine::Radio(state)| state.clone());
            untracked(|| {
                if !global::<Asking>().get().0 {
                    in_app(|| spawn(refresh()));
                }
            });
        });
    }

    /// Asks to turn on what is off; `explicit`: the user asked ("Turn on
    /// …"), so what they said no to is asked again.
    pub fn need(explicit: bool) {
        if global::<Asking>().get_untracked().0 {
            return;
        }
        global::<Asking>().set(Asking(true));
        in_app(|| {
            spawn(async move {
                let mut look_again = false;
                #[cfg(target_os = "android")]
                {
                    let allowed = crate::android::bluetooth_allowed();
                    look_again |= !allowed && crate::android::ask_bluetooth().await;
                }
                let declined = global::<Declined>().get_untracked().0;
                let mut asked = Vec::new();
                for radio in Radio::ALL {
                    if (explicit || !declined.contains(&radio)) && power(radio).await == Power::Off
                    {
                        asked.push(radio);
                    }
                }
                let mut turned = Vec::new();
                if !asked.is_empty() {
                    if radios::backend().system_prompt(asked[0]) {
                        for &radio in &asked {
                            if prompt(radio).await {
                                turned.push(radio);
                            }
                        }
                    } else if alert(&asked).await {
                        for &radio in &asked {
                            if switch_on(radio).await {
                                turned.push(radio);
                            }
                        }
                    }
                }
                global::<Declined>().update(|d| {
                    for radio in asked.iter().filter(|r| !turned.contains(r)) {
                        if !d.0.contains(radio) {
                            d.0.push(*radio);
                        }
                    }
                });
                look_again |= !turned.is_empty();
                if look_again {
                    bridge::send(Command::RefreshDiscovery);
                }
                refresh().await;
                global::<Asking>().set(Asking(false));
            })
        });
    }

    async fn power(radio: Radio) -> Power {
        bridge::off_thread(move || radios::backend().power(radio))
            .await
            .unwrap_or(Power::Unknown)
    }

    /// What is off now, for Home.
    async fn refresh() {
        let mut off = Vec::new();
        for radio in Radio::ALL {
            if power(radio).await == Power::Off {
                off.push(radio.name());
            }
        }
        global::<Off>().set(Off(off));
    }

    /// Computers: one system alert for all that is off.
    async fn alert(radios: &[Radio]) -> bool {
        let names: Vec<_> = radios.iter().map(|r| r.name()).collect();
        let title = format!(
            "{}?",
            super::turn_on_words(&names).replacen("Turn on", "Turn On", 1)
        );
        let why = if radios == [Radio::Wifi] {
            "DexDrop sends over Wi-Fi, the fastest way to devices nearby."
        } else {
            "DexDrop finds devices nearby over Bluetooth and sends over Wi-Fi, \
             with no network in common."
        };
        nsh_base::alert_dialog()
            .title(title)
            .description(why)
            .cancel("no", "Not Now")
            .action("on", "Turn On")
            .show()
            .await
            .is_ok_and(|a| a.action.as_deref() == Some("on"))
    }

    /// Turns `radio` on directly (computers): whether it is on.
    async fn switch_on(radio: Radio) -> bool {
        match bridge::off_thread(move || radios::backend().switch_on(radio)).await {
            Some(Switch::On) => true,
            Some(Switch::Asked) => answered(radio).await,
            Some(Switch::Cannot(why)) => {
                crate::state::toast(NoticeKind::Error, why);
                false
            }
            None => false,
        }
    }

    /// The system's own prompt (Android): whether `radio` is on once it is
    /// answered.
    async fn prompt(radio: Radio) -> bool {
        match bridge::off_thread(move || radios::backend().switch_on(radio)).await {
            Some(Switch::On) => true,
            Some(Switch::Asked) => answered(radio).await,
            Some(Switch::Cannot(why)) => {
                log::warn!("radios: {why}");
                false
            }
            None => false,
        }
    }

    /// Waits for the system's prompt to be answered: the app leaves the
    /// front for it and comes back (a prompt that never showed is not
    /// waited for), then for `radio` to come on.
    async fn answered(radio: Radio) -> bool {
        let before = global::<Left>().get_untracked().0;
        let mut waited = Duration::ZERO;
        while waited < PROMPT_ANSWERED {
            let left = global::<Left>().get_untracked().0 != before;
            let active = lifecycle() == Lifecycle::Active;
            if active && (left || waited >= PROMPT_SHOWS) {
                break;
            }
            timer(STEP).await;
            waited += STEP;
        }
        let mut waited = Duration::ZERO;
        loop {
            if power(radio).await == Power::On {
                return true;
            }
            if waited >= COMING_ON {
                return false;
            }
            timer(STEP).await;
            waited += STEP;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::turn_on_words;

    #[test]
    fn the_button_names_what_is_off() {
        assert_eq!(turn_on_words(&["Bluetooth"]), "Turn on Bluetooth");
        assert_eq!(
            turn_on_words(&["Bluetooth", "Wi-Fi"]),
            "Turn on Bluetooth and Wi-Fi"
        );
        assert_eq!(
            turn_on_words(&["Bluetooth", "Location", "Wi-Fi"]),
            "Turn on Bluetooth, Location and Wi-Fi"
        );
    }
}
