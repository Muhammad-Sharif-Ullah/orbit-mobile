//! One attempt of one test on one device, with every time counted from its start.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use orbit_core::{FlowStatus, Moment, Point, RunEvent, Size, StepStatus, TouchKind};
use orbit_runlog::{DeviceFile, JobFile, Log, State};
use orbit_runner::StepRecord;
use orbit_runner::perf::{self, PerfSummary, Sample, Slow};

use super::app::{self, AppLogFile, Call, End, LogLine, Server};
use super::{Lane, device, device_name, rate};
use crate::runview::cleans_up;
use crate::timing;

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub path: String,
    pub label: String,
    pub at_ms: u64,
    /// `None`: it had not ended when the record did.
    pub end_ms: Option<u64>,
    /// Its own time, without the wait for its picture.
    pub took_ms: u64,
    pub status: Option<StepStatus>,
    pub message: Option<String>,
    /// It holds no other steps.
    pub leaf: bool,
}

impl Step {
    pub fn failed(&self) -> bool {
        matches!(self.status, Some(StepStatus::Failed | StepStatus::Error))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Touch {
    pub at_ms: u64,
    pub kind: TouchKind,
    pub at: Point,
    pub to: Option<Point>,
    pub screen: Option<Size>,
}

/// What the screen showed.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub at_ms: u64,
    pub path: String,
    pub moment: Moment,
    pub picture: Option<PathBuf>,
    pub elements: Option<PathBuf>,
    pub screen: Option<Size>,
    /// Why there is no picture.
    pub missing: Option<String>,
    /// The touch that came right after it, as a place in `Job::touches`.
    pub touch: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub file: JobFile,
    pub device: Option<DeviceFile>,
    /// The device's name for people.
    pub name: String,
    pub steps: Vec<Step>,
    pub touches: Vec<Touch>,
    pub shots: Vec<Shot>,
    /// Orbit's own.
    pub lines: Vec<LogLine>,
    pub app_log: AppLogFile,
    pub calls: Vec<Call>,
    pub servers: Vec<Server>,
    pub ends: Vec<End>,
    pub videos: Vec<PathBuf>,
    /// Slow frames in it are counted at `target`.
    pub perf: PerfSummary,
    /// Frames per second to reach; `None` when neither the run nor the screen says.
    pub target: Option<f64>,
    /// The run it is in is not over.
    goes_on: bool,
}

const NOT_STARTED: &str = "it did not start";
const RUNNING: &str = "it is still running";

/// A number, or why there is none.
pub type Cell = Result<String, String>;

impl Job {
    /// `target`: what the person chose, else what the run was made with, else what the screen shows.
    pub fn read(log: &Log, dir: &Path, at: usize, target: Option<u32>) -> Option<Job> {
        let file = log.run.jobs.get(at)?.clone();
        let device = device(&log.run, &file).cloned();
        let mut j = Job {
            name: device_name(&log.run, &file),
            target: target.or(log.run.target_fps).map(f64::from),
            file,
            device,
            steps: Vec::new(),
            touches: Vec::new(),
            shots: Vec::new(),
            lines: Vec::new(),
            app_log: app::file_of(log, dir, at),
            calls: Vec::new(),
            servers: Vec::new(),
            ends: Vec::new(),
            videos: Vec::new(),
            perf: PerfSummary::default(),
            goes_on: log.run.state == State::Running && !log.interrupted,
        };
        if !j.started() {
            let bad = j.file.result != Some(FlowStatus::Skipped);
            j.lines.extend(j.file.message.clone().map(|text| LogLine { at_ms: 0, text, bad, app: false }));
        }
        let mut samples = Vec::new();
        for e in &log.events {
            j.take(e.at_ms.saturating_sub(j.file.started_ms), &e.event, dir, &mut samples);
        }
        let paths: Vec<String> = j.steps.iter().map(|s| s.path.clone()).collect();
        for s in &mut j.steps {
            s.leaf = !paths.iter().any(|p| p.strip_prefix(s.path.as_str()).is_some_and(|r| r.starts_with(['.', '['])));
        }
        let refresh = j.device.as_ref().and_then(|d| d.refresh_us).or(samples.iter().find_map(|s| s.refresh_us));
        j.target = j.target.or(refresh.filter(|us| *us > 0).map(|us| 1_000_000.0 / f64::from(us)));
        let mut slow = Slow::default();
        for s in &mut samples {
            s.janky = s.gaps.as_deref().zip(j.target).map(|(gaps, fps)| slow.count(gaps, fps));
        }
        let records: Vec<StepRecord> = j.steps.iter().filter_map(record).collect();
        j.perf = PerfSummary::new(samples, &records, j.file.missing.clone());
        Some(j)
    }

