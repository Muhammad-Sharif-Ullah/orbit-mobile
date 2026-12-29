//! Performance while a flow runs: readings of the app turned into samples, and samples tied to
//! the steps that were running, to find leaks, slow and janky steps and heavy data use.

use std::collections::BTreeMap;
use std::time::Duration;

use orbit_driver::AppStats;
use serde::{Deserialize, Serialize};

use crate::StepRecord;

/// A frame later than this many refresh periods is janky.
const JANK_PERIODS: f64 = 1.5;
/// Longer gaps are an idle screen, not a slow frame.
const IDLE_GAP: Duration = Duration::from_millis(700);
/// A pass of a loop that adds more than this, several passes in a row, is a leak.
const LEAK_STEP: u64 = 1024 * 1024;
const LEAK_PASSES: usize = 3;

/// One moment of the app, since the reading before.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Sample {
    /// From the start of the flow.
    pub at_ms: u64,
    /// CPU used since the last sample, as a share of one core (can pass 100 on several cores).
    pub cpu: f32,
    pub memory: u64,
    /// Bytes since the last sample; `None` when the device cannot count them.
    pub rx: Option<u64>,
    pub tx: Option<u64>,
    /// Frames shown since the last sample, and how many of them were late.
    pub frames: Option<u32>,
    pub janky: Option<u32>,
}

/// Turns readings into samples. One per app and run.
#[derive(Debug, Default)]
pub struct Sampler {
    last: Option<(Duration, AppStats)>,
    /// The newest frame already counted.
    last_present: i64,
}

impl Sampler {
    /// A reading taken `at` after the start. The first reading only sets the baseline.
    pub fn add(&mut self, at: Duration, stats: AppStats) -> Option<Sample> {
        let frames = stats.frames.as_ref().map(|f| self.count_frames(f));
        let (then, before) = self.last.replace((at, stats.clone()))?;
        let wall = at.saturating_sub(then).as_secs_f64();
        if wall <= 0.0 {
            return None;
        }
        let cpu = stats.cpu_time.saturating_sub(before.cpu_time).as_secs_f64() / wall * 100.0;
        // A counter that went down was reset (the app restarted): count from zero.
        let delta = |now: Option<u64>, old: Option<u64>| match (now, old) {
            (Some(n), Some(o)) if n >= o => Some(n - o),
            (Some(n), _) => Some(n),
            _ => None,
        };
        Some(Sample {
            at_ms: at.as_millis() as u64,
            cpu: cpu as f32,
            memory: stats.memory,
            rx: delta(stats.rx, before.rx),
            tx: delta(stats.tx, before.tx),
            frames: frames.map(|f| f.0),
            janky: frames.map(|f| f.1),
        })
    }

    /// New frames and the late ones among them.
    fn count_frames(&mut self, f: &orbit_driver::Frames) -> (u32, u32) {
        let late = (f.refresh_ns as f64 * JANK_PERIODS) as i64;
        let idle = IDLE_GAP.as_nanos() as i64;
        let (mut new, mut janky) = (0, 0);
        let (mut prev, mut moving) = (None::<i64>, false);
        for &t in &f.presents {
            let gap = prev.map(|p| t - p);
            if t > self.last_present {
                new += 1;
                // Late only counts while something moves: a frame after a still screen is not
                // janky, nor is the first frame of an animation.
                if gap.is_some_and(|g| g > late && g < idle) && moving {
                    janky += 1;
                }
            }
            moving = gap.is_some_and(|g| g <= late);
            prev = Some(t);
        }
        if let Some(&t) = f.presents.iter().max() {
            self.last_present = self.last_present.max(t);
        }
        (new, janky)
    }
}

/// What one step did to the app.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StepPerf {
    pub path: String,
    pub label: String,
    pub duration_ms: u64,
    /// Memory after the step minus before, in bytes.
    pub memory_change: i64,
    pub cpu_peak: f32,
    pub bytes: u64,
    pub frames: u32,
    pub janky: u32,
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
    pub memory_start: u64,
    pub memory_peak: u64,
    pub memory_end: u64,
    pub cpu_peak: f32,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub frames: u32,
    pub janky: u32,
    /// Measures this device could not give, with the reason.
    pub missing: Vec<String>,
}

