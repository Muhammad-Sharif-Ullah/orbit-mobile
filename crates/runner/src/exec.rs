//! Step execution.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    Bounds, FlowStatus, Hierarchy, PercentPoint, Platform, Point, RunEvent, Size, StepStatus, TouchKind,
    format_duration,
};
use orbit_driver::{AlertKind, Driver, DriverError, Film, Key, LaunchOptions};
use orbit_flow::ast::{
    AppId, AssertCheck, Condition, Defaults, Direction, ForEachItems, SelectorSpec, Step, StepKind, TextSpec,
};
use orbit_flow::load::normalize;
use orbit_flow::{Scope, Template, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::wait::SettleTracker;
use crate::{EventSink, FlowResult, Job, Metrics, RunConfig, StepRecord, Video};

/// How one step (or block of steps) ended.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Pass,
    /// The test failed (assertion, missing element, app crash).
    Fail(String),
    /// Infrastructure failed (device gone, adb timeout).
    Error(String),
    Cancelled,
}

impl Outcome {
    fn status(&self) -> StepStatus {
        match self {
            Outcome::Pass => StepStatus::Passed,
            Outcome::Fail(_) => StepStatus::Failed,
            Outcome::Error(_) => StepStatus::Error,
            Outcome::Cancelled => StepStatus::Cancelled,
        }
    }

    fn message(&self) -> Option<String> {
        match self {
            Outcome::Fail(m) | Outcome::Error(m) => Some(m.clone()),
            Outcome::Cancelled => Some("cancelled".into()),
            Outcome::Pass => None,
        }
    }
}

type R<T> = std::result::Result<T, Outcome>;
type BoxFut<'a> = Pin<Box<dyn Future<Output = Outcome> + Send + 'a>>;

fn from_driver(e: DriverError) -> Outcome {
    match e {
        DriverError::Cancelled => Outcome::Cancelled,
        e if e.is_infra() => Outcome::Error(e.to_string()),
        e => Outcome::Fail(e.to_string()),
    }
}

pub(crate) struct Exec {
    driver: Arc<dyn Driver>,
    job: Job,
    cfg: RunConfig,
    events: EventSink,
    cancel: CancellationToken,
    scope: Scope,
    defaults: Defaults,
    records: Vec<StepRecord>,
    metrics: Metrics,
    artifacts: Vec<PathBuf>,
    start: Instant,
    deadline: Instant,
    settle: SettleTracker,
    keyboard_maybe_open: bool,
    screen: Option<Size>,
    apps: Vec<AppId>,
    shots: u32,
    film: Option<Filming>,
}

/// A video being recorded.
struct Filming {
    film: Box<dyn Film>,
    name: String,
    /// The whole flow, not a part it asked for.
    whole: bool,
    /// Only worth keeping if the flow fails.
    if_failed: bool,
}

/// Copying a long video from a device takes time, but not forever.
const SAVE_VIDEO: Duration = Duration::from_secs(300);

impl Exec {
    pub(crate) fn new(
        driver: Arc<dyn Driver>,
        job: Job,
        cfg: &RunConfig,
        events: EventSink,
        cancel: CancellationToken,
    ) -> Self {
        let platform = match driver.platform() {
            Platform::Android => "android",
            Platform::Ios => "ios",
        };
        let scope = Scope {
            env: cfg.env.clone(),
            row: job.row.as_ref().map(|r| r.values.clone()),
            vars: Default::default(),
            platform: platform.into(),
        };
        let mut defaults = job.flow.defaults.clone();
        if let Some(t) = cfg.step_timeout {
            defaults.timeout = t;
        }
        let now = Instant::now();
        let deadline = now + job.flow.timeout;
        let apps = vec![job.flow.app.clone()];
        Self {
            driver,
            job,
            cfg: cfg.clone(),
            events,
            cancel,
            scope,
            defaults,
            records: Vec::new(),
            metrics: Metrics::default(),
            artifacts: Vec::new(),
            start: now,
            deadline,
            settle: SettleTracker::default(),
            keyboard_maybe_open: false,
            screen: None,
            apps,
            shots: 0,
            film: None,
        }
    }

    fn device(&self) -> orbit_core::DeviceId {
        self.driver.id().clone()
    }

    pub(crate) async fn run(mut self) -> FlowResult {
        let flow = Arc::clone(&self.job.flow);
        self.events.send(RunEvent::JobStarted {
            job: self.job.id,
            device: self.device(),
            flow: flow.name.clone(),
            row: self.job.row.as_ref().map(|r| r.label.clone()),
            attempt: self.job.attempt,
        });

        // Shell variables `ORBIT_<NAME>` fill `${NAME}` (secrets stay out of flow files), below
        // `--env`; the flow's own env is the default under both.
        for (k, v) in std::env::vars() {
            if let Some(name) = k.strip_prefix("ORBIT_").filter(|n| !n.is_empty())
                && !self.scope.env.contains_key(name)
            {
                self.scope.env.insert(name.to_string(), v);
            }
        }
        // Flow env: defaults that `--env` overrides.
        for (k, t) in &flow.env {
            if !self.scope.env.contains_key(k) {
                match self.scope.render(t) {
                    Ok(v) => {
                        self.scope.env.insert(k.clone(), v);
                    }
                    Err(e) => return self.finish(Outcome::Fail(format!("env.{k}: {e}"))),
                }
            }
        }

        if self.cfg.video != Video::Off {
            let if_failed = self.cfg.video == Video::Failed;
            // A test is worth more than its video: go on without.
            match self.start_film("video".into(), true, if_failed).await {
                Ok(()) | Err(Outcome::Cancelled) => {}
                Err(e) => self.log(format!("no video of this flow: {}", e.message().unwrap_or_default())),
            }
        }

        let start = self.cfg.start_at;
        let mut outcome = if start == 0 { self.exec_steps(&flow.setup, "setup", 0).await } else { Outcome::Pass };
        for (i, step) in flow.steps.iter().enumerate() {
            if outcome != Outcome::Pass {
                break;
            }
            if i >= start || matches!(step.kind, StepKind::Set(_)) {
                outcome = self.exec_one(step, &(i + 1).to_string(), 0).await;
            }
        }
        if !flow.teardown.is_empty() {
            // Teardown always runs. After a cancel it runs under a fresh token, bounded by a short
            // grace period (the flow deadline is moved to now + grace).
            let saved = self.cancel.clone();
            if saved.is_cancelled() {
                self.cancel = CancellationToken::new();
                self.deadline = Instant::now() + self.cfg.teardown_grace;
            } else {
                self.deadline = self.deadline.max(Instant::now() + self.cfg.teardown_grace);
            }
            let td = self.exec_steps(&flow.teardown, "teardown", 0).await;
            self.cancel = saved;
            if outcome == Outcome::Pass && td != Outcome::Pass {
                outcome = match td {
                    Outcome::Fail(m) => Outcome::Fail(format!("teardown failed: {m}")),
                    other => other,
                };
            }
        }
        if self.film.as_ref().is_some_and(|f| f.if_failed) && outcome == Outcome::Pass {
            self.film = None;
        }
        if let Err(e) = self.save_film().await {
            self.log(e);
        }
        self.finish(outcome)
    }

