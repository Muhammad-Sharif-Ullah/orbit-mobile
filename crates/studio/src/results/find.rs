//! What deserves a look in a run: only what its files prove.

use std::time::Duration;

use orbit_runner::perf;

use super::Job;
use crate::timing;

const MOST: usize = 5;
/// A step quicker than this is never worth a look for its time.
const SLOW_STEP_MS: u64 = 1000;
/// Less data than this is what any app sends now and then.
const MUCH_DATA: u64 = 100 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Its place on the timeline of the device.
    pub at_ms: u64,
    pub bad: bool,
    pub text: String,
}

/// About one of the devices that ran the test, the most important first.
pub fn findings(jobs: &[Job], selected: usize) -> Vec<Finding> {
    let Some(job) = jobs.get(selected) else { return Vec::new() };
    let mut out = Vec::new();
    let mut add = |at_ms: u64, bad: bool, text: String| out.push(Finding { at_ms, bad, text });
    let place = |path: &str| job.steps.iter().position(|s| s.path == path).map_or(0, |i| job.moment_of(i));
    for e in job.ends.iter().filter(|e| e.crash) {
        add(e.at_ms, true, e.how.clone());
    }
    let failed = job.failed_step();
    if let Some(i) = failed {
        let s = &job.steps[i];
        add(job.moment_of(i), true, format!("Step {} failed: {}", s.path, s.label));
    }
    let others = jobs.iter().enumerate().filter(|(i, _)| *i != selected);
    if let (Some(i), false) = (failed, job.passed())
        && jobs.len() > 1
        && others.clone().all(|(_, j)| j.passed())
    {
        let n = jobs.len() - 1;
        let rest = if n == 1 { "the other device".into() } else { format!("the {n} other devices") };
        add(job.moment_of(i), true, format!("Failed only on {}; passed on {rest}", job.name));
    }
    let mut no = job.calls.iter().filter(|c| c.failed());
    if let Some(first) = no.next() {
        let more = match no.count() {
            0 => String::new(),
            n => format!(", and {n} more"),
        };
        add(first.at_ms, true, format!("API call failed: {}{more}", first.short()));
    }
    for e in job.ends.iter().filter(|e| !e.crash) {
        add(e.at_ms, false, e.how.clone());
    }
    let slowest = job
        .leaves()
        .filter(|(_, s)| s.end_ms.is_some() && !s.failed() && s.took_ms >= SLOW_STEP_MS)
        .filter(|(_, s)| !s.label.starts_with("wait") && !s.label.starts_with("background"))
        .max_by_key(|(_, s)| s.took_ms);
    if let Some((_, s)) = slowest {
        let took = timing::text(Duration::from_millis(s.took_ms));
        add(s.at_ms, false, format!("Slowest passed step: {} {} ({took})", s.path, s.label));
    }
    if let Some(s) = job.perf.jankiest(1).first() {
        let slow = s.janky.unwrap_or(0);
        let frames = if slow == 1 { "slow frame" } else { "slow frames" };
        add(place(&s.path), false, format!("Most slow frames: {slow} {frames} in step {} {}", s.path, s.label));
    }
    if let Some(l) = job.perf.leaks.iter().max_by_key(|l| l.per_pass) {
        let grew = perf::mb(l.per_pass);
        add(place(&l.path), false, format!("Memory grew {grew} on each of {} passes of step {}", l.passes, l.path));
    }
    if let Some(s) = job.perf.heaviest_data(1).first().filter(|s| s.bytes >= Some(MUCH_DATA)) {
        let data = perf::bytes(s.bytes.unwrap_or(0));
        add(place(&s.path), false, format!("Most data: {data} in step {} {}", s.path, s.label));
    }
    out.truncate(MOST);
    out
}
