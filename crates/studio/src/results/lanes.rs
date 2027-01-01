//! The curves of the timeline.

use orbit_runner::perf::{self, Slow};

use super::Job;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    Cpu,
    Memory,
    Frames,
    Data,
}

impl Lane {
    pub const ALL: [Lane; 4] = [Lane::Cpu, Lane::Memory, Lane::Frames, Lane::Data];

    pub fn label(self) -> &'static str {
        match self {
            Lane::Cpu => "CPU",
            Lane::Memory => "Memory",
            Lane::Frames => "Frame time",
            Lane::Data => "Data",
        }
    }

    /// How the reasons for missing readings call it.
    pub fn word(self) -> &'static str {
        match self {
            Lane::Cpu => "CPU",
            Lane::Memory => "memory",
            Lane::Frames => "frames",
            Lane::Data => "network",
        }
    }

    pub fn text(self, value: f64) -> String {
        match self {
            Lane::Cpu => format!("{value:.0}%"),
            Lane::Memory => perf::mb(value as u64),
            Lane::Frames if value <= 0.0 => "still".into(),
            Lane::Frames => format!("{value:.0} ms"),
            Lane::Data => perf::bytes(value as u64),
        }
    }
}

/// One value a reading. CPU and data are what was used since the reading before, frame time is
/// the longest wait for a frame while the screen moved (0: it was still).
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    pub lane: Lane,
    /// Milliseconds from the start of the test, and the value.
    pub points: Vec<(u64, f64)>,
    /// The value at the top of the lane.
    pub top: f64,
    pub peak: f64,
    /// Frame time only: a longer one is slow.
    pub limit: Option<f64>,
    /// Why there are no points.
    pub missing: Option<String>,
    /// How long before and after its moment a reading holds.
    reach: u64,
    /// When the app ended: nothing before holds after it.
    ends: Vec<u64>,
}

/// Readings come once a second; a slow device needs longer.
fn reach(points: &[(u64, f64)]) -> u64 {
    let mut waits: Vec<u64> = points.windows(2).map(|w| w[1].0.saturating_sub(w[0].0)).collect();
    waits.sort_unstable();
    waits.get(waits.len() / 2).map_or(0, |usual| usual * 2).max(3000)
}

impl Curve {
    pub fn of(job: &Job, lane: Lane) -> Curve {
        let mut slow = Slow::default();
        let points: Vec<(u64, f64)> = job
            .perf
            .samples
            .iter()
            .filter_map(|s| {
                let value = match lane {
                    Lane::Cpu => f64::from(s.cpu?),
                    Lane::Memory => s.memory? as f64,
                    Lane::Frames => {
                        let longest = slow.moving(s.gaps.as_deref()?).into_iter().max().unwrap_or(0);
                        f64::from(longest) / 1000.0
                    }
                    Lane::Data => s.rx.zip(s.tx).map(|(a, b)| a.saturating_add(b))? as f64,
                };
                Some((s.at_ms, value))
            })
            .collect();
        let peak = points.iter().map(|p| p.1).fold(0.0, f64::max);
        let limit = job.target.filter(|_| lane == Lane::Frames).map(|t| perf::slow_after(t) / 1000.0);
        let least = match lane {
            Lane::Cpu => 100.0,
            _ => 1.0,
        };
        Curve {
            lane,
            top: (peak * 1.1).max(limit.unwrap_or(0.0) * 1.5).max(least),
            peak,
            limit,
            reach: reach(&points),
            ends: job.ends.iter().filter(|e| !e.helper).map(|e| e.at_ms).collect(),
            missing: points.is_empty().then(|| job.why_not(lane)),
            points,
        }
    }

    /// The readings that belong together: between two parts nothing was read, or the app ended.
    pub fn parts(&self) -> Vec<&[(u64, f64)]> {
        self.points.chunk_by(|a, b| self.holds(a.0, b.0)).collect()
    }

    /// Whether what was read at one of these times holds at the other.
    fn holds(&self, from: u64, to: u64) -> bool {
        to.saturating_sub(from) <= self.reach && !self.ends.iter().any(|e| from < *e && *e <= to)
    }

    /// The reading that covers this time. `None`: the app was not running, or nobody read.
    pub fn at(&self, ms: u64) -> Option<f64> {
        let next = self.points.iter().find(|p| p.0 >= ms).filter(|p| self.holds(ms, p.0));
        let last = || self.points.iter().rfind(|p| p.0 < ms).filter(|p| self.holds(p.0, ms));
        next.or_else(last).map(|p| p.1)
    }

    pub fn peak_text(&self) -> String {
        match self.lane {
            Lane::Frames if self.peak <= 0.0 => "nothing moved".into(),
            Lane::Frames => format!("longest {}", self.lane.text(self.peak)),
            Lane::Data => format!("most {}", self.lane.text(self.peak)),
            _ => format!("peak {}", self.lane.text(self.peak)),
        }
    }
}
