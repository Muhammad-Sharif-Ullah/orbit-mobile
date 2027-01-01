//! Running many flows on many devices at once, safely.
//!
//! Model:
//! - **One worker per device.** A device runs one flow at a time; parallelism comes from having
//!   several devices. The worker *is* the device's lease: nothing else runs flows on it.
//! - **One shared queue of work items** (flow × data row, optionally pinned to a device). Each
//!   worker takes the first item it can run: platform matches, not pinned elsewhere, not excluded
//!   after an infrastructure failure on this device, and all of its `needs:` locks are free.
//! - **Retries**: a failed item is run again up to `retries` times on the same device; if it then
//!   passes it is reported as *flaky*, never plain green. With `retry_on_other_device`, an item
//!   that hit an infrastructure error goes back to the queue for a *different* device.
//! - **Health**: each device is checked before its first job and after any infrastructure
//!   error; an unhealthy device's worker stops and its items move to other devices.
//! - **Cancel**: the run's token stops everything; running jobs run their teardown, unstarted
//!   items are reported `cancelled`, so a partial report can still be written.
//! - **Order**: results are returned sorted by item, then device, whatever order they finished.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use orbit_core::{DeviceId, DeviceInfo, FlowStatus, Platform, RunEvent};
use orbit_driver::Driver;
use orbit_flow::data::Row;
use orbit_flow::{Flow, FlowSet};
use orbit_runner::{EventSink, FlowResult, Job, Metrics, RunConfig, run_job};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// How work items map to devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strategy {
    /// Each item runs once, on whichever compatible device is free (a sharded suite).
    #[default]
    Shard,
    /// Each item runs on every compatible device.
    Replicate,
}

/// A device available to the scheduler.
#[derive(Clone)]
pub struct DeviceSlot {
    pub driver: Arc<dyn Driver>,
    pub info: DeviceInfo,
}

/// One flow (and data row) to run.
#[derive(Clone)]
pub struct WorkItem {
    pub flow: Arc<Flow>,
    pub row: Option<Row>,
    /// Higher runs first. Ties keep input order.
    pub priority: i32,
}

#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    pub strategy: Strategy,
    /// Maximum jobs running at once. `None` = one per device.
    pub parallel: Option<usize>,
    /// Extra attempts for a failed item.
    pub retries: u32,
    pub retry_on_other_device: bool,
    pub fail_fast: bool,
    /// Health-check each device before its first job and after infrastructure errors.
    pub health_checks: bool,
    pub health_timeout: Duration,
    pub run: RunConfig,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            strategy: Strategy::Shard,
            parallel: None,
            retries: 0,
            retry_on_other_device: false,
            fail_fast: false,
            health_checks: true,
            health_timeout: Duration::from_secs(20),
            run: RunConfig::default(),
        }
    }
}

/// The final result for one (item, device) pair, plus every attempt that led to it.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub item: usize,
    pub result: FlowResult,
    pub attempts: Vec<FlowResult>,
}

#[derive(Debug, Clone)]
pub struct Summary {
    pub outcomes: Vec<Outcome>,
    pub duration: Duration,
    pub devices: Vec<DeviceInfo>,
}

impl Summary {
    pub fn count(&self, s: FlowStatus) -> usize {
        self.outcomes.iter().filter(|o| o.result.status == s).count()
    }

    /// 0 all passed (flaky and skipped count as passed), 1 a test failed, 3 infra error only.
    pub fn exit_code(&self) -> u8 {
        if self.count(FlowStatus::Failed) > 0 {
            1
        } else if self.count(FlowStatus::Error) > 0 || self.count(FlowStatus::Cancelled) > 0 {
            3
        } else {
            0
        }
    }
}

/// Keep only this shard's items: `index` is 1-based, as in `--shard 2/4`.
/// Deterministic: items are taken round-robin in their given order.
pub fn shard<T>(items: Vec<T>, index: usize, total: usize) -> Vec<T> {
    if total <= 1 || index == 0 || index > total {
        return items;
    }
    items.into_iter().enumerate().filter(|(i, _)| i % total == index - 1).map(|(_, t)| t).collect()
}

