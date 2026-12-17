//! The waiting animation: what circles the phone while a device starts, and the words under it.

use std::f32::consts::TAU;
use std::time::Duration;

use orbit_core::Platform;

/// One round of the animation. It repeats, so everything in it comes back to where it began.
pub const ROUND: Duration = Duration::from_secs(6);

/// A satellite circling the phone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Satellite {
    /// Place around the middle: -1 to 1 in each direction.
    pub x: f32,
    pub y: f32,
    /// 0 (furthest away) to 1 (closest): draw closer ones bigger and brighter.
    pub near: f32,
}

impl Satellite {
    /// In front of the phone, or hidden behind it.
    pub fn in_front(&self) -> bool {
        self.near >= 0.5
    }
}

/// Where the satellites are at `t` (0 to 1) of a round.
pub fn satellites(t: f32) -> [Satellite; 3] {
    // Whole turns in a round, where each begins (in turns), and how its path tilts.
    [(1., 0., -0.35), (2., 0.4, 0.3), (1., 0.6, 0.05)].map(|(turns, start, tilt): (f32, f32, f32)| {
        let a = (t * turns + start) * TAU;
        let (x, y) = (a.cos() * 0.95, a.sin() * 0.25);
        Satellite { x: x * tilt.cos() - y * tilt.sin(), y: x * tilt.sin() + y * tilt.cos(), near: (a.sin() + 1.) / 2. }
    })
}

/// The glow on the phone's screen at `t` of a round: 0 (dim) to 1 (bright), three times a round.
pub fn breath(t: f32) -> f32 {
    (1. - (t * 3. * TAU).cos()) / 2.
}

/// What to say under the animation: the device, and a hint when it takes longer.
pub fn words(device: &str, platform: Platform, waited: Duration) -> (String, &'static str) {
    let hint = match (waited.as_secs(), platform) {
        (0..=4, _) => "",
        (_, p) if p != Platform::Ios => "Reading its screen",
        (5..=14, _) => "Starting Orbit's helper on it",
        _ => "The first start can take half a minute",
    };
    (format!("Waking up {device}"), hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_ends_where_it_began() {
        for (a, b) in satellites(0.).iter().zip(satellites(1.)) {
            assert!((a.x - b.x).abs() < 0.001 && (a.y - b.y).abs() < 0.001, "{a:?} {b:?}");
        }
        assert!((breath(0.) - breath(1.)).abs() < 0.001);
    }

    #[test]
    fn satellites_stay_in_view_and_pass_before_and_behind_the_phone() {
        let all: Vec<Satellite> = (0..100u8).flat_map(|i| satellites(f32::from(i) / 100.)).collect();
        assert!(all.iter().all(|s| s.x.abs() <= 1. && s.y.abs() <= 1. && (0. ..=1.).contains(&s.near)));
        assert!(all.iter().any(Satellite::in_front) && all.iter().any(|s| !s.in_front()));
        assert!((0..100u8).all(|i| (0. ..=1.).contains(&breath(f32::from(i) / 100.))));
    }

    #[test]
    fn the_words_say_more_the_longer_it_takes() {
        let at = |s| words("iPad mini", Platform::Ios, Duration::from_secs(s));
        assert_eq!(at(0), ("Waking up iPad mini".to_string(), ""));
        assert_eq!(at(6).1, "Starting Orbit's helper on it");
        assert_eq!(at(20).1, "The first start can take half a minute");
        // Only iOS has a helper that is slow to start.
        assert_eq!(words("Pixel", Platform::Android, Duration::from_secs(6)).1, "Reading its screen");
    }
}
