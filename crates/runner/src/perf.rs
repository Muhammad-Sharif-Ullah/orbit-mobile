//! Performance while a flow runs: readings of the app turned into samples, and samples tied to
//! the steps that were running, to find leaks, slow and janky steps and heavy data use.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::Duration;

use orbit_driver::AppStats;
use serde::{Deserialize, Serialize};

use crate::StepRecord;

/// A frame is slow when it comes later than this many periods of the target.
const SLOW_PERIODS: f64 = 1.5;
/// A gap this long is a still screen, not a slow frame.
pub const STILL_US: u32 = 700_000;
/// The screen was moving when the gap before was at most this long. Without it a blinking cursor
/// (a frame each 0.5 s) and the first frame of an animation would count as slow.
pub const MOVING_US: u32 = 100_000;
/// A pass of a loop that adds more than this, several passes in a row, is a leak.
const LEAK_STEP: u64 = 1024 * 1024;
const LEAK_PASSES: usize = 3;

/// One moment of the app, since the reading before.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Sample {
    /// From the start of the flow.
    pub at_ms: u64,
    /// CPU used since the last sample, as a share of one core (can pass 100 on several cores).
    pub cpu: Option<f32>,
    pub memory: Option<u64>,
    /// Bytes since the last sample; `None` when the device cannot count them.
    pub rx: Option<u64>,
    pub tx: Option<u64>,
    /// Frames shown since the last sample, and how many of them were slow.
    pub frames: Option<u32>,
    pub janky: Option<u32>,
    /// The time before each of these frames in microseconds, in order; 0 when it is not known
    /// (the reading before did not reach this far).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gaps: Option<Vec<u32>>,
    /// The screen's refresh period in microseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_us: Option<u32>,
    /// Whom the app was connected to since the last sample: IP and port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<String>,
}

/// Counts slow frames in gaps given piece by piece.
///
/// The one rule of Orbit: slow is a gap longer than 1.5 periods of the target, on a screen that
/// was moving just before and was not still in between.
#[derive(Debug, Clone, Default)]
pub struct Slow {
    before: Option<u32>,
}

impl Slow {
    pub fn count(&mut self, gaps: &[u32], target_fps: f64) -> u32 {
        let limit = slow_after(target_fps);
        self.moving(gaps).into_iter().filter(|gap| f64::from(*gap) > limit).count() as u32
    }

    /// The gaps that came while the screen moved: the ones that say how smooth it was.
    pub fn moving(&mut self, gaps: &[u32]) -> Vec<u32> {
        let mut out = Vec::new();
        for &gap in gaps {
            let moving = self.before.is_some_and(|b| b <= MOVING_US);
            if moving && gap > 0 && gap < STILL_US {
                out.push(gap);
            }
            self.before = (gap > 0).then_some(gap);
        }
        out
    }
}

/// A gap longer than this many microseconds is slow at a target.
pub fn slow_after(target_fps: f64) -> f64 {
    SLOW_PERIODS * 1_000_000.0 / target_fps.max(1.0)
}

/// Frames per second over gaps of a moving screen; `None` when it never moved.
pub fn fps(moving: &[u32]) -> Option<f64> {
    let time: u64 = moving.iter().map(|g| u64::from(*g)).sum();
    (time > 0).then(|| moving.len() as f64 * 1_000_000.0 / time as f64)
}

/// The slow frames of a whole run at a target.
pub fn slow_frames(gaps: &[u32], target_fps: f64) -> u32 {
    Slow::default().count(gaps, target_fps)
}

/// CPU time by process.
#[derive(Debug, Clone)]
struct CpuRead {
    at: Duration,
    /// The same moment on the driver's clock, see [`AppStats::cpu_at`].
    clock: Option<Duration>,
    used: BTreeMap<u32, Duration>,
}

/// CPU time counts in steps of 10 ms: over less than this it says too little.
const CPU_LEAST: Duration = Duration::from_millis(250);

/// Turns readings into samples. One per app and run.
#[derive(Debug, Default)]
pub struct Sampler {
    last: Option<(Duration, AppStats)>,
    /// The reading CPU is counted from: after a very short time the one before stays.
    cpu_from: Option<CpuRead>,
    /// The newest frame already counted.
    last_present: i64,
    slow: Slow,
    /// Frames per second to measure against; `None`: what the screen can do.
    target_fps: Option<u32>,
    /// Only a copy of the app that began after the first reading counts.
    skip_before: bool,
    /// Whom the app was connected to and no sample has told yet.
    servers: BTreeSet<SocketAddr>,
}

impl Sampler {
    pub fn new(target_fps: Option<u32>) -> Self {
        Sampler { target_fps, ..Default::default() }
    }

    /// The test starts the app itself: a copy of it that is still open at the first reading is
    /// not the one under test. Its readings only say where the counters stood.
    pub fn skip_the_copy_before(mut self) -> Self {
        self.skip_before = true;
        self
    }

    /// No copy from before is open any more.
    pub fn nothing_from_before(&mut self) {
        self.skip_before = false;
    }

