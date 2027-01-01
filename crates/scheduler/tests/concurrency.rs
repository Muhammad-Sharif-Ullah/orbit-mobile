#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Concurrency tests with many mock devices: isolation, locks, disconnects, retries, cancel.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use orbit_core::{DeviceId, FlowStatus, Platform, RunEvent};
use orbit_driver::Driver;
use orbit_mock::build::login_app;
use orbit_mock::{Faults, MockDevice};
use orbit_runner::{EventSink, RunConfig};
use orbit_scheduler::{DeviceSlot, SchedulerConfig, Strategy, Summary, Turns, expand, run_all};
use tokio_util::sync::CancellationToken;

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("orbit-sched-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn write(&self, rel: &str, s: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::write(&p, s).unwrap();
        p
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PASSING: &str =
    "app: com.example\nsteps:\n  - launch\n  - tap: { id: login }\n  - assert: { visible: Home, timeout: 5s }\n";

async fn slot(dev: MockDevice) -> DeviceSlot {
    let info = dev.device_info().await.unwrap();
    DeviceSlot { driver: Arc::new(dev), info }
}

fn mocks(n: usize) -> Vec<MockDevice> {
    (0..n).map(|i| MockDevice::new(&format!("mock-{i}")).with_app(login_app())).collect()
}

async fn run(
    dir: &Dir,
    files: &[(&str, &str)],
    devices: Vec<MockDevice>,
    cfg: SchedulerConfig,
    cancel: CancellationToken,
) -> (Summary, Vec<RunEvent>) {
    let paths: Vec<PathBuf> = files.iter().map(|(n, s)| dir.write(n, s)).collect();
    let set = orbit_flow::load(&paths);
    assert!(!set.has_errors(), "{:#?}", set.diagnostics);
    let items = expand(&set, &set.roots).unwrap();
    let mut slots = Vec::new();
    for d in devices {
        slots.push(slot(d).await);
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = SchedulerConfig { run: RunConfig { artifacts_dir: dir.0.join("artifacts"), ..cfg.run.clone() }, ..cfg };
    let summary = run_all(slots, items, Arc::new(set), cfg, EventSink::new(tx), cancel).await;
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    (summary, events)
}

/// In the global event order, each device's jobs must start and finish strictly alternately.
fn assert_one_job_per_device(events: &[RunEvent]) {
    let mut running: HashMap<DeviceId, bool> = HashMap::new();
    for e in events {
        match e {
            RunEvent::JobStarted { device, .. } => {
                let r = running.entry(device.clone()).or_default();
                assert!(!*r, "{device} started a second job while one was running");
                *r = true;
            }
            RunEvent::JobFinished { device, .. } => {
                running.insert(device.clone(), false);
            }
            _ => {}
        }
    }
}

fn flows(n: usize) -> Vec<(String, String)> {
    (0..n).map(|i| (format!("f{i:02}.yaml"), PASSING.to_string())).collect()
}

fn refs(v: &[(String, String)]) -> Vec<(&str, &str)> {
    v.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
}

#[tokio::test(start_paused = true)]
async fn shard_runs_every_item_once_across_devices() {
    let dir = Dir::new("shard");
    let f = flows(12);
    let (s, events) = run(&dir, &refs(&f), mocks(4), SchedulerConfig::default(), CancellationToken::new()).await;
    assert_eq!(s.outcomes.len(), 12);
    assert_eq!(s.count(FlowStatus::Passed), 12);
    assert_one_job_per_device(&events);
    let used: std::collections::HashSet<_> = s.outcomes.iter().map(|o| o.result.device.clone()).collect();
    assert_eq!(used.len(), 4, "work spread over all devices");
    // Stable ordering: by item.
    let items: Vec<usize> = s.outcomes.iter().map(|o| o.item).collect();
    assert_eq!(items, (0..12).collect::<Vec<_>>());
    assert_eq!(s.exit_code(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_recorded_run_names_each_device_before_its_first_job() {
    let dir = Dir::new("devices");
    let f = flows(4);
    let run_cfg = RunConfig { record: true, ..Default::default() };
    let cfg = SchedulerConfig { strategy: Strategy::Replicate, run: run_cfg, ..Default::default() };
    let (_, events) = run(&dir, &refs(&f), mocks(2), cfg, CancellationToken::new()).await;
    let mut named = Vec::new();
    for e in &events {
        match e {
            RunEvent::Device { info } => named.push(info.id.clone()),
            RunEvent::JobStarted { device, .. } => assert!(named.contains(device)),
            _ => {}
        }
    }
    assert_eq!(named.len(), 2);

    let (_, events) = run(&dir, &refs(&f), mocks(2), SchedulerConfig::default(), CancellationToken::new()).await;
    assert!(!events.iter().any(|e| matches!(e, RunEvent::Device { .. })));
}

#[tokio::test(start_paused = true)]
async fn replicate_runs_each_item_on_every_device() {
    let dir = Dir::new("replicate");
    let f = flows(3);
    let cfg = SchedulerConfig { strategy: Strategy::Replicate, ..Default::default() };
    let (s, events) = run(&dir, &refs(&f), mocks(3), cfg, CancellationToken::new()).await;
    assert_eq!(s.outcomes.len(), 9);
    assert_eq!(s.count(FlowStatus::Passed), 9);
    assert_one_job_per_device(&events);
}

#[tokio::test(start_paused = true)]
async fn resource_locks_never_overlap() {
    let dir = Dir::new("locks");
    let locked = format!("needs: [account:admin]\n{PASSING}");
    let files =
        [("a.yaml", locked.as_str()), ("b.yaml", locked.as_str()), ("c.yaml", locked.as_str()), ("d.yaml", PASSING)];
    let (s, events) = run(&dir, &files, mocks(4), SchedulerConfig::default(), CancellationToken::new()).await;
    assert_eq!(s.count(FlowStatus::Passed), 4);
    let locked_jobs: std::collections::HashSet<u64> =
        s.outcomes.iter().filter(|o| o.item < 3).map(|o| o.result.job).collect();
    let mut holders = 0;
    for e in &events {
        match e {
            RunEvent::JobStarted { job, .. } if locked_jobs.contains(job) => {
                holders += 1;
                assert_eq!(holders, 1, "two flows held account:admin at once");
            }
            RunEvent::JobFinished { job, .. } if locked_jobs.contains(job) => holders -= 1,
            _ => {}
        }
    }
}

#[tokio::test(start_paused = true)]
async fn unplugged_devices_requeue_work_elsewhere() {
    let dir = Dir::new("unplug");
    let f = flows(16);
    let devices = mocks(4);
    let handles: Vec<_> = devices.iter().map(MockDevice::unplug_handle).collect();
    // Unplug two devices at different moments mid-run.
    let (h1, h2) = (handles[1].clone(), handles[3].clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        h1.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(2000)).await;
        h2.store(true, Ordering::SeqCst);
    });
    let cfg = SchedulerConfig { retry_on_other_device: true, ..Default::default() };
    let (s, events) = run(&dir, &refs(&f), devices, cfg, CancellationToken::new()).await;
    assert_eq!(s.outcomes.len(), 16, "no item lost");
    assert_eq!(
        s.count(FlowStatus::Passed),
        16,
        "{:#?}",
        s.outcomes.iter().map(|o| (&o.result.device, o.result.status, &o.result.message)).collect::<Vec<_>>()
    );
    assert_one_job_per_device(&events);
    let unhealthy =
        events.iter().filter(|e| matches!(e, RunEvent::DeviceState { state, .. } if state == "unhealthy")).count();
    assert_eq!(unhealthy, 2);
}

#[tokio::test(start_paused = true)]
async fn without_requeue_a_disconnect_is_an_error_and_others_continue() {
    let dir = Dir::new("noreq");
    let f = flows(6);
    let mut devices = mocks(2);
    devices[0] = MockDevice::new("mock-0")
        .with_app(login_app())
        .with_faults(Faults { disconnect_after: Some(8), ..Default::default() });
    let (s, _) = run(&dir, &refs(&f), devices, SchedulerConfig::default(), CancellationToken::new()).await;
    assert_eq!(s.outcomes.len(), 6);
    assert!(s.count(FlowStatus::Error) >= 1);
    assert!(s.count(FlowStatus::Passed) >= 4, "the healthy device kept going");
    assert_eq!(s.exit_code(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_pass_after_a_failure_is_flaky_not_green() {
    let dir = Dir::new("flaky");
    // Call 3 (inside the first attempt) fails; the retry passes.
    let dev = MockDevice::new("mock-0")
        .with_app(login_app())
        .with_faults(Faults { fail_calls: vec![3], ..Default::default() });
    let cfg = SchedulerConfig { retries: 3, ..Default::default() };
    let (s, _) = run(&dir, &[("a.yaml", PASSING)], vec![dev], cfg, CancellationToken::new()).await;
    let o = &s.outcomes[0];
    assert_eq!(
        o.result.status,
        FlowStatus::Flaky,
        "{:#?}",
        o.attempts.iter().map(|a| (a.status, &a.message)).collect::<Vec<_>>()
    );
    assert!(o.attempts.len() >= 2);
    assert_eq!(s.exit_code(), 0);
}

#[tokio::test(start_paused = true)]
async fn fail_fast_cancels_the_rest() {
    let dir = Dir::new("failfast");
    let failing = "app: com.example\nsteps:\n  - launch\n  - fail: boom\n";
    let mut f: Vec<(String, String)> = vec![("a.yaml".into(), failing.into())];
    f.extend(flows(10));
    let cfg = SchedulerConfig { fail_fast: true, ..Default::default() };
    let (s, _) = run(&dir, &refs(&f), mocks(1), cfg, CancellationToken::new()).await;
    assert_eq!(s.outcomes.len(), 11);
    assert_eq!(s.count(FlowStatus::Failed), 1);
    assert_eq!(s.count(FlowStatus::Cancelled), 10);
    assert_eq!(s.exit_code(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancel_mid_run_reports_everything_and_leaks_nothing() {
    let dir = Dir::new("cancel");
    let f = flows(20);
    let devices: Vec<MockDevice> = mocks(3)
        .into_iter()
        .map(|d| d.with_faults(Faults { latency: Duration::from_millis(200), ..Default::default() }))
        .collect();
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(12)).await;
        c.cancel();
    });
    let (s, _) = run(&dir, &refs(&f), devices, SchedulerConfig::default(), cancel).await;
    assert_eq!(s.outcomes.len(), 20, "partial report covers every item");
    assert!(s.count(FlowStatus::Cancelled) > 0);
    assert!(s.count(FlowStatus::Passed) > 0);
    // Give the timer task above a chance to finish, then nothing may be left running.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let alive = tokio::runtime::Handle::current().metrics().num_alive_tasks();
    assert_eq!(alive, 0, "leaked tasks");
}

#[tokio::test(start_paused = true)]
async fn platform_filter_and_parallel_cap() {
    let dir = Dir::new("platform");
    let ios_flow = format!("platform: ios\n{PASSING}");
    let mut devices = mocks(2);
    devices.push(MockDevice::new("ios-sim").with_app(login_app()).with_platform(Platform::Ios));
    let cfg = SchedulerConfig { strategy: Strategy::Replicate, parallel: Some(1), ..Default::default() };
    let (s, events) =
        run(&dir, &[("i.yaml", ios_flow.as_str()), ("a.yaml", PASSING)], devices, cfg, CancellationToken::new()).await;
    let by_flow: BTreeMap<String, Vec<String>> = s.outcomes.iter().fold(BTreeMap::new(), |mut m, o| {
        let name = o.result.path.file_name().unwrap().to_string_lossy().into_owned();
        m.entry(name).or_default().push(o.result.device.to_string());
        m
    });
    assert_eq!(by_flow["i.yaml"], vec!["ios-sim"], "ios flow only on the iOS device");
    assert_eq!(by_flow["a.yaml"].len(), 3, "platform-any flow on all three");
    // parallel = 1: never two jobs at once, globally.
    let mut running = 0;
    for e in &events {
        match e {
            RunEvent::JobStarted { .. } => {
                running += 1;
                assert_eq!(running, 1);
            }
            RunEvent::JobFinished { .. } => running -= 1,
            _ => {}
        }
    }
}

#[tokio::test(start_paused = true)]
async fn no_matching_device_is_skipped() {
    let dir = Dir::new("skip");
    let ios_flow = format!("platform: ios\n{PASSING}");
    let (s, _) =
        run(&dir, &[("i.yaml", ios_flow.as_str())], mocks(1), SchedulerConfig::default(), CancellationToken::new())
            .await;
    assert_eq!(s.outcomes[0].result.status, FlowStatus::Skipped);
    assert!(s.outcomes[0].result.message.as_deref().unwrap().contains("no connected ios device"));
}

/// Stress: many items, 8 devices, random latencies and random unplugs, repeated.
#[tokio::test(start_paused = true)]
async fn stress_random_disconnects() {
    for round in 0..5u64 {
        let dir = Dir::new(&format!("stress{round}"));
        let f = flows(40);
        let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ round;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let devices: Vec<MockDevice> = (0..8)
            .map(|i| {
                MockDevice::new(&format!("m{i}"))
                    .with_app(login_app())
                    .with_faults(Faults { latency: Duration::from_millis(rnd() % 300), ..Default::default() })
            })
            .collect();
        let handles: Vec<_> = devices.iter().map(MockDevice::unplug_handle).collect();
        let victims: Vec<_> = (0..3).map(|_| (handles[(rnd() % 8) as usize].clone(), rnd() % 20_000)).collect();
        tokio::spawn(async move {
            for (h, at) in victims {
                tokio::time::sleep(Duration::from_millis(at)).await;
                h.store(true, Ordering::SeqCst);
            }
        });
        let cfg = SchedulerConfig { retry_on_other_device: true, ..Default::default() };
        let (s, events) = run(&dir, &refs(&f), devices, cfg, CancellationToken::new()).await;
        assert_eq!(s.outcomes.len(), 40, "round {round}: no item lost");
        assert_eq!(s.count(FlowStatus::Passed) + s.count(FlowStatus::Error), 40, "round {round}");
        assert!(s.count(FlowStatus::Passed) >= 30, "round {round}: most work survives 3 unplugs");
        assert_one_job_per_device(&events);
    }
}

/// Devices that take part one after the other: still one run.
#[tokio::test(start_paused = true)]
async fn turns_are_one_run() {
    let dir = Dir::new("turns");
    let ios_only = format!("platform: ios\n{PASSING}");
    let paths = [dir.write("a.yaml", PASSING), dir.write("b.yaml", PASSING), dir.write("c.yaml", &ios_only)];
    let set = orbit_flow::load(&paths);
    let items = expand(&set, &set.roots).unwrap();
    let mut slots = Vec::new();
    // Not in the order of their ids: the order asked for must stay.
    for n in ["z", "a", "m"] {
        slots.push(slot(MockDevice::new(n).with_app(login_app())).await);
    }
    let infos = slots.iter().map(|s| s.info.clone()).collect();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = SchedulerConfig {
        run: RunConfig { artifacts_dir: dir.0.join("artifacts"), ..RunConfig::default() },
        ..Default::default()
    };
    let mut turns = Turns::new(infos, items, Arc::new(set), cfg, EventSink::new(tx));
    let cancel = CancellationToken::new();
    turns.run(0, slots[0].clone(), &cancel).await;
    turns.not_run(1, FlowStatus::Error, "it did not start");
    turns.run(2, slots[2].clone(), &cancel).await;
    let s = turns.finish();

    let got: Vec<_> = s.outcomes.iter().map(|o| (o.item, o.result.device.as_str(), o.result.status)).collect();
    use FlowStatus::{Error, Passed, Skipped};
    assert_eq!(
        got,
        [
            (0, "z", Passed),
            (0, "a", Error),
            (0, "m", Passed),
            (1, "z", Passed),
            (1, "a", Error),
            (1, "m", Passed),
            (2, "-", Skipped)
        ]
    );
    assert_eq!(s.outcomes[1].result.message.as_deref(), Some("it did not start"));
    assert_eq!(s.devices.len(), 3);
    let mut jobs: Vec<u64> = s.outcomes.iter().map(|o| o.result.job).filter(|j| *j > 0).collect();
    jobs.sort();
    assert_eq!(jobs, [1, 2, 3, 4]);

    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    assert!(matches!(events.first(), Some(RunEvent::RunStarted { jobs: 6, devices: 3 })), "{:?}", events.first());
    assert!(matches!(events.last(), Some(RunEvent::RunFinished { passed: 4, errors: 2, skipped: 1, .. })));
    let whole = |e: &&RunEvent| matches!(e, RunEvent::RunStarted { .. } | RunEvent::RunFinished { .. });
    assert_eq!(events.iter().filter(whole).count(), 2);
}