    fn take(&mut self, at_ms: u64, event: &RunEvent, dir: &Path, samples: &mut Vec<Sample>) {
        let mine = self.file.job;
        match event {
            RunEvent::StepStarted { job, path, label, .. } if *job == mine => self.steps.push(Step {
                path: path.clone(),
                label: label.clone(),
                at_ms,
                end_ms: None,
                took_ms: 0,
                status: None,
                message: None,
                leaf: true,
            }),
            RunEvent::StepFinished { job, path, label, status, duration_ms, message, .. } if *job == mine => {
                let open = self.steps.iter_mut().rev().find(|s| &s.path == path && s.end_ms.is_none());
                let (end_ms, status, message) = (Some(at_ms), Some(*status), message.clone());
                match open {
                    Some(s) => {
                        (s.end_ms, s.status, s.message, s.took_ms) = (end_ms, status, message, *duration_ms);
                    }
                    // A step that was skipped only has an end.
                    None => self.steps.push(Step {
                        path: path.clone(),
                        label: label.clone(),
                        at_ms: at_ms.saturating_sub(*duration_ms),
                        end_ms,
                        took_ms: *duration_ms,
                        status,
                        message,
                        leaf: true,
                    }),
                }
            }
            RunEvent::Screen { job, path, moment, picture, elements, screen, missing, .. } if *job == mine => {
                self.shots.push(Shot {
                    at_ms,
                    path: path.clone(),
                    moment: *moment,
                    picture: picture.as_deref().and_then(|p| inside(dir, p)),
                    elements: elements.as_deref().and_then(|p| inside(dir, p)),
                    screen: *screen,
                    missing: missing.clone(),
                    touch: None,
                });
            }
            RunEvent::Touch { job, kind, at, to, screen, .. } if *job == mine => {
                if let Some(shot) = self.shots.last_mut().filter(|s| s.moment == Moment::Touch && s.touch.is_none()) {
                    shot.touch = Some(self.touches.len());
                }
                self.touches.push(Touch { at_ms, kind: *kind, at: *at, to: *to, screen: *screen });
            }
            RunEvent::PerfSample {
                job, at_ms, cpu, memory, rx, tx, frames, janky, gaps, refresh_us, servers, ..
            } if *job == mine => {
                samples.push(Sample {
                    at_ms: *at_ms,
                    cpu: *cpu,
                    memory: *memory,
                    rx: *rx,
                    tx: *tx,
                    frames: *frames,
                    janky: *janky,
                    gaps: gaps.clone(),
                    refresh_us: *refresh_us,
                    servers: servers.clone(),
                });
                for address in servers {
                    match self.servers.iter_mut().find(|s| &s.address == address) {
                        Some(s) => s.last_ms = *at_ms,
                        None => {
                            let (first_ms, last_ms) = (*at_ms, *at_ms);
                            self.servers.push(Server { address: address.clone(), first_ms, last_ms });
                        }
                    }
                }
            }
            RunEvent::Log { job, message, .. } if *job == mine => self.line(at_ms, message.clone(), false),
            RunEvent::Artifact { job, kind, path, .. } if *job == mine => {
                self.line(at_ms, format!("saved {kind}: {path}"), false);
                if kind == "video" {
                    self.videos.extend(inside(dir, path));
                }
            }
            RunEvent::JobFinished { job, message: Some(m), status, .. } if *job == mine => {
                self.line(at_ms, m.clone(), !status.is_ok());
            }
            RunEvent::ApiCall { job, at_ms, method, url, status, ms, sent, received, error, .. } if *job == mine => {
                self.calls.push(Call {
                    at_ms: *at_ms,
                    method: method.clone(),
                    url: url.clone(),
                    status: *status,
                    ms: *ms,
                    sent: *sent,
                    received: *received,
                    error: error.clone(),
                });
            }
            RunEvent::AppStarted { job, at_ms, took_ms, .. } if *job == mine => {
                self.line(*at_ms, format!("The app showed its first screen {took_ms} ms after its start"), false);
            }
            RunEvent::AppEnded { job, at_ms, crash, how, helper, .. } if *job == mine => {
                self.line(*at_ms, how.clone(), *crash);
                self.ends.push(End { at_ms: *at_ms, crash: *crash, how: how.clone(), helper: *helper });
            }
            _ => {}
        }
    }