    /// The app was not running `at` after the start. `net`: its bytes until now, received and
    /// sent, when the device goes on counting them over a start.
    /// What it does once it runs is all new.
    pub fn not_running(&mut self, at: Duration, net: Option<(u64, u64)>) {
        let skipped = std::mem::take(&mut self.skip_before);
        let mut stats = self.last.take().map(|(_, s)| s).unwrap_or_default();
        // What came since the last reading is the app's too, unless that was another copy of it.
        if let Some((rx, tx)) = net.filter(|_| skipped || stats.rx.is_none()) {
            (stats.rx, stats.tx, stats.net_process) = (Some(rx), Some(tx), None);
        }
        stats.cpu_time = Some(BTreeMap::new());
        self.last = Some((at, stats));
        self.cpu_from = Some(CpuRead { at, clock: None, used: BTreeMap::new() });
    }

    /// A reading taken `at` after the start. The first reading only sets the baseline.
    pub fn add(&mut self, at: Duration, stats: AppStats) -> Option<Sample> {
        let gaps = stats.frames.as_ref().map(|f| self.new_gaps(f));
        if self.skip_before {
            let known = self.last.as_ref().and_then(|(_, s)| s.cpu_time.as_ref());
            // The first reading, or only processes that were there before.
            let same = |now: &BTreeMap<u32, Duration>| known.is_none_or(|k| now.keys().all(|p| k.contains_key(p)));
            if stats.cpu_time.as_ref().is_some_and(same) {
                self.cpu_from = cpu_read(at, &stats);
                self.last = Some((at, stats));
                return None;
            }
            self.skip_before = false;
        }
        // Kept for the next sample when this reading gives none.
        self.servers.extend(stats.servers.iter().flatten());
        let refresh_us = stats.frames.as_ref().map(|f| micros(f.refresh_ns as i64)).filter(|us| *us > 0);
        let cpu = self.cpu(cpu_read(at, &stats));
        let (then, before) = self.last.replace((at, stats.clone()))?;
        if at <= then {
            return None;
        }
        // A counter that went down, or of another process, began again: count from zero.
        let same = stats.net_process == before.net_process;
        let delta = |now: Option<u64>, old: Option<u64>| match (now, old) {
            (Some(n), Some(o)) if same && n >= o => Some(n - o),
            (Some(n), Some(_)) => Some(n),
            // Counted for the first time: how much of it is from before is not known.
            (Some(n), None) => (!same).then_some(n),
            _ => None,
        };
        let fps = self.target_fps.map(f64::from).or(refresh_us.map(|us| 1_000_000.0 / f64::from(us)));
        let janky = match (&gaps, fps) {
            (Some(g), Some(fps)) => Some(self.slow.count(g, fps)),
            _ => None,
        };
        Some(Sample {
            at_ms: at.as_millis() as u64,
            cpu,
            memory: stats.memory,
            rx: delta(stats.rx, before.rx),
            tx: delta(stats.tx, before.tx),
            frames: gaps.as_ref().map(|g| g.len() as u32),
            janky,
            gaps,
            refresh_us,
            servers: std::mem::take(&mut self.servers).iter().map(SocketAddr::to_string).collect(),
        })
    }

    /// Percent of one core since the reading before.
    fn cpu(&mut self, now: Option<CpuRead>) -> Option<f32> {
        let Some(old) = &self.cpu_from else {
            self.cpu_from = now;
            return None;
        };
        // Not readable for once: the next reading covers this time too.
        let now = now?;
        let wall = match (now.clock, old.clock) {
            (Some(n), Some(o)) => n.saturating_sub(o),
            _ => now.at.saturating_sub(old.at),
        };
        if wall < CPU_LEAST {
            return None;
        }
        // Process by process: one that began since the last reading did all its work since then,
        // and one that ended takes nothing away from the others.
        let since = |(pid, &t): (&u32, &Duration)| t.checked_sub(old.used.get(pid).copied().unwrap_or_default());
        let worked: Duration = now.used.iter().map(|p| since(p).unwrap_or(*p.1)).sum();
        self.cpu_from = Some(now);
        Some((worked.as_secs_f64() / wall.as_secs_f64() * 100.0) as f32)
    }

    /// The gap before every frame not seen yet.
    fn new_gaps(&mut self, f: &orbit_driver::Frames) -> Vec<u32> {
        let mut gaps = Vec::new();
        let mut before = None::<i64>;
        for &t in &f.presents {
            if t > self.last_present {
                gaps.push(before.map_or(0, |b| micros(t - b)));
            }
            before = Some(t);
        }
        if let Some(&t) = f.presents.iter().max() {
            self.last_present = self.last_present.max(t);
        }
        gaps
    }
}

fn cpu_read(at: Duration, stats: &AppStats) -> Option<CpuRead> {
    Some(CpuRead { at, clock: stats.cpu_at, used: stats.cpu_time.clone()? })
}

fn micros(ns: i64) -> u32 {
    u32::try_from(ns.max(0) / 1000).unwrap_or(u32::MAX)
}

