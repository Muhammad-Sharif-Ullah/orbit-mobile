//! How far the setup of each real device has come, between reads of its checklist.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use orbit_core::DeviceId;

use crate::setup::{SetupStep, position};

/// How often the checklist is read again while it is showing.
const EVERY: Duration = Duration::from_secs(3);

/// Setup progress, per device, so that one device never shows another's.
#[derive(Debug, Default)]
pub struct SetupProgress {
    steps: HashMap<DeviceId, Vec<SetupStep>>,
    /// Why the helper did not start, kept while it is tried again.
    errors: HashMap<DeviceId, String>,
    /// Devices whose screen was read: their setup is complete.
    answered: HashSet<DeviceId>,
    reading: bool,
    /// The device last read, and when that finished.
    last: Option<(DeviceId, Instant)>,
}

impl SetupProgress {
    pub fn steps(&self, id: &DeviceId) -> Option<&[SetupStep]> {
        self.steps.get(id).map(Vec::as_slice)
    }

    pub fn answered(&self, id: &DeviceId) -> bool {
        self.answered.contains(id)
    }

    pub fn error(&self, id: &DeviceId) -> Option<&str> {
        self.errors.get(id).map(String::as_str)
    }

    pub fn read_started(&mut self) {
        self.reading = true;
    }

    pub fn read_failed(&mut self) {
        self.reading = false;
    }

    /// A read of the screen worked or failed. Running out of time is no reason to show: the
    /// helper is still starting.
    pub fn screen_read(&mut self, id: &DeviceId, error: Option<&str>) {
        match error {
            None => {
                self.answered.insert(id.clone());
                self.errors.remove(id);
            }
            Some(e) if e.contains("took longer than") => {}
            Some(e) => {
                self.errors.insert(id.clone(), e.to_string());
            }
        }
    }

    /// The device was unplugged or lost a setting: its setup is open again.
    pub fn went_offline(&mut self, id: &DeviceId) {
        self.answered.remove(id);
        self.errors.remove(id);
    }

    /// Forget the last error and read the checklist again at once.
    pub fn retry(&mut self, id: &DeviceId) {
        self.errors.remove(id);
        self.last = None;
    }

    /// Keep what was just read; returns whether the setup moved on (or back).
    pub fn store(&mut self, id: &DeviceId, steps: Vec<SetupStep>) -> bool {
        let moved = self.steps.get(id).is_some_and(|old| position(old) != position(&steps));
        if moved {
            self.errors.remove(id);
        }
        self.steps.insert(id.clone(), steps);
        self.reading = false;
        self.last = Some((id.clone(), Instant::now()));
        moved
    }

    /// Whether to read the checklist of `id` now: one read at a time, every few seconds.
    pub fn due(&self, id: &DeviceId) -> bool {
        !self.reading && self.last.as_ref().is_none_or(|(d, at)| d != id || at.elapsed() >= EVERY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{SetupFacts, TeamState, ios_steps};

    fn steps(helper_built: bool) -> Vec<SetupStep> {
        let team = TeamState::Chosen("TEAMA00001".into());
        ios_steps(
            &SetupFacts { paired: true, connected: true, developer_mode: true, team, helper_built, teams: Vec::new() },
            false,
            None,
        )
    }

    #[test]
    fn one_device_never_shows_anothers_state() {
        let (a, b) = (DeviceId::new("a"), DeviceId::new("b"));
        let mut p = SetupProgress::default();
        p.store(&a, steps(true));
        p.screen_read(&a, Some("the device is locked"));
        p.screen_read(&b, None);
        assert_eq!(p.error(&a), Some("the device is locked"));
        assert!(p.error(&b).is_none() && p.steps(&b).is_none());
        assert!(p.answered(&b) && !p.answered(&a));
    }

    #[test]
    fn the_reason_stays_while_the_helper_is_tried_again() {
        let id = DeviceId::new("a");
        let mut p = SetupProgress::default();
        p.screen_read(&id, Some("not trusted"));
        p.screen_read(&id, Some("reading the screen took longer than 5s"));
        assert_eq!(p.error(&id), Some("not trusted"));
        p.store(&id, steps(false));
        assert_eq!(p.error(&id), Some("not trusted"), "first read: nothing moved");
        assert!(p.store(&id, steps(true)), "the helper was built");
        assert_eq!(p.error(&id), None, "an error of the step before is over");
        p.screen_read(&id, Some("not trusted"));
        p.screen_read(&id, None);
        assert_eq!(p.error(&id), None);
    }

    #[test]
    fn reads_are_spaced_and_never_overlap() {
        let (a, b) = (DeviceId::new("a"), DeviceId::new("b"));
        let mut p = SetupProgress::default();
        assert!(p.due(&a));
        p.read_started();
        assert!(!p.due(&a) && !p.due(&b));
        p.store(&a, steps(false));
        assert!(!p.due(&a), "just read");
        assert!(p.due(&b), "another device is read at once");
        p.retry(&a);
        assert!(p.due(&a));
    }

    #[test]
    fn an_unplugged_device_starts_over() {
        let id = DeviceId::new("a");
        let mut p = SetupProgress::default();
        p.screen_read(&id, None);
        p.went_offline(&id);
        assert!(!p.answered(&id));
    }
}
