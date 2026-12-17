//! The pointer that shows where a running flow taps and swipes, drawn over the live preview.

use std::time::{Duration, Instant};

use orbit_core::{Point, TouchKind};

/// A tap's ring grows and fades for this long.
const RING: Duration = Duration::from_millis(700);
/// A swipe is drawn at least this slowly, so that the eye can follow it.
const SWIPE_AT_LEAST: Duration = Duration::from_millis(350);
/// The pointer fades for this long after a swipe or a long press.
const FADE: Duration = Duration::from_millis(350);

/// One touch being shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    kind: TouchKind,
    at: Point,
    to: Option<Point>,
    took: Duration,
    since: Instant,
}

/// What to draw now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// The finger (device pixels).
    pub x: f32,
    pub y: f32,
    /// Where a swipe began: a trail goes from there to the finger.
    pub trail: Option<Point>,
    /// The ring around the finger: 0 (at the finger) to 1 (widest).
    pub ring: f32,
    /// 1: solid, 0: gone.
    pub opacity: f32,
}

impl Pointer {
    pub fn new(kind: TouchKind, at: Point, to: Option<Point>, took: Duration, now: Instant) -> Self {
        Self { kind, at, to, took, since: now }
    }

    /// `None` when it is over.
    pub fn frame(&self, now: Instant) -> Option<Frame> {
        let age = now.saturating_duration_since(self.since);
        let part = |of: Duration| (age.as_secs_f32() / of.as_secs_f32().max(0.001)).min(1.0);
        let (x, y) = (self.at.x as f32, self.at.y as f32);
        let fading = |shown: Duration| {
            (age < shown + FADE).then(|| 1.0 - age.saturating_sub(shown).as_secs_f32() / FADE.as_secs_f32())
        };
        match (self.kind, self.to) {
            (TouchKind::Swipe, Some(to)) => {
                let moving = self.took.max(SWIPE_AT_LEAST);
                let opacity = fading(moving)?;
                let p = part(moving);
                let (x, y) = (x + (to.x as f32 - x) * p, y + (to.y as f32 - y) * p);
                Some(Frame { x, y, trail: Some(self.at), ring: 0.0, opacity })
            }
            (TouchKind::LongPress, _) => {
                let opacity = fading(self.took)?;
                Some(Frame { x, y, trail: None, ring: part(self.took), opacity })
            }
            _ => (age < RING).then(|| Frame { x, y, trail: None, ring: part(RING), opacity: 1.0 - part(RING) }),
        }
    }
}

const OPTION: &str = "show_touches:";

/// Whether the flow in `text` shows its touches (it does unless it says no).
pub fn shown_in(text: &str) -> bool {
    let value = text.lines().find_map(|l| l.strip_prefix(OPTION));
    value.is_none_or(|v| v.split('#').next().unwrap_or_default().trim() != "false")
}

/// `text` with its touches shown or not. On is the default, so it needs no line.
pub fn set_in(text: &str, on: bool) -> String {
    let mut lines: Vec<&str> = text.lines().filter(|l| !l.starts_with(OPTION)).collect();
    let line = format!("{OPTION} false");
    if !on {
        let steps = lines.iter().position(|l| l.starts_with("setup:") || l.starts_with("steps:"));
        lines.insert(steps.unwrap_or(lines.len()), &line);
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_tap_shows_at_once_and_fades_where_it_was() {
        let t = Instant::now();
        let p = Pointer::new(TouchKind::Tap, Point::new(10, 20), None, ms(0), t);
        let first = p.frame(t).unwrap();
        assert_eq!((first.x, first.y, first.opacity, first.ring, first.trail), (10., 20., 1., 0., None));
        let later = p.frame(t + ms(400)).unwrap();
        assert!(later.opacity < first.opacity && later.ring > first.ring);
        assert_eq!((later.x, later.y), (10., 20.));
        assert_eq!(p.frame(t + ms(700)), None);
    }

    #[test]
    fn a_swipe_moves_from_start_to_end_and_then_fades() {
        let t = Instant::now();
        let p = Pointer::new(TouchKind::Swipe, Point::new(0, 1000), Some(Point::new(0, 0)), ms(400), t);
        let half = p.frame(t + ms(200)).unwrap();
        assert_eq!((half.y, half.opacity, half.trail), (500., 1., Some(Point::new(0, 1000))));
        let end = p.frame(t + ms(500)).unwrap();
        assert!(end.y == 0. && end.opacity < 1.);
        assert_eq!(p.frame(t + ms(750)), None);
        // A very quick one is slowed down.
        let quick = Pointer::new(TouchKind::Swipe, Point::new(0, 0), Some(Point::new(100, 0)), ms(1), t);
        assert!(quick.frame(t + ms(100)).unwrap().x < 100.);
    }

    #[test]
    fn a_flow_file_turns_it_off_and_on() {
        let text = "version: 1\nname: A\n# the steps\nsteps:\n  - home\n";
        let off = set_in(text, false);
        assert_eq!(off, "version: 1\nname: A\n# the steps\nshow_touches: false\nsteps:\n  - home\n");
        assert!(shown_in(text) && !shown_in(&off));
        assert!(!orbit_flow::parse_flow(&off, std::path::Path::new("a.yaml")).flow.unwrap().show_touches);
        assert_eq!(set_in(&off, true), text);
        assert_eq!(set_in(&off, false), off);
        assert!(shown_in("show_touches: true\n") && !shown_in("show_touches: false # quiet\n"));
    }

    #[test]
    fn a_long_press_stays_until_it_ends() {
        let t = Instant::now();
        let p = Pointer::new(TouchKind::LongPress, Point::new(5, 5), None, ms(1000), t);
        assert_eq!(p.frame(t + ms(900)).unwrap().opacity, 1.);
        assert!(p.frame(t + ms(1200)).unwrap().opacity < 1.);
        assert_eq!(p.frame(t + ms(1400)), None);
    }
}