/// A unit in the queue: an item, maybe pinned to one device.
#[derive(Clone)]
struct Task {
    item: usize,
    pinned: Option<DeviceId>,
    excluded: HashSet<DeviceId>,
    attempts: Vec<FlowResult>,
    /// Infra requeues used so far.
    moves: usize,
}

struct State {
    queue: Vec<Task>,
    locks: HashSet<String>,
    running: usize,
    done: Vec<Outcome>,
    alive: HashSet<DeviceId>,
    next_job: u64,
}

struct Shared {
    items: Vec<WorkItem>,
    flows: Arc<FlowSet>,
    devices: Vec<DeviceInfo>,
    cfg: SchedulerConfig,
    events: EventSink,
    cancel: CancellationToken,
    state: Mutex<State>,
    changed: Notify,
    slots: Semaphore,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn compatible(&self, item: usize, device: &DeviceInfo) -> bool {
        self.items.get(item).is_some_and(|w| fits(w, device))
    }

    /// Could any live device still run this task?
    fn runnable_somewhere(&self, st: &State, t: &Task) -> bool {
        self.devices.iter().any(|d| {
            st.alive.contains(&d.id)
                && !t.excluded.contains(&d.id)
                && t.pinned.as_ref().is_none_or(|p| *p == d.id)
                && self.compatible(t.item, d)
        })
    }
}

fn synthetic(item: &WorkItem, device: DeviceId, status: FlowStatus, message: String, job: u64) -> FlowResult {
    let mut secrets = orbit_core::secrets::Secrets::default();
    for (k, v) in item.row.iter().flat_map(|r| &r.values) {
        secrets.add(k, v);
    }
    FlowResult {
        secrets,
        perf: None,
        job,
        device,
        flow: item.flow.name.clone(),
        path: item.flow.path.clone(),
        row: item.row.as_ref().map(|r| r.label.clone()),
        status,
        message: Some(message),
        duration: Duration::ZERO,
        steps: Vec::new(),
        metrics: Metrics::default(),
        artifacts: Vec::new(),
    }
}

/// Run every item on the given devices. Returns when all items are done, or after cancel.
pub async fn run_all(
    devices: Vec<DeviceSlot>,
    items: Vec<WorkItem>,
    flows: Arc<FlowSet>,
    cfg: SchedulerConfig,
    events: EventSink,
    cancel: CancellationToken,
) -> Summary {
    let started = Instant::now();
    let infos: Vec<DeviceInfo> = devices.iter().map(|d| d.info.clone()).collect();
    let mut outcomes = skipped(&items, &infos);
    let queue = tasks(&items, &infos, cfg.strategy);
    events.send(RunEvent::RunStarted { jobs: queue.len(), devices: infos.len() });
    let (done, _) = run_queue(devices, queue, items, flows, cfg, events.clone(), &cancel, 1).await;
    outcomes.extend(done);
    outcomes.sort_by(|a, b| (a.item, &a.result.device).cmp(&(b.item, &b.result.device)));
    finished(outcomes, started.elapsed(), infos, &events)
}

/// One run in which the devices take part one after the other, each with every item: one start,
/// one end and one summary, whatever happens to a device.
pub struct Turns {
    items: Vec<WorkItem>,
    flows: Arc<FlowSet>,
    cfg: SchedulerConfig,
    events: EventSink,
    devices: Vec<DeviceInfo>,
    outcomes: Vec<Outcome>,
    next_job: u64,
    /// Of the turns, without the time between them.
    duration: Duration,
}

