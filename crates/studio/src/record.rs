//! Turning what a person does on the mirrored screen into flow steps.
//!
//! The recorder never stores coordinates when it can avoid it: a click becomes a selector for
//! the element under the pointer (unique id, then text, then description, then text + index),
//! and only falls back to a percentage point, with a warning, when the element has nothing
//! stable to match on.

use std::time::Duration;

use orbit_core::{Bounds, Hierarchy, Point};
use orbit_flow::edit::yaml_scalar;
use orbit_flow::suggest::{point_selector, selector_for};

/// Something the user did on the screen view, in device pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    Tap(Point),
    LongPress(Point, Duration),
    Swipe { from: Point, to: Point, duration: Duration },
}

/// Held at least this long, a click is a long press.
pub const LONG_PRESS: Duration = Duration::from_millis(600);

impl Gesture {
    /// A drag too short to be meant, as the tap or long press it was.
    pub fn steadied(self, screen: orbit_core::Size) -> Self {
        let Self::Swipe { from, to, duration } = self else { return self };
        let short = f64::from(screen.width.min(screen.height).max(1));
        if f64::from(to.x - from.x).hypot(f64::from(to.y - from.y)) >= short * SWIPE_MIN_FRACTION {
            self
        } else if duration > LONG_PRESS {
            Self::LongPress(from, duration)
        } else {
            Self::Tap(from)
        }
    }
}

/// A step ready to be added to the flow and run.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    /// The step without its leading `- `, as it will appear in the file.
    pub snippet: String,
    /// The element the step targets, to highlight it.
    pub target: Option<Bounds>,
    /// Set when the step is fragile (a coordinate instead of a selector).
    pub warning: Option<String>,
}

/// The element under `p`: the smallest visible element containing it that has a stable
/// selector. Falls back to the smallest visible element at all.
pub fn element_at(h: &Hierarchy, p: Point) -> Option<usize> {
    let hits: Vec<usize> = (0..h.nodes.len())
        .filter(|&i| h.is_visible(i) && h.nodes.get(i).is_some_and(|e| e.bounds.contains(p)))
        .collect();
    let area =
        |i: &usize| h.nodes.get(*i).map_or(i64::MAX, |e| i64::from(e.bounds.width()) * i64::from(e.bounds.height()));
    hits.iter()
        .copied()
        .filter(|&i| selector_for(h, i).is_some())
        .min_by_key(area)
        .or_else(|| hits.into_iter().min_by_key(area))
}

/// The swipe for a mouse-wheel or trackpad scroll over the screen: `(dx, dy)` is how far
/// the content moved (device pixels, as the platform reports it), starting at `at`. The
/// content follows the fingers, so a scroll that moves the page up is a swipe up. Only the
/// main axis counts; the swipe is at least a fifth of the screen (shorter ones do not scroll
/// a list) and at most 70%, and both ends stay clear of the screen edges, which mean other
/// things (notification shade, home, back). None for a scroll too small to matter.
pub fn wheel_swipe(at: Point, dx: f32, dy: f32, screen: orbit_core::Size) -> Option<(Point, Point)> {
    let (w, h) = (screen.width.max(1) as f32, screen.height.max(1) as f32);
    let vertical = dy.abs() >= dx.abs();
    let delta = if vertical { dy } else { dx };
    if delta.abs() < 2. {
        return None;
    }
    let span = if vertical { h } else { w };
    let travel = delta.abs().clamp(span * 0.2, span * 0.7) * delta.signum();
    let lo = span * 0.08;
    let hi = span * 0.92;
    let along = if vertical { at.y as f32 } else { at.x as f32 };
    let mut start = along.clamp(lo, hi);
    // Not enough room from the pointer: start further back so the whole travel fits.
    if !(lo..=hi).contains(&(start + travel)) {
        start = if travel < 0. { hi } else { lo };
    }
    let end = (start + travel).clamp(lo, hi);
    let cross =
        if vertical { (at.x as f32).clamp(w * 0.08, w * 0.92) } else { (at.y as f32).clamp(h * 0.08, h * 0.92) };
    let p = |a: f32| {
        if vertical {
            Point::new(cross.round() as i32, a.round() as i32)
        } else {
            Point::new(a.round() as i32, cross.round() as i32)
        }
    };
    Some((p(start), p(end)))
}

