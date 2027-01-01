//! What the app itself told during a test: its log, its API calls, how it started and ended, and
//! the servers it was connected to.

use std::path::{Path, PathBuf};

use orbit_core::RunEvent;
use orbit_driver::LogLevel;
use orbit_runlog::Log;

use super::job::inside;

/// One API call. The app told of it when it was over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub at_ms: u64,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub ms: Option<u64>,
    pub sent: Option<u64>,
    pub received: Option<u64>,
    pub error: Option<String>,
}

impl Call {
    pub fn failed(&self) -> bool {
        self.error.is_some() || self.status.is_some_and(|s| s >= 400)
    }

    /// "401", or why there was no answer.
    pub fn result(&self) -> String {
        match (self.status, &self.error) {
            (Some(status), _) => status.to_string(),
            (None, Some(why)) => why.clone(),
            (None, None) => "no status given".into(),
        }
    }

    /// When it began, as far as the app said.
    pub fn from_ms(&self) -> u64 {
        self.at_ms.saturating_sub(self.ms.unwrap_or(0))
    }

    /// "180 ms", "2.4 s".
    pub fn took(&self) -> String {
        match self.ms {
            None => "–".into(),
            Some(ms) if ms < 1000 => format!("{ms} ms"),
            Some(ms) => format!("{:.1} s", ms as f64 / 1000.),
        }
    }

    /// "POST …/login (401)".
    pub fn short(&self) -> String {
        let path = self.url.split_once("://").map_or(self.url.as_str(), |(_, rest)| rest);
        let place = match path.trim_end_matches('/').rsplit_once('/') {
            Some((before, last)) if !before.is_empty() => format!("…/{last}"),
            _ => path.to_string(),
        };
        format!("{} {place} ({})", self.method, self.result())
    }
}

/// Seen connected in the readings from `first_ms` to `last_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub address: String,
    pub first_ms: u64,
    pub last_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    pub at_ms: u64,
    pub crash: bool,
    pub how: String,
    /// Only a process beside the app's main one.
    pub helper: bool,
}

/// The file of the app's log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppLogFile {
    pub file: Option<PathBuf>,
    /// Why there is none, or why a part is missing.
    pub missing: Option<String>,
}

/// One line of the Logs tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub at_ms: u64,
    pub text: String,
    pub bad: bool,
    /// The app wrote it, not Orbit.
    pub app: bool,
}

/// Whose lines the Logs tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    #[default]
    All,
    App,
    Orbit,
}

impl Show {
    pub const ALL: [Show; 3] = [Show::All, Show::App, Show::Orbit];

    pub fn label(self) -> &'static str {
        match self {
            Show::All => "All",
            Show::App => "App",
            Show::Orbit => "Orbit",
        }
    }
}

/// The lines of an `app.log`.
pub fn read(file: &Path) -> Result<Vec<LogLine>, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let mut last = 0;
    let line = |text: &str| {
        let read = part(text);
        last = read.as_ref().map_or(last, |l| l.at_ms);
        // Orbit's own words about the log.
        read.unwrap_or_else(|| LogLine { at_ms: last, text: text.into(), bad: false, app: true })
    };
    Ok(String::from_utf8_lossy(&bytes).lines().map(line).collect())
}

/// "1.250 E flutter: text"
fn part(line: &str) -> Option<LogLine> {
    let (time, rest) = line.split_once(' ')?;
    let (level, text) = rest.split_once(' ')?;
    let (sec, ms) = time.split_once('.')?;
    let at_ms = sec.parse::<u64>().ok()?.checked_mul(1000)?.checked_add(ms.parse().ok()?)?;
    let level = level.chars().next().filter(|_| level.len() == 1).and_then(LogLevel::from_letter)?;
    Some(LogLine { at_ms, text: text.into(), bad: level == LogLevel::Error, app: true })
}

/// API calls that start so close to each other that the timeline shows them as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallGroup {
    /// Place of the first one in the job's calls.
    pub first: usize,
    pub count: usize,
    pub failed: usize,
    pub from_ms: u64,
    pub to_ms: u64,
}

/// The calls in groups that start within `near_ms`, by their start.
pub fn call_groups(calls: &[Call], near_ms: u64) -> Vec<CallGroup> {
    let mut order: Vec<usize> = (0..calls.len()).collect();
    order.sort_by_key(|i| calls[*i].from_ms());
    let mut groups: Vec<CallGroup> = Vec::new();
    for i in order {
        let (from, to, failed) = (calls[i].from_ms(), calls[i].at_ms, usize::from(calls[i].failed()));
        match groups.last_mut() {
            Some(g) if from - g.from_ms <= near_ms => {
                (g.count, g.failed, g.to_ms) = (g.count + 1, g.failed + failed, g.to_ms.max(to));
            }
            _ => groups.push(CallGroup { first: i, count: 1, failed, from_ms: from, to_ms: to }),
        }
    }
    groups
}

/// Both logs as one, by time.
pub fn lines(orbit: &[LogLine], app: &[LogLine], show: Show, only_problems: bool) -> Vec<LogLine> {
    let orbit = orbit.iter().filter(|_| show != Show::App);
    let app = app.iter().filter(|_| show != Show::Orbit);
    let mut all: Vec<LogLine> = orbit.chain(app).filter(|l| l.bad || !only_problems).cloned().collect();
    all.sort_by_key(|l| l.at_ms);
    all
}

/// How an app tells of its API calls, for a run without any.
pub const HOW_TO_CALLS: &str = "The app told of no API calls. It can: one line in its log for each call, like \
     ORBIT_NET {\"method\":\"GET\",\"url\":\"https://api.example.com/items\",\"status\":200,\"ms\":120}. \
     docs/NETWORK_LINES.md shows how, also for Flutter.";

pub(super) const WITHOUT: &str = "this run was made without it";
const NOT_YET: &str = "nothing was written yet";

/// Where the log of a job is. A run that is under way or was cut off has it without saying so.
pub(super) fn file_of(log: &Log, dir: &Path, at: usize) -> AppLogFile {
    let Some(job) = log.run.jobs.get(at) else { return AppLogFile::default() };
    let told = log.events.iter().rev().find_map(|e| match &e.event {
        RunEvent::AppLog { job: j, file, missing, .. } if *j == job.job => Some((file, missing)),
        _ => None,
    });
    if let Some((file, missing)) = told {
        let why = |m: &String| m.strip_prefix("app log: ").unwrap_or(m).to_string();
        return AppLogFile { file: file.as_deref().and_then(|f| inside(dir, f)), missing: missing.as_ref().map(why) };
    }
    // The test is under way, or its run was cut off.
    let again = if job.attempt > 1 { format!("attempt{}-", job.attempt) } else { String::new() };
    let file = job.folder.as_deref().and_then(|f| inside(dir, f)).map(|f| f.join(format!("{again}app.log")));
    let file = file.filter(|f| f.is_file());
    let missing = file.is_none().then(|| if job.result.is_some() { WITHOUT } else { NOT_YET }.to_string());
    AppLogFile { file, missing }
}