impl Turns {
    /// `devices`: all that will take part, in that order, also those that are still off.
    pub fn new(
        devices: Vec<DeviceInfo>,
        items: Vec<WorkItem>,
        flows: Arc<FlowSet>,
        cfg: SchedulerConfig,
        events: EventSink,
    ) -> Self {
        let jobs = tasks(&items, &devices, Strategy::Replicate).len();
        events.send(RunEvent::RunStarted { jobs, devices: devices.len() });
        let outcomes = skipped(&items, &devices);
        Self { items, flows, cfg, events, devices, outcomes, next_job: 1, duration: Duration::ZERO }
    }

    /// Run the items on the device at `place` of the list, now that it is on.
    pub async fn run(&mut self, place: usize, slot: DeviceSlot, cancel: &CancellationToken) {
        let started = Instant::now();
        if let Some(d) = self.devices.get_mut(place) {
            *d = slot.info.clone();
        }
        let queue = tasks(&self.items, std::slice::from_ref(&slot.info), Strategy::Replicate);
        let (items, flows, cfg) = (self.items.clone(), Arc::clone(&self.flows), self.cfg.clone());
        let events = self.events.clone();
        let (done, next) = run_queue(vec![slot], queue, items, flows, cfg, events, cancel, self.next_job).await;
        self.next_job = next;
        self.outcomes.extend(done);
        self.duration += started.elapsed();
    }

    /// The device at `place` does not take part: its items get this status and reason.
    pub fn not_run(&mut self, place: usize, status: FlowStatus, why: &str) {
        let Some(device) = self.devices.get(place) else { return };
        for t in tasks(&self.items, std::slice::from_ref(device), Strategy::Replicate) {
            let Some(item) = self.items.get(t.item) else { continue };
            let result = synthetic(item, device.id.clone(), status, why.into(), 0);
            self.outcomes.push(Outcome { item: t.item, result, attempts: Vec::new() });
        }
    }

    /// Whether something failed and the run is to stop at the first failure.
    pub fn is_over(&self) -> bool {
        let failed = |o: &Outcome| matches!(o.result.status, FlowStatus::Failed | FlowStatus::Error);
        self.cfg.fail_fast && self.outcomes.iter().any(failed)
    }

    pub fn finish(mut self) -> Summary {
        // Stable: the devices of one item stay in the order of their turns.
        self.outcomes.sort_by_key(|o| o.item);
        finished(self.outcomes, self.duration, self.devices, &self.events)
    }
}

fn fits(item: &WorkItem, device: &DeviceInfo) -> bool {
    item.flow.platform.is_none_or(|p| p == device.platform)
}

/// What there is to run. Higher priority first; stable for equal priority.
fn tasks(items: &[WorkItem], devices: &[DeviceInfo], strategy: Strategy) -> Vec<Task> {
    let mut order: Vec<(usize, &WorkItem)> = items.iter().enumerate().collect();
    order.sort_by_key(|(_, w)| std::cmp::Reverse(w.priority));
    let mut queue = Vec::new();
    for (i, item) in order {
        let mut targets = devices.iter().filter(|d| fits(item, d)).peekable();
        let base = Task { item: i, pinned: None, excluded: HashSet::new(), attempts: Vec::new(), moves: 0 };
        match strategy {
            Strategy::Shard => queue.extend(targets.peek().is_some().then_some(base)),
            Strategy::Replicate => queue.extend(targets.map(|d| Task { pinned: Some(d.id.clone()), ..base.clone() })),
        }
    }
    queue
}

/// Results for the items that none of the devices can run.
fn skipped(items: &[WorkItem], devices: &[DeviceInfo]) -> Vec<Outcome> {
    let alone = items.iter().enumerate().filter(|(_, w)| !devices.iter().any(|d| fits(w, d)));
    alone
        .map(|(i, item)| {
            let platform = item.flow.platform.map_or("any", |p| match p {
                Platform::Android => "android",
                Platform::Ios => "ios",
            });
            let why = format!("no connected {platform} device");
            let result = synthetic(item, DeviceId::new("-"), FlowStatus::Skipped, why, 0);
            Outcome { item: i, result, attempts: Vec::new() }
        })
        .collect()
}