/// Within 4% of the top or bottom, or 3% of the sides.
fn starts_at_edge(h: &Hierarchy, p: Point) -> bool {
    let (w, ht) = (h.screen.width.max(1), h.screen.height.max(1));
    p.y <= ht * 4 / 100 || p.y >= ht * 96 / 100 || p.x <= w * 3 / 100 || p.x >= w * 97 / 100
}

/// Minimum travel, as a fraction of the screen's shorter side, for a drag to count as a swipe.
const SWIPE_MIN_FRACTION: f64 = 0.04;

fn target_for(h: &Hierarchy, p: Point) -> (String, Option<Bounds>, Option<String>) {
    let screen = i64::from(h.screen.width) * i64::from(h.screen.height);
    // An element covering most of the screen (the app itself, its root view) is where the
    // click happened, not what was clicked: tapping it taps its middle. The status bar
    // and empty space only have such containers, so those clicks keep their position.
    let found = element_at(h, p)
        .and_then(|i| h.nodes.get(i).map(|e| (i, e.bounds)))
        .filter(|(_, b)| i64::from(b.width()) * i64::from(b.height()) * 2 <= screen)
        .and_then(|(i, b)| selector_for(h, i).map(|s| (s, Some(b))));
    match found {
        Some((sel, bounds)) => (sel, bounds, None),
        None => (
            point_selector(h, p),
            None,
            Some("nothing with an id, text or description here: recorded a screen position, which breaks on other screen sizes".into()),
        ),
    }
}

/// The step for a gesture on the screen described by `h`.
pub fn record(h: &Hierarchy, g: Gesture) -> Recorded {
    match g {
        Gesture::Tap(p) => {
            let (sel, target, warning) = target_for(h, p);
            Recorded { snippet: format!("tap: {sel}"), target, warning }
        }
        Gesture::LongPress(p, hold) => {
            let (sel, target, warning) = target_for(h, p);
            let snippet = if hold == Duration::from_secs(1) {
                format!("long_press: {sel}")
            } else {
                // `hold` lives inside the selector mapping.
                let hold = orbit_core::format_duration(hold);
                match sel.strip_suffix(" }") {
                    Some(inner) => format!("long_press: {inner}, hold: {hold} }}"),
                    None => format!("long_press: {{ label: {sel}, hold: {hold} }}"),
                }
            };
            Recorded { snippet, target, warning }
        }
        Gesture::Swipe { from, to, duration } => {
            let dx = f64::from(to.x - from.x);
            let dy = f64::from(to.y - from.y);
            let short = f64::from(h.screen.width.min(h.screen.height).max(1));
            if dx.hypot(dy) < short * SWIPE_MIN_FRACTION {
                return record(h, Gesture::Tap(from));
            }
            // From a screen edge (status bar, the home bar, the side edges): the system reads
            // these as their own gestures (notification shade, home, back), so the exact
            // start and end are kept; a plain `swipe: down` would start in the middle.
            if starts_at_edge(h, from) {
                let (a, b) = (point_selector(h, from), point_selector(h, to));
                return Recorded { snippet: format!("swipe: {{ from: {a}, to: {b} }}"), target: None, warning: None };
            }
            let dir = if dy.abs() >= dx.abs() {
                if dy < 0.0 { "up" } else { "down" }
            } else if dx < 0.0 {
                "left"
            } else {
                "right"
            };
            // A swipe inside a smaller scrollable element (a carousel) targets that element.
            let on = (0..h.nodes.len())
                .filter(|&i| {
                    h.is_visible(i)
                        && h.nodes.get(i).is_some_and(|e| {
                            e.scrollable
                                && e.bounds.contains(from)
                                && i64::from(e.bounds.width()) * i64::from(e.bounds.height())
                                    < i64::from(h.screen.width) * i64::from(h.screen.height) / 2
                        })
                })
                .find_map(|i| selector_for(h, i).map(|s| (s, h.nodes.get(i).map(|e| e.bounds))));
            let _ = duration;
            match on {
                Some((sel, bounds)) => Recorded {
                    snippet: format!("swipe: {{ direction: {dir}, on: {sel} }}"),
                    target: bounds,
                    warning: None,
                },
                None => Recorded { snippet: format!("swipe: {dir}"), target: None, warning: None },
            }
        }
    }
}