/// What one step did to the app.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StepPerf {
    pub path: String,
    pub label: String,
    pub duration_ms: u64,
    /// Memory after the step minus before, in bytes.
    /// `None` here and below: no reading fell into the step, or the device cannot say.
    pub memory_change: Option<i64>,
    pub cpu_peak: Option<f32>,
    pub bytes: Option<u64>,
    pub frames: Option<u32>,
    pub janky: Option<u32>,
}

/// Memory that kept growing pass after pass of a loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Leak {
    /// The loop step: `6` for `6[1]`, `6[2]`, …
    pub path: String,
    pub label: String,
    pub passes: usize,
    /// Average growth per pass, in bytes.
    pub per_pass: u64,
}

/// The whole flow, for the report.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PerfSummary {
    pub samples: Vec<Sample>,
    pub steps: Vec<StepPerf>,
    pub leaks: Vec<Leak>,
    /// `None` here and below: not measured; `missing` says why.
    pub memory_start: Option<u64>,
    pub memory_peak: Option<u64>,
    pub memory_end: Option<u64>,
    pub cpu_peak: Option<f32>,
    pub bytes_in: Option<u64>,
    pub bytes_out: Option<u64>,
    pub frames: Option<u32>,
    pub janky: Option<u32>,
    /// Measures this device could not give, with the reason.
    pub missing: Vec<String>,
}

impl PerfSummary {
    pub fn new(samples: Vec<Sample>, records: &[StepRecord], mut missing: Vec<String>) -> Self {
        const SHORT: &str = "the app ran too short to be read twice";
        // A measure missing from one reading (the app was starting) but in others was measured.
        // One that stopped keeps its reason, and says since when.
        type Has = fn(&Sample) -> bool;
        let has: [(&str, Has); 4] = [
            ("network", |s| s.rx.is_some()),
            ("frames", |s| s.frames.is_some()),
            ("memory", |s| s.memory.is_some()),
            ("CPU", |s| s.cpu.is_some()),
        ];
        missing.retain_mut(|m| {
            let Some((_, has)) = has.iter().find(|(what, _)| m.starts_with(what)) else { return true };
            let Some(last) = samples.iter().rposition(has) else { return true };
            let without = &samples[last + 1..];
            if without.len() > 1 && !m.ends_with(" s on)") {
                *m += &format!(" (from {} s on)", without[0].at_ms / 1000);
            }
            without.len() > 1
        });
        if !samples.is_empty()
            && !samples.iter().any(|s| s.cpu.is_some())
            && !missing.iter().any(|m| m.starts_with("CPU"))
        {
            missing.push(format!("CPU: {SHORT}"));
        }
        if samples.is_empty() && missing.is_empty() {
            missing.push(format!("performance: {SHORT}"));
        }
        let memory_at = |ms: u64| -> Option<u64> {
            // The first reading at or after `ms`, else the last before it.
            samples
                .iter()
                .find(|s| s.at_ms >= ms && s.memory.is_some())
                .or(samples.iter().rfind(|s| s.memory.is_some()))
                .and_then(|s| s.memory)
        };
        // Leaf steps only: a loop's own record covers its children.
        let leaves: Vec<&StepRecord> = records
            .iter()
            .filter(|r| {
                let (under, pass) = (format!("{}.", r.path), format!("{}[", r.path));
                !records.iter().any(|o| o.path.starts_with(&under) || o.path.starts_with(&pass))
            })
            .collect();
        let step_at = |ms: u64| {
            leaves.iter().position(|r| {
                let start = r.started.as_millis() as u64;
                ms >= start && ms <= start + r.duration.as_millis() as u64
            })
        };
        let mut steps: Vec<StepPerf> = leaves
            .iter()
            .map(|r| StepPerf {
                path: r.path.clone(),
                label: r.label.clone(),
                duration_ms: r.duration.as_millis() as u64,
                ..Default::default()
            })
            .collect();
        let mut prev_ms = 0;
        let mut prev_memory = None::<u64>;
        for s in &samples {
            // What happened since the last reading belongs to the step running in its middle,
            // so steps shorter than a reading never share one.
            let mid = (prev_ms + s.at_ms) / 2;
            prev_ms = s.at_ms;
            let grew = s.memory.zip(prev_memory).map(|(now, old)| now as i64 - old as i64);
            prev_memory = s.memory.or(prev_memory);
            if let Some(i) = step_at(mid).or_else(|| step_at(s.at_ms)) {
                let st = &mut steps[i];
                plus(&mut st.memory_change, grew);
                st.cpu_peak = max(st.cpu_peak, s.cpu);
                plus(&mut st.bytes, s.rx);
                plus(&mut st.bytes, s.tx);
                plus(&mut st.frames, s.frames);
                plus(&mut st.janky, s.janky);
            }
        }
        let leaks = find_leaks(records, &memory_at);
        fn sum<T: std::ops::Add<Output = T>>(samples: &[Sample], f: fn(&Sample) -> Option<T>) -> Option<T> {
            samples.iter().filter_map(f).reduce(|a, b| a + b)
        }
        PerfSummary {
            memory_start: samples.iter().find_map(|s| s.memory),
            memory_peak: samples.iter().filter_map(|s| s.memory).max(),
            memory_end: samples.iter().rev().find_map(|s| s.memory),
            cpu_peak: samples.iter().fold(None, |peak, s| max(peak, s.cpu)),
            bytes_in: sum(&samples, |s| s.rx),
            bytes_out: sum(&samples, |s| s.tx),
            frames: sum(&samples, |s| s.frames),
            janky: sum(&samples, |s| s.janky),
            samples,
            steps,
            leaks,
            missing,
        }
    }