fn finished(outcomes: Vec<Outcome>, duration: Duration, devices: Vec<DeviceInfo>, events: &EventSink) -> Summary {
    let summary = Summary { outcomes, duration, devices };
    events.send(RunEvent::RunFinished {
        passed: summary.count(FlowStatus::Passed),
        failed: summary.count(FlowStatus::Failed),
        flaky: summary.count(FlowStatus::Flaky),
        errors: summary.count(FlowStatus::Error),
        skipped: summary.count(FlowStatus::Skipped),
        cancelled: summary.count(FlowStatus::Cancelled),
        duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
    });
    summary
}

/// Run the queue until it is empty or no device is left. Returns the results, unsorted, and the
/// next free job number.
#[allow(clippy::too_many_arguments)]
async fn run_queue(
    devices: Vec<DeviceSlot>,
    queue: Vec<Task>,
    items: Vec<WorkItem>,
    flows: Arc<FlowSet>,
    cfg: SchedulerConfig,
    events: EventSink,
    cancel: &CancellationToken,
    next_job: u64,
) -> (Vec<Outcome>, u64) {
    let infos: Vec<DeviceInfo> = devices.iter().map(|d| d.info.clone()).collect();
    let parallel = cfg.parallel.unwrap_or(infos.len()).max(1);
    let shared = Arc::new(Shared {
        items,
        flows,
        cfg,
        events,
        cancel: cancel.child_token(),
        state: Mutex::new(State {
            queue,
            locks: HashSet::new(),
            running: 0,
            done: Vec::new(),
            alive: infos.iter().map(|d| d.id.clone()).collect(),
            next_job,
        }),
        devices: infos,
        changed: Notify::new(),
        slots: Semaphore::new(parallel),
    });

    let mut workers = JoinSet::new();
    for slot in devices {
        workers.spawn(worker(Arc::clone(&shared), slot));
    }
    while workers.join_next().await.is_some() {}

    // Whatever is left could not run: cancelled, or no healthy device remained.
    let mut st = shared.lock();
    let leftover = std::mem::take(&mut st.queue);
    for t in leftover {
        let Some(item) = shared.items.get(t.item) else { continue };
        let (status, msg) = if shared.cancel.is_cancelled() {
            (FlowStatus::Cancelled, "cancelled before it started".to_string())
        } else {
            (FlowStatus::Error, "no healthy compatible device was left to run it".to_string())
        };
        let device = t.pinned.clone().unwrap_or_else(|| DeviceId::new("-"));
        let mut r = synthetic(item, device, status, msg, 0);
        if let Some(last) = t.attempts.last() {
            r = FlowResult { status, message: r.message, ..last.clone() };
        }
        st.done.push(Outcome { item: t.item, result: r, attempts: t.attempts });
    }
    (std::mem::take(&mut st.done), st.next_job)
}

async fn healthy(shared: &Shared, slot: &DeviceSlot) -> Result<(), String> {
    if !shared.cfg.health_checks {
        return Ok(());
    }
    match tokio::time::timeout(shared.cfg.health_timeout, slot.driver.health()).await {
        Ok(Ok(h)) if h.is_usable() => {
            for w in h.warnings {
                shared.events.send(RunEvent::DeviceState {
                    device: slot.info.id.clone(),
                    state: "warning".into(),
                    message: Some(w),
                });
            }
            Ok(())
        }
        Ok(Ok(h)) => Err(if h.locked == Some(true) {
            "the screen is locked".into()
        } else {
            "the device does not respond".into()
        }),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("health check timed out after {}s", shared.cfg.health_timeout.as_secs())),
    }
}

fn mark_dead(shared: &Shared, id: &DeviceId, why: String) {
    shared.lock().alive.remove(id);
    shared.events.send(RunEvent::DeviceState { device: id.clone(), state: "unhealthy".into(), message: Some(why) });
    shared.changed.notify_waiters();
}

