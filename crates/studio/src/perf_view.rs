//! The live Performance panel: the app in front, read about once a second, as four small
//! charts (CPU, memory, data, frames), and the findings of the last measured run.

use std::collections::VecDeque;
use std::time::Duration;

use orbit_driver::AppStats;
use orbit_runner::perf::{Sample, Sampler, bytes, mb};

/// About two minutes at one reading a second.
pub const KEEP: usize = 120;

/// One of the four charts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    Cpu,
    Memory,
    Data,
    Frames,
}

impl Measure {
    pub const ALL: [Measure; 4] = [Measure::Cpu, Measure::Memory, Measure::Data, Measure::Frames];

    pub fn title(self) -> &'static str {
        match self {
            Measure::Cpu => "CPU",
            Measure::Memory => "Memory",
            Measure::Data => "Data",
            Measure::Frames => "Frames",
        }
    }
}

/// What the panel shows.
#[derive(Debug, Default)]
pub struct PerfLive {
    samples: VecDeque<Sample>,
    sampler: Sampler,
    /// The app being read; another app starts the charts again.
    app: Option<String>,
    /// Why a measure is not shown, from the device.
    missing: Vec<String>,
    /// Why nothing could be read, when the last reading failed.
    pub error: Option<String>,
    /// The findings of the last run measured here.
    pub findings: Option<String>,
}

impl PerfLive {
    pub fn app(&self) -> Option<&str> {
        self.app.as_deref()
    }

    pub fn samples(&self) -> &VecDeque<Sample> {
        &self.samples
    }

    /// Empty charts, keeping the findings of the last run.
    pub fn restart(&mut self) {
        *self = PerfLive { findings: self.findings.take(), ..PerfLive::default() };
    }

    /// Read `app` from now on; charts of another app are cleared.
    pub fn follow(&mut self, app: Option<String>) {
        if app != self.app {
            *self = PerfLive { app, findings: self.findings.take(), ..PerfLive::default() };
        }
    }

    pub fn add(&mut self, at: Duration, stats: AppStats) {
        self.error = None;
        self.missing.clone_from(&stats.missing);
        if let Some(s) = self.sampler.add(at, stats) {
            if self.samples.len() == KEEP {
                self.samples.pop_front();
            }
            self.samples.push_back(s);
        }
    }

    /// The values of a chart, oldest first, or the reason it has none.
    pub fn series(&self, m: Measure) -> Result<Vec<f32>, String> {
        let pick = |s: &Sample| -> Option<f32> {
            match m {
                Measure::Cpu => s.cpu,
                Measure::Memory => s.memory.map(|m| m as f32),
                Measure::Data => Some((s.rx? + s.tx.unwrap_or(0)) as f32),
                Measure::Frames => s.frames.map(|f| f as f32),
            }
        };
        let v: Vec<f32> = self.samples.iter().filter_map(pick).collect();
        if v.is_empty()
            && let Some(why) = self.why_missing(m)
        {
            return Err(why);
        }
        Ok(v)
    }

    fn why_missing(&self, m: Measure) -> Option<String> {
        let key = match m {
            Measure::Cpu => "CPU",
            Measure::Memory => "memory",
            Measure::Data => "network",
            Measure::Frames => "frames",
        };
        self.missing.iter().find(|r| r.starts_with(key)).map(|r| {
            let reason = r.split_once(':').map_or(r.as_str(), |(_, b)| b.trim());
            reason.to_string()
        })
    }

