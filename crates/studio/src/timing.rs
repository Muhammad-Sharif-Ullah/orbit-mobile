//! How long each step of the open flow took, and how long the running one has taken so far.

use std::time::{Duration, Instant};

/// From here on a step is called slow.
const SLOW: Duration = Duration::from_secs(5);
/// The bar next to a step is full at this time.
const FULL: Duration = Duration::from_secs(10);

/// One step's time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepTime {
    Running(Instant),
    Done(Duration),
}

impl StepTime {
    pub fn elapsed(self, now: Instant) -> Duration {
        match self {
            StepTime::Running(since) => now.saturating_duration_since(since),
            StepTime::Done(d) => d,
        }
    }

    pub fn is_running(self) -> bool {
        matches!(self, StepTime::Running(_))
    }
}

pub fn is_slow(d: Duration) -> bool {
    d >= SLOW
}

/// How full the bar is, 0 to 1. A quick step still shows a little.
pub fn bar(d: Duration) -> f32 {
    (d.as_secs_f32() / FULL.as_secs_f32()).clamp(0.06, 1.0)
}

/// `0.4 s`, `12.3 s`, `2 m 05 s`.
pub fn text(d: Duration) -> String {
    let tenths = (d.as_millis() + 50) / 100;
    if tenths < 600 {
        return format!("{}.{} s", tenths / 10, tenths % 10);
    }
    let secs = tenths / 10;
    format!("{} m {:02} s", secs / 60, secs % 60)
}

/// The times of the open flow's steps, in step order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepTimes(Vec<Option<StepTime>>);

impl StepTimes {
    /// Forget everything: a new run of `steps` steps.
    pub fn reset(&mut self, steps: usize) {
        self.0 = vec![None; steps];
    }
    /// Steps were added or removed at the end by typing.
    pub fn resize(&mut self, steps: usize) {
        self.0.resize(steps, None);
    }
    pub fn insert(&mut self, at: usize) {
        self.0.insert(at.min(self.0.len()), None);
    }
    pub fn remove(&mut self, at: usize) {
        if at < self.0.len() {
            self.0.remove(at);
        }
    }
    pub fn swap(&mut self, a: usize, b: usize) {
        if a.max(b) < self.0.len() {
            self.0.swap(a, b);
        }
    }
    pub fn start(&mut self, step: usize, now: Instant) {
        if let Some(t) = self.0.get_mut(step) {
            *t = Some(StepTime::Running(now));
        }
    }
    pub fn finish(&mut self, step: usize, took: Duration) {
        if let Some(t) = self.0.get_mut(step) {
            *t = Some(StepTime::Done(took));
        }
    }
    /// This step is about to run again.
    pub fn clear(&mut self, step: usize) {
        if let Some(t) = self.0.get_mut(step) {
            *t = None;
        }
    }
    /// A stopped run leaves no step counting on.
    pub fn stop(&mut self) {
        for t in &mut self.0 {
            if t.is_some_and(StepTime::is_running) {
                *t = None;
            }
        }
    }
    pub fn get(&self, step: usize) -> Option<StepTime> {
        self.0.get(step).copied().flatten()
    }
    /// The step running now.
    pub fn running(&self) -> Option<usize> {
        self.0.iter().position(|t| t.is_some_and(StepTime::is_running))
    }
    pub fn total(&self, now: Instant) -> Duration {
        self.0.iter().flatten().map(|t| t.elapsed(now)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_running_step_counts_up_and_then_keeps_its_time() {
        let t0 = Instant::now();
        let mut t = StepTimes::default();
        t.reset(3);
        t.start(0, t0);
        assert_eq!(t.running(), Some(0));
        assert_eq!(t.get(0).unwrap().elapsed(t0 + s(2)), s(2));
        t.finish(0, s(3));
        t.start(1, t0 + s(3));
        assert_eq!(t.get(0), Some(StepTime::Done(s(3))));
        assert_eq!(t.running(), Some(1));
        assert_eq!(t.total(t0 + s(7)), s(7));
        assert_eq!(t.get(2), None);
    }

    #[test]
    fn stopping_ends_the_running_step_and_a_new_run_starts_clean() {
        let t0 = Instant::now();
        let mut t = StepTimes::default();
        t.reset(2);
        t.finish(0, s(1));
        t.start(1, t0);
        t.stop();
        assert_eq!(t.running(), None);
        assert_eq!((t.get(0), t.get(1)), (Some(StepTime::Done(s(1))), None));
        t.reset(2);
        assert_eq!(t.get(0), None);
    }

    #[test]
    fn times_stay_with_their_step_when_steps_move() {
        let mut t = StepTimes::default();
        t.reset(3);
        for i in 0..3 {
            t.finish(i, s(i as u64 + 1));
        }
        let secs =
            |t: &StepTimes| (0..4).map(|i| t.get(i).map(|x| x.elapsed(Instant::now()).as_secs())).collect::<Vec<_>>();
        t.insert(1);
        assert_eq!(secs(&t), [Some(1), None, Some(2), Some(3)]);
        t.remove(0);
        t.swap(1, 2);
        assert_eq!(secs(&t), [None, Some(3), Some(2), None]);
        t.resize(1);
        assert_eq!(secs(&t), [None, None, None, None]);
        // Steps that do not exist are ignored.
        t.finish(9, s(1));
        t.remove(9);
        t.swap(0, 9);
        t.start(9, Instant::now());
        assert_eq!(t.running(), None);
    }

    #[test]
    fn slow_steps_stand_out() {
        assert!(!is_slow(Duration::from_millis(4900)));
        assert!(is_slow(s(5)));
        assert_eq!(bar(s(5)), 0.5);
        assert_eq!(bar(s(60)), 1.0);
        assert!(bar(Duration::ZERO) > 0.0);
        assert_eq!(text(Duration::from_millis(440)), "0.4 s");
        assert_eq!(text(Duration::from_millis(59_970)), "1 m 00 s");
        assert_eq!(text(s(125)), "2 m 05 s");
    }
}
