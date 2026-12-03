//! How close each nearby device is, from its radio's readings (ADR-019).
//!
//! Bringing two devices together is the gesture: a phone held to a laptop,
//! two laptops side by side. Bluetooth's received signal strength (RSSI)
//! tells that apart from the rest of the room. It cannot tell one metre from
//! three, so the bar is high:
//!
//! - a device is **close** once its smoothed signal stays at or above
//!   [`ENTER_DBM`] for [`HOLD_MS`], and stops being close below
//!   [`EXIT_DBM`] or when it has not been heard for [`STALE_MS`]
//!   (hysteresis: it does not flicker at the edge);
//! - it is the **closest** when it is close and at least [`MARGIN_DB`]
//!   stronger than every other device heard: the one to send to;
//! - a measured distance (Wi-Fi Aware ranging) of [`ENTER_MM`] or less is
//!   close too, and counts as a strong signal. It holds for
//!   [`DISTANCE_MS`] (Android says a device came within range once, not
//!   again while it stays), unless the signal says the device moved away.
//!
//! Readings are smoothed by their median over [`WINDOW_MS`] (at most
//! [`SAMPLES`] of them), after a per-platform offset ([`offset`]): antennas
//! differ, and the offsets are tuned on real devices. This module has no
//! clock of its own: readings carry their time, and [`Estimator::tick`]
//! says what time it is now, so tests drive it exactly.

use std::collections::{HashMap, VecDeque};

use crate::{
    api::{Proximity, Reach},
    identity::PeerId,
};

/// Close from this signal, held for [`HOLD_MS`].
pub const ENTER_DBM: i16 = -50;
/// No longer close below this signal.
pub const EXIT_DBM: i16 = -60;
/// How long a signal must stay strong to count as brought close (a device
/// carried past is not).
pub const HOLD_MS: u64 = 400;
/// How much stronger than every other device the closest must be.
pub const MARGIN_DB: i16 = 10;
/// A device not heard for this long is no longer close.
pub const STALE_MS: u64 = 1_500;
/// The readings a smoothed signal is the median of: those this recent...
pub const WINDOW_MS: u64 = 1_000;
/// ...and at most this many.
pub const SAMPLES: usize = 5;
/// Close from this measured distance (Wi-Fi Aware ranging)...
pub const ENTER_MM: u32 = 300;
/// ...and no longer beyond this one.
pub const EXIT_MM: u32 = 500;
/// How long a measured distance holds: Wi-Fi Aware reports a device within
/// range as it comes in, not again while it stays there.
pub const DISTANCE_MS: u64 = 5_000;
/// The signal at or above which a device counts as heard well (in the room).
pub const STRONG_DBM: i16 = -70;
/// The signal under which a device heard well counts as faint again: the
/// gap keeps a device from hopping between the radar's rings.
pub const FAINT_DBM: i16 = -78;
/// How long a device stays at its reach with no reading (radios report
/// every second or so).
pub const REACH_MS: u64 = 5_000;

/// What to add to a reading of a device of platform `theirs`, heard on a
/// device of platform `ours`, so one threshold serves every pair. All zero
/// until real devices are measured (docs/STATUS.md).
pub fn offset(ours: &str, theirs: &str) -> i16 {
    let _ = (ours, theirs);
    0
}

/// One reading: a signal strength (dBm) or a distance (mm).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Rssi(i16),
    DistanceMm(u32),
}

#[derive(Debug, Default)]
struct Track {
    /// Recent signal readings: (time, dBm, offset applied).
    rssi: VecDeque<(u64, i16)>,
    /// The last measured distance, and when.
    distance: Option<(u64, u32)>,
    /// When the signal last rose to [`ENTER_DBM`] and has stayed there.
    strong_since: Option<u64>,
    close: bool,
    last_heard: u64,
    proximity: Proximity,
    reach: Reach,
}

impl Track {
    /// The smoothed signal at `now`, if heard within [`WINDOW_MS`].
    fn smoothed(&self, now: u64) -> Option<i16> {
        let mut recent: Vec<i16> = self
            .rssi
            .iter()
            .filter(|(at, _)| now.saturating_sub(*at) <= WINDOW_MS)
            .map(|(_, v)| *v)
            .collect();
        if recent.is_empty() {
            return None;
        }
        recent.sort_unstable();
        Some(recent[recent.len() / 2])
    }

    /// A recent distance, if measured within [`DISTANCE_MS`].
    fn distance(&self, now: u64) -> Option<u32> {
        self.distance
            .filter(|(at, _)| now.saturating_sub(*at) <= DISTANCE_MS)
            .map(|(_, mm)| mm)
    }