    /// The `n` steps that took longest, with what they cost.
    /// Waits are slow on purpose and are left out.
    pub fn slowest(&self, n: usize) -> Vec<&StepPerf> {
        let mut v = top(&self.steps, usize::MAX, |s| s.duration_ms);
        v.retain(|s| !s.label.starts_with("wait") && !s.label.starts_with("background"));
        v.truncate(n);
        v
    }

    pub fn jankiest(&self, n: usize) -> Vec<&StepPerf> {
        top(&self.steps, n, |s| s.janky.unwrap_or(0).into()).into_iter().filter(|s| s.janky > Some(0)).collect()
    }

    pub fn heaviest_data(&self, n: usize) -> Vec<&StepPerf> {
        top(&self.steps, n, |s| s.bytes.unwrap_or(0)).into_iter().filter(|s| s.bytes > Some(0)).collect()
    }

    /// Steps that added the most memory.
    pub fn memory_growth(&self, n: usize) -> Vec<&StepPerf> {
        top(&self.steps, n, |s| s.memory_change.unwrap_or(0).max(0) as u64)
            .into_iter()
            .filter(|s| s.memory_change > Some(0))
            .collect()
    }

    /// What was measured, in words, without what was not.
    pub fn totals(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if let (Some(start), Some(end), Some(peak)) = (self.memory_start, self.memory_end, self.memory_peak) {
            parts.push(format!("memory {} → {} (peak {})", mb(start), mb(end), mb(peak)));
        }
        if let Some(cpu) = self.cpu_peak {
            parts.push(format!("CPU peak {cpu:.0}%"));
        }
        if let (Some(i), Some(o)) = (self.bytes_in, self.bytes_out) {
            parts.push(format!("data {} in / {} out", bytes(i), bytes(o)));
        }
        if let (Some(frames), Some(slow)) = (self.frames, self.janky) {
            parts.push(format!("{frames} frames, {slow} slow"));
        }
        parts
    }

    /// A few lines for the terminal.
    pub fn text(&self) -> String {
        let totals = self.totals();
        let mut out = match totals.is_empty() {
            true => "performance: not measured".to_string(),
            false => format!("performance: {}", totals.join(", ")),
        };
        out.push('\n');
        for l in &self.leaks {
            out.push_str(&format!(
                "  possible leak: {} {} grew {} on each of {} passes\n",
                l.path,
                l.label,
                mb(l.per_pass),
                l.passes
            ));
        }
        for (title, list) in [
            ("slowest", self.slowest(3)),
            ("most memory", self.memory_growth(3)),
            ("most data", self.heaviest_data(3)),
            ("slow frames", self.jankiest(3)),
        ] {
            if list.is_empty() {
                continue;
            }
            let items: Vec<String> =
                list.iter().map(|s| format!("{} {} ({})", s.path, s.label, step_cost(s))).collect();
            out.push_str(&format!("  {title}: {}\n", items.join("; ")));
        }
        for m in &self.missing {
            out.push_str(&format!("  not measured: {m}\n"));
        }
        out
    }
}

/// Add what was measured; what was not changes nothing.
fn plus<T: std::ops::Add<Output = T> + Copy>(sum: &mut Option<T>, more: Option<T>) {
    if let Some(m) = more {
        *sum = Some(sum.map_or(m, |s| s + m));
    }
}

fn max(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn top<F: Fn(&StepPerf) -> u64>(steps: &[StepPerf], n: usize, key: F) -> Vec<&StepPerf> {
    let mut v: Vec<&StepPerf> = steps.iter().collect();
    v.sort_by_key(|s| std::cmp::Reverse(key(s)));
    v.truncate(n);
    v
}

/// One step's numbers in a few words.
pub fn step_cost(s: &StepPerf) -> String {
    let mut parts = vec![format!("{:.1} s", s.duration_ms as f64 / 1000.0)];
    // Under 0.1 MB is noise.
    if let Some(change) = s.memory_change.filter(|c| c.unsigned_abs() >= 100 * 1024) {
        let sign = if change > 0 { "+" } else { "−" };
        parts.push(format!("memory {sign}{}", mb(change.unsigned_abs())));
    }
    if let Some(cpu) = s.cpu_peak.filter(|c| *c > 0.0) {
        parts.push(format!("CPU {cpu:.0}%"));
    }
    if let Some(b) = s.bytes.filter(|b| *b > 0) {
        parts.push(bytes(b));
    }
    if let (Some(slow @ 1..), Some(frames)) = (s.janky, s.frames) {
        parts.push(format!("{slow} of {frames} frames slow"));
    }
    parts.join(", ")
}

pub fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
}