async fn worker(shared: Arc<Shared>, slot: DeviceSlot) {
    let id = slot.info.id.clone();
    if shared.cfg.run.record {
        shared.events.send(RunEvent::Device { info: slot.info.clone() });
    }
    if let Err(why) = healthy(&shared, &slot).await {
        mark_dead(&shared, &id, why);
        let _ = slot.driver.close().await;
        return;
    }
    shared.events.send(RunEvent::DeviceState { device: id.clone(), state: "ready".into(), message: None });

    loop {
        if shared.cancel.is_cancelled() {
            break;
        }
        // Register for wake-ups *before* looking, so a change between the look and the wait is
        // not missed.
        let notified = shared.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let picked = {
            let mut st = shared.lock();
            let pos = st.queue.iter().position(|t| {
                t.pinned.as_ref().is_none_or(|p| *p == id)
                    && !t.excluded.contains(&id)
                    && shared.compatible(t.item, &slot.info)
                    && shared.items.get(t.item).is_some_and(|w| w.flow.needs.iter().all(|n| !st.locks.contains(n)))
            });
            match pos {
                Some(p) => {
                    let task = st.queue.remove(p);
                    if let Some(w) = shared.items.get(task.item) {
                        for n in &w.flow.needs {
                            st.locks.insert(n.clone());
                        }
                    }
                    st.running += 1;
                    let job = st.next_job;
                    st.next_job += 1;
                    Some((task, job))
                }
                None => {
                    // Nothing for us now. Stop if nothing we could run will ever appear.
                    let mine_later = st.queue.iter().any(|t| {
                        t.pinned.as_ref().is_none_or(|p| *p == id)
                            && !t.excluded.contains(&id)
                            && shared.compatible(t.item, &slot.info)
                    });
                    // Running jobs may requeue work (infra retries), so wait while any run.
                    if !mine_later && st.running == 0 {
                        break;
                    }
                    None
                }
            }
        };

        let Some((mut task, job_id)) = picked else {
            tokio::select! {
                _ = &mut notified => {}
                _ = shared.cancel.cancelled() => {}
                // Belt and braces: re-check periodically even without a notification.
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            continue;
        };

        let Ok(_permit) = shared.slots.acquire().await else { break };
        let Some(item) = shared.items.get(task.item).cloned() else { break };
        let job = Job {
            id: job_id,
            flow: Arc::clone(&item.flow),
            flows: Arc::clone(&shared.flows),
            row: item.row.clone(),
            attempt: u32::try_from(task.attempts.len() + 1).unwrap_or(u32::MAX),
        };
        let result =
            run_job(Arc::clone(&slot.driver), job, &shared.cfg.run, shared.events.clone(), shared.cancel.child_token())
                .await;
        drop(_permit);
        let status = result.status;
        task.attempts.push(result);

        let mut device_broken = false;
        if status == FlowStatus::Error
            && let Err(why) = healthy(&shared, &slot).await
        {
            mark_dead(&shared, &id, why);
            device_broken = true;
        }

        {
            let mut st = shared.lock();
            for n in &item.flow.needs {
                st.locks.remove(n);
            }
            st.running = st.running.saturating_sub(1);
            let attempts_used = task.attempts.len();
            let max_attempts = 1 + shared.cfg.retries as usize;
            let cancelled = shared.cancel.is_cancelled();
            let requeue_elsewhere = status == FlowStatus::Error
                && shared.cfg.retry_on_other_device
                && task.pinned.is_none()
                && task.moves < shared.devices.len()
                && !cancelled;
            let retry_here = matches!(status, FlowStatus::Failed | FlowStatus::Error)
                && attempts_used < max_attempts
                && !device_broken
                && !cancelled;

            if requeue_elsewhere {
                let mut t = task.clone();
                t.excluded.insert(id.clone());
                t.moves += 1;
                if shared.runnable_somewhere(&st, &t) {
                    shared.events.send(RunEvent::Log {
                        job: job_id,
                        device: id.clone(),
                        message: "infrastructure error: requeued for another device".into(),
                    });
                    st.queue.insert(0, t);
                    drop(st);
                    shared.changed.notify_waiters();
                    if device_broken {
                        break;
                    }
                    continue;
                }
            }
            if retry_here {
                // Same device first: keep it pinned for the next attempt.
                let mut t = task.clone();
                if t.pinned.is_none() {
                    t.pinned = Some(id.clone());
                }
                st.queue.insert(0, t);
            } else {
                let mut final_result = task.attempts.last().cloned().unwrap_or_else(|| {
                    synthetic(&item, id.clone(), FlowStatus::Error, "no attempt recorded".into(), job_id)
                });
                // Flaky = it failed (or errored) on the *same* device, then passed. A pass on another
                // device after an infrastructure error (a pulled cable) is not test flakiness; it
                // stays `passed`, with a note.
                let earlier = &task.attempts[..attempts_used.saturating_sub(1)];
                let same_device_failures =
                    earlier.iter().filter(|a| !a.status.is_ok() && a.device == final_result.device).count();
                let moved_from: Vec<String> = earlier
                    .iter()
                    .filter(|a| a.status == FlowStatus::Error && a.device != final_result.device)
                    .map(|a| a.device.to_string())
                    .collect();
                if final_result.status == FlowStatus::Passed && same_device_failures > 0 {
                    final_result.status = FlowStatus::Flaky;
                    final_result.message =
                        Some(format!("passed on attempt {attempts_used} after {same_device_failures} failure(s)"));
                } else if final_result.status == FlowStatus::Passed && !moved_from.is_empty() {
                    final_result.message =
                        Some(format!("passed after an infrastructure error on {}", moved_from.join(", ")));
                }
                let failed = matches!(final_result.status, FlowStatus::Failed | FlowStatus::Error);
                st.done.push(Outcome { item: task.item, result: final_result, attempts: task.attempts });
                if failed && shared.cfg.fail_fast {
                    shared.cancel.cancel();
                }
            }
        }
        shared.changed.notify_waiters();
        if device_broken {
            break;
        }
    }
    let _ = slot.driver.close().await;
    shared.changed.notify_waiters();
}

/// Expand flows into work items: one per data row (rows are loaded here).
pub fn expand(flows: &FlowSet, roots: &[std::path::PathBuf]) -> Result<Vec<WorkItem>, String> {
    let mut items = Vec::new();
    for p in roots {
        let Some(flow) = flows.get(p) else {
            return Err(format!("{} was not loaded", p.display()));
        };
        let flow = Arc::new(flow.clone());
        match &flow.data {
            Some(src) => {
                let rows = orbit_flow::data::load_rows(src).map_err(|e| e.to_string())?;
                for row in rows {
                    items.push(WorkItem { flow: Arc::clone(&flow), row: Some(row), priority: 0 });
                }
            }
            None => items.push(WorkItem { flow, row: None, priority: 0 }),
        }
    }
    Ok(items)
}

/// Group outcomes by device, for per-device timelines.
pub fn by_device(outcomes: &[Outcome]) -> BTreeMap<DeviceId, Vec<&Outcome>> {
    let mut m: BTreeMap<DeviceId, Vec<&Outcome>> = BTreeMap::new();
    for o in outcomes {
        m.entry(o.result.device.clone()).or_default().push(o);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharding_is_round_robin_and_complete() {
        let items: Vec<usize> = (0..10).collect();
        let a = shard(items.clone(), 1, 3);
        let b = shard(items.clone(), 2, 3);
        let c = shard(items.clone(), 3, 3);
        assert_eq!(a, vec![0, 3, 6, 9]);
        assert_eq!(b, vec![1, 4, 7]);
        assert_eq!(c, vec![2, 5, 8]);
        assert_eq!(a.len() + b.len() + c.len(), 10);
        assert_eq!(shard(items.clone(), 1, 1), items);
    }
}