    async fn start_film(&mut self, name: String, whole: bool, if_failed: bool) -> R<()> {
        let d = Arc::clone(&self.driver);
        let film = self.guard(d.film()).await?;
        self.film = Some(Filming { film, name, whole, if_failed });
        Ok(())
    }

    /// Stop filming, if it does, and keep the video.
    async fn save_film(&mut self) -> std::result::Result<(), String> {
        let Some(Filming { film, name, .. }) = self.film.take() else { return Ok(()) };
        self.shots += 1;
        let dir = self.artifacts_dir();
        let cannot = |e: String| format!("the video could not be saved: {e}");
        tokio::fs::create_dir_all(&dir).await.map_err(|e| cannot(format!("{}: {e}", dir.display())))?;
        // A retry writes to the same folder.
        let again = if self.job.attempt > 1 { format!("-attempt{}", self.job.attempt) } else { String::new() };
        let file = dir.join(format!("{:02}-{}{again}.mp4", self.shots, sanitize(&name)));
        let files = match tokio::time::timeout(SAVE_VIDEO, film.save(&file)).await {
            Ok(r) => r.map_err(|e| cannot(e.to_string()))?,
            Err(_) => return Err(cannot("the device took too long; film a shorter part".into())),
        };
        for path in files {
            self.add_artifact("video", path);
        }
        Ok(())
    }

    fn artifacts_dir(&self) -> PathBuf {
        let job = format!("{}-{}", self.job.id, sanitize(&self.job.flow.name));
        self.cfg.artifacts_dir.join(self.device().file_safe()).join(job)
    }

    fn add_artifact(&mut self, kind: &str, path: PathBuf) {
        self.events.send(RunEvent::Artifact {
            job: self.job.id,
            device: self.device(),
            kind: kind.into(),
            path: path.display().to_string(),
        });
        self.artifacts.push(path);
    }

    fn finish(self, outcome: Outcome) -> FlowResult {
        let status = match outcome {
            Outcome::Pass => FlowStatus::Passed,
            Outcome::Fail(_) => FlowStatus::Failed,
            Outcome::Error(_) => FlowStatus::Error,
            Outcome::Cancelled => FlowStatus::Cancelled,
        };
        let duration = self.start.elapsed();
        let result = FlowResult {
            job: self.job.id,
            device: self.device(),
            flow: self.job.flow.name.clone(),
            path: self.job.flow.path.clone(),
            row: self.job.row.as_ref().map(|r| r.label.clone()),
            status,
            message: outcome.message(),
            duration,
            steps: self.records,
            metrics: self.metrics,
            artifacts: self.artifacts,
        };
        self.events.send(RunEvent::JobFinished {
            job: result.job,
            device: result.device.clone(),
            flow: result.flow.clone(),
            status,
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            message: result.message.clone(),
        });
        result
    }

    // ----- driver calls: cancellable, bounded by the flow deadline, measured -----