/// `type: <text>`, quoted when needed.
pub fn record_text(text: &str) -> Recorded {
    Recorded { snippet: format!("type: {}", yaml_scalar(text)), target: None, warning: None }
}

/// An assertion that the element under `p` is visible (the "check this" button).
pub fn record_assert(h: &Hierarchy, p: Point) -> Recorded {
    let (sel, target, warning) = target_for(h, p);
    Recorded { snippet: format!("assert: {{ visible: {sel} }}"), target, warning }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::{Element, Size};

    fn el(id: &str, text: &str, b: (i32, i32, i32, i32), parent: Option<usize>) -> Element {
        Element {
            id: if id.is_empty() { String::new() } else { format!("com.app:id/{id}") },
            text: text.into(),
            class: "android.widget.TextView".into(),
            bounds: Bounds::new(b.0, b.1, b.2, b.3),
            enabled: true,
            parent,
            ..Default::default()
        }
    }

    fn screen() -> Hierarchy {
        let mut row = el("", "", (0, 600, 1080, 800), Some(0));
        row.clickable = true;
        let mut list = el("list", "", (0, 300, 1080, 2000), None);
        list.scrollable = true;
        let mut carousel = el("carousel", "", (0, 1500, 1080, 1800), Some(0));
        carousel.scrollable = true;
        Hierarchy::new(
            vec![
                list,
                row,
                el("", "Network & internet", (200, 640, 600, 700), Some(1)),
                el("", "Wi-Fi", (200, 700, 600, 760), Some(1)),
                el("", "Item", (0, 900, 1080, 1000), Some(0)),
                el("", "Item", (0, 1000, 1080, 1100), Some(0)),
                el("", "", (0, 1200, 1080, 1300), Some(0)),
                carousel,
            ],
            Size::new(1080, 2400),
        )
    }

    #[test]
    fn tap_prefers_the_smallest_element_with_a_selector() {
        let h = screen();
        let r = record(&h, Gesture::Tap(Point::new(300, 660)));
        assert_eq!(r.snippet, "tap: \"Network & internet\"");
        assert_eq!(r.target, Some(Bounds::new(200, 640, 600, 700)));
        // On the row but outside both texts: the row has no selector, and the list around
        // it covers most of the screen (tapping it would tap its middle, another row), so
        // the click keeps its position.
        let r = record(&h, Gesture::Tap(Point::new(900, 700)));
        assert_eq!(r.snippet, "tap: { point: \"83%, 29%\" }");
    }

    #[test]
    fn duplicates_get_an_index_and_bare_space_gets_a_point() {
        let h = screen();
        assert_eq!(record(&h, Gesture::Tap(Point::new(10, 1050))).snippet, "tap: { text: Item, index: 1 }");
        let off = Hierarchy::new(vec![el("", "", (0, 0, 1080, 2400), None)], Size::new(1080, 2400));
        let r = record(&off, Gesture::Tap(Point::new(540, 1200)));
        assert_eq!(r.snippet, "tap: { point: \"50%, 50%\" }");
        assert!(r.warning.is_some());
    }

    #[test]
    fn wheel_scrolls_become_screen_swipes() {
        let screen = Size::new(1000, 2000);
        // Content moved up by 100 px at the middle: a swipe up of at least a fifth.
        let (a, b) = wheel_swipe(Point::new(500, 1000), 0., -100., screen).unwrap();
        assert_eq!((a, b), (Point::new(500, 1000), Point::new(500, 600)));
        // Near the bottom, a long scroll down: starts higher so it fits, never at an edge.
        let (a, b) = wheel_swipe(Point::new(500, 1900), 3., 5000., screen).unwrap();
        assert_eq!(a, Point::new(500, 160));
        assert_eq!(b, Point::new(500, 1560));
        // Sideways.
        let (a, b) = wheel_swipe(Point::new(900, 500), -300., 10., screen).unwrap();
        assert_eq!((a.y, b.y), (500, 500));
        assert!(b.x < a.x && a.x <= 920);
        assert!(wheel_swipe(Point::new(1, 1), 0.5, 1., screen).is_none());
    }

    #[test]
    fn a_click_on_the_status_bar_keeps_its_position() {
        // iOS: the application element has the app's name and covers the whole screen.
        let app = Element {
            text: "Shop Helper".into(),
            class: "Application".into(),
            bounds: Bounds::new(0, 0, 402, 874),
            enabled: true,
            ..Default::default()
        };
        let h = Hierarchy::new(vec![app, el("", "Sign in", (100, 400, 300, 450), Some(0))], Size::new(402, 874));
        let r = record(&h, Gesture::Tap(Point::new(201, 10)));
        assert_eq!(r.snippet, "tap: { point: \"50%, 1%\" }");
        assert_eq!(record(&h, Gesture::Tap(Point::new(200, 420))).snippet, "tap: Sign in");
    }

    #[test]
    fn swipes_from_an_edge_keep_their_points() {
        let h = screen();
        let shade = record(
            &h,
            Gesture::Swipe {
                from: Point::new(540, 30),
                to: Point::new(540, 1400),
                duration: Duration::from_millis(300),
            },
        );
        assert_eq!(shade.snippet, "swipe: { from: { point: \"50%, 1%\" }, to: { point: \"50%, 58%\" } }");
        let flow = orbit_flow::parse_flow(&format!("steps:\n  - {}\n", shade.snippet), std::path::Path::new("t.yaml"));
        assert!(flow.diagnostics.iter().all(|d| !d.is_error()), "{:?}", flow.diagnostics);
    }

    #[test]
    fn drags_become_swipes_and_tiny_drags_taps() {
        let h = screen();
        let up = record(
            &h,
            Gesture::Swipe {
                from: Point::new(540, 1900),
                to: Point::new(540, 700),
                duration: Duration::from_millis(300),
            },
        );
        assert_eq!(up.snippet, "swipe: up");
        let left = record(
            &h,
            Gesture::Swipe {
                from: Point::new(900, 1600),
                to: Point::new(200, 1620),
                duration: Duration::from_millis(300),
            },
        );
        assert_eq!(left.snippet, "swipe: { direction: left, on: { id: carousel } }");
        let tiny = record(
            &h,
            Gesture::Swipe {
                from: Point::new(300, 660),
                to: Point::new(310, 665),
                duration: Duration::from_millis(80),
            },
        );
        assert_eq!(tiny.snippet, "tap: \"Network & internet\"");
    }

    #[test]
    fn recorded_steps_are_valid_flow_yaml() {
        let h = screen();
        let mut doc = orbit_flow::FlowDoc::new(orbit_flow::FlowDoc::template("Rec", Some("com.app")), "rec.yaml");
        for r in [
            record(&h, Gesture::Tap(Point::new(300, 660))),
            record(&h, Gesture::Tap(Point::new(10, 1050))),
            record(&h, Gesture::LongPress(Point::new(300, 720), Duration::from_millis(1500))),
            record(
                &h,
                Gesture::Swipe {
                    from: Point::new(900, 1600),
                    to: Point::new(200, 1620),
                    duration: Duration::from_millis(300),
                },
            ),
            record(&h, Gesture::LongPress(Point::new(900, 700), Duration::from_secs(2))),
            record_text("hello \"world\": yes"),
            record_assert(&h, Point::new(300, 720)),
        ] {
            doc.append(&r.snippet).unwrap();
        }
        let parsed = orbit_flow::parse_flow(&doc.text(), std::path::Path::new("rec.yaml"));
        assert!(parsed.diagnostics.iter().all(|d| !d.is_error()), "{:#?}\n{}", parsed.diagnostics, doc.text());
        assert_eq!(parsed.flow.unwrap().steps.len(), 7);
    }
}