    /// The value now, as it is shown big, and a line under it.
    pub fn now(&self, m: Measure) -> (String, String) {
        let Some(last) = self.samples.back() else { return ("—".into(), String::new()) };
        let total = |f: fn(&Sample) -> Option<u64>| self.samples.iter().filter_map(f).sum::<u64>();
        match m {
            Measure::Cpu => {
                let peak = self.samples.iter().filter_map(|s| s.cpu).fold(0.0, f32::max);
                match last.cpu {
                    Some(cpu) => (format!("{cpu:.0}%"), format!("peak {peak:.0}%")),
                    None => ("—".into(), String::new()),
                }
            }
            Measure::Memory => {
                let Some(now) = last.memory else { return ("—".into(), String::new()) };
                let first = self.samples.iter().find_map(|s| s.memory).unwrap_or(now);
                let change = now as i64 - first as i64;
                let sign = if change >= 0 { "+" } else { "−" };
                (mb(now), format!("{sign}{} since start", mb(change.unsigned_abs())))
            }
            Measure::Data => match last.rx {
                Some(rx) => (
                    format!("{}/s", bytes(rx + last.tx.unwrap_or(0))),
                    format!("{} in, {} out", bytes(total(|s| s.rx)), bytes(total(|s| s.tx))),
                ),
                None => ("—".into(), String::new()),
            },
            Measure::Frames => match last.frames {
                Some(f) => {
                    let slow: u32 = self.samples.iter().filter_map(|s| s.janky).sum();
                    let all: u32 = self.samples.iter().filter_map(|s| s.frames).sum();
                    (format!("{f} fps"), format!("{slow} of {all} slow"))
                }
                None => ("—".into(), String::new()),
            },
        }
    }

    /// Memory went up in most of the last readings by more than a little each time.
    pub fn growing(&self) -> bool {
        let last: Vec<u64> = self.samples.iter().rev().take(10).filter_map(|s| s.memory).collect();
        last.len() == 10 && last.windows(2).filter(|w| w[0] > w[1] + 512 * 1024).count() >= 7
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(sec: u64, mem_mb: u64, rx: Option<u64>) -> AppStats {
        AppStats {
            cpu_time: Some([(7, Duration::from_millis(sec * 300))].into()),
            cpu_at: None,
            net_process: None,
            servers: None,
            memory: Some(mem_mb << 20),
            rx,
            tx: rx.map(|r| r / 2),
            frames: None,
            missing: if rx.is_none() { vec!["network: not counted here".into()] } else { vec![] },
        }
    }

    #[test]
    fn readings_become_charts_and_values() {
        let mut p = PerfLive::default();
        p.follow(Some("com.example".into()));
        for s in 0..4 {
            p.add(Duration::from_secs(s), stats(s, 50 + s, Some(s * 1000)));
        }
        assert_eq!(p.samples().len(), 3);
        assert_eq!(p.now(Measure::Cpu).0, "30%");
        assert_eq!(p.now(Measure::Memory), ("53.0 MB".into(), "+2.0 MB since start".into()));
        assert_eq!(p.now(Measure::Data).0, "1.5 KB/s");
        assert_eq!(p.series(Measure::Frames), Ok(vec![]));
        // Another app starts again.
        p.follow(Some("com.other".into()));
        assert!(p.samples().is_empty());
    }

    #[test]
    fn a_measure_the_device_cannot_give_says_why() {
        let mut p = PerfLive::default();
        p.add(Duration::from_secs(0), stats(0, 50, None));
        p.add(Duration::from_secs(1), stats(1, 50, None));
        assert_eq!(p.series(Measure::Data), Err("not counted here".into()));
        assert_eq!(p.now(Measure::Data).0, "—");
    }

    #[test]
    fn steady_growth_is_noticed() {
        let mut p = PerfLive::default();
        for s in 0..12 {
            p.add(Duration::from_secs(s), stats(s, 50 + s, Some(0)));
        }
        assert!(p.growing());
        let mut flat = PerfLive::default();
        for s in 0..12 {
            flat.add(Duration::from_secs(s), stats(s, 50, Some(0)));
        }
        assert!(!flat.growing());
    }

    #[test]
    fn only_the_newest_readings_are_kept() {
        let mut p = PerfLive::default();
        for s in 0..(KEEP as u64 + 10) {
            p.add(Duration::from_secs(s), stats(s, 50, Some(0)));
        }
        assert_eq!(p.samples().len(), KEEP);
    }
}