impl PerfSummary {
    pub fn new(samples: Vec<Sample>, records: &[StepRecord], mut missing: Vec<String>) -> Self {
        // A measure missing from one reading (the app was starting) but in others was measured.
        let had_net = samples.iter().any(|s| s.rx.is_some());
        let had_frames = samples.iter().any(|s| s.frames.is_some());
        missing.retain(|m| !(had_net && m.starts_with("network") || had_frames && m.starts_with("frames")));
        let memory_at = |ms: u64| -> Option<u64> {
            // The first reading at or after `ms`, else the last before it.
            samples.iter().find(|s| s.at_ms >= ms).or(samples.last()).map(|s| s.memory)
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
        let mut prev: Option<&Sample> = None;
        for s in &samples {
            // What happened since the last reading belongs to the step running in its middle,
            // so steps shorter than a reading never share one.
            let mid = (prev.map_or(0, |p| p.at_ms) + s.at_ms) / 2;
            let grew = prev.map_or(0, |p| s.memory as i64 - p.memory as i64);
            prev = Some(s);
            if let Some(i) = step_at(mid).or_else(|| step_at(s.at_ms)) {
                let st = &mut steps[i];
                st.memory_change += grew;
                st.cpu_peak = st.cpu_peak.max(s.cpu);
                st.bytes += s.rx.unwrap_or(0) + s.tx.unwrap_or(0);
                st.frames += s.frames.unwrap_or(0);
                st.janky += s.janky.unwrap_or(0);
            }
        }
        let leaks = find_leaks(records, &memory_at);
        let sum = |f: fn(&Sample) -> Option<u64>| samples.iter().filter_map(f).sum::<u64>();
        PerfSummary {
            memory_start: samples.first().map_or(0, |s| s.memory),
            memory_peak: samples.iter().map(|s| s.memory).max().unwrap_or(0),
            memory_end: samples.last().map_or(0, |s| s.memory),
            cpu_peak: samples.iter().map(|s| s.cpu).fold(0.0, f32::max),
            bytes_in: sum(|s| s.rx),
            bytes_out: sum(|s| s.tx),
            frames: samples.iter().filter_map(|s| s.frames).sum(),
            janky: samples.iter().filter_map(|s| s.janky).sum(),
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
        top(&self.steps, n, |s| u64::from(s.janky)).into_iter().filter(|s| s.janky > 0).collect()
    }

    pub fn heaviest_data(&self, n: usize) -> Vec<&StepPerf> {
        top(&self.steps, n, |s| s.bytes).into_iter().filter(|s| s.bytes > 0).collect()
    }

    /// Steps that added the most memory.
    pub fn memory_growth(&self, n: usize) -> Vec<&StepPerf> {
        top(&self.steps, n, |s| s.memory_change.max(0) as u64).into_iter().filter(|s| s.memory_change > 0).collect()
    }

    /// A few lines for the terminal.
    pub fn text(&self) -> String {
        let mut out = format!(
            "performance: memory {} → {} (peak {}), CPU peak {:.0}%, data {} in / {} out",
            mb(self.memory_start),
            mb(self.memory_end),
            mb(self.memory_peak),
            self.cpu_peak,
            bytes(self.bytes_in),
            bytes(self.bytes_out),
        );
        if self.frames > 0 {
            out.push_str(&format!(", {} frames, {} janky", self.frames, self.janky));
        }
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
            ("janky", self.jankiest(3)),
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
    if s.memory_change.unsigned_abs() >= 100 * 1024 {
        let sign = if s.memory_change > 0 { "+" } else { "−" };
        parts.push(format!("memory {sign}{}", mb(s.memory_change.unsigned_abs())));
    }
    if s.cpu_peak > 0.0 {
        parts.push(format!("CPU {:.0}%", s.cpu_peak));
    }
    if s.bytes > 0 {
        parts.push(bytes(s.bytes));
    }
    if s.janky > 0 {
        parts.push(format!("{} of {} frames janky", s.janky, s.frames));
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
            cpu_time: Duration::from_millis(cpu_ms),
            memory: mem_mb * 1024 * 1024,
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
        assert!((x.cpu - 50.0).abs() < 0.01, "{x:?}");
        assert_eq!((x.memory, x.rx, x.tx), (52 * 1024 * 1024, Some(4000), Some(400)));
        // The app restarted: its counters start again.
        let y = s.add(Duration::from_secs(3), stats(10, 40, 300)).unwrap_or_default();
        assert_eq!(y.rx, Some(300));
    }

    #[test]
    fn late_frames_are_janky_and_idle_gaps_are_not() {
        let mut s = Sampler::default();
        let ms = 1_000_000i64;
        let frames = |presents: Vec<i64>| AppStats {
            frames: Some(Frames { refresh_ns: 16_666_666, presents }),
            ..Default::default()
        };
        s.add(Duration::from_secs(1), frames(vec![0, 16 * ms]));
        // Two on time, one 50 ms late, then a 2 s pause (idle) and one more.
        let x = s
            .add(Duration::from_secs(2), frames(vec![16 * ms, 33 * ms, 50 * ms, 100 * ms, 2100 * ms]))
            .unwrap_or_default();
        assert_eq!((x.frames, x.janky), (Some(4), Some(1)));
        // Frames already counted are not counted again.
        let y = s.add(Duration::from_secs(3), frames(vec![100 * ms, 2100 * ms])).unwrap_or_default();
        assert_eq!(y.frames, Some(0));
    }

    #[test]
    fn samples_belong_to_the_running_step() {
        let samples = vec![
            Sample { at_ms: 1000, memory: 50 << 20, cpu: 10.0, rx: Some(0), ..Default::default() },
            Sample { at_ms: 2000, memory: 50 << 20, cpu: 90.0, rx: Some(800_000), ..Default::default() },
            Sample { at_ms: 3000, memory: 80 << 20, cpu: 20.0, rx: Some(0), ..Default::default() },
        ];
        let records = vec![rec("1", 0, 1200), rec("2", 1200, 1700)];
        let p = PerfSummary::new(samples, &records, vec!["network: none once".into(), "frames: none".into()]);
        assert_eq!(p.missing, ["frames: none"]);
        let two = &p.steps[1];
        assert_eq!((two.cpu_peak, two.bytes), (90.0, 800_000));
        assert_eq!(two.memory_change, 30 << 20);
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
            samples.push(Sample { at_ms: n * 1000, memory: (50 + 4 * n) << 20, ..Default::default() });
        }
        let p = PerfSummary::new(samples.clone(), &records, vec![]);
        assert_eq!(p.leaks.len(), 1, "{:?}", p.leaks);
        assert_eq!((p.leaks[0].path.as_str(), p.leaks[0].passes, p.leaks[0].per_pass), ("3", 4, 4 << 20));
        assert!(p.text().contains("possible leak: 3 step 3 grew 4.0 MB on each of 4 passes"), "{}", p.text());
        // Flat memory is no leak.
        for s in &mut samples {
            s.memory = 50 << 20;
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
