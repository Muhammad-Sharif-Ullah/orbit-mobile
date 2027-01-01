//! The same test on several devices, step by step.

use orbit_core::StepStatus;

use super::Job;
use crate::runview::JobView;

/// One step on one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Took {
    pub path: String,
    pub label: String,
    /// `None`: it runs, or the run ended before it did.
    pub status: Option<StepStatus>,
    pub ms: u64,
}

impl Took {
    /// `None`: it has not ended, or never did.
    pub fn time(&self) -> Option<u64> {
        self.status.map(|_| self.ms)
    }

    pub fn failed(&self) -> bool {
        matches!(self.status, Some(StepStatus::Failed | StepStatus::Error))
    }
}

/// One step on every device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub path: String,
    pub label: String,
    /// In the order of the devices; `None` where it did not run.
    pub on: Vec<Option<Took>>,
}

impl Line {
    /// The shortest time of those that passed.
    pub fn fastest(&self) -> Option<u64> {
        self.on.iter().flatten().filter(|t| t.status == Some(StepStatus::Passed)).map(|t| t.ms).min()
    }

    /// How much longer than on the fastest device.
    pub fn behind(&self, device: usize) -> Option<u64> {
        let t = self.on.get(device)?.as_ref().filter(|t| t.status.is_some())?;
        t.ms.checked_sub(self.fastest()?)
    }
}

/// Steps matched by their place in the test. A step only some devices ran stands where it ran.
pub fn compare(devices: &[Vec<Took>]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for (d, steps) in devices.iter().enumerate() {
        let mut next = 0;
        for t in steps {
            let at = match lines.iter().position(|l| l.path == t.path) {
                Some(at) => at,
                None => {
                    let line = Line { path: t.path.clone(), label: t.label.clone(), on: vec![None; devices.len()] };
                    lines.insert(next, line);
                    next
                }
            };
            next = at + 1;
            // Skipped is not run; of two tries of a step the last one counts.
            lines[at].on[d] = (t.status != Some(StepStatus::Skipped)).then(|| t.clone());
        }
    }
    lines
}

/// The time that fills a bar. One step far slower than all others is left out, else theirs could
/// not be told apart.
pub fn scale(lines: &[Line]) -> u64 {
    let mut each: Vec<u64> = lines.iter().map(|l| l.on.iter().flatten().map(|t| t.ms).max().unwrap_or(0)).collect();
    each.sort_unstable_by(|a, b| b.cmp(a));
    match each[..] {
        [first, second, ..] if second > 0 && first > second * 4 => second,
        [first, ..] => first.max(1),
        [] => 1,
    }
}

/// The steps of a saved job that hold no others.
pub fn of_job(job: &Job) -> Vec<Took> {
    let took = |s: &super::Step| Took { path: s.path.clone(), label: s.label.clone(), status: s.status, ms: s.took_ms };
    job.leaves().map(|(_, s)| took(s)).collect()
}

/// All steps of a job of the run going on: the editor's lines stand for loops too.
pub fn of_view(job: &JobView) -> Vec<Took> {
    let took = |s: &crate::runview::StepView| Took {
        path: s.path.clone(),
        label: s.label.clone(),
        status: s.status,
        ms: s.duration_ms,
    };
    job.steps.iter().map(took).collect()
}