    /// How strong it is, in dBm, for comparing devices: the smoothed
    /// signal, or a distance taken as one (touching ≈ −30 dBm, 30 cm ≈
    /// −50 dBm).
    fn strength(&self, now: u64) -> Option<i16> {
        let from_distance = self
            .distance(now)
            .map(|mm| -30 - (mm.min(3_000) / 15) as i16);
        match (self.smoothed(now), from_distance) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
}

/// Each nearby device's proximity, from the readings it is given.
#[derive(Debug)]
pub struct Estimator {
    ours: String,
    tracks: HashMap<PeerId, Track>,
}

impl Estimator {
    /// For a device of platform `ours` ("android", "ios", "macos", ...).
    pub fn new(ours: &str) -> Self {
        Estimator {
            ours: ours.to_owned(),
            tracks: HashMap::new(),
        }
    }

    /// `peer`, of platform `theirs`, was heard at `at_ms`.
    pub fn hear(&mut self, peer: PeerId, theirs: &str, at_ms: u64, reading: Reading) {
        let offset = offset(&self.ours, theirs);
        let track = self.tracks.entry(peer).or_default();
        track.last_heard = track.last_heard.max(at_ms);
        match reading {
            Reading::Rssi(dbm) => {
                // 127 and 0: "not available" on some platforms.
                if dbm >= 0 {
                    return;
                }
                track.rssi.push_back((at_ms, dbm.saturating_add(offset)));
                while track.rssi.len() > SAMPLES {
                    track.rssi.pop_front();
                }
            }
            Reading::DistanceMm(mm) => track.distance = Some((at_ms, mm)),
        }
    }

    /// `peer` is gone (out of range of every radio).
    pub fn forget(&mut self, peer: &PeerId) {
        self.tracks.remove(peer);
    }

    /// Brings every device up to `now_ms`; returns whether any device's
    /// proximity changed.
    pub fn tick(&mut self, now: u64) -> bool {
        for track in self.tracks.values_mut() {
            track
                .rssi
                .retain(|(at, _)| now.saturating_sub(*at) <= WINDOW_MS);
            if now.saturating_sub(track.last_heard) > STALE_MS && track.distance(now).is_none() {
                track.close = false;
                track.strong_since = None;
                continue;
            }
            // A signal clearly too weak says it moved away since.
            let moved_away = track.smoothed(now).is_some_and(|dbm| dbm < EXIT_DBM);
            let by_distance = track.distance(now).map(|mm| {
                !moved_away
                    && if track.close {
                        mm <= EXIT_MM
                    } else {
                        mm <= ENTER_MM
                    }
            });
            let by_signal = track.smoothed(now).map(|dbm| {
                if dbm >= ENTER_DBM {
                    let since = *track.strong_since.get_or_insert(now);
                    track.close || now.saturating_sub(since) >= HOLD_MS
                } else {
                    track.strong_since = None;
                    track.close && dbm >= EXIT_DBM
                }
            });
            track.close = match (by_distance, by_signal) {
                (None, None) => false,
                (a, b) => a.unwrap_or(false) || b.unwrap_or(false),
            };
        }
        // The closest: close, and clearly stronger than every other device.
        let strengths: Vec<(PeerId, i16)> = self
            .tracks
            .iter()
            .filter_map(|(id, t)| Some((*id, t.strength(now)?)))
            .collect();
        let mut changed = false;
        for (id, track) in self.tracks.iter_mut() {
            let proximity = if !track.close {
                Proximity::Far
            } else {
                let mine = track.strength(now).unwrap_or(i16::MIN);
                let ahead = strengths
                    .iter()
                    .filter(|(other, _)| other != id)
                    .all(|(_, theirs)| mine >= theirs.saturating_add(MARGIN_DB));
                if ahead {
                    Proximity::Closest
                } else {
                    Proximity::Close
                }
            };
            changed |= proximity != track.proximity;
            track.proximity = proximity;
            let reach = if proximity != Proximity::Far {
                Reach::Strong
            } else if now.saturating_sub(track.last_heard) > REACH_MS {
                Reach::Unknown
            } else {
                match track.strength(now) {
                    Some(dbm) if dbm >= STRONG_DBM => Reach::Strong,
                    Some(dbm) if track.reach == Reach::Strong && dbm >= FAINT_DBM => Reach::Strong,
                    Some(_) => Reach::Faint,
                    // Heard lately, no fresh reading: as it was.
                    None if track.reach != Reach::Unknown => track.reach,
                    None => Reach::Faint,
                }
            };
            changed |= reach != track.reach;
            track.reach = reach;
        }
        changed
    }

    /// How well `peer` is heard as of the last [`Estimator::tick`].
    pub fn reach(&self, peer: &PeerId) -> Reach {
        self.tracks.get(peer).map(|t| t.reach).unwrap_or_default()
    }