    fn line(&mut self, at_ms: u64, text: String, bad: bool) {
        self.lines.push(LogLine { at_ms, text, bad, app: false });
    }

    /// Where the timeline ends.
    pub fn end_ms(&self) -> u64 {
        let ends = self.steps.iter().map(|s| s.end_ms.unwrap_or(s.at_ms));
        let last = ends.chain(self.shots.iter().map(|s| s.at_ms)).max().unwrap_or(0);
        last.max(self.file.duration_ms).max(1)
    }

    pub fn leaves(&self) -> impl Iterator<Item = (usize, &Step)> {
        self.steps.iter().enumerate().filter(|(_, s)| s.leaf)
    }

    /// The step under way at this time, else the one before.
    pub fn step_at(&self, ms: u64) -> Option<usize> {
        self.leaves().filter(|(_, s)| s.at_ms <= ms).last().or(self.leaves().next()).map(|(i, _)| i)
    }

    /// The newest picture at this time.
    pub fn shot_at(&self, ms: u64) -> Option<usize> {
        self.shots.iter().rposition(|s| s.at_ms <= ms)
    }

    /// The best picture of one step: the one of its failure, else its last.
    pub fn shot_of(&self, path: &str) -> Option<usize> {
        self.shots.iter().rposition(|s| s.path == path)
    }

    /// Where to put the marker for a step: at its picture, else at its end.
    pub fn moment_of(&self, step: usize) -> u64 {
        let Some(s) = self.steps.get(step) else { return 0 };
        let end = s.end_ms.unwrap_or(u64::MAX);
        let shot = self.shots.iter().rfind(|x| x.path == s.path && x.at_ms >= s.at_ms && x.at_ms <= end);
        shot.map(|x| x.at_ms).or(s.end_ms).unwrap_or(s.at_ms)
    }

    pub fn failed_step(&self) -> Option<usize> {
        let failed = || self.leaves().filter(|(_, s)| s.failed());
        let why = failed().filter(|(_, s)| !cleans_up(&s.path)).last().or(failed().last());
        why.map(|(i, _)| i)
    }

    pub fn started(&self) -> bool {
        self.file.job != 0
    }

    pub fn passed(&self) -> bool {
        self.file.result.is_some_and(|r| r.is_ok())
    }

    /// The test goes on now.
    pub fn running(&self) -> bool {
        self.goes_on && self.file.result.is_none()
    }

    /// "Passed", "Failed at step 5".
    pub fn result(&self) -> String {
        match self.file.result {
            None if self.running() => "Running".into(),
            None => "Did not finish".into(),
            Some(r) if !self.started() && r != FlowStatus::Skipped => "Not started".into(),
            Some(r) => {
                let failed = self.failed_step().and_then(|i| self.steps.get(i));
                ended(r, failed.map(|s| s.path.as_str()))
            }
        }
    }

    pub fn time(&self) -> Cell {
        match self.file.result {
            None if self.running() => Err(RUNNING.into()),
            None => Err("the run ended before this test did".into()),
            Some(_) if !self.started() => Err(NOT_STARTED.into()),
            Some(_) => Ok(timing::text(Duration::from_millis(self.file.duration_ms))),
        }
    }

    pub fn cpu_peak(&self) -> Cell {
        self.perf.cpu_peak.map(|c| format!("{c:.0}%")).ok_or_else(|| self.why_not(Lane::Cpu))
    }