    async fn guard<T>(&self, fut: impl Future<Output = orbit_driver::Result<T>>) -> R<T> {
        let flow_timeout = self.job.flow.timeout;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(Outcome::Cancelled),
            _ = tokio::time::sleep_until(self.deadline) => {
                Err(Outcome::Fail(format!("the flow exceeded its timeout of {}", format_duration(flow_timeout))))
            }
            r = fut => r.map_err(from_driver),
        }
    }

    async fn sleep(&self, d: Duration) -> R<()> {
        self.guard(async {
            tokio::time::sleep(d).await;
            Ok(())
        })
        .await
    }

    async fn hierarchy(&mut self) -> R<Hierarchy> {
        let d = Arc::clone(&self.driver);
        let t0 = Instant::now();
        let r = self.guard(d.hierarchy()).await;
        self.metrics.hierarchy_reads += 1;
        self.metrics.hierarchy_time += t0.elapsed();
        if let Ok(h) = &r
            && h.screen.width > 0
        {
            self.screen = Some(h.screen);
        }
        r
    }

    /// Say where the finger goes next, for a pointer on the live preview.
    fn touch(&self, kind: TouchKind, at: Point, to: Option<Point>, took: Duration) {
        if self.job.flow.show_touches {
            let duration_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
            let (job, device, screen) = (self.job.id, self.device(), self.screen);
            self.events.send(RunEvent::Touch { job, device, kind, at, to, screen, duration_ms });
        }
    }

    async fn act<T>(&mut self, fut: impl Future<Output = orbit_driver::Result<T>>) -> R<T> {
        let t0 = Instant::now();
        let r = self.guard(fut).await;
        self.metrics.actions += 1;
        self.metrics.action_time += t0.elapsed();
        // The screen is expected to change after an action.
        self.settle.reset();
        r
    }

    async fn screen_size(&mut self) -> R<Size> {
        match self.screen {
            Some(s) => Ok(s),
            None => Ok(self.hierarchy().await?.screen),
        }
    }

    fn log(&self, message: String) {
        self.events.send(RunEvent::Log { job: self.job.id, device: self.device(), message });
    }

    // ----- smart waiting -----

    /// Poll until `check` returns Some on a settled screen, or `timeout` passes.
    /// `Ok(Ok(..))` on success, `Ok(Err(last))` on timeout.
    async fn poll<T>(
        &mut self,
        timeout: Duration,
        mut check: impl FnMut(&Hierarchy) -> Option<T>,
    ) -> R<std::result::Result<(T, Hierarchy), Hierarchy>> {
        let started = Instant::now();
        let deadline = started + timeout;
        let mut interval = self.cfg.settle.poll_min;
        let mut first_hit: Option<Instant> = None;
        loop {
            let h = self.hierarchy().await?;
            if let Some(alert) = self.driver.detect_alert(&h) {
                match alert.kind {
                    AlertKind::Crash => return Err(Outcome::Fail(format!("the app crashed: {}", alert.text))),
                    AlertKind::Anr => {
                        return Err(Outcome::Fail(format!("the app is not responding (ANR): {}", alert.text)));
                    }
                    AlertKind::Permission => {}
                }
            }
            // Asked after each read: a driver can change how it reads (the Android agent starts
            // on the first read, or falls back to uiautomator).
            let settled = self.settle.observe(&h) || self.driver.hierarchy_is_settled();
            if let Some(t) = check(&h) {
                if settled {
                    return Ok(Ok((t, h)));
                }
                let hit = *first_hit.get_or_insert_with(Instant::now);
                if hit.elapsed() >= self.cfg.settle.budget {
                    self.log(format!(
                        "screen still changing after {}; continuing anyway",
                        format_duration(self.cfg.settle.budget)
                    ));
                    return Ok(Ok((t, h)));
                }
            }
            let now = Instant::now();
            if now >= deadline {
                // Found, just not confirmed still: on a slow device the confirming read may not
                // fit before the deadline. Using the element beats a false "not found".
                if let Some(t) = check(&h) {
                    self.log("time is up before the screen was confirmed still; continuing with what was found".into());
                    return Ok(Ok((t, h)));
                }
                return Ok(Err(h));
            }
            if first_hit.is_some() {
                // Found but still moving: check again soon.
                interval = self.cfg.settle.settle_interval();
            }
            self.sleep(interval.min(deadline - now)).await?;
            interval = self.cfg.settle.next_interval(interval);
        }
    }

    /// A settled snapshot of the current screen.
    async fn snapshot(&mut self) -> R<Hierarchy> {
        let budget = self.cfg.settle.budget;
        match self.poll(budget, |_| Some(())).await? {
            Ok((_, h)) | Err(h) => Ok(h),
        }
    }

    fn resolve(&self, spec: &SelectorSpec) -> R<orbit_core::Selector> {
        orbit_flow::resolve::resolve(spec, &self.scope).map_err(|e| Outcome::Fail(e.to_string()))
    }

    fn not_found(&self, sel: &orbit_core::Selector, h: &Hierarchy, timeout: Duration) -> Outcome {
        let mut msg = format!("element {sel} not found after {}", format_duration(timeout));
        let near = sel.near_misses(h, 3);
        if !near.is_empty() {
            let list: Vec<String> = near.iter().map(|e| e.describe()).collect();
            msg.push_str(&format!("; similar elements on screen: {}", list.join("; ")));
        }
        if let Some(pkg) = h.foreground_package() {
            msg.push_str(&format!(" (foreground app: {pkg})"));
        }
        if let Some(alert) = self.driver.detect_alert(h) {
            msg.push_str(&format!(
                "; a system dialog is in front of the app: {:?}. Answer it in the flow (e.g. `tap: \"Allow\"`)",
                alert.text
            ));
        }
        Outcome::Fail(msg)
    }

    /// Wait for an element and return the point to touch.
    async fn locate(&mut self, spec: &SelectorSpec, timeout: Duration) -> R<(Point, Option<Bounds>)> {
        let sel = self.resolve(spec)?;
        if let Some(p) = sel.point {
            let size = self.screen_size().await?;
            return Ok((p.to_pixels(size), None));
        }
        for attempt in 0..2 {
            let found = self.poll(timeout, |h| sel.find(h).and_then(|i| h.nodes.get(i).map(|e| e.bounds))).await?;
            let (bounds, h) = match found {
                Ok(ok) => ok,
                Err(last) => return Err(self.not_found(&sel, &last, timeout)),
            };
            let screen = Bounds::new(0, 0, h.screen.width, h.screen.height);
            let visible = bounds.intersect(&screen);
            let target = if visible.is_empty() { bounds.center() } else { visible.center() };
            // After typing, the keyboard may cover the target. iOS has the keyboard in the tree,
            // so we know; on Android it is another window, so anything in the lower part of
            // the screen counts as covered while a keyboard is up.
            if attempt == 0 && self.keyboard_maybe_open {
                let covered = match h.keyboard_bounds() {
                    Some(kb) => kb.contains(target),
                    None if target.y > h.screen.height * 55 / 100 => {
                        let d = Arc::clone(&self.driver);
                        self.act(d.keyboard_visible()).await?
                    }
                    None => false,
                };
                self.keyboard_maybe_open = false;
                if covered {
                    self.log("hiding the keyboard, which covers the target".into());
                    let d = Arc::clone(&self.driver);
                    let hidden = self
                        .act(async move {
                            match d.hide_keyboard().await {
                                Ok(()) => Ok(true),
                                Err(orbit_driver::DriverError::Unsupported { .. }) => Ok(false),
                                Err(e) => Err(e),
                            }
                        })
                        .await?;
                    if !hidden {
                        return Err(Outcome::Fail(format!(
                            "element {sel} is under the keyboard, and this platform cannot hide it: add a step that closes it first (`key: enter` if the field's return key does, or tap an empty area)"
                        )));
                    }
                    continue;
                }
            }
            return Ok((target, Some(bounds)));
        }
        Err(Outcome::Fail(format!("element {sel} stayed covered by the keyboard")))
    }

    fn current_app(&self) -> R<String> {
        let platform = self.driver.platform();
        self.apps
            .iter()
            .rev()
            .find_map(|a| a.for_platform(platform).map(str::to_string))
            .ok_or_else(|| Outcome::Fail("no app id: set `app:` in the flow, or write `launch: <app id>`".into()))
    }

    fn render(&self, t: &Template) -> R<String> {
        self.scope.render(t).map_err(|e| Outcome::Fail(e.to_string()))
    }

    // ----- steps -----

    fn exec_steps<'a>(&'a mut self, steps: &'a [Step], prefix: &'a str, depth: usize) -> BoxFut<'a> {
        Box::pin(async move {
            for (i, step) in steps.iter().enumerate() {
                let path = if prefix.is_empty() { format!("{}", i + 1) } else { format!("{prefix}.{}", i + 1) };
                let outcome = self.exec_one(step, &path, depth).await;
                if outcome != Outcome::Pass {
                    return outcome;
                }
            }
            Outcome::Pass
        })
    }

    async fn exec_one(&mut self, step: &Step, path: &str, depth: usize) -> Outcome {
        if self.cancel.is_cancelled() {
            return Outcome::Cancelled;
        }
        let label = step.opts.label.clone().unwrap_or_else(|| describe(&step.kind));
        let started = self.start.elapsed();
        let t0 = Instant::now();
        self.events.send(RunEvent::StepStarted {
            job: self.job.id,
            device: self.device(),
            path: path.to_string(),
            label: label.clone(),
        });
        let record_index = self.records.len();
        self.records.push(StepRecord {
            path: path.to_string(),
            label: label.clone(),
            depth,
            status: StepStatus::Passed,
            started,
            duration: Duration::ZERO,
            message: None,
            screenshot: None,
        });

        let skip = match &step.opts.when {
            Some(c) => match self.condition(c).await {
                Ok(v) => !v,
                Err(o) => return self.close(record_index, t0, o, path, &label),
            },
            None => false,
        };
        if skip {
            self.close(record_index, t0, Outcome::Pass, path, &label);
            if let Some(r) = self.records.get_mut(record_index) {
                r.status = StepStatus::Skipped;
                r.message = Some("`when` condition was false".into());
            }
            self.emit_finished(record_index);
            return Outcome::Pass;
        }

        let retries = step.opts.retries.unwrap_or(self.defaults.retries);
        let timeout = step.opts.timeout.unwrap_or(self.defaults.timeout);
        let mut outcome = Outcome::Pass;
        for attempt in 0..=retries {
            outcome = self.exec_kind(&step.kind, timeout, path, depth).await;
            if !matches!(outcome, Outcome::Fail(_)) || attempt == retries {
                break;
            }
            self.log(format!("step {path} failed (attempt {}/{}), retrying", attempt + 1, retries + 1));
        }

        if let Outcome::Fail(_) = &outcome
            && self.cfg.screenshot_on_failure
            && !step.kind.children().iter().any(|c| !c.is_empty())
            && !matches!(step.kind, StepKind::Run { .. })
        {
            let shot = self.save_screenshot(&format!("failure-{}", path.replace('.', "_"))).await;
            if let (Some(p), Some(r)) = (shot, self.records.get_mut(record_index)) {
                r.screenshot = Some(p);
            }
        }

        if step.opts.optional
            && let Outcome::Fail(m) = &outcome
        {
            let m = m.clone();
            self.close(record_index, t0, Outcome::Pass, path, &label);
            if let Some(r) = self.records.get_mut(record_index) {
                r.status = StepStatus::Warned;
                r.message = Some(m);
            }
            self.emit_finished(record_index);
            return Outcome::Pass;
        }
        let o = self.close(record_index, t0, outcome, path, &label);
        self.emit_finished(record_index);
        o
    }

    fn close(&mut self, idx: usize, t0: Instant, outcome: Outcome, _path: &str, _label: &str) -> Outcome {
        if let Some(r) = self.records.get_mut(idx) {
            r.duration = t0.elapsed();
            r.status = outcome.status();
            if r.message.is_none() {
                r.message = outcome.message();
            }
        }
        outcome
    }

    fn emit_finished(&self, idx: usize) {
        if let Some(r) = self.records.get(idx) {
            self.events.send(RunEvent::StepFinished {
                job: self.job.id,
                device: self.device(),
                path: r.path.clone(),
                label: r.label.clone(),
                status: r.status,
                duration_ms: u64::try_from(r.duration.as_millis()).unwrap_or(u64::MAX),
                message: r.message.clone(),
            });
        }
    }

    async fn save_screenshot(&mut self, name: &str) -> Option<PathBuf> {
        let d = Arc::clone(&self.driver);
        // A screenshot of a failure must not turn into a second failure: bounded and best effort.
        let png = tokio::time::timeout(Duration::from_secs(15), d.screenshot()).await.ok()?.ok()?;
        self.shots += 1;
        let dir = self.artifacts_dir();
        tokio::fs::create_dir_all(&dir).await.ok()?;
        let path = dir.join(format!("{:02}-{}.png", self.shots, sanitize(name)));
        tokio::fs::write(&path, png).await.ok()?;
        self.add_artifact("screenshot", path.clone());
        Some(path)
    }

    async fn condition(&mut self, c: &Condition) -> R<bool> {
        Ok(match c {
            Condition::Visible(spec) | Condition::NotVisible(spec) => {
                let sel = self.resolve(spec)?;
                let h = self.snapshot().await?;
                let found = sel.find(&h).is_some();
                if matches!(c, Condition::Visible(_)) { found } else { !found }
            }
            Condition::Platform(p) => self.driver.platform() == *p,
            Condition::Env(pairs) => {
                let mut all = true;
                for (k, t) in pairs {
                    let want = self.render(t)?;
                    let have = self.scope.lookup(k).map(|v| v.to_string());
                    all &= have.as_deref() == Some(want.as_str());
                }
                all
            }
            Condition::Expr(e) => self.scope.eval_bool(e).map_err(|e| Outcome::Fail(e.to_string()))?,
            Condition::All(cs) => {
                for c in cs {
                    if !Box::pin(self.condition(c)).await? {
                        return Ok(false);
                    }
                }
                true
            }
            Condition::Any(cs) => {
                for c in cs {
                    if Box::pin(self.condition(c)).await? {
                        return Ok(true);
                    }
                }
                false
            }
            Condition::Not(c) => !Box::pin(self.condition(c)).await?,
        })
    }

    async fn exec_kind(&mut self, kind: &StepKind, timeout: Duration, path: &str, depth: usize) -> Outcome {
        match self.exec_kind_inner(kind, timeout, path, depth).await {
            Ok(o) => o,
            Err(o) => o,
        }
    }

    async fn exec_kind_inner(&mut self, kind: &StepKind, timeout: Duration, path: &str, depth: usize) -> R<Outcome> {
        let d = Arc::clone(&self.driver);
        match kind {
            StepKind::Launch { app, clear, stop, permissions, args } => {
                let app = match app {
                    Some(t) => self.render(t)?,
                    None => self.current_app()?,
                };
                let mut rendered = Vec::new();
                for (k, v) in args {
                    rendered.push((k.clone(), self.render(v)?));
                }
                let opts =
                    LaunchOptions { clear_state: *clear, stop_first: *stop, permissions: *permissions, args: rendered };
                self.act(d.launch_app(&app, &opts)).await?;
                self.keyboard_maybe_open = false;
            }
            StepKind::Stop(app) | StepKind::ClearData(app) => {
                let app = match app {
                    Some(t) => self.render(t)?,
                    None => self.current_app()?,
                };
                if matches!(kind, StepKind::Stop(_)) {
                    self.act(d.stop_app(&app)).await?;
                } else {
                    self.act(d.clear_data(&app)).await?;
                }
            }
            StepKind::Tap(spec) => {
                let (p, b) = self.locate(spec, timeout).await?;
                self.touch(TouchKind::Tap, p, None, Duration::ZERO);
                self.act(d.tap(p)).await?;
                if b.is_some() {
                    self.keyboard_maybe_open = true;
                }
            }
            StepKind::DoubleTap(spec) => {
                let (p, _) = self.locate(spec, timeout).await?;
                self.touch(TouchKind::DoubleTap, p, None, Duration::ZERO);
                self.act(d.double_tap(p)).await?;
            }
            StepKind::LongPress { target, hold } => {
                let (p, _) = self.locate(target, timeout).await?;
                self.touch(TouchKind::LongPress, p, None, *hold);
                self.act(d.long_press(p, *hold)).await?;
            }
            StepKind::Type { text, into, clear } => {
                let text = self.render(text)?;
                if let Some(spec) = into {
                    let sel = self.resolve(spec)?;
                    let (p, _) = self.locate(spec, timeout).await?;
                    self.touch(TouchKind::Tap, p, None, Duration::ZERO);
                    self.act(d.tap(p)).await?;
                    if *clear {
                        let h = self.snapshot().await?;
                        let existing = sel.find(&h).and_then(|i| h.nodes.get(i)).map_or(0, |e| e.text.chars().count());
                        let n = u32::try_from(existing).unwrap_or(500).saturating_add(5);
                        self.act(d.erase(n)).await?;
                    }
                } else {
                    // A bare `type` goes to the focused field. Right after a tap that opens a new
                    // screen the field is not focused yet and keystrokes would be lost, so wait
                    // for a focused text field first.
                    // A keyboard in the tree (iOS puts it there; Android does not) also counts:
                    // iOS does not always mark the field itself as focused.
                    let focused = self
                        .poll(timeout, |h| {
                            (h.nodes.iter().enumerate().any(|(i, e)| e.focused && is_editable(e) && h.is_visible(i))
                                || h.keyboard_bounds().is_some())
                            .then_some(())
                        })
                        .await?;
                    if focused.is_err() {
                        // Some fields (web views, custom widgets) never report focus; the keyboard
                        // being up is good enough evidence.
                        if !self.act(d.keyboard_visible()).await? {
                            return Ok(Outcome::Fail(format!(
                                "no text field has focus after {}: tap a field first, or write `type: {{ text: ..., into: <selector> }}`",
                                format_duration(timeout)
                            )));
                        }
                        self.log("no focused field reported, but the keyboard is up: typing".into());
                    }
                    if *clear {
                        self.act(d.erase(50)).await?;
                    }
                }
                self.act(d.type_text(&text)).await?;
                self.keyboard_maybe_open = true;
            }
            StepKind::Erase(n) => {
                self.act(d.erase(*n)).await?;
            }
            StepKind::Key(k) => {
                self.act(d.key(*k)).await?;
                if *k == Key::Back {
                    self.keyboard_maybe_open = false;
                }
            }
            StepKind::HideKeyboard => {
                self.act(d.hide_keyboard()).await?;
                self.keyboard_maybe_open = false;
            }
            StepKind::Swipe { direction, from, to, on, duration } => {
                let size = self.screen_size().await?;
                let area = match on {
                    Some(spec) => {
                        self.locate(spec, timeout).await?.1.unwrap_or(Bounds::new(0, 0, size.width, size.height))
                    }
                    None => Bounds::new(0, 0, size.width, size.height),
                };
                let (a, b) = match (from, to, direction) {
                    (Some(f), Some(t), _) => (self.locate(f, timeout).await?.0, self.locate(t, timeout).await?.0),
                    (Some(f), None, Some(dir)) => {
                        let start = self.locate(f, timeout).await?.0;
                        let (dx, dy) = dir_vector(*dir);
                        let end = Point::new(start.x + dx * size.width * 2 / 5, start.y + dy * size.height * 2 / 5);
                        (start, end)
                    }
                    (_, _, Some(dir)) => swipe_in(area, *dir),
                    _ => return Ok(Outcome::Fail("swipe needs a direction or from/to".into())),
                };
                self.touch(TouchKind::Swipe, a, Some(b), *duration);
                self.act(d.swipe(a, b, *duration)).await?;
            }
            StepKind::ScrollUntil { target, direction, max } => {
                let sel = self.resolve(target)?;
                let size = self.screen_size().await?;
                let screen = Bounds::new(0, 0, size.width, size.height);
                // Scrolling *down* the content means swiping *up*.
                let swipe_dir = match direction {
                    Direction::Down => Direction::Up,
                    Direction::Up => Direction::Down,
                    Direction::Left => Direction::Right,
                    Direction::Right => Direction::Left,
                };
                let mut last_fp = None;
                for i in 0..=*max {
                    let h = self.snapshot().await?;
                    if sel.find(&h).is_some() {
                        return Ok(Outcome::Pass);
                    }
                    let fp = h.fingerprint(|_| false);
                    if last_fp == Some(fp) {
                        return Ok(Outcome::Fail(format!(
                            "{sel} not found: reached the end of the list after {i} scroll(s)"
                        )));
                    }
                    last_fp = Some(fp);
                    if i < *max {
                        let (a, b) = swipe_in(screen, swipe_dir);
                        self.touch(TouchKind::Swipe, a, Some(b), Duration::from_millis(400));
                        self.act(d.swipe(a, b, Duration::from_millis(400))).await?;
                    }
                }
                return Ok(Outcome::Fail(format!("{sel} not found after {max} scroll(s)")));
            }
            StepKind::WaitVisible(spec) => {
                self.locate(spec, timeout).await?;
            }
            StepKind::WaitGone(spec) | StepKind::Assert { check: AssertCheck::NotVisible(spec), .. } => {
                let sel = self.resolve(spec)?;
                if self.poll(timeout, |h| sel.find(h).is_none().then_some(())).await?.is_err() {
                    let msg = match kind {
                        StepKind::Assert { message: Some(m), .. } => self.render(m)?,
                        _ => format!("{sel} is still visible after {}", format_duration(timeout)),
                    };
                    return Ok(Outcome::Fail(msg));
                }
            }
            StepKind::WaitSettle => {
                self.snapshot().await?;
            }
            StepKind::WaitFor(dur) => {
                self.sleep(*dur).await?;
            }
            StepKind::Assert { check, message } => {
                let failed = self.assert(check, timeout).await?;
                if let Some(why) = failed {
                    let msg = match message {
                        Some(m) => format!("{} ({why})", self.render(m)?),
                        None => why,
                    };
                    return Ok(Outcome::Fail(msg));
                }
            }
            StepKind::If { cond, then, otherwise } => {
                let branch = if self.condition(cond).await? { ("then", then) } else { ("else", otherwise) };
                let prefix = format!("{path}.{}", branch.0);
                return Ok(self.exec_steps(branch.1, &prefix, depth + 1).await);
            }
            StepKind::Repeat { times, while_, until, max, steps } => {
                let times = match times {
                    Some(t) => {
                        let s = self.render(t)?;
                        Some(
                            s.trim()
                                .parse::<u32>()
                                .map_err(|_| Outcome::Fail(format!("repeat.times: {s:?} is not a number")))?,
                        )
                    }
                    None => None,
                };
                let limit = times.unwrap_or(*max);
                let mut i = 0;
                loop {
                    if i >= limit {
                        if until.is_some() && times.is_none() {
                            return Ok(Outcome::Fail(format!(
                                "repeat reached max {max} iterations before `until` held"
                            )));
                        }
                        break;
                    }
                    if let Some(c) = while_
                        && !self.condition(c).await?
                    {
                        break;
                    }
                    let prefix = format!("{path}[{}]", i + 1);
                    let o = self.exec_steps(steps, &prefix, depth + 1).await;
                    if o != Outcome::Pass {
                        return Ok(o);
                    }
                    i += 1;
                    if let Some(c) = until
                        && self.condition(c).await?
                    {
                        break;
                    }
                }
            }
            StepKind::ForEach { items, as_, steps } => {
                let values: Vec<Value> = match items {
                    ForEachItems::List(ts) => {
                        let mut v = Vec::new();
                        for t in ts {
                            v.push(Value::Str(self.render(t)?));
                        }
                        v
                    }
                    ForEachItems::Expr(e) => match self.scope.eval(e).map_err(|e| Outcome::Fail(e.to_string()))? {
                        Value::List(l) => l,
                        Value::Str(s) => s.split(',').map(|x| Value::Str(x.trim().to_string())).collect(),
                        other => vec![other],
                    },
                };
                for (i, v) in values.into_iter().enumerate() {
                    self.scope.vars.insert(as_.clone(), v);
                    let prefix = format!("{path}[{}]", i + 1);
                    let o = self.exec_steps(steps, &prefix, depth + 1).await;
                    if o != Outcome::Pass {
                        return Ok(o);
                    }
                }
            }
            StepKind::Run { file, env } => {
                let flows = Arc::clone(&self.job.flows);
                let Some(sub) = flows.get(&normalize(file)) else {
                    return Ok(Outcome::Fail(format!(
                        "sub-flow {} was not loaded; run `orbit validate`",
                        file.display()
                    )));
                };
                let mut saved = Vec::new();
                let pending: Vec<(String, Template)> = env
                    .iter()
                    .chain(sub.env.iter().filter(|(k, _)| !self.scope.env.contains_key(k)))
                    .cloned()
                    .collect();
                for (k, t) in &pending {
                    let v = self.render(t)?;
                    saved.push((k.clone(), self.scope.env.insert(k.clone(), v)));
                }
                if !sub.app.is_empty() {
                    self.apps.push(sub.app.clone());
                }
                let prefix = format!("{path}.run");
                let mut o = self.exec_steps(&sub.setup, &prefix, depth + 1).await;
                if o == Outcome::Pass {
                    o = self.exec_steps(&sub.steps, &prefix, depth + 1).await;
                }
                if !sub.teardown.is_empty() {
                    let td = self.exec_steps(&sub.teardown, &prefix, depth + 1).await;
                    if o == Outcome::Pass {
                        o = td;
                    }
                }
                if !sub.app.is_empty() {
                    self.apps.pop();
                }
                for (k, old) in saved.into_iter().rev() {
                    match old {
                        Some(v) => self.scope.env.insert(k, v),
                        None => self.scope.env.remove(&k),
                    };
                }
                return Ok(o);
            }
            StepKind::Set(pairs) => {
                for (k, t) in pairs {
                    let v = match t.parts.as_slice() {
                        [orbit_flow::template::Part::Expr(e)] => {
                            self.scope.eval(e).map_err(|e| Outcome::Fail(e.to_string()))?
                        }
                        _ => Value::Str(self.render(t)?),
                    };
                    self.scope.vars.insert(k.clone(), v);
                }
            }
            StepKind::Script(src) => {
                let printed = self.scope.run_script(src).map_err(|e| Outcome::Fail(e.to_string()))?;
                for line in printed {
                    self.log(line);
                }
            }
            StepKind::Screenshot(name) => {
                let name = match name {
                    Some(t) => self.render(t)?,
                    None => format!("step-{}", path.replace('.', "_")),
                };
                if self.save_screenshot(&name).await.is_none() {
                    return Ok(Outcome::Error("could not take or save the screenshot".into()));
                }
            }
            StepKind::StartVideo(name) => {
                if let Some(f) = self.film.as_mut().filter(|f| f.whole) {
                    // Asked for by the flow: keep it, however the flow ends.
                    f.if_failed = false;
                    self.log("the whole flow is being filmed already".into());
                    return Ok(Outcome::Pass);
                }
                let name = match name {
                    Some(t) => self.render(t)?,
                    None => format!("step-{}", path.replace('.', "_")),
                };
                // Without a `stop_video` in between, the next part starts here.
                self.save_film().await.map_err(Outcome::Error)?;
                self.start_film(name, false, false).await?;
            }
            StepKind::StopVideo => {
                if self.film.is_none() {
                    return Ok(Outcome::Fail("nothing is being filmed: add `start_video` before this step".into()));
                }
                if self.film.as_ref().is_some_and(|f| !f.whole) {
                    self.save_film().await.map_err(Outcome::Error)?;
                }
            }
            StepKind::Fail(t) => return Ok(Outcome::Fail(self.render(t)?)),
            StepKind::Log(t) => {
                let m = self.render(t)?;
                self.log(m);
            }
        }
        Ok(Outcome::Pass)
    }

    /// Returns `Some(reason)` when the assertion failed.
    async fn assert(&mut self, check: &AssertCheck, timeout: Duration) -> R<Option<String>> {
        Ok(match check {
            AssertCheck::Visible(spec) => match self.locate(spec, timeout).await {
                Ok(_) => None,
                Err(Outcome::Fail(m)) => Some(m),
                Err(o) => return Err(o),
            },
            AssertCheck::NotVisible(_) => None, // handled with WaitGone
            AssertCheck::TextEquals(spec, want) | AssertCheck::TextMatches(spec, want) => {
                let sel = self.resolve(spec)?;
                let want = self.render(want)?;
                let re = match check {
                    AssertCheck::TextMatches(..) => Some(
                        orbit_core::TextMatch::regex(&want)
                            .map_err(|e| Outcome::Fail(format!("invalid regex: {e}")))?,
                    ),
                    _ => None,
                };
                let ok = |t: &str| match &re {
                    Some(r) => r.is_match(t),
                    None => t == want,
                };
                match self
                    .poll(timeout, |h| sel.find(h).and_then(|i| h.nodes.get(i)).filter(|e| ok(&e.text)).map(|_| ()))
                    .await?
                {
                    Ok(_) => None,
                    Err(h) => Some(match sel.find(&h).and_then(|i| h.nodes.get(i)) {
                        Some(e) => format!(
                            "{sel} has text {}, expected {}",
                            orbit_core::quote(&e.text),
                            orbit_core::quote(&want.to_string())
                        ),
                        None => format!("{sel} not found"),
                    }),
                }
            }
            AssertCheck::Enabled(spec, want) | AssertCheck::Checked(spec, want) => {
                let sel = self.resolve(spec)?;
                let is_enabled = matches!(check, AssertCheck::Enabled(..));
                let pick = |e: &orbit_core::Element| if is_enabled { e.enabled } else { e.checked };
                match self
                    .poll(timeout, |h| {
                        sel.find(h).and_then(|i| h.nodes.get(i)).filter(|e| pick(e) == *want).map(|_| ())
                    })
                    .await?
                {
                    Ok(_) => None,
                    Err(_) => {
                        let what = if is_enabled { "enabled" } else { "checked" };
                        Some(format!("{sel} is not {}{what}", if *want { "" } else { "un" }))
                    }
                }
            }
            AssertCheck::Expr(e) => {
                if self.scope.eval_bool(e).map_err(|e| Outcome::Fail(e.to_string()))? {
                    None
                } else {
                    Some(format!("expression is false: {e}"))
                }
            }
        })
    }
}

