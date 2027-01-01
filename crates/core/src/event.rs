//! The typed event stream a run emits. The CLI prints it, `--json` serialises it as JSON lines,
//! and the desktop app renders it. All three see exactly the same events.

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Size};

use crate::device::{DeviceId, DeviceInfo};

/// Outcome of one step.
/// More API calls than this are not kept for one test.
pub const MOST_CALLS: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Passed,
    Failed,
    /// The step failed but was `optional: true`.
    Warned,
    /// The step was not run (its `when:` was false, or an earlier step failed).
    Skipped,
    /// The device or tooling failed, not the app under test.
    Error,
    Cancelled,
}

/// Outcome of one flow run (one job).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum FlowStatus {
    Passed,
    /// Failed at least once, then passed on a retry. Never reported as plain green.
    Flaky,
    Skipped,
    Failed,
    /// Infrastructure failure: device disconnected, adb died, timeout talking to the device.
    Error,
    Cancelled,
}

impl FlowStatus {
    pub fn label(&self) -> &'static str {
        match self {
            FlowStatus::Passed => "passed",
            FlowStatus::Flaky => "flaky",
            FlowStatus::Skipped => "skipped",
            FlowStatus::Failed => "failed",
            FlowStatus::Error => "error",
            FlowStatus::Cancelled => "cancelled",
        }
    }

    /// Whether this counts as success for the exit code.
    pub fn is_ok(&self) -> bool {
        matches!(self, FlowStatus::Passed | FlowStatus::Flaky | FlowStatus::Skipped)
    }
}

/// What the finger does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchKind {
    Tap,
    DoubleTap,
    LongPress,
    Swipe,
}

/// When the picture of a step was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    /// The element was found, the finger not down yet.
    Touch,
    /// The step had ended.
    End,
    /// The step had just failed.
    Failure,
}

/// One event. Every job-level event names its job and device, so consumers never need to keep
/// their own correlation tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RunEvent {
    RunStarted {
        jobs: usize,
        devices: usize,
    },
    /// A device takes part in a recorded run. Comes before its first job.
    Device {
        info: DeviceInfo,
    },
    JobStarted {
        job: u64,
        device: DeviceId,
        flow: String,
        /// The data row label, when the flow is data-driven.
        row: Option<String>,
        attempt: u32,
        /// The app under test and its version, when the run is recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app_version: Option<String>,
    },
    StepStarted {
        job: u64,
        device: DeviceId,
        /// Dotted position in the flow, e.g. `4` or `4.then.1`.
        path: String,
        label: String,
    },
    StepFinished {
        job: u64,
        device: DeviceId,
        path: String,
        label: String,
        status: StepStatus,
        duration_ms: u64,
        message: Option<String>,
    },
    /// What the screen showed during a step of a recorded run. The files are there at the latest
    /// when the job finishes.
    Screen {
        job: u64,
        device: DeviceId,
        path: String,
        moment: Moment,
        picture: Option<String>,
        /// The elements on the screen, as JSON.
        elements: Option<String>,
        screen: Option<Size>,
        /// Why there is no picture.
        missing: Option<String>,
        /// How long the test waited for it; not part of the step's time.
        took_ms: u64,
    },
    /// A finger is about to touch the screen here (device pixels), to show it on a picture of
    /// the screen. Not sent when the flow says `show_touches: false`.
    Touch {
        job: u64,
        device: DeviceId,
        kind: TouchKind,
        at: Point,
        /// Where a swipe ends.
        to: Option<Point>,
        /// The screen these pixels are on, when known.
        screen: Option<Size>,
        duration_ms: u64,
    },
    Log {
        job: u64,
        device: DeviceId,
        message: String,
    },
    Artifact {
        job: u64,
        device: DeviceId,
        kind: String,
        path: String,
    },
    /// How the app under test is doing, about once a second when performance is measured.
    PerfSample {
        job: u64,
        device: DeviceId,
        /// From the start of the flow.
        at_ms: u64,
        /// CPU since the last sample, percent of one core.
        cpu: Option<f32>,
        /// Bytes of memory the app uses.
        memory: Option<u64>,
        /// Bytes received and sent since the last sample, when the device counts them.
        rx: Option<u64>,
        tx: Option<u64>,
        /// Frames since the last sample, and how many of them were slow.
        frames: Option<u32>,
        janky: Option<u32>,
        /// The time before each of these frames in microseconds; 0: not known.
        gaps: Option<Vec<u32>>,
        /// The screen's refresh period in microseconds.
        refresh_us: Option<u32>,
        /// Whom the app was connected to since the last sample: IP and port.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        servers: Vec<String>,
    },
    /// An API call the app told about with an `ORBIT_NET` line in its log.
    ApiCall {
        job: u64,
        device: DeviceId,
        /// When the app wrote the line, so when the call was over. From the start of the flow.
        at_ms: u64,
        method: String,
        /// Without the part after `?`.
        url: String,
        status: Option<u16>,
        /// How long the call took.
        ms: Option<u64>,
        /// Bytes.
        sent: Option<u64>,
        received: Option<u64>,
        error: Option<String>,
    },
    /// The app showed its first screen `took_ms` after it was started.
    AppStarted {
        job: u64,
        device: DeviceId,
        at_ms: u64,
        took_ms: u64,
    },
    /// The app ended without being told to.
    AppEnded {
        job: u64,
        device: DeviceId,
        at_ms: u64,
        /// It crashed or stopped responding.
        crash: bool,
        how: String,
        /// Only a process beside the app's main one: the app itself goes on.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        helper: bool,
    },
    /// Where the app's own log is, or why there is none or not all of it.
    AppLog {
        job: u64,
        device: DeviceId,
        file: Option<String>,
        missing: Option<String>,
    },
    /// What could not be measured during a recorded job, each with its reason.
    NotMeasured {
        job: u64,
        device: DeviceId,
        missing: Vec<String>,
    },
    JobFinished {
        job: u64,
        device: DeviceId,
        flow: String,
        status: FlowStatus,
        duration_ms: u64,
        message: Option<String>,
    },
    DeviceState {
        device: DeviceId,
        state: String,
        message: Option<String>,
    },
    RunFinished {
        passed: usize,
        failed: usize,
        flaky: usize,
        errors: usize,
        skipped: usize,
        cancelled: usize,
        duration_ms: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialise_with_a_tag() {
        let e = RunEvent::Log { job: 1, device: DeviceId::new("emulator-5554"), message: "hi".into() };
        let s = format!("{e:?}");
        assert!(s.contains("Log"));
        assert!(FlowStatus::Flaky.is_ok());
        assert!(!FlowStatus::Error.is_ok());
    }
}
