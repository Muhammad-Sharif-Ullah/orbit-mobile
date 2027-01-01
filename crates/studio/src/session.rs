//! Talking to one device interactively: snapshots for the screen view, and running a single
//! recorded step exactly the way `orbit run` would.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Hierarchy, Platform};
use orbit_driver::Driver;
use orbit_flow::{FlowSet, parse_flow};
use orbit_runner::{EventSink, FlowResult, Job, RunConfig, run_job};
use orbit_scheduler::DeviceSlot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::setup::{SetupFacts, SetupStep, StepState, TeamState, android_steps, ios_steps};

/// What the screen view shows.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// PNG bytes; `None` if the screenshot failed.
    pub png: Option<Vec<u8>>,
    /// The element tree, or why it could not be read (the view still shows the picture).
    pub hierarchy: Result<Hierarchy, String>,
    pub screenshot_time: Duration,
    pub hierarchy_time: Duration,
}

/// How long [`snapshot`] waits for the screen to stop changing before it shows what it has.
const SETTLE_BUDGET: Duration = Duration::from_secs(3);

/// Read the element tree once the screen has stopped changing, then take a screenshot.
///
/// Drivers whose reads are not pre-settled (the Android agent answers in milliseconds, also in
/// the middle of a transition) are read until two reads agree, the same rule the runner uses;
/// a screen that never settles is shown as it is after [`SETTLE_BUDGET`].
pub async fn snapshot(driver: Arc<dyn Driver>, timeout: Duration) -> Snapshot {
    let t = Instant::now();
    let tree = tokio::time::timeout(timeout, settled_hierarchy(driver.as_ref(), &AtomicBool::new(false))).await;
    let ht = t.elapsed();
    let hierarchy = match tree {
        Ok(Ok(h)) => Ok(h),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("reading the screen took longer than {}s", timeout.as_secs())),
    };
    let t = Instant::now();
    let png = tokio::time::timeout(timeout, driver.screenshot()).await;
    Snapshot { png: png.ok().and_then(Result::ok), hierarchy, screenshot_time: t.elapsed(), hierarchy_time: ht }
}

/// Only the element tree (settled, as in [`snapshot`]); the picture comes from [`frame`].
/// Once `hurry` is set, the read under way is the last one: the person uses the device, and each
/// read makes its app pause.
pub async fn tree(driver: Arc<dyn Driver>, timeout: Duration, hurry: Arc<AtomicBool>) -> Snapshot {
    let t = Instant::now();
    let tree = tokio::time::timeout(timeout, settled_hierarchy(driver.as_ref(), &hurry)).await;
    let hierarchy = match tree {
        Ok(Ok(h)) => Ok(h),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("reading the screen took longer than {}s", timeout.as_secs())),
    };
    Snapshot { png: None, hierarchy, screenshot_time: Duration::ZERO, hierarchy_time: t.elapsed() }
}

/// One live-preview picture and how long it took.
pub async fn frame(driver: Arc<dyn Driver>, timeout: Duration) -> Result<(orbit_driver::Frame, Duration), String> {
    let t = Instant::now();
    match tokio::time::timeout(timeout, driver.preview_frame()).await {
        Ok(Ok(f)) => Ok((f, t.elapsed())),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("the screen picture took longer than {}s", timeout.as_secs())),
    }
}

/// What decides how soon the next live picture is taken.
#[derive(Debug, Clone, Copy)]
pub struct PictureUse {
    /// The pictures come as a stream, which waits for the next change by itself.
    pub streamed: bool,
    /// A test uses the device.
    pub running: bool,
    /// See [`Driver::pictures_apart`].
    pub apart: bool,
    /// The person touches the live screen.
    pub touching: bool,
    /// Since the picture last changed.
    pub since_change: Duration,
}