fn dir_vector(d: Direction) -> (i32, i32) {
    match d {
        Direction::Up => (0, -1),
        Direction::Down => (0, 1),
        Direction::Left => (-1, 0),
        Direction::Right => (1, 0),
    }
}

/// A swipe across the middle of `area` in direction `d`.
fn swipe_in(area: Bounds, d: Direction) -> (Point, Point) {
    let at = |fx: f64, fy: f64| {
        let p = PercentPoint { x: fx, y: fy }.to_pixels(Size::new(area.width(), area.height()));
        Point::new(area.left + p.x, area.top + p.y)
    };
    match d {
        Direction::Up => (at(50.0, 75.0), at(50.0, 25.0)),
        Direction::Down => (at(50.0, 25.0), at(50.0, 75.0)),
        Direction::Left => (at(85.0, 50.0), at(15.0, 50.0)),
        Direction::Right => (at(15.0, 50.0), at(85.0, 50.0)),
    }
}

/// Whether an element takes text input.
fn is_editable(e: &orbit_core::Element) -> bool {
    e.password
        // Android widget classes, then XCUITest element types (TextField also covers
        // SecureTextField; a plain iOS TextView is editable text).
        || ["EditText", "AutoCompleteTextView", "TextField", "TextView.Editable", "SearchView", "TextInput", "SearchField"]
            .iter()
            .any(|c| e.class.contains(c))
        || e.class == "TextView"
}

