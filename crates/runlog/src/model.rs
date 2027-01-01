//! What the files hold.

use orbit_core::secrets::Secrets;
use orbit_core::{DeviceId, FlowStatus, Platform, RunEvent, Size};
use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = "orbit.run.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Done,
}

/// `run.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunFile {
    pub schema: String,
    pub title: String,
    /// UTC, RFC 3339.
    pub started: String,
    pub duration_ms: u64,
    pub state: State,
    /// Whether the run stays when the next one starts.
    pub keep: bool,
    pub command: String,
    /// The Orbit that made it.
    pub version: String,
    /// Frames per second the app should reach; `None`: what the screen can show.
    pub target_fps: Option<u32>,
    pub pid: u32,
    /// Why nothing more was saved from some moment on.
    pub stopped: Option<String>,
    pub devices: Vec<DeviceFile>,
    pub jobs: Vec<JobFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceFile {
    pub id: DeviceId,
    pub name: String,
    pub platform: Platform,
    pub os_version: String,
    /// A simulator or emulator.
    pub simulator: bool,
    pub screen: Option<Size>,
    /// The screen's refresh period in microseconds.
    pub refresh_us: Option<u32>,
}

/// One test, one data row, one attempt on one device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobFile {
    /// 0: it never started, `message` says why.
    pub job: u64,
    pub device: DeviceId,
    pub flow: String,
    pub row: Option<String>,
    pub attempt: u32,
    pub app: Option<String>,
    pub app_version: Option<String>,
    /// From the start of the run.
    pub started_ms: u64,
    /// `None`: it had not finished.
    pub result: Option<FlowStatus>,
    pub message: Option<String>,
    pub duration_ms: u64,
    pub totals: Totals,
    /// What could not be measured, with the reason.
    pub missing: Vec<String>,
    /// Its pictures and videos, inside the folder of the run.
    pub folder: Option<String>,
}

/// `None`: not measured.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Totals {
    pub memory_peak: Option<u64>,
    pub cpu_peak: Option<f32>,
    pub bytes_in: Option<u64>,
    pub bytes_out: Option<u64>,
    pub frames: Option<u32>,
    /// Frames slower than the target of the run.
    pub slow: Option<u32>,
}

/// One line of `events.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct At {
    /// From the start of the run.
    pub at_ms: u64,
    pub event: RunEvent,
}

impl RunFile {
    /// Take in one event, its paths already inside the folder of the run.
    pub(crate) fn apply(&mut self, at_ms: u64, event: &RunEvent) {
        self.duration_ms = self.duration_ms.max(at_ms);
        match event {
            RunEvent::Device { info } if !self.devices.iter().any(|d| d.id == info.id) => {
                self.devices.push(DeviceFile {
                    id: info.id.clone(),
                    name: info.name.clone(),
                    platform: info.platform,
                    os_version: info.os_version.clone(),
                    simulator: info.is_emulator,
                    screen: None,
                    refresh_us: None,
                });
            }
            RunEvent::JobStarted { job, device, flow, row, attempt, app, app_version } => self.jobs.push(JobFile {
                job: *job,
                device: device.clone(),
                flow: flow.clone(),
                row: row.clone(),
                attempt: *attempt,
                app: app.clone(),
                app_version: app_version.clone(),
                started_ms: at_ms,
                result: None,
                message: None,
                duration_ms: 0,
                totals: Totals::default(),
                missing: Vec::new(),
                folder: None,
            }),
            RunEvent::Screen { job, device, picture, elements, screen, .. } => {
                if let Some(d) = self.device(device) {
                    d.screen = d.screen.or(*screen);
                }
                self.found(*job, picture.as_ref().or(elements.as_ref()));
            }
            RunEvent::Artifact { job, path, .. } => self.found(*job, Some(path)),
            RunEvent::AppLog { job, file, .. } => self.found(*job, file.as_ref()),
            RunEvent::PerfSample { job, device, cpu, memory, rx, tx, frames, janky, refresh_us, .. } => {
                if let Some(d) = self.device(device) {
                    d.refresh_us = d.refresh_us.or(*refresh_us);
                }
                if let Some(j) = self.job(*job) {
                    let t = &mut j.totals;
                    t.memory_peak = t.memory_peak.max(*memory);
                    t.cpu_peak = match (t.cpu_peak, *cpu) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    for (sum, more) in [(&mut t.bytes_in, rx), (&mut t.bytes_out, tx)] {
                        *sum = more.map(|m| sum.unwrap_or(0).saturating_add(m)).or(*sum);
                    }
                    for (sum, more) in [(&mut t.frames, frames), (&mut t.slow, janky)] {
                        *sum = more.map(|m| sum.unwrap_or(0).saturating_add(m)).or(*sum);
                    }
                }
            }
            RunEvent::NotMeasured { job, missing, .. } => {
                if let Some(j) = self.job(*job) {
                    j.missing.clone_from(missing);
                }
            }
            RunEvent::JobFinished { job, status, duration_ms, message, .. } => {
                if let Some(j) = self.job(*job) {
                    j.result = Some(*status);
                    j.duration_ms = *duration_ms;
                    j.message.clone_from(message);
                }
            }
            _ => {}
        }
    }