pub fn bytes(b: u64) -> String {
    match b {
        0..1024 => format!("{b} B"),
        1024..1_048_576 => format!("{:.1} KB", b as f64 / 1024.0),
        _ => mb(b),
    }
}

/// Loops whose passes each added memory, several passes in a row.
fn find_leaks(records: &[StepRecord], memory_at: &dyn Fn(u64) -> Option<u64>) -> Vec<Leak> {
    // Pass `n` of loop `p` is every record under `p[n]`; it ends with its last one.
    let mut passes: BTreeMap<String, BTreeMap<usize, u64>> = BTreeMap::new();
    for r in records {
        let Some(open) = r.path.find('[') else { continue };
        let Some(close) = r.path[open..].find(']').map(|c| open + c) else { continue };
        let Ok(n) = r.path[open + 1..close].parse::<usize>() else { continue };
        let end = (r.started + r.duration).as_millis() as u64;
        let e = passes.entry(r.path[..open].to_string()).or_default().entry(n).or_insert(0);
        *e = (*e).max(end);
    }
    let mut leaks = Vec::new();
    for (path, ends) in passes {
        let mem: Vec<u64> = ends.values().filter_map(|end| memory_at(*end)).collect();
        // The longest run of passes that each grew by more than the threshold.
        let (mut best, mut run, mut grown, mut best_grown) = (0, 0, 0u64, 0u64);
        for w in mem.windows(2) {
            if w[1] > w[0] + LEAK_STEP {
                run += 1;
                grown += w[1] - w[0];
                if run > best {
                    best = run;
                    best_grown = grown;
                }
            } else {
                run = 0;
                grown = 0;
            }
        }
        if best >= LEAK_PASSES {
            let label = records.iter().find(|r| r.path == path).map(|r| r.label.clone()).unwrap_or_default();
            leaks.push(Leak { path, label, passes: best, per_pass: best_grown / best as u64 });
        }
    }
    leaks
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::StepStatus;
    use orbit_driver::Frames;

    fn stats(cpu_ms: u64, mem_mb: u64, rx: u64) -> AppStats {
        AppStats {
            cpu_time: Some([(7, Duration::from_millis(cpu_ms))].into()),
            memory: Some(mem_mb * 1024 * 1024),
            rx: Some(rx),
            tx: Some(rx / 10),
            ..Default::default()
        }
    }

    fn rec(path: &str, start_ms: u64, ms: u64) -> StepRecord {
        StepRecord {
            path: path.into(),
            label: format!("step {path}"),
            depth: 0,
            status: StepStatus::Passed,
            started: Duration::from_millis(start_ms),
            duration: Duration::from_millis(ms),
            message: None,
            screenshot: None,
        }
    }

    #[test]
    fn rates_come_from_differences() {
        let mut s = Sampler::default();
        assert_eq!(s.add(Duration::from_secs(1), stats(100, 50, 1000)), None);
        let x = s.add(Duration::from_secs(2), stats(600, 52, 5000)).unwrap_or_default();
        assert!((x.cpu.unwrap_or_default() - 50.0).abs() < 0.01, "{x:?}");
        assert_eq!((x.memory, x.rx, x.tx), (Some(52 * 1024 * 1024), Some(4000), Some(400)));
        // The app restarted: its counters start again.
        let y = s.add(Duration::from_secs(3), stats(10, 40, 300)).unwrap_or_default();
        assert_eq!(y.rx, Some(300));
    }

    #[test]
    fn cpu_is_measured_between_the_moments_it_was_read() {
        let ms = Duration::from_millis;
        let read = |cpu_ms, at_ms| AppStats { cpu_at: Some(ms(at_ms)), ..stats(cpu_ms, 50, 0) };
        let mut s = Sampler::default();
        // The first reading took two seconds to come back, its CPU was read at once.
        assert_eq!(s.add(ms(2000), read(100, 70_000)), None);
        let x = s.add(ms(2500), read(2600, 72_500)).unwrap_or_default();
        assert_eq!(x.cpu, Some(100.0));
        // Clocks count in steps of 10 ms: over so short a time they say nothing. The work is
        // not lost, the next reading covers it.
        let x = s.add(ms(2600), read(2700, 72_600)).unwrap_or_default();
        assert_eq!((x.cpu, x.memory), (None, Some(50 * 1024 * 1024)));
        let x = s.add(ms(3500), read(3100, 73_500)).unwrap_or_default();
        assert_eq!(x.cpu, Some(50.0));
        // The app was gone and is back: only the clock of the test is left to go by.
        s.not_running(ms(4000), None);
        assert_eq!(s.add(ms(5000), read(200, 75_000)).unwrap_or_default().cpu, Some(20.0));
    }

    #[test]
    fn a_measure_that_stopped_midway_keeps_its_reason() {
        let at = |sec: u64, rx| Sample { at_ms: sec * 1000, cpu: Some(1.0), rx, ..Default::default() };
        let why = || vec!["network: nettop gave no numbers for the app".to_string()];
        let p = PerfSummary::new(vec![at(1, Some(5)), at(2, None), at(3, None)], &[], why());
        assert_eq!(p.missing, ["network: nettop gave no numbers for the app (from 2 s on)"]);
        // One reading without it is a hiccup.
        assert!(PerfSummary::new(vec![at(1, Some(5)), at(2, None), at(3, Some(5))], &[], why()).missing.is_empty());
    }

    #[test]
    fn cpu_that_never_had_time_to_be_measured_says_so() {
        let one = Sample { at_ms: 100, memory: Some(1), ..Default::default() };
        let p = PerfSummary::new(vec![one], &[], Vec::new());
        assert_eq!(p.missing, ["CPU: the app ran too short to be read twice"]);
    }

    /// Processes of an app and the CPU time each has used.
    fn processes(cpu_ms: &[(u32, u64)]) -> AppStats {
        let of = |&(pid, ms): &(u32, u64)| (pid, Duration::from_millis(ms));
        AppStats { cpu_time: Some(cpu_ms.iter().map(of).collect()), ..Default::default() }
    }

    #[test]
    fn cpu_adds_up_the_processes_and_survives_their_end() {
        let mut s = Sampler::default();
        let mut cpu = |sec, p: &[(u32, u64)]| s.add(Duration::from_secs(sec), processes(p)).and_then(|x| x.cpu);
        assert_eq!(cpu(1, &[(10, 5000), (11, 9000)]), None);
        assert_eq!(cpu(2, &[(10, 5200), (11, 9300)]), Some(50.0));
        // One ended: its past does not count again, nor against the other.
        assert_eq!(cpu(3, &[(10, 5300)]), Some(10.0));
        // The app was started again: the new process has worked since then, which is not 0 %.
        assert_eq!(cpu(4, &[(20, 400)]), Some(40.0));
    }

    #[test]
    fn a_copy_open_from_before_the_test_is_not_measured() {
        let mut s = Sampler::default().skip_the_copy_before();
        let old = AppStats { memory: Some(170), ..processes(&[(10, 5000)]) };
        for sec in 1..4 {
            assert_eq!(s.add(Duration::from_secs(sec), old.clone()), None);
        }
        // `launch` started it again: that copy is the one under test, its start included.
        let new = AppStats { memory: Some(20), ..processes(&[(20, 400)]) };
        let x = s.add(Duration::from_secs(4), new).unwrap_or_default();
        assert_eq!((x.cpu, x.memory), (Some(40.0), Some(20)));
        // A restart later in the test hides nothing: both copies were tested.
        assert!(s.add(Duration::from_secs(5), processes(&[(20, 500)])).is_some());
        assert!(s.add(Duration::from_secs(6), processes(&[(30, 100)])).is_some());
    }

    #[test]
    fn a_copy_started_by_the_test_is_measured_from_the_first_reading() {
        // Nothing was open before, or the starting step is over: no copy is left to skip.
        let mut s = Sampler::default().skip_the_copy_before();
        s.nothing_from_before();
        s.add(Duration::from_secs(1), processes(&[(20, 100)]));
        assert!(s.add(Duration::from_secs(2), processes(&[(20, 300)])).is_some());
        // Processes that cannot be read cannot be told apart: what is known is kept.
        let mut s = Sampler::default().skip_the_copy_before();
        s.add(Duration::from_secs(1), AppStats { memory: Some(5), ..Default::default() });
        assert!(s.add(Duration::from_secs(2), AppStats { memory: Some(5), ..Default::default() }).is_some());
    }

    #[test]
    fn a_counter_first_read_midway_is_not_all_new() {
        let of = |pid, rx| AppStats { rx, net_process: pid, ..Default::default() };
        let mut s = Sampler::default();
        s.add(Duration::from_secs(1), of(None, None));
        let x = s.add(Duration::from_secs(2), of(None, Some(9_000_000)));
        assert_eq!(x.and_then(|x| x.rx), None, "bytes from before the test");
        // The same when only the counting began late.
        let mut s = Sampler::default();
        s.add(Duration::from_secs(1), of(Some(4), None));
        let x = s.add(Duration::from_secs(2), of(Some(4), Some(700)));
        assert_eq!(x.and_then(|x| x.rx), None);
    }

    #[test]
    fn the_start_of_an_app_that_was_not_running_counts() {
        let net = |pid, rx, p: &[(u32, u64)]| AppStats { rx: Some(rx), net_process: pid, ..processes(p) };
        let mut s = Sampler::default().skip_the_copy_before();
        s.not_running(Duration::from_secs(1), None);
        s.not_running(Duration::from_secs(2), None);
        let x = s.add(Duration::from_secs(3), net(Some(7), 900, &[(7, 800)])).unwrap_or_default();
        assert_eq!((x.cpu, x.rx), (Some(80.0), Some(900)));
        // Gone and started again: the time it was gone is not spread over the new start, and a
        // counter that belongs to the app and not to a process goes on.
        let mut s = Sampler::default();
        s.add(Duration::from_secs(1), net(None, 5000, &[(7, 800)]));
        s.not_running(Duration::from_secs(9), None);
        let x = s.add(Duration::from_secs(10), net(None, 5300, &[(8, 500)])).unwrap_or_default();
        assert_eq!((x.cpu, x.rx), (Some(50.0), Some(300)));
        // What the app loads in its first second counts: the count from before is known.
        let mut s = Sampler::default().skip_the_copy_before();
        s.not_running(Duration::from_secs(1), Some((5000, 40)));
        let x = s.add(Duration::from_secs(2), net(None, 5900, &[(7, 800)])).unwrap_or_default();
        assert_eq!(x.rx, Some(900));
        // What came in just before it ended counts too.
        s.not_running(Duration::from_secs(3), Some((6000, 40)));
        let x = s.add(Duration::from_secs(4), net(None, 6100, &[(8, 100)])).unwrap_or_default();
        assert_eq!(x.rx, Some(200));
    }

    #[test]
    fn bytes_of_a_new_process_count_from_zero() {
        let of = |pid, rx| AppStats { rx: Some(rx), net_process: pid, ..Default::default() };
        let mut s = Sampler::default();
        let mut rx = |sec, st| s.add(Duration::from_secs(sec), st).and_then(|x| x.rx);
        rx(1, of(Some(10), 100));
        assert_eq!(rx(2, of(Some(20), 900)), Some(900), "the new process received all of it");
        assert_eq!(rx(3, of(Some(20), 950)), Some(50));
        assert_eq!(rx(4, of(None, 1000)), Some(1000));
        assert_eq!(rx(5, of(None, 1500)), Some(500), "a counter that goes on over a restart");
    }

    const MS: i64 = 1_000_000;

    fn frames(presents: &[i64]) -> AppStats {
        AppStats {
            frames: Some(Frames { refresh_ns: 16_666_666, presents: presents.iter().map(|t| t * MS).collect() }),
            ..Default::default()
        }
    }

    #[test]
    fn late_frames_are_slow_and_still_screens_are_not() {
        let mut s = Sampler::default();
        s.add(Duration::from_secs(1), frames(&[0, 16]));
        // Two on time, one 50 ms late, then a 2 s pause and one more.
        let x = s.add(Duration::from_secs(2), frames(&[16, 33, 50, 100, 2100])).unwrap_or_default();
        assert_eq!((x.frames, x.janky), (Some(4), Some(1)));
        assert_eq!(x.gaps, Some(vec![17_000, 17_000, 50_000, 2_000_000]));
        assert_eq!(x.refresh_us, Some(16_666));
        // Frames already counted are not counted again.
        let y = s.add(Duration::from_secs(3), frames(&[100, 2100])).unwrap_or_default();
        assert_eq!((y.frames, y.gaps), (Some(0), Some(vec![])));
    }

    #[test]
    fn a_steady_30_is_slow_for_60_and_fine_for_30() {
        let gaps = [33_333u32; 10];
        assert_eq!(slow_frames(&gaps, 60.0), 9);
        assert_eq!(slow_frames(&gaps, 30.0), 0);
    }

    #[test]
    fn a_blinking_cursor_is_never_slow() {
        for fps in [30.0, 60.0, 120.0] {
            assert_eq!(slow_frames(&[500_000; 10], fps), 0, "{fps}");
        }
    }

    #[test]
    fn the_first_frame_after_a_still_screen_is_not_slow() {
        assert_eq!(slow_frames(&[16_000, 900_000, 50_000, 50_000], 60.0), 1);
        // 100 ms before still counts as moving, longer does not.
        assert_eq!(slow_frames(&[100_000, 50_000], 60.0), 1);
        assert_eq!(slow_frames(&[100_001, 50_000], 60.0), 0);
    }

    #[test]
    fn an_unknown_gap_breaks_the_chain() {
        assert_eq!(slow_frames(&[16_000, 0, 50_000, 50_000], 60.0), 1);
        // Readings that share no frame: what happened between them is not known.
        let mut s = Sampler::default();
        s.add(Duration::from_secs(1), frames(&[0, 16]));
        let x = s.add(Duration::from_secs(2), frames(&[500, 516])).unwrap_or_default();
        assert_eq!(x.gaps, Some(vec![0, 16_000]));
    }

    #[test]
    fn live_and_kept_numbers_are_the_same() {
        for target in [None, Some(30), Some(60)] {
            let mut s = Sampler::new(target);
            let all = [0i64, 16, 50, 84, 118, 134, 200, 1200, 1250, 1300, 1316];
            let (mut live, mut kept) = (0, Vec::new());
            for (n, end) in [2usize, 5, 7, 9, 11].into_iter().enumerate() {
                let from = end.saturating_sub(4);
                if let Some(x) = s.add(Duration::from_secs(n as u64 + 1), frames(&all[from..end])) {
                    live += x.janky.unwrap_or_default();
                    kept.extend(x.gaps.unwrap_or_default());
                }
            }
            assert_eq!(kept.len(), 9);
            let fps = target.map_or(1_000_000.0 / 16_666.0, f64::from);
            assert_eq!(live, slow_frames(&kept, fps), "{target:?}");
            assert!(live > 0);
        }
    }

    #[test]
    fn what_was_not_measured_is_missing_and_not_zero() {
        let samples = vec![Sample { at_ms: 1000, memory: Some(50 << 20), ..Default::default() }];
        let p = PerfSummary::new(samples, &[rec("1", 0, 1200)], vec!["network: not counted here".into()]);
        assert_eq!(
            (p.memory_peak, p.cpu_peak, p.bytes_in, p.frames, p.janky),
            (Some(50 << 20), None, None, None, None)
        );
        assert_eq!((p.steps[0].bytes, p.steps[0].memory_change), (None, None));
        let text = p.text();
        let measured = |w: &str| text.lines().any(|l| l.contains(w) && !l.contains("not measured"));
        assert!(!measured("CPU") && !measured("data") && !measured("frames"), "{text}");
        assert!(text.contains("not measured: network: not counted here"), "{text}");
        // Too short to be read twice: nothing is known, and it says so.
        let p = PerfSummary::new(vec![], &[], vec![]);
        assert_eq!((p.memory_start, p.memory_peak, p.cpu_peak), (None, None, None));
        assert_eq!(p.missing.len(), 1, "{:?}", p.missing);
        assert!(p.text().starts_with("performance: not measured"), "{}", p.text());
    }

    #[test]
    fn a_reading_without_memory_is_no_drop_to_zero() {
        let mut s = Sampler::default();
        s.add(Duration::from_secs(1), stats(100, 50, 0));
        let x = s.add(Duration::from_secs(2), AppStats { memory: None, cpu_time: None, ..stats(0, 0, 10) });
        assert_eq!(x.as_ref().map(|x| (x.memory, x.cpu, x.rx)), Some((None, None, Some(10))));
        let samples = vec![
            Sample { at_ms: 1000, memory: Some(50 << 20), ..Default::default() },
            Sample { at_ms: 2000, ..Default::default() },
            Sample { at_ms: 3000, memory: Some(51 << 20), ..Default::default() },
        ];
        let p = PerfSummary::new(samples, &[rec("1", 0, 3000)], vec![]);
        assert_eq!((p.memory_end, p.steps[0].memory_change), (Some(51 << 20), Some(1 << 20)));
    }

    #[test]
    fn samples_belong_to_the_running_step() {
        let samples = vec![
            Sample { at_ms: 1000, memory: Some(50 << 20), cpu: Some(10.0), rx: Some(0), ..Default::default() },
            Sample { at_ms: 2000, memory: Some(50 << 20), cpu: Some(90.0), rx: Some(800_000), ..Default::default() },
            Sample { at_ms: 3000, memory: Some(80 << 20), cpu: Some(20.0), rx: Some(0), ..Default::default() },
        ];
        let records = vec![rec("1", 0, 1200), rec("2", 1200, 1700)];
        let p = PerfSummary::new(samples, &records, vec!["network: none once".into(), "frames: none".into()]);
        assert_eq!(p.missing, ["frames: none"]);
        let two = &p.steps[1];
        assert_eq!((two.cpu_peak, two.bytes), (Some(90.0), Some(800_000)));
        assert_eq!(two.memory_change, Some(30 << 20));
        assert_eq!(p.slowest(1)[0].path, "2");
        assert_eq!(p.memory_growth(1)[0].path, "2");
        assert!(p.text().contains("most data: 2 step 2"), "{}", p.text());
    }

    #[test]
    fn a_loop_that_keeps_growing_is_a_leak() {
        // Pass n ends at n seconds; memory grows 4 MB a pass.
        let mut records = vec![rec("3", 0, 5000)];
        let mut samples = Vec::new();
        for n in 1..=5u64 {
            records.push(rec(&format!("3[{n}].1"), (n - 1) * 1000, 900));
            samples.push(Sample { at_ms: n * 1000, memory: Some((50 + 4 * n) << 20), ..Default::default() });
        }
        let p = PerfSummary::new(samples.clone(), &records, vec![]);
        assert_eq!(p.leaks.len(), 1, "{:?}", p.leaks);
        assert_eq!((p.leaks[0].path.as_str(), p.leaks[0].passes, p.leaks[0].per_pass), ("3", 4, 4 << 20));
        assert!(p.text().contains("possible leak: 3 step 3 grew 4.0 MB on each of 4 passes"), "{}", p.text());
        // Flat memory is no leak.
        for s in &mut samples {
            s.memory = Some(50 << 20);
        }
        assert!(PerfSummary::new(samples, &records, vec![]).leaks.is_empty());
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(2048), "2.0 KB");
        assert_eq!(mb(3 << 20), "3.0 MB");
    }
}
