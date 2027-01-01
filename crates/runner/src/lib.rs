//! Runs one flow (one data row) on one leased device.
//!
//! The runner owns no devices and no global state: it gets a driver, a flow set, a config, an
//! event sink and a cancellation token, and returns a [`FlowResult`]. The scheduler (M3b) runs
//! many runners at once, one per device.
//!
//! Smart waiting (see [`wait`]): element steps poll the hierarchy with a growing interval until
//! the element is there *and* the screen has settled, instead of sleeping for fixed times.

mod app_log;
pub mod dotenv;
mod exec;
mod net_line;
pub mod perf;
mod picture;
mod wait;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::secrets::{Secrets, Vault};
use orbit_core::{DeviceId, FlowStatus, RunEvent, StepStatus};
use orbit_driver::Driver;
use orbit_flow::{Flow, FlowSet};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub use wait::{SettleConfig, SettleTracker};

/// Which flows to film.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Video {
    /// Only what a flow films itself (`start_video`).
    #[default]
    Off,
    All,
    /// Film all, keep the videos of those that did not pass.
    Failed,
}

/// Run options shared by every flow in a run.
#[derive(Debug, Clone)]
pub struct RunConfig {
    /// `--env K=V` values; they override a flow's own `env`.
    pub env: BTreeMap<String, String>,
    /// Overrides every flow's `defaults.timeout` when set.
    pub step_timeout: Option<Duration>,
    pub settle: SettleConfig,
    /// Where screenshots and logs go. Each job writes under `<dir>/<device>/<job>/`.
    pub artifacts_dir: PathBuf,
    pub screenshot_on_failure: bool,
    /// Film each flow from its start to its end, next to its screenshots.
    pub video: Video,
    /// How long teardown may take after a cancel.
    pub teardown_grace: Duration,
    /// Start at this step of the flow (0-based), on the screen as it is: `setup` and the steps
    /// before it do not run, except `set`, which later steps may need.
    pub start_at: usize,
    /// Read the app's CPU, memory, data and frames about once a second while the flow runs.
    pub perf: bool,
    /// Frames per second a slow frame is measured against; `None`: the screen's own rate.
    pub target_fps: Option<u32>,
    /// Take a picture and the elements of the screen at every step that touches the device.
    pub record: bool,
    /// The secrets of the whole run, filled by its jobs.
    pub vault: Vault,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            env: BTreeMap::new(),
            step_timeout: None,
            settle: SettleConfig::default(),
            artifacts_dir: PathBuf::from("orbit-artifacts"),
            screenshot_on_failure: true,
            video: Video::Off,
            teardown_grace: Duration::from_secs(30),
            start_at: 0,
            perf: false,
            target_fps: None,
            record: false,
            vault: Vault::default(),
        }
    }
}

/// Where events go. Sending never blocks and never fails the run (a closed receiver just means
/// nobody is listening).
#[derive(Debug, Clone)]
pub struct EventSink(Option<UnboundedSender<RunEvent>>);

impl EventSink {
    pub fn new(tx: UnboundedSender<RunEvent>) -> Self {
        Self(Some(tx))
    }

    pub fn none() -> Self {
        Self(None)
    }

    pub fn send(&self, e: RunEvent) {
        if let Some(tx) = &self.0 {
            let _ = tx.send(e);
        }
    }
}

/// One executed step, flattened (nested steps follow their parent).
#[derive(Debug, Clone, PartialEq)]
pub struct StepRecord {
    /// Dotted position: `3`, `5.then.1`, `6[2].1`.
    pub path: String,
    pub label: String,
    pub depth: usize,
    pub status: StepStatus,
    /// Offset from the start of the flow.
    pub started: Duration,
    pub duration: Duration,
    pub message: Option<String>,
    pub screenshot: Option<PathBuf>,
}

/// Counts and timings of device round trips, for performance reports.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metrics {
    pub hierarchy_reads: u32,
    pub hierarchy_time: Duration,
    pub actions: u32,
    pub action_time: Duration,
}

/// The outcome of one job.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowResult {
    pub job: u64,
    pub device: DeviceId,
    pub flow: String,
    pub path: PathBuf,
    pub row: Option<String>,
    pub status: FlowStatus,
    pub message: Option<String>,
    pub duration: Duration,
    pub steps: Vec<StepRecord>,
    pub metrics: Metrics,
    pub artifacts: Vec<PathBuf>,
    /// When performance was measured (`RunConfig::perf`).
    pub perf: Option<perf::PerfSummary>,
    /// The secret values this job knew. Whatever writes the result to a file hides them.
    pub secrets: Secrets,
}

/// Everything one job needs.
pub struct Job {
    pub id: u64,
    pub flow: Arc<Flow>,
    pub flows: Arc<FlowSet>,
    pub row: Option<orbit_flow::data::Row>,
    pub attempt: u32,
}

/// Run one job to completion. Never panics; every failure ends up in the result.
pub async fn run_job(
    driver: Arc<dyn Driver>,
    job: Job,
    config: &RunConfig,
    events: EventSink,
    cancel: CancellationToken,
) -> FlowResult {
    exec::Exec::new(driver, job, config, events, cancel).run().await
}