    fn device(&mut self, id: &DeviceId) -> Option<&mut DeviceFile> {
        self.devices.iter_mut().find(|d| &d.id == id)
    }

    fn job(&mut self, job: u64) -> Option<&mut JobFile> {
        self.jobs.iter_mut().rev().find(|j| j.job == job)
    }

    /// A file of a job shows where its folder is.
    fn found(&mut self, job: u64, file: Option<&String>) {
        let Some(j) = self.job(job).filter(|j| j.folder.is_none()) else { return };
        let Some(dir) = file.map(std::path::Path::new).filter(|p| p.is_relative()).and_then(|p| p.parent()) else {
            return;
        };
        let dir = if dir.ends_with("steps") { dir.parent().unwrap_or(dir) } else { dir };
        j.folder = Some(dir.display().to_string());
    }

    pub(crate) fn hide(&mut self, secrets: &Secrets) {
        for text in [&mut self.title, &mut self.command] {
            *text = secrets.hide(text);
        }
        for j in &mut self.jobs {
            j.flow = secrets.hide(&j.flow);
            for text in j.row.iter_mut().chain(&mut j.message).chain(&mut j.missing) {
                *text = secrets.hide(text);
            }
        }
    }
}

/// Hide secrets in what people wrote or read. Ids, paths and words of the format stay: hiding a
/// password like `failed` there would break the file.
pub(crate) fn hide(event: &mut RunEvent, secrets: &Secrets) {
    let texts: Vec<&mut String> = match event {
        RunEvent::JobStarted { flow, row, .. } => std::iter::once(flow).chain(row).collect(),
        RunEvent::StepStarted { label, .. } => vec![label],
        RunEvent::StepFinished { label, message, .. } => std::iter::once(label).chain(message).collect(),
        RunEvent::JobFinished { flow, message, .. } => std::iter::once(flow).chain(message).collect(),
        RunEvent::Log { message, .. } => vec![message],
        RunEvent::Screen { missing, .. } => missing.iter_mut().collect(),
        RunEvent::NotMeasured { missing, .. } => missing.iter_mut().collect(),
        RunEvent::DeviceState { message, .. } => message.iter_mut().collect(),
        RunEvent::ApiCall { url, error, .. } => std::iter::once(url).chain(error).collect(),
        RunEvent::AppEnded { how, .. } => vec![how],
        RunEvent::AppLog { missing, .. } => missing.iter_mut().collect(),
        RunEvent::RunStarted { .. }
        | RunEvent::Device { .. }
        | RunEvent::Touch { .. }
        | RunEvent::Artifact { .. }
        | RunEvent::PerfSample { .. }
        | RunEvent::AppStarted { .. }
        | RunEvent::RunFinished { .. } => Vec::new(),
    };
    for t in texts {
        *t = secrets.hide(t);
    }
}
