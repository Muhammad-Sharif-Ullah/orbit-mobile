//! The run panel's state, built only from [`RunEvent`]s: the same stream `orbit run --json`
//! prints. The desktop app renders this; tests drive it with recorded events.

use std::collections::BTreeMap;

use orbit_core::{DeviceId, FlowStatus, RunEvent, StepStatus};

#[derive(Debug, Clone, PartialEq)]
pub struct StepView {
    pub path: String,
    pub label: String,
    /// `None` while running.
    pub status: Option<StepStatus>,
    pub duration_ms: u64,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobView {
    pub job: u64,
    pub device: DeviceId,
    pub flow: String,
    pub row: Option<String>,
    pub attempt: u32,
    /// `None` while running.
    pub status: Option<FlowStatus>,
    pub steps: Vec<StepView>,
    pub duration_ms: u64,
    pub message: Option<String>,
    pub screenshots: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunView {
    pub jobs: Vec<JobView>,
    pub total_jobs: usize,
    /// Last known state per device ("ready", "unhealthy: ...").
    pub devices: BTreeMap<DeviceId, String>,
    pub finished: bool,
    pub log: Vec<String>,
}

/// A step of `teardown`. It runs whatever happened, so its failure explains nothing when another
/// step failed too.
pub(crate) fn cleans_up(path: &str) -> bool {
    path.starts_with("teardown.")
}

impl JobView {
    /// The step that made this run fail.
    pub fn failed_step(&self) -> Option<&StepView> {
        let failed =
            || self.steps.iter().rev().filter(|s| matches!(s.status, Some(StepStatus::Failed | StepStatus::Error)));
        failed().find(|s| !cleans_up(&s.path)).or(failed().next())
    }

    /// Why it failed, with the device's name in place of its id.
    pub fn reason(&self, device: &str) -> Option<String> {
        let m = self.message.as_ref().or_else(|| self.failed_step()?.message.as_ref())?;
        Some(m.replace(self.device.as_str(), device))
    }
}

impl RunView {
    /// The results as plain text, to paste into a chat or a bug report.
    pub fn report(&self, device_name: impl Fn(&DeviceId) -> String) -> String {
        let secs = |ms: u64| format!("{:.1} s", ms as f64 / 1000.0);
        let mut out = String::new();
        for j in &self.jobs {
            let name = device_name(&j.device);
            let state = j.status.map_or("running", |s| s.label());
            out.push_str(&format!("{} on {name}: {} in {}\n", j.flow, state.to_lowercase(), secs(j.duration_ms)));
            for s in &j.steps {
                let mark = match s.status {
                    None => "…",
                    Some(StepStatus::Passed) => "✓",
                    Some(StepStatus::Failed | StepStatus::Error) => "✕",
                    Some(StepStatus::Warned) => "!",
                    Some(StepStatus::Skipped | StepStatus::Cancelled) => "–",
                };
                out.push_str(&format!("  {mark} {} {} ({})\n", s.path, s.label, secs(s.duration_ms)));
                if let Some(m) = &s.message {
                    out.push_str(&format!("      {}\n", m.replace(j.device.as_str(), &name)));
                }
            }
            // A run can also fail outside a step (the device went away).
            if j.failed_step().is_none()
                && let Some(m) = j.reason(&name)
            {
                out.push_str(&format!("  {m}\n"));
            }
        }
        out
    }

    fn job_mut(&mut self, job: u64) -> Option<&mut JobView> {
        // Newest first: retries reuse nothing, but searching from the end is cheaper.
        self.jobs.iter_mut().rev().find(|j| j.job == job)
    }

    pub fn apply(&mut self, e: &RunEvent) {
        match e {
            RunEvent::RunStarted { jobs, .. } => {
                *self = RunView { total_jobs: *jobs, ..RunView::default() };
            }
            RunEvent::JobStarted { job, device, flow, row, attempt, .. } => self.jobs.push(JobView {
                job: *job,
                device: device.clone(),
                flow: flow.clone(),
                row: row.clone(),
                attempt: *attempt,
                status: None,
                steps: Vec::new(),
                duration_ms: 0,
                message: None,
                screenshots: Vec::new(),
            }),
            RunEvent::StepStarted { job, path, label, .. } => {
                if let Some(j) = self.job_mut(*job) {
                    j.steps.push(StepView {
                        path: path.clone(),
                        label: label.clone(),
                        status: None,
                        duration_ms: 0,
                        message: None,
                    });
                }
            }
            RunEvent::StepFinished { job, path, status, duration_ms, message, .. } => {
                if let Some(j) = self.job_mut(*job)
                    && let Some(s) = j.steps.iter_mut().rev().find(|s| &s.path == path && s.status.is_none())
                {
                    s.status = Some(*status);
                    s.duration_ms = *duration_ms;
                    s.message.clone_from(message);
                }
            }
            RunEvent::Artifact { job, path, .. } => {
                if let Some(j) = self.job_mut(*job) {
                    j.screenshots.push(path.clone());
                }
            }
            RunEvent::JobFinished { job, status, duration_ms, message, .. } => {
                if let Some(j) = self.job_mut(*job) {
                    j.status = Some(*status);
                    j.duration_ms = *duration_ms;
                    j.message.clone_from(message);
                }
            }
            RunEvent::DeviceState { device, state, message } => {
                let s = match message {
                    Some(m) => format!("{state}: {m}"),
                    None => state.clone(),
                };
                self.devices.insert(device.clone(), s);
            }
            RunEvent::Log { device, message, .. } => {
                self.log.push(format!("[{device}] {message}"));
                if self.log.len() > 500 {
                    self.log.drain(..100);
                }
            }
            // Drawn over the live screen (`crate::pointer`), not kept.
            RunEvent::Touch { .. } => {}
            // For the record of the run.
            RunEvent::Device { .. }
            | RunEvent::Screen { .. }
            | RunEvent::NotMeasured { .. }
            | RunEvent::ApiCall { .. }
            | RunEvent::AppStarted { .. }
            | RunEvent::AppLog { .. } => {}
            RunEvent::AppEnded { device, how, crash: true, .. } => self.log.push(format!("[{device}] {how}")),
            RunEvent::AppEnded { .. } => {}
            // Shown by the Performance panel, which keeps its own samples.
            RunEvent::PerfSample { .. } => {}
            RunEvent::RunFinished { .. } => self.finished = true,
        }
    }

    pub fn done(&self) -> usize {
        self.jobs.iter().filter(|j| j.status.is_some()).count()
    }

    pub fn count(&self, s: FlowStatus) -> usize {
        self.jobs.iter().filter(|j| j.status == Some(s)).count()
    }

    /// The step currently running on each device, for the dashboard.
    pub fn current(&self) -> BTreeMap<DeviceId, (String, String)> {
        let mut m = BTreeMap::new();
        for j in self.jobs.iter().filter(|j| j.status.is_none()) {
            let step = j.steps.iter().rev().find(|s| s.status.is_none()).map(|s| s.label.clone()).unwrap_or_default();
            m.insert(j.device.clone(), (j.flow.clone(), step));
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_says_what_failed_and_where() {
        let d = DeviceId::new("5395F3F5");
        let mut v = RunView::default();
        let step = |path: &str, label: &str| RunEvent::StepStarted {
            job: 1,
            device: d.clone(),
            path: path.into(),
            label: label.into(),
        };
        let done = |path: &str, status, message: Option<&str>| RunEvent::StepFinished {
            job: 1,
            device: d.clone(),
            path: path.into(),
            label: String::new(),
            status,
            duration_ms: 1500,
            message: message.map(Into::into),
        };
        let why = "hierarchy failed on 5395F3F5: no window";
        for e in [
            RunEvent::RunStarted { jobs: 1, devices: 1 },
            RunEvent::JobStarted {
                job: 1,
                device: d.clone(),
                flow: "Shop App".into(),
                row: None,
                attempt: 1,
                app: None,
                app_version: None,
            },
            step("1", "launch"),
            done("1", StepStatus::Passed, None),
            step("2", "tap \"Username\""),
            done("2", StepStatus::Error, Some(why)),
            RunEvent::JobFinished {
                job: 1,
                device: d.clone(),
                flow: "Shop App".into(),
                status: FlowStatus::Error,
                duration_ms: 3000,
                message: Some(why.into()),
            },
        ] {
            v.apply(&e);
        }
        assert_eq!(v.jobs[0].failed_step().map(|s| s.path.as_str()), Some("2"));
        assert_eq!(
            v.report(|_| "iPad mini".into()),
            "Shop App on iPad mini: error in 3.0 s\n  ✓ 1 launch (1.5 s)\n  ✕ 2 tap \"Username\" (1.5 s)\n      \
             hierarchy failed on iPad mini: no window\n"
        );
        // Cleaning up failed too: that is not why.
        v.apply(&step("teardown.1", "tap \"Log out\""));
        v.apply(&done("teardown.1", StepStatus::Failed, None));
        assert_eq!(v.jobs[0].failed_step().map(|s| s.path.as_str()), Some("2"));
    }

    #[test]
    fn builds_from_events() {
        let d = DeviceId::new("emulator-5554");
        let mut v = RunView::default();
        let evs = [
            RunEvent::RunStarted { jobs: 1, devices: 1 },
            RunEvent::JobStarted {
                job: 1,
                device: d.clone(),
                flow: "Login".into(),
                row: None,
                attempt: 1,
                app: None,
                app_version: None,
            },
            RunEvent::StepStarted { job: 1, device: d.clone(), path: "1".into(), label: "launch".into() },
        ];
        for e in &evs {
            v.apply(e);
        }
        assert_eq!(v.current().get(&d).unwrap().1, "launch");
        v.apply(&RunEvent::StepFinished {
            job: 1,
            device: d.clone(),
            path: "1".into(),
            label: "launch".into(),
            status: StepStatus::Passed,
            duration_ms: 120,
            message: None,
        });
        v.apply(&RunEvent::JobFinished {
            job: 1,
            device: d.clone(),
            flow: "Login".into(),
            status: FlowStatus::Passed,
            duration_ms: 500,
            message: None,
        });
        assert_eq!(v.done(), 1);
        assert_eq!(v.count(FlowStatus::Passed), 1);
        assert_eq!(v.jobs[0].steps[0].status, Some(StepStatus::Passed));
        assert!(v.current().is_empty());
    }
}
