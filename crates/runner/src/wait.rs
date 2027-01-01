//! Smart waiting.
//!
//! A step that needs an element polls the hierarchy until the element matches and the screen
//! has settled. Polling starts fast and backs off, so a screen that is already there costs one
//! round trip and a slow screen does not hammer the device.
//!
//! "Settled" means two consecutive snapshots have the same fingerprint once *volatile* elements
//! are ignored. Volatile elements are progress bars and anything whose text changes between two
//! snapshots while the rest of the screen stays put (clocks, counters, timers). If the screen
//! never settles within `budget`, the step goes ahead anyway and logs a warning, because a
//! permanent animation must not fail every test.
//!
//! Drivers whose hierarchy call already waits for idle (`uiautomator dump`) report
//! `hierarchy_is_settled() == true`, and one snapshot counts as settled.

use std::collections::HashMap;
use std::time::Duration;

use orbit_core::{Bounds, Element, Hierarchy};

#[derive(Debug, Clone)]
pub struct SettleConfig {
    /// First poll interval.
    pub poll_min: Duration,
    /// Poll interval cap.
    pub poll_max: Duration,
    /// After this long, an unsettled screen is accepted with a warning.
    pub budget: Duration,
    /// A screen that has not changed since the last action counts as still only this long after
    /// it: before that, the app may not have handled the touch yet.
    pub quiet: Duration,
}

impl Default for SettleConfig {
    fn default() -> Self {
        Self {
            poll_min: Duration::from_millis(100),
            poll_max: Duration::from_millis(500),
            budget: Duration::from_secs(3),
            quiet: Duration::from_millis(300),
        }
    }
}

impl SettleConfig {
    /// The pause after a read that took `read`. It grows to four times the read, so reading takes
    /// at most about a fifth of the time: a quick device sees sooner what appears, a slow one is
    /// not kept busy.
    pub fn next_interval(&self, cur: Duration, read: Duration) -> Duration {
        let cap = (read * 4).max(self.poll_min.mul_f32(1.5)).min(self.poll_max);
        cur.mul_f32(1.5).min(cap).max(self.poll_min)
    }

    /// Once the element is there, the screen is usually a few frames from still: poll quickly.
    pub fn settle_interval(&self) -> Duration {
        self.poll_min.min(Duration::from_millis(50))
    }
}

/// Learns which elements change on their own and fingerprints the rest.
#[derive(Debug, Default)]
pub struct SettleTracker {
    /// How often each node's text changed while the layout stayed put.
    changes: HashMap<(String, String, Bounds), u8>,
    last: Option<Hierarchy>,
    /// The screen as it was last read before the latest action.
    before: Option<Hierarchy>,
    /// The screen differs from `before`: the app handled the action.
    reacted: bool,
}

/// Text changes, at a fixed position, after which a node counts as volatile.
const VOLATILE_AFTER: u8 = 2;

fn key(e: &Element) -> (String, String, Bounds) {
    (e.id.clone(), e.class.clone(), e.bounds)
}

fn always_volatile(e: &Element) -> bool {
    e.class.ends_with("ProgressBar") || e.class.ends_with("ActivityIndicator")
}

impl SettleTracker {
    /// Feed a new snapshot. Returns true when it matches the previous one (the screen settled).
    pub fn observe(&mut self, h: &Hierarchy) -> bool {
        // Learn volatile nodes: same structure and positions, only text differs.
        if let Some(prev) = &self.last
            && prev.nodes.len() == h.nodes.len()
        {
            let same_layout = prev.nodes.iter().zip(&h.nodes).all(|(a, b)| a.bounds == b.bounds && a.class == b.class);
            if same_layout {
                for (a, b) in prev.nodes.iter().zip(&h.nodes) {
                    if a.text != b.text || a.desc != b.desc {
                        let n = self.changes.entry(key(b)).or_default();
                        *n = n.saturating_add(1);
                    }
                }
            }
        }
        // Fingerprint both snapshots with what we know *now*, so a node learned as volatile in
        // this very comparison does not cost another round trip.
        // One change is a transition ("Loading…" → "Done") and must be waited out; a node that
        // keeps changing (a clock, a timer) is volatile and ignored.
        let skip = |e: &Element| always_volatile(e) || self.changes.get(&key(e)).is_some_and(|n| *n >= VOLATILE_AFTER);
        let settled = self.last.as_ref().is_some_and(|prev| prev.fingerprint(skip) == h.fingerprint(skip));
        self.reacted |= self.before.as_ref().is_some_and(|b| b.fingerprint(skip) != h.fingerprint(skip));
        self.last = Some(h.clone());
        settled
    }

