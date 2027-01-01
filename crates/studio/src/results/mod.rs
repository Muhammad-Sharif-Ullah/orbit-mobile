//! A saved run as the Analytics page shows it. Everything here is read from the files of the run;
//! what was not measured carries its reason instead of a number.

pub mod app;
pub mod compare;
pub mod find;
pub mod job;
pub mod lanes;
pub mod open;
pub mod shelf;
pub mod zip;

use orbit_core::FlowStatus;
use orbit_runlog::{DeviceFile, JobFile, RunFile, State};

pub use app::{Call, LogLine, Server, Show};
pub use compare::{Line, Took, compare};
pub use find::{Finding, findings};
pub(crate) use job::ended;
pub use job::{Job, Shot, Step, Touch, slow_of};
pub use lanes::{Curve, Lane};
pub use open::{Open, Tab};
pub use shelf::{Pick, Shelf};

/// How a result is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Bad,
    /// It goes on now.
    Running,
    Plain,
}

/// One test with one data row, on every device that ran it.
#[derive(Debug, Clone, PartialEq)]
pub struct Test {
    pub flow: String,
    pub row: Option<String>,
    /// For each device its attempts in order, as places in `RunFile::jobs`. Never empty.
    pub on: Vec<Vec<usize>>,
    pub tone: Tone,
}

impl Test {
    pub fn name(&self) -> String {
        match &self.row {
            Some(row) => format!("{} · {row}", self.flow),
            None => self.flow.clone(),
        }
    }

    /// The last attempt on each device.
    pub fn last(&self) -> Vec<usize> {
        self.on.iter().filter_map(|a| a.last().copied()).collect()
    }
}

/// The tests of a run, failed ones first, else in the order they ran.
pub fn tests(run: &RunFile) -> Vec<Test> {
    let mut all: Vec<Test> = Vec::new();
    for (at, job) in run.jobs.iter().enumerate() {
        let same = |t: &&mut Test| t.flow == job.flow && t.row == job.row;
        // A retry belongs to the attempt before it, also when another device took it over.
        let before = |attempts: &Vec<usize>| {
            attempts.last().and_then(|i| run.jobs.get(*i)).is_some_and(|b| b.attempt + 1 == job.attempt)
        };
        let here = |attempts: &Vec<usize>| {
            attempts.last().and_then(|i| run.jobs.get(*i)).is_some_and(|b| b.device == job.device)
        };
        if job.attempt > 1 {
            let mut tests: Vec<&mut Test> = all.iter_mut().filter(same).collect();
            let mut places = Vec::new();
            for (t, test) in tests.iter().enumerate() {
                for (d, attempts) in test.on.iter().enumerate().filter(|(_, a)| before(a)) {
                    places.push((!here(attempts), t, d));
                }
            }
            if let Some((_, t, d)) = places.into_iter().min() {
                tests[t].on[d].push(at);
                continue;
            }
        }
        // A second test of the same name on the same device is another test.
        match all.iter_mut().filter(same).find(|t| !t.on.iter().any(here)) {
            Some(test) => test.on.push(vec![at]),
            None => {
                all.push(Test { flow: job.flow.clone(), row: job.row.clone(), on: vec![vec![at]], tone: Tone::Plain })
            }
        }
    }
    for t in &mut all {
        // The order they finished in differs from run to run.
        t.on.sort_by_cached_key(|attempts| {
            attempts.last().and_then(|i| run.jobs.get(*i)).map(|j| name_key(&device_name(run, j)))
        });
        let results: Vec<_> = t.last().into_iter().filter_map(|i| run.jobs.get(i)).map(|j| j.result).collect();
        t.tone = if results.iter().any(|r| r.is_some_and(|r| !r.is_ok() && r != FlowStatus::Cancelled)) {
            Tone::Bad
        } else if results.iter().all(|r| r.is_some_and(passes)) {
            Tone::Good
        } else {
            Tone::Plain
        };
    }
    all.sort_by_key(|t| t.tone != Tone::Bad);
    all
}

/// For sorting names as people do: "Phone 2" before "Phone 10".
pub(crate) fn name_key(name: &str) -> Vec<(String, u64)> {
    let mut parts = vec![(String::new(), 0_u64)];
    let mut digits = false;
    for ch in name.to_lowercase().chars() {
        let digit = ch.to_digit(10);
        if digits && digit.is_none() {
            parts.push((String::new(), 0));
        }
        digits = digit.is_some();
        if let Some(part) = parts.last_mut() {
            match digit {
                Some(d) => part.1 = part.1.saturating_mul(10).saturating_add(d.into()),
                None => part.0.push(ch),
            }
        }
    }
    parts
}

/// A skipped test fails no run, but it was not tested either.
fn passes(r: FlowStatus) -> bool {
    r.is_ok() && r != FlowStatus::Skipped
}

/// What came out of the whole run, in a few words.
pub fn outcome(run: &RunFile, interrupted: bool) -> (String, Tone) {
    if interrupted {
        return ("Interrupted".into(), Tone::Bad);
    }
    if run.state == State::Running {
        return ("Running".into(), Tone::Running);
    }
    let tests = tests(run);
    let last: Vec<&JobFile> = tests.iter().flat_map(|t| t.last()).filter_map(|i| run.jobs.get(i)).collect();
    let passed = last.iter().filter(|j| j.result.is_some_and(passes)).count();
    let failed = tests.iter().any(|t| t.tone == Tone::Bad);
    let tone = match (failed, passed == last.len()) {
        (true, _) => Tone::Bad,
        (_, true) if !last.is_empty() => Tone::Good,
        _ => Tone::Plain,
    };
    let text = match (tone, last.len()) {
        (_, 0) => "No test ran".into(),
        (Tone::Good, _) => "Passed".into(),
        (Tone::Bad, 1) => "Failed".into(),
        (Tone::Plain, 1) if last.iter().any(|j| j.result == Some(FlowStatus::Skipped)) => "Skipped".into(),
        (Tone::Plain, 1) => "Stopped".into(),
        (_, n) if tests.len() == 1 => format!("{passed} of {n} devices passed"),
        (_, n) if run.devices.len() < 2 => format!("{passed} of {n} tests passed"),
        (_, n) => format!("{passed} of {n} passed"),
    };
    (text, tone)
}

pub fn device<'a>(run: &'a RunFile, job: &JobFile) -> Option<&'a DeviceFile> {
    run.devices.iter().find(|d| d.id == job.device)
}

/// The device's name, with what it is when it is not a real one.
pub fn device_name(run: &RunFile, job: &JobFile) -> String {
    let Some(d) = device(run, job) else {
        // What no device could run stands at "-".
        return if job.device.to_string() == "-" { "no device".into() } else { job.device.to_string() };
    };
    let kind = match (d.simulator, d.platform) {
        (false, _) => "",
        (true, orbit_core::Platform::Ios) => "simulator",
        (true, _) => "emulator",
    };
    if kind.is_empty() || d.name.to_lowercase().contains(kind) { d.name.clone() } else { format!("{} {kind}", d.name) }
}

/// The frame rates to choose from, and whether the screen can show that many.
pub fn targets(refresh_us: Option<u32>) -> [(u32, bool); 4] {
    let rate = rate(refresh_us);
    [30, 60, 90, 120].map(|t| (t, rate.is_none_or(|r| t <= r)))
}

/// Frames per second the screen can show.
pub fn rate(refresh_us: Option<u32>) -> Option<u32> {
    refresh_us.filter(|us| *us > 0).map(|us| (1_000_000.0 / f64::from(us)).round() as u32)
}