fn sanitize(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    s.chars().take(60).collect()
}

fn text_spec(t: &TextSpec) -> String {
    orbit_core::quote(&t.value.to_string())
}

/// A short human description of a selector, for step labels.
pub fn describe_selector(s: &SelectorSpec) -> String {
    if let Some(p) = &s.point {
        return format!("point {p}");
    }
    let mut parts = Vec::new();
    for (k, v) in [("", &s.label), ("id=", &s.id), ("text=", &s.text), ("desc=", &s.desc), ("class=", &s.class)] {
        if let Some(v) = v {
            parts.push(format!("{k}{}", text_spec(v)));
        }
    }
    for (r, a) in &s.relations {
        parts.push(format!("{} {}", r.key(), describe_selector(a)));
    }
    if let Some(i) = s.index {
        parts.push(format!("#{i}"));
    }
    parts.join(" ")
}

/// A short human description of a step, used when it has no `label`.
pub fn describe(kind: &StepKind) -> String {
    match kind {
        StepKind::Launch { app, clear, .. } => {
            let mut s = "launch".to_string();
            if let Some(a) = app {
                s.push_str(&format!(" {a}"));
            }
            if *clear {
                s.push_str(" (clear)");
            }
            s
        }
        StepKind::Tap(s) => format!("tap {}", describe_selector(s)),
        StepKind::DoubleTap(s) => format!("double tap {}", describe_selector(s)),
        StepKind::LongPress { target, .. } => format!("long press {}", describe_selector(target)),
        StepKind::Type { text, into, .. } => match into {
            Some(s) => format!("type {} into {}", orbit_core::quote(&text.to_string()), describe_selector(s)),
            None => format!("type {}", orbit_core::quote(&text.to_string())),
        },
        StepKind::Key(k) => format!("press {k}"),
        StepKind::Swipe { direction: Some(d), .. } => format!("swipe {}", d.name()),
        StepKind::ScrollUntil { target, .. } => format!("scroll until {}", describe_selector(target)),
        StepKind::WaitVisible(s) => format!("wait for {}", describe_selector(s)),
        StepKind::WaitGone(s) => format!("wait until {} is gone", describe_selector(s)),
        StepKind::WaitFor(d) => format!("wait {}", format_duration(*d)),
        StepKind::Assert { check, .. } => match check {
            AssertCheck::Visible(s) => format!("assert visible {}", describe_selector(s)),
            AssertCheck::NotVisible(s) => format!("assert not visible {}", describe_selector(s)),
            AssertCheck::TextEquals(s, t) => {
                format!("assert {} text = {}", describe_selector(s), orbit_core::quote(&t.to_string()))
            }
            AssertCheck::TextMatches(s, t) => {
                format!("assert {} text ~ {}", describe_selector(s), orbit_core::quote(&t.to_string()))
            }
            AssertCheck::Enabled(s, b) => {
                format!("assert {} {}", describe_selector(s), if *b { "enabled" } else { "disabled" })
            }
            AssertCheck::Checked(s, b) => {
                format!("assert {} {}", describe_selector(s), if *b { "checked" } else { "unchecked" })
            }
            AssertCheck::Expr(e) => format!("assert {e}"),
        },
        StepKind::Run { file, .. } => {
            format!("run {}", file.file_name().map_or_else(String::new, |f| f.to_string_lossy().into_owned()))
        }
        StepKind::Fail(t) => format!("fail {}", orbit_core::quote(&t.to_string())),
        StepKind::Log(t) => format!("log {}", orbit_core::quote(&t.to_string())),
        other => other.key().replace('_', " "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(class: &str) -> orbit_core::Element {
        orbit_core::Element { class: class.into(), ..Default::default() }
    }

    #[test]
    fn editable_classes_on_both_platforms() {
        for c in ["android.widget.EditText", "TextField", "SecureTextField", "SearchField", "TextView"] {
            assert!(is_editable(&el(c)), "{c}");
        }
        for c in ["android.widget.TextView", "StaticText", "Button", "Cell"] {
            assert!(!is_editable(&el(c)), "{c}");
        }
    }
}