    /// The latest snapshot, unless an action came after it.
    pub fn last(&self) -> Option<&Hierarchy> {
        self.last.as_ref()
    }

    /// Whether the screen has changed since the latest action. Until it has, two equal reads may
    /// both show the old screen: the app may simply not have handled the touch yet.
    pub fn reacted(&self) -> bool {
        self.reacted
    }

    /// Forget the last snapshot (after an action, the screen is expected to change).
    pub fn reset(&mut self) {
        if let Some(h) = self.last.take() {
            self.before = Some(h);
        }
        self.reacted = false;
    }

    #[cfg(test)]
    pub fn volatile_count(&self) -> usize {
        self.changes.values().filter(|n| **n >= VOLATILE_AFTER).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::Size;

    fn h(texts: &[&str], shift: i32) -> Hierarchy {
        let nodes = texts
            .iter()
            .enumerate()
            .map(|(i, t)| Element {
                text: (*t).into(),
                class: "android.widget.TextView".into(),
                bounds: Bounds::new(0, i as i32 * 100 + shift, 100, i as i32 * 100 + 50 + shift),
                ..Default::default()
            })
            .collect();
        Hierarchy::new(nodes, Size::new(100, 1000))
    }

    #[test]
    fn a_quick_screen_is_read_more_often_than_a_slow_one() {
        let c = SettleConfig::default();
        let ms = Duration::from_millis;
        let after_many = |read: Duration| (0..20).fold(c.poll_min, |i, _| c.next_interval(i, read));
        // Reads that cost nearly nothing: what appears is seen soon, still with a pause between.
        assert_eq!(after_many(ms(5)), ms(150));
        // Reading takes at most about a fifth of the time.
        assert_eq!(after_many(ms(60)), ms(240));
        // Never slower than the cap, however slow the device.
        assert_eq!(after_many(ms(900)), c.poll_max);
        // It still starts fast.
        assert_eq!(c.next_interval(c.poll_min, ms(900)), ms(150));
    }

    #[test]
    fn identical_snapshots_settle() {
        let mut t = SettleTracker::default();
        assert!(!t.observe(&h(&["a", "b"], 0)));
        assert!(t.observe(&h(&["a", "b"], 0)));
    }

    #[test]
    fn moving_layout_does_not_settle() {
        let mut t = SettleTracker::default();
        t.observe(&h(&["a"], 10));
        assert!(!t.observe(&h(&["a"], 5)));
        assert!(t.observe(&h(&["a"], 5)));
    }

    #[test]
    fn a_ticking_clock_is_learned_and_ignored() {
        let mut t = SettleTracker::default();
        assert!(!t.observe(&h(&["Home", "10:00:01"], 0)));
        // One change could be a real transition: not settled yet.
        assert!(!t.observe(&h(&["Home", "10:00:02"], 0)));
        // Second change: it is a clock. It is ignored from this comparison on.
        assert!(t.observe(&h(&["Home", "10:00:03"], 0)));
        assert!(t.observe(&h(&["Home", "10:00:04"], 0)));
        assert_eq!(t.volatile_count(), 1);
        // A real change elsewhere is still a change.
        assert!(!t.observe(&h(&["Settings", "10:00:05"], 0)));
        assert!(t.observe(&h(&["Settings", "10:00:06"], 0)));
    }

    #[test]
    fn it_knows_whether_the_screen_reacted_to_the_action() {
        let mut t = SettleTracker::default();
        t.observe(&h(&["Menu"], 0));
        t.reset();
        // Two equal reads of the old screen: still, but the tap may not have been handled yet.
        t.observe(&h(&["Menu"], 0));
        assert!(t.observe(&h(&["Menu"], 0)));
        assert!(!t.reacted());
        t.observe(&h(&["Page"], 0));
        assert!(t.reacted());
        // Another action starts over, from the screen it was done on.
        t.reset();
        assert!(!t.reacted());
        t.observe(&h(&["Page"], 0));
        assert!(!t.reacted());
        // Two actions without a read between them still compare with the last screen read.
        t.reset();
        t.reset();
        t.observe(&h(&["Page"], 0));
        assert!(!t.reacted());
    }

    #[test]
    fn backoff_is_bounded() {
        let c = SettleConfig::default();
        let mut d = c.poll_min;
        for _ in 0..20 {
            d = c.next_interval(d, Duration::from_secs(1));
        }
        assert_eq!(d, c.poll_max);
    }
}