    /// `peer`'s proximity as of the last [`Estimator::tick`].
    pub fn proximity(&self, peer: &PeerId) -> Proximity {
        self.tracks
            .get(peer)
            .map(|t| t.proximity)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(n: u8) -> PeerId {
        PeerId([n; 32])
    }

    /// `peer` heard at `dbm` every 100 ms from `from` to `to` (ticking).
    fn hear_for(e: &mut Estimator, who: &[(u8, i16)], from: u64, to: u64) {
        let mut t = from;
        while t <= to {
            for (n, dbm) in who {
                e.hear(peer(*n), "android", t, Reading::Rssi(*dbm));
            }
            e.tick(t);
            t += 100;
        }
    }

    #[test]
    fn a_device_held_close_becomes_the_closest_after_a_moment() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -40)], 0, 300);
        assert_eq!(e.proximity(&peer(1)), Proximity::Far, "not yet held");
        hear_for(&mut e, &[(1, -40)], 400, 500);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
    }

    /// The radar's rings: heard well, faint, then not at all; a signal
    /// wavering in the gap keeps its ring.
    #[test]
    fn reach_follows_the_signal_with_a_margin() {
        let mut e = Estimator::new("android");
        assert_eq!(e.reach(&peer(1)), Reach::Unknown);
        hear_for(&mut e, &[(1, -85)], 0, 1_000);
        assert_eq!(e.reach(&peer(1)), Reach::Faint);
        hear_for(&mut e, &[(1, -65)], 1_100, 2_500);
        assert_eq!(e.reach(&peer(1)), Reach::Strong);
        hear_for(&mut e, &[(1, -74)], 2_600, 4_000);
        assert_eq!(e.reach(&peer(1)), Reach::Strong, "within the margin");
        hear_for(&mut e, &[(1, -82)], 4_100, 5_500);
        assert_eq!(e.reach(&peer(1)), Reach::Faint);
        // Silent past REACH_MS: not heard any more.
        assert!(e.tick(5_500 + REACH_MS + 1));
        assert_eq!(e.reach(&peer(1)), Reach::Unknown);
    }

    #[test]
    fn a_device_carried_past_is_not_close() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -45)], 0, 200);
        hear_for(&mut e, &[(1, -75)], 300, 1_500);
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);
    }

    #[test]
    fn leaving_needs_a_clearly_weaker_signal() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -40)], 0, 600);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
        // Between the two thresholds: still close.
        hear_for(&mut e, &[(1, -55)], 700, 2_000);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
        hear_for(&mut e, &[(1, -70)], 2_100, 3_500);
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);
    }

    #[test]
    fn one_odd_reading_does_not_move_it() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -40)], 0, 600);
        // One weak reading among strong ones: the median holds.
        e.hear(peer(1), "android", 700, Reading::Rssi(-90));
        e.tick(700);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
    }

    #[test]
    fn two_devices_close_together_are_both_close_neither_closest() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -40), (2, -45)], 0, 600);
        assert_eq!(e.proximity(&peer(1)), Proximity::Close);
        assert_eq!(e.proximity(&peer(2)), Proximity::Close);
    }

    #[test]
    fn the_closest_must_be_clearly_ahead_of_devices_in_the_room() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -42), (2, -60)], 0, 600);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
        assert_eq!(e.proximity(&peer(2)), Proximity::Far);
        // Another device comes within 10 dB: no longer clearly the one.
        hear_for(&mut e, &[(1, -42), (2, -49)], 700, 1_400);
        assert_eq!(e.proximity(&peer(1)), Proximity::Close);
    }

    #[test]
    fn a_device_no_longer_heard_stops_being_close() {
        let mut e = Estimator::new("macos");
        hear_for(&mut e, &[(1, -40)], 0, 600);
        assert!(!e.tick(1_000), "heard 400 ms ago: unchanged");
        assert!(e.tick(2_200), "stale");
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);
    }

    #[test]
    fn a_measured_distance_counts() {
        let mut e = Estimator::new("android");
        e.hear(peer(1), "android", 0, Reading::DistanceMm(200));
        e.tick(0);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
        // Between the two distances: still close.
        e.hear(peer(1), "android", 500, Reading::DistanceMm(400));
        e.tick(500);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
        e.hear(peer(1), "android", 1_000, Reading::DistanceMm(900));
        e.tick(1_000);
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);
    }

    /// Wi-Fi Aware says a device came within range once: it stays close
    /// while it stays, unless its signal says it moved away.
    #[test]
    fn a_measured_distance_holds_until_it_lapses_or_the_signal_fades() {
        let mut e = Estimator::new("android");
        e.hear(peer(1), "android", 0, Reading::DistanceMm(200));
        e.tick(0);
        e.tick(DISTANCE_MS - 100);
        assert_eq!(e.proximity(&peer(1)), Proximity::Closest);
        e.tick(DISTANCE_MS + 100);
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);

        e.hear(peer(2), "android", 10_000, Reading::DistanceMm(200));
        e.tick(10_000);
        assert_eq!(e.proximity(&peer(2)), Proximity::Closest);
        hear_for(&mut e, &[(2, -75)], 10_500, 11_500);
        assert_eq!(e.proximity(&peer(2)), Proximity::Far);
    }

    #[test]
    fn unavailable_readings_are_ignored_and_forgotten_devices_are_far() {
        let mut e = Estimator::new("ios");
        e.hear(peer(1), "macos", 0, Reading::Rssi(127));
        e.tick(0);
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);
        hear_for(&mut e, &[(1, -40)], 0, 600);
        e.forget(&peer(1));
        assert_eq!(e.proximity(&peer(1)), Proximity::Far);
    }
}