    pub fn memory_peak(&self) -> Cell {
        self.perf.memory_peak.map(perf::mb).ok_or_else(|| self.why_not(Lane::Memory))
    }

    pub fn received(&self) -> Cell {
        self.perf.bytes_in.map(perf::bytes).ok_or_else(|| self.why_not(Lane::Data))
    }

    pub fn sent(&self) -> Cell {
        self.perf.bytes_out.map(perf::bytes).ok_or_else(|| self.why_not(Lane::Data))
    }

    /// "3 of 240".
    pub fn slow_frames(&self) -> Cell {
        match (self.perf.janky, self.perf.frames) {
            (Some(slow), Some(all)) => Ok(slow_of(slow, all)),
            _ => Err(self.why_not(Lane::Frames)),
        }
    }

    /// Frames per second while something moved.
    pub fn fps(&self) -> Cell {
        let mut slow = Slow::default();
        let moving: Vec<u32> =
            self.perf.samples.iter().filter_map(|s| s.gaps.as_deref()).flat_map(|g| slow.moving(g)).collect();
        match perf::fps(&moving) {
            Some(fps) => Ok(format!("{fps:.0} FPS")),
            None if self.perf.frames.is_some() => Err("nothing on the screen moved long enough".into()),
            None => Err(self.why_not(Lane::Frames)),
        }
    }

    /// Why there is no number for this.
    pub fn why_not(&self, lane: Lane) -> String {
        if !self.started() {
            return NOT_STARTED.into();
        }
        // Too few readings so far say nothing of what is to come.
        if self.running() && self.file.missing.is_empty() {
            return RUNNING.into();
        }
        self.reason(lane.word())
            .or_else(|| self.reason("performance"))
            .unwrap_or_else(|| "this run has no reading of it".into())
    }

    /// Why some or all readings lack this measure, when one does.
    pub fn reason(&self, what: &str) -> Option<String> {
        self.perf.missing.iter().find_map(|m| Some(m.strip_prefix(what)?.strip_prefix(": ")?.to_string()))
    }

    /// Why no servers are listed.
    pub fn why_no_servers(&self) -> String {
        if self.perf.bytes_in.is_none() {
            return format!("Not available: {}", self.why_not(Lane::Data));
        }
        if let Some(why) = self.reason("servers") {
            return format!("Not available: {why}");
        }
        match self.app_log.missing.as_deref() {
            Some(app::WITHOUT) => format!("Not available: {}", app::WITHOUT),
            _ => "No connection was seen. One shorter than a second can be missed.".into(),
        }
    }

    /// Why no API calls are listed.
    pub fn why_no_calls(&self) -> String {
        match (&self.app_log.file, &self.app_log.missing) {
            (None, Some(why)) => format!("API calls are read from the app's log, and there is none: {why}"),
            _ => app::HOW_TO_CALLS.into(),
        }
    }

    /// What the screen can show, in frames per second.
    pub fn rate(&self) -> Option<u32> {
        rate(self.device.as_ref().and_then(|d| d.refresh_us))
    }
}

fn record(s: &Step) -> Option<StepRecord> {
    Some(StepRecord {
        path: s.path.clone(),
        label: s.label.clone(),
        depth: 0,
        status: s.status?,
        started: Duration::from_millis(s.at_ms),
        duration: Duration::from_millis(s.took_ms),
        message: s.message.clone(),
        screenshot: None,
    })
}

/// A file of the run. Nothing outside its folder is ever opened.
pub(super) fn inside(dir: &Path, path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| dir.join(p))
}

/// How a test ended on a device; `failed`: the step it failed at.
pub(crate) fn ended(result: FlowStatus, failed: Option<&str>) -> String {
    match (result, failed) {
        (FlowStatus::Flaky, _) => "Passed on a retry".into(),
        (r, Some(step)) if !r.is_ok() && r != FlowStatus::Cancelled => format!("Failed at step {step}"),
        (r, _) => capital(r.label()),
    }
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// "3 of 240", or "still" when nothing was drawn.
pub fn slow_of(slow: u32, all: u32) -> String {
    if all == 0 {
        return "still".into();
    }
    format!("{slow} of {all}")
}