/// From the start of one live picture to the start of the next, at least.
pub fn picture_gap(now: PictureUse) -> Duration {
    let moving = now.since_change < Duration::from_secs(2);
    Duration::from_millis(match now {
        PictureUse { streamed: true, .. } => 0,
        // Each picture would hold up a step.
        PictureUse { running: true, apart: false, .. } => 250,
        PictureUse { running: true, .. } if moving => 50,
        PictureUse { running: false, touching: true, .. } => 0,
        PictureUse { running: false, .. } if moving => 33,
        // Each picture costs the device work: few while nothing moves.
        _ => 120,
    })
}

async fn settled_hierarchy(driver: &dyn Driver, hurry: &AtomicBool) -> orbit_driver::Result<orbit_core::Hierarchy> {
    let started = Instant::now();
    let mut tracker = orbit_runner::SettleTracker::default();
    loop {
        let h = driver.hierarchy().await?;
        if tracker.observe(&h)
            || driver.hierarchy_is_settled()
            || hurry.load(Ordering::Relaxed)
            || started.elapsed() >= SETTLE_BUDGET
        {
            return Ok(h);
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StepError {
    #[error("the flow file has errors; fix them first: {0}")]
    InvalidFlow(String),
    #[error("the step is not valid: {0}")]
    InvalidStep(String),
}

/// Run one step snippet on a device, in the context of the flow being recorded (its app, env
/// and defaults), with no setup or teardown. Returns the runner's result.
pub async fn run_step(
    driver: Arc<dyn Driver>,
    flow_text: &str,
    flow_path: &Path,
    snippet: &str,
    env: BTreeMap<String, String>,
    cancel: CancellationToken,
) -> Result<FlowResult, StepError> {
    let parsed = parse_flow(flow_text, flow_path);
    let mut flow = match parsed.flow {
        Some(f) if parsed.diagnostics.iter().all(|d| !d.is_error()) => f,
        _ => {
            let first = parsed.diagnostics.iter().find(|d| d.is_error()).map(ToString::to_string).unwrap_or_default();
            return Err(StepError::InvalidFlow(first));
        }
    };
    // Parse the snippet as the only step of a scratch flow, reusing the real parser.
    let mut one = orbit_flow::FlowDoc::new("steps:\n", flow_path);
    one.append(snippet).map_err(|e| StepError::InvalidStep(e.to_string()))?;
    let step_parsed = parse_flow(&one.text(), flow_path);
    let step = step_parsed
        .flow
        .and_then(|f| f.steps.into_iter().next())
        .ok_or_else(|| StepError::InvalidStep("could not read it".into()))?;
    flow.steps = vec![step];
    flow.setup.clear();
    flow.teardown.clear();
    flow.data = None;
    let path = flow.path.clone();
    let mut flows = std::collections::BTreeMap::new();
    flows.insert(path.clone(), flow.clone());
    let set = FlowSet { flows, roots: vec![path], diagnostics: Vec::new() };
    let config = RunConfig { env, screenshot_on_failure: false, ..RunConfig::default() };
    let job = Job { id: 0, flow: Arc::new(flow), flows: Arc::new(set), row: None, attempt: 1 };
    Ok(run_job(driver, job, &config, EventSink::none(), cancel).await)
}

/// Where devices come from.
#[derive(Debug, Clone, Default)]
pub struct DeviceSources {
    /// Simulated devices, from mock app specs (`--mock app.yaml`).
    pub mocks: Vec<PathBuf>,
    /// Also list Android devices through adb.
    pub android: bool,
    /// Also list booted iOS simulators and every real iPhone and iPad, ready or not (macOS with Xcode).
    pub ios: bool,
    /// Keep only these device ids (empty: all).
    pub only: Vec<String>,
    /// Add a simulated iPhone that still needs its setup (the self-test). The number counts how
    /// many steps are done; each read of its checklist completes one more.
    pub setup_mock: Option<Arc<AtomicUsize>>,
    /// One for the whole session, so that a helper is never built twice at once.
    pub ios_host: Arc<orbit_ios::IosHost>,
}

/// Id of the simulated device of [`DeviceSources::setup_mock`].
const SETUP_MOCK: &str = "mock-setup";

fn setup_mock_facts(done: usize) -> SetupFacts {
    SetupFacts {
        paired: done >= 1,
        connected: done >= 1,
        developer_mode: done >= 2,
        team: if done >= 3 { TeamState::Chosen("MOCKTEAM01".into()) } else { TeamState::Missing },
        helper_built: done >= 4,
        teams: Vec::new(),
    }
}

/// The setup checklist of a real device as things are now (it is asked again each time).
/// `answered`: the helper has run on it; `error`: why it did not start.
pub async fn steps_for(
    sources: &DeviceSources,
    info: &DeviceInfo,
    answered: bool,
    error: Option<String>,
) -> Vec<SetupStep> {
    if let (SETUP_MOCK, Some(n)) = (info.id.as_str(), &sources.setup_mock) {
        return ios_steps(&setup_mock_facts(n.fetch_add(1, Ordering::SeqCst)), answered, None);
    }
    if info.platform == Platform::Ios {
        return match orbit_ios::setup_facts(info.id.as_str()).await {
            Ok(facts) => ios_steps(&facts, answered, error.as_deref()),
            Err(e) => {
                // Nothing is known: the first open step, with the reason.
                let mut steps = ios_steps(&setup_mock_facts(0), false, None);
                if let Some(now) = steps.iter_mut().find(|s| s.state == StepState::Current) {
                    now.error = Some(e);
                }
                steps
            }
        };
    }
    let status = match orbit_adb::Adb::discover() {
        Ok(adb) => orbit_android::list_devices(&adb)
            .await
            .ok()
            .and_then(|list| list.into_iter().find(|d| d.id == info.id))
            .map_or(DeviceStatus::Offline, |d| d.status),
        Err(_) => DeviceStatus::Offline,
    };
    android_steps(&status)
}

/// Keep the selected real device in the list while it is unplugged (reconnecting the cable is
/// one of the setup steps), so that its checklist stays and notices when it is back.
pub fn keep_selected(devices: &mut Vec<DeviceSlot>, selected: Option<&DeviceSlot>) {
    if let Some(d) = selected
        && !d.info.is_emulator
        && !devices.iter().any(|n| n.info.id == d.info.id)
    {
        let mut gone = d.clone();
        gone.info.status = DeviceStatus::Offline;
        devices.push(gone);
    }
}

/// Which answers to "what devices are there?" still count. A search takes a while, and meanwhile
/// a run may bring a device or turn one off.
#[derive(Debug, Default)]
pub struct Scans {
    round: u64,
    waiting: usize,
    /// Being turned off, though the tools may still list them.
    leaving: Vec<DeviceId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Use,
    /// Too old; a newer search is under way.
    Drop,
    /// Too old, and no other search is under way.
    Again,
}

impl Scans {
    /// A search begins. Hand the number to [`Self::answer`] when it ends.
    pub fn begin(&mut self) -> u64 {
        self.waiting += 1;
        self.round += 1;
        self.round
    }

    /// The device came on and is used from now.
    pub fn came(&mut self, id: &DeviceId) {
        self.round += 1;
        self.leaving.retain(|l| l != id);
    }

    /// The device is about to be turned off.
    pub fn leaves(&mut self, id: &DeviceId) {
        self.round += 1;
        self.leaving.push(id.clone());
    }

    /// Nothing is being turned off any more: the next search tells what is there.
    pub fn settled(&mut self) {
        self.leaving.clear();
    }

    pub fn answer(&mut self, round: u64) -> Answer {
        self.waiting = self.waiting.saturating_sub(1);
        match (round == self.round, self.waiting) {
            (true, _) => Answer::Use,
            (false, 0) => Answer::Again,
            (false, _) => Answer::Drop,
        }
    }

    /// Take out the devices that are being turned off.
    pub fn without_leaving(&self, devices: &mut Vec<DeviceSlot>) {
        devices.retain(|d| !self.leaving.contains(&d.info.id));
    }
}

/// How often [`warm_up`] should be repeated: well under the time after which an idle helper ends.
pub const WARM_EVERY: Duration = Duration::from_secs(120);

/// Simulators whose helper is worth starting before anyone asks: running, and not the selected
/// one, whose screen is being read (which starts it) anyway.
pub fn to_warm(devices: &[DeviceSlot], selected: Option<&DeviceSlot>) -> Vec<Arc<dyn Driver>> {
    devices
        .iter()
        .filter(|d| d.info.platform == Platform::Ios && d.info.is_emulator && d.info.status.is_online())
        .filter(|d| selected.is_none_or(|s| s.info.id != d.info.id))
        .map(|d| Arc::clone(&d.driver))
        .collect()
}

/// Get devices ready for their first run, one at a time: several starts at once would slow the
/// computer down. A device that cannot be started says why when it is used.
pub async fn warm_up(devices: Vec<Arc<dyn Driver>>) {
    for d in devices {
        let _ = d.warm_up().await;
    }
}

/// List devices. Android problems (adb missing) come back as a message next to the devices
/// that did work, so the window can show both.
pub async fn list(sources: &DeviceSources) -> (Vec<DeviceSlot>, Option<String>) {
    let mut out = Vec::new();
    let mut problem = None;
    for (i, spec) in sources.mocks.iter().enumerate() {
        match orbit_mock::load_spec(spec) {
            Ok(app) => {
                let package = app.package.clone();
                let dev = orbit_mock::MockDevice::new(&format!("mock-{}", i + 1)).with_app(app);
                // Start on the app, as a freshly launched phone would after `launch`.
                let _ = dev.launch_app(&package, &orbit_driver::LaunchOptions::default()).await;
                if let Ok(info) = dev.device_info().await {
                    out.push(DeviceSlot { driver: Arc::new(dev), info });
                }
            }
            Err(e) => problem = Some(format!("{}: {e}", spec.display())),
        }
    }
    if let Some(done) = &sources.setup_mock {
        // The app of `examples/mock/login-app`, so that one test runs on both simulated phones.
        let package = "com.example.login".to_string();
        let app = orbit_mock::MockApp { package: package.clone(), ..orbit_mock::build::login_app() };
        let dev = orbit_mock::MockDevice::new(SETUP_MOCK).with_app(app);
        let _ = dev.launch_app(&package, &orbit_driver::LaunchOptions::default()).await;
        if let Ok(mut info) = dev.device_info().await {
            info.platform = Platform::Ios;
            info.is_emulator = false;
            let online = setup_mock_facts(done.load(Ordering::SeqCst)).developer_mode;
            info.status = if online { DeviceStatus::Online } else { DeviceStatus::Offline };
            out.push(DeviceSlot { driver: Arc::new(dev), info });
        }
    }
    if sources.android {
        match orbit_adb::Adb::discover() {
            Ok(adb) => match orbit_android::list_devices(&adb).await {
                Ok(list) => {
                    for info in list {
                        let driver: Arc<dyn Driver> =
                            Arc::new(orbit_android::AndroidDriver::new(adb.clone(), info.id.as_str()));
                        out.push(DeviceSlot { driver, info });
                    }
                }
                Err(e) => problem = Some(e.to_string()),
            },
            Err(e) => problem = Some(e.to_string()),
        }
    }
    if sources.ios && cfg!(target_os = "macos") {
        // Listed below, then filtered with the rest.
        // No Xcode is not a problem worth showing: most people test only Android.
        let host = &sources.ios_host;
        let (targets, slow) = orbit_ios::list_all_targets().await;
        problem = problem.or(slow);
        for target in targets {
            let info = target.info();
            out.push(DeviceSlot { driver: Arc::new(orbit_ios::IosDriver::new(Arc::clone(host), target)), info });
        }
    }
    if !sources.only.is_empty() {
        out.retain(|d| sources.only.iter().any(|id| id == d.info.id.as_str()));
    }
    (out, problem)
}

/// A one-line description for the device list.
pub fn describe(info: &DeviceInfo) -> String {
    let os = match info.platform {
        orbit_core::Platform::Android => "Android",
        orbit_core::Platform::Ios => "iOS",
    };
    if info.os_version.is_empty() { info.name.clone() } else { format!("{} · {os} {}", info.name, info.os_version) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::FlowStatus;
    use orbit_mock::build::login_app;

    const FLOW: &str = "app: com.example\nenv: { USER: demo }\nsteps:\n  - launch\n";

    #[test]
    fn a_run_shows_more_pictures_when_they_do_not_delay_its_steps() {
        let ms = Duration::from_millis;
        let now = PictureUse { streamed: false, running: false, apart: false, touching: false, since_change: ms(0) };
        assert_eq!(picture_gap(now), ms(33));
        assert_eq!(picture_gap(PictureUse { touching: true, ..now }), ms(0));
        assert_eq!(picture_gap(PictureUse { since_change: ms(2000), ..now }), ms(120));
        let run = PictureUse { running: true, ..now };
        assert_eq!(picture_gap(run), ms(250));
        assert_eq!(picture_gap(PictureUse { apart: true, ..run }), ms(50));
        assert_eq!(picture_gap(PictureUse { apart: true, since_change: ms(2000), ..run }), ms(120));
        assert_eq!(picture_gap(PictureUse { streamed: true, ..run }), ms(0));
    }

    #[tokio::test(start_paused = true)]
    async fn recorded_step_runs_with_flow_context() {
        let dev = Arc::new(orbit_mock::MockDevice::new("m").with_app(login_app()));
        let p = Path::new("rec.yaml");
        let r = run_step(dev.clone(), FLOW, p, "launch", BTreeMap::new(), CancellationToken::new()).await.unwrap();
        assert_eq!(r.status, FlowStatus::Passed, "{r:?}");
        let r = run_step(
            dev.clone(),
            FLOW,
            p,
            "type: { into: { id: username }, text: \"${USER}\" }",
            BTreeMap::new(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(r.status, FlowStatus::Passed, "{r:?}");
        assert!(dev.actions().contains(&orbit_mock::Action::Type("demo".into())));
        let r = run_step(dev, FLOW, p, "tap: { id: nope }\ntimeout: 1s", BTreeMap::new(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(r.status, FlowStatus::Failed);
    }

    #[tokio::test(start_paused = true)]
    async fn bad_snippets_and_flows_are_reported_not_run() {
        let dev = Arc::new(orbit_mock::MockDevice::new("m").with_app(login_app()));
        let p = Path::new("rec.yaml");
        let e = run_step(dev.clone(), FLOW, p, "tapp: x", BTreeMap::new(), CancellationToken::new()).await;
        assert!(matches!(e, Err(StepError::InvalidStep(_))));
        let e = run_step(dev, "steps: [", p, "back", BTreeMap::new(), CancellationToken::new()).await;
        assert!(matches!(e, Err(StepError::InvalidFlow(_))));
    }

    #[tokio::test]
    async fn the_selected_device_stays_listed_while_it_is_unplugged() {
        let sources = DeviceSources { setup_mock: Some(Arc::new(AtomicUsize::new(5))), ..DeviceSources::default() };
        let phone = list(&sources).await.0.remove(0);
        assert!(phone.info.status.is_online());
        let mut now = Vec::new();
        keep_selected(&mut now, Some(&phone));
        assert_eq!(now.len(), 1);
        assert_eq!(now[0].info.status, DeviceStatus::Offline);
        keep_selected(&mut now, Some(&phone));
        assert_eq!(now.len(), 1, "listed once");
        let mut emulator = phone;
        emulator.info.is_emulator = true;
        let mut now = Vec::new();
        keep_selected(&mut now, Some(&emulator));
        assert!(now.is_empty(), "a closed emulator is gone");
    }

    #[tokio::test]
    async fn a_device_that_was_turned_off_does_not_come_back() {
        let sources = DeviceSources { setup_mock: Some(Arc::new(AtomicUsize::new(5))), ..DeviceSources::default() };
        let found = list(&sources).await.0;
        let id = found[0].info.id.clone();
        let mut scans = Scans::default();

        let before = scans.begin();
        scans.leaves(&id);
        assert_eq!(scans.answer(before), Answer::Again, "it saw the device while it was on");

        let during = scans.begin();
        assert_eq!(scans.answer(during), Answer::Use);
        let mut devices = found.clone();
        scans.without_leaving(&mut devices);
        assert!(devices.is_empty(), "it is still listed while it turns off");

        scans.settled();
        let mut devices = found.clone();
        scans.without_leaving(&mut devices);
        assert_eq!(devices.len(), 1, "it did not turn off after all");
    }

    #[test]
    fn a_device_that_just_came_on_is_not_lost() {
        let id = DeviceId::new("A");
        let mut scans = Scans::default();
        let (first, second) = (scans.begin(), scans.begin());
        assert_eq!(scans.answer(first), Answer::Drop, "the second one is under way");
        scans.leaves(&id);
        scans.came(&id);
        assert_eq!(scans.answer(second), Answer::Again);
        assert!(scans.leaving.is_empty());
    }

    #[tokio::test]
    async fn a_device_needing_setup_is_listed_and_progresses() {
        let sources = DeviceSources { setup_mock: Some(Arc::default()), ..DeviceSources::default() };
        let (devices, problem) = list(&sources).await;
        assert!(problem.is_none());
        let info = &devices[0].info;
        assert_eq!(info.id.as_str(), "mock-setup");
        assert!(!info.status.is_online());
        assert!(crate::setup::needs_checklist(info, false));
        let mut seen = Vec::new();
        for _ in 0..5 {
            let steps = steps_for(&sources, info, false, None).await;
            seen.push(crate::setup::position(&steps));
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 5], "one more step is done each time; trust waits for the helper");
        let steps = steps_for(&sources, info, true, None).await;
        assert_eq!(crate::setup::position(&steps), steps.len());
        let (devices, _) = list(&sources).await;
        assert!(devices[0].info.status.is_online(), "it can be driven now");
        assert!(!crate::setup::needs_checklist(&devices[0].info, true));
    }

    #[tokio::test(start_paused = true)]
    async fn snapshot_reads_both() {
        let dev = orbit_mock::MockDevice::new("m").with_app(login_app());
        dev.launch_app("com.example", &orbit_driver::LaunchOptions::default()).await.unwrap();
        let s = snapshot(Arc::new(dev), Duration::from_secs(5)).await;
        assert!(s.png.is_some());
        assert!(s.hierarchy.unwrap().nodes.iter().any(|e| e.short_id() == "username"));
    }

    #[tokio::test]
    async fn other_running_simulators_are_warmed_up() {
        async fn slot(id: &str, platform: Platform, is_emulator: bool, status: DeviceStatus) -> DeviceSlot {
            let dev = orbit_mock::MockDevice::new(id).with_app(login_app());
            let mut info = dev.device_info().await.unwrap();
            (info.platform, info.is_emulator, info.status) = (platform, is_emulator, status);
            DeviceSlot { driver: Arc::new(dev), info }
        }
        let devices = vec![
            slot("selected", Platform::Ios, true, DeviceStatus::Online).await,
            slot("ipad-sim", Platform::Ios, true, DeviceStatus::Online).await,
            slot("shut-down", Platform::Ios, true, DeviceStatus::Offline).await,
            slot("real-ipad", Platform::Ios, false, DeviceStatus::Online).await,
            slot("phone", Platform::Android, true, DeviceStatus::Online).await,
        ];
        let ids = |v: Vec<Arc<dyn Driver>>| v.iter().map(|d| d.id().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(to_warm(&devices, devices.first())), ["ipad-sim"]);
        assert_eq!(ids(to_warm(&devices, None)), ["selected", "ipad-sim"]);
    }
}
