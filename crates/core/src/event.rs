//! The typed event stream a run emits. The CLI prints it, `--json` serialises it as JSON lines,
//! and the desktop app renders it. All three see exactly the same events.

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Size};

use crate::device::DeviceId;

/// Outcome of one step.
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

/// One event. Every job-level event names its job and device, so consumers never need to keep
/// their own correlation tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RunEvent {
    RunStarted {
        jobs: usize,
        devices: usize,
    },
    JobStarted {
        job: u64,
        device: DeviceId,
        flow: String,
        /// The data row label, when the flow is data-driven.
        row: Option<String>,
        attempt: u32,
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
        cpu: f32,
        /// Bytes of memory the app uses.
        memory: u64,
        /// Bytes received and sent since the last sample, when the device counts them.
        rx: Option<u64>,
        tx: Option<u64>,
        /// Frames since the last sample, and how many of them were late.
        frames: Option<u32>,
        janky: Option<u32>,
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
