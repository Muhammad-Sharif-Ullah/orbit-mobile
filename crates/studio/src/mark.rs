//! The box that shows which element a recorded tap hit.

use std::time::{Duration, Instant};

use orbit_core::Bounds;

/// Shown briefly after the tap. It must not outlive the screen it belongs to: on the next
/// screen it would frame something unrelated.
#[derive(Debug, Clone, Copy)]
pub struct TapMark {
    pub bounds: Bounds,
    since: Instant,
    changed: bool,
}

impl TapMark {
    /// Shown this long even when the app reacts at once.
    pub const AT_LEAST: Duration = Duration::from_millis(400);
    /// Gone after this, also on a screen that does not change.
    pub const AT_MOST: Duration = Duration::from_millis(1500);

    pub fn new(bounds: Bounds, now: Instant) -> Self {
        Self { bounds, since: now, changed: false }
    }

    /// The picture is not the one that was tapped any more.
    pub fn screen_changed(&mut self) {
        self.changed = true;
    }

    pub fn visible(&self, now: Instant) -> bool {
        let age = now.saturating_duration_since(self.since);
        age < if self.changed { Self::AT_LEAST } else { Self::AT_MOST }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_box_goes_when_the_screen_changes() {
        let t = Instant::now();
        let mut m = TapMark::new(Bounds::new(0, 0, 10, 10), t);
        m.screen_changed();
        assert!(m.visible(t + ms(100)), "long enough to be seen, even when the app reacts at once");
        assert!(!m.visible(t + TapMark::AT_LEAST));
    }

    #[test]
    fn the_box_goes_by_itself_on_a_still_screen() {
        let t = Instant::now();
        let m = TapMark::new(Bounds::new(0, 0, 10, 10), t);
        assert!(m.visible(t + TapMark::AT_LEAST));
        assert!(!m.visible(t + TapMark::AT_MOST));
    }
}
