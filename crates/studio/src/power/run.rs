//! One run on many devices, all together or one after the other, starting those that are off.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use orbit_core::FlowStatus;
use orbit_flow::{FlowSet, Order, RunOn, Window};
use orbit_runner::EventSink;
use orbit_scheduler::{DeviceSlot, SchedulerConfig, Strategy, Summary, Turns, WorkItem, run_all};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{Kind, Known, Power, PowerError, Started, choose};

/// Where and how a run runs, decided.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Choice {
    /// Names or ids, as written. Empty: nobody named any.
    pub devices: Vec<String>,
    pub order: Order,
    pub start: Option<Window>,
    pub stop_after: bool,
    pub same_test: bool,
}

/// Decide key by key: the command line, then the devices file, then the tests, then what is
/// chosen in the app. `tests`: the ones that are started, not their sub-flows.
pub fn settle(cli: RunOn, file: RunOn, tests: &[(PathBuf, RunOn)], app: RunOn) -> Result<Choice, PowerError> {
    let above = cli.or(file);
    let mut decided: Option<(&PathBuf, RunOn)> = None;
    for (path, says) in tests.iter().filter(|(_, r)| !r.is_empty()) {
        let result = above.clone().or(says.clone());
        match &decided {
            Some((first, other)) if *other != result => {
                return Err(PowerError::Disagree {
                    first: first.display().to_string(),
                    second: path.display().to_string(),
                });
            }
            Some(_) => {}
            None => decided = Some((path, result)),
        }
    }
    let r = decided.map_or(above, |(_, r)| r).or(app);
    let order = r.order.unwrap_or_default();
    if r.start.is_some() && r.devices.is_empty() {
        return Err(PowerError::StartWhat);
    }
    if order == Order::OneByOne && r.same_test == Some(false) {
        return Err(PowerError::DividedInTurn);
    }
    Ok(Choice {
        devices: r.devices,
        order,
        start: r.start,
        stop_after: r.stop_after.unwrap_or_default(),
        same_test: r.same_test.unwrap_or(order == Order::OneByOne),
    })
}

/// What happens to the devices, to tell the person. Devices go by their name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Starting(String),
    /// Orbit started it, and it took this long until it could be used.
    Ready(String, Duration),
    NotStarted(String, String),
    /// No test of this run is for its platform.
    NoTest(String),
    TurnedOff(String),
    /// After the run: these were started for it and are still on.
    StaysOn(Vec<String>),
    Problem(String),
}

/// Run the items on the chosen devices. What was off before and started here is turned off again
/// when the choice says so, also after a failure or cancel.
#[allow(clippy::too_many_arguments)]
pub async fn run_on(
    power: &dyn Power,
    choice: &Choice,
    items: Vec<WorkItem>,
    flows: Arc<FlowSet>,
    cfg: SchedulerConfig,
    events: EventSink,
    notes: impl Fn(Note) + Send + Sync,
    cancel: CancellationToken,
) -> Result<Summary, PowerError> {
    let (known, problems) = power.known().await;
    let chosen = choose(&known, &choice.devices, choice.start.is_some());
    if chosen.is_err() {
        // Perhaps why one was not found. Otherwise it is about devices nobody asked for.
        problems.into_iter().for_each(|p| notes(Note::Problem(p)));
    }
    let mut devices = chosen?;
    for d in devices.iter().filter(|d| d.on.is_none()) {
        match d.kind {
            Kind::Phone => return Err(PowerError::NotReady { name: d.name.clone() }),
            _ if choice.start.is_none() => return Err(PowerError::Off { name: d.name.clone() }),
            _ => {}
        }
    }
    let has_test = |d: &Known| items.iter().any(|i| i.flow.platform.is_none_or(|p| p == d.platform()));
    if !devices.iter().any(has_test) {
        let infos = devices.iter().map(Known::info).collect();
        return Ok(Turns::new(infos, items, flows, cfg, events).finish());
    }
    devices.retain(|d| {
        let keep = has_test(d);
        if !keep {
            notes(Note::NoTest(d.name.clone()));
        }
        keep
    });

    let run = Run { power, choice, notes: &notes, cancel: &cancel };
    match choice.order {
        Order::Together => {
            let mut slots = Vec::new();
            let mut started = Vec::new();
            for d in &devices {
                match run.bring(d).await {
                    Ok(s) => {
                        slots.push(s.slot);
                        started.extend(s.by_orbit.then_some(d));
                    }
                    Err(e) => {
                        // A result with a device missing would look like a full one.
                        for s in &slots {
                            let _ = s.driver.close().await;
                        }
                        run.turn_off(&started).await;
                        return Err(e);
                    }
                }
            }
            let strategy = if choice.same_test { Strategy::Replicate } else { Strategy::Shard };
            let cfg = SchedulerConfig { strategy, ..cfg };
            let summary = run_all(slots, items, flows, cfg, events, cancel.clone()).await;
            run.after(&started).await;
            Ok(summary)
        }
        Order::OneByOne => {
            let infos = devices.iter().map(Known::info).collect();
            let mut turns = Turns::new(infos, items, flows, cfg, events);
            let mut on = Vec::new();
            for (place, d) in devices.iter().enumerate() {
                if cancel.is_cancelled() || turns.is_over() {
                    let why = if cancel.is_cancelled() { "cancelled" } else { "stopped after the first failure" };
                    turns.not_run(place, FlowStatus::Cancelled, &format!("{why} before it started"));
                    continue;
                }
                match run.bring(d).await {
                    Ok(s) => {
                        turns.run(place, s.slot, &cancel).await;
                        match (s.by_orbit, choice.stop_after) {
                            (true, true) => run.turn_off(&[d]).await,
                            (true, false) => on.push(d),
                            (false, _) => {}
                        }
                    }
                    Err(e @ PowerError::Cancelled { .. }) => {
                        turns.not_run(place, FlowStatus::Cancelled, &e.to_string());
                    }
                    Err(e) => turns.not_run(place, FlowStatus::Error, &e.to_string()),
                }
            }
            run.after(&on).await;
            Ok(turns.finish())
        }
    }
}

struct Run<'a> {
    power: &'a dyn Power,
    choice: &'a Choice,
    notes: &'a (dyn Fn(Note) + Send + Sync),
    cancel: &'a CancellationToken,
}

impl Run<'_> {
    /// A device that can be used, started when it is off and that is wanted.
    async fn bring(&self, d: &Known) -> Result<Started, PowerError> {
        let Some(window) = self.choice.start else {
            let slot = self.power.slot(d).await?;
            return Ok(Started { slot, by_orbit: false, note: None });
        };
        if d.on.is_none() {
            (self.notes)(Note::Starting(d.name.clone()));
        }
        let from = Instant::now();
        let result = self.power.start(d, window, self.cancel).await;
        match &result {
            Ok(s) => {
                if s.by_orbit {
                    (self.notes)(Note::Ready(d.name.clone(), from.elapsed()));
                }
                if let Some(n) = &s.note {
                    (self.notes)(Note::Problem(n.clone()));
                }
            }
            Err(e) => (self.notes)(Note::NotStarted(d.name.clone(), e.to_string())),
        }
        result
    }

    async fn turn_off(&self, started: &[&Known]) {
        for d in started {
            (self.notes)(match self.power.stop(d).await {
                Ok(()) => Note::TurnedOff(d.name.clone()),
                Err(e) => Note::Problem(e.to_string()),
            });
        }
    }

    async fn after(&self, started: &[&Known]) {
        if self.choice.stop_after {
            self.turn_off(started).await;
        } else if !started.is_empty() {
            (self.notes)(Note::StaysOn(started.iter().map(|d| d.name.clone()).collect()));
        }
    }
}

/// Devices that are open already, for [`run_on`]: simulated ones, or those a program has chosen.
pub struct Open(pub Vec<DeviceSlot>);

#[async_trait]
impl Power for Open {
    async fn known(&self) -> (Vec<Known>, Vec<String>) {
        let known = |s: &DeviceSlot| Known {
            kind: Kind::Phone,
            name: s.info.name.clone(),
            id: s.info.id.to_string(),
            os: s.info.os_version.clone(),
            on: Some(s.info.clone()),
        };
        (self.0.iter().map(known).collect(), Vec::new())
    }

    async fn start(&self, d: &Known, _: Window, _: &CancellationToken) -> Result<Started, PowerError> {
        Ok(Started { slot: self.slot(d).await?, by_orbit: false, note: None })
    }

    async fn stop(&self, _: &Known) -> Result<(), PowerError> {
        Ok(())
    }

    async fn show(&self, _: &Known) -> Result<(), PowerError> {
        Ok(())
    }

    async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError> {
        let slot = self.0.iter().find(|s| s.info.id.as_str() == d.id);
        slot.cloned().ok_or_else(|| PowerError::NotReady { name: d.name.clone() })
    }

    async fn is_ours(&self, _: &Known) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    use orbit_core::{DeviceId, FlowStatus, Platform, RunEvent};
    use orbit_driver::Driver;
    use orbit_mock::MockDevice;
    use orbit_mock::build::login_app;
    use orbit_runner::RunConfig;

    use super::*;
    use crate::power::{Kind, Known, Started};

    fn says(devices: &[&str]) -> RunOn {
        RunOn { devices: devices.iter().map(|d| d.to_string()).collect(), ..RunOn::default() }
    }

    #[test]
    fn each_key_comes_from_the_first_place_that_has_it() {
        let cli = RunOn { stop_after: Some(true), ..says(&[]) };
        let file = RunOn { start: Some(Window::Shown), ..says(&["F"]) };
        let test = RunOn { start: Some(Window::Hidden), order: Some(Order::OneByOne), ..says(&["T"]) };
        let app =
            RunOn { order: Some(Order::Together), stop_after: Some(false), same_test: Some(true), ..says(&["A"]) };
        let c = settle(cli, file, &[("t.yaml".into(), test)], app).unwrap();
        assert_eq!(
            c,
            Choice {
                devices: vec!["F".into()],
                order: Order::OneByOne,
                start: Some(Window::Shown),
                stop_after: true,
                same_test: true
            }
        );
        let none = settle(says(&[]), says(&[]), &[], says(&[])).unwrap();
        assert_eq!(none, Choice::default());
    }

    #[test]
    fn two_tests_that_disagree_are_both_named() {
        let tests = [("a.yaml".into(), says(&["A"])), ("b.yaml".into(), says(&["B"])), ("c.yaml".into(), says(&[]))];
        let e = settle(says(&[]), says(&[]), &tests, says(&[])).unwrap_err().to_string();
        assert!(e.contains("a.yaml") && e.contains("b.yaml") && e.contains("-d"), "{e}");
        assert_eq!(settle(says(&["X"]), says(&[]), &tests, says(&[])).unwrap().devices, ["X"]);
        assert_eq!(settle(says(&[]), says(&[]), &tests[1..], says(&[])).unwrap().devices, ["B"], "c goes along");
    }

    #[test]
    fn one_by_one_is_the_same_test_on_each() {
        let turn = |same_test| RunOn { order: Some(Order::OneByOne), same_test, ..says(&["A", "B"]) };
        assert!(settle(turn(None), says(&[]), &[], says(&[])).unwrap().same_test);
        let e = settle(turn(Some(false)), says(&[]), &[], says(&[])).unwrap_err().to_string();
        assert!(e.contains("one-by-one") && e.contains("same_test"), "{e}");
    }

    #[test]
    fn starting_needs_names() {
        let start = RunOn { start: Some(Window::Hidden), ..says(&[]) };
        let e = settle(start, says(&[]), &[], says(&[])).unwrap_err().to_string();
        assert!(e.contains("which devices"), "{e}");
    }

    /// Simulated phones that can be off.
    #[derive(Default)]
    struct Fake {
        on_before: Vec<&'static str>,
        broken: Vec<&'static str>,
        /// Starting this one takes until it is cancelled.
        endless: Option<&'static str>,
        on: Mutex<BTreeSet<String>>,
        /// "+A" started, "-A" turned off, and how many were on at most.
        done: Mutex<Vec<String>>,
        most: Mutex<usize>,
    }

    impl Fake {
        fn new(on: &[&'static str]) -> Self {
            Self {
                on_before: on.to_vec(),
                on: Mutex::new(on.iter().map(|s| s.to_string()).collect()),
                ..Self::default()
            }
        }
        fn done(&self) -> String {
            self.done.lock().unwrap().join(" ")
        }
        fn on(&self) -> Vec<String> {
            self.on.lock().unwrap().iter().cloned().collect()
        }
    }

    #[async_trait::async_trait]
    impl Power for Fake {
        async fn known(&self) -> (Vec<Known>, Vec<String>) {
            let mut all = Vec::new();
            for id in ["A", "B", "C"] {
                let info = MockDevice::new(id).device_info().await.unwrap();
                let on = self.on_before.contains(&id).then_some(info);
                all.push(Known { kind: Kind::Emulator, name: id.into(), id: id.into(), os: "16".into(), on });
            }
            (all, vec![])
        }
        async fn start(&self, d: &Known, _: Window, cancel: &CancellationToken) -> Result<Started, PowerError> {
            if self.endless.is_some_and(|e| e == d.id) {
                cancel.cancelled().await;
                return Err(PowerError::Cancelled { name: d.name.clone() });
            }
            if self.broken.iter().any(|b| *b == d.id) {
                return Err(PowerError::NotStarted { name: d.name.clone(), why: "no memory".into() });
            }
            let by_orbit = self.on.lock().unwrap().insert(d.id.clone());
            if by_orbit {
                self.done.lock().unwrap().push(format!("+{}", d.id));
            }
            let on = self.on.lock().unwrap().len();
            {
                let mut most = self.most.lock().unwrap();
                *most = on.max(*most);
            }
            Ok(Started { slot: self.slot(d).await?, by_orbit, note: None })
        }
        async fn stop(&self, d: &Known) -> Result<(), PowerError> {
            self.on.lock().unwrap().remove(&d.id);
            self.done.lock().unwrap().push(format!("-{}", d.id));
            Ok(())
        }
        async fn show(&self, _: &Known) -> Result<(), PowerError> {
            Ok(())
        }
        async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError> {
            if !self.on.lock().unwrap().contains(&d.id) {
                return Err(PowerError::Off { name: d.name.clone() });
            }
            let dev = MockDevice::new(&d.id).with_app(login_app());
            let info = dev.device_info().await.unwrap();
            Ok(DeviceSlot { driver: Arc::new(dev), info })
        }
        async fn is_ours(&self, _: &Known) -> bool {
            false
        }
    }

    const PASSING: &str = "app: com.example\nsteps:\n  - launch\n  - tap: { id: login }\n";
    const FAILING: &str = "app: com.example\nsteps:\n  - launch\n  - assert: { visible: Nothing, timeout: 1s }\n";

    fn all(order: Order) -> Choice {
        Choice {
            devices: vec!["A".into(), "B".into(), "C".into()],
            order,
            start: Some(Window::Hidden),
            stop_after: true,
            same_test: true,
        }
    }

    struct Ran {
        result: Result<Summary, PowerError>,
        events: Vec<RunEvent>,
        notes: Vec<Note>,
    }

    impl Ran {
        fn statuses(&self) -> Vec<(String, FlowStatus)> {
            let s = self.result.as_ref().unwrap();
            s.outcomes.iter().map(|o| (o.result.device.to_string(), o.result.status)).collect()
        }
    }

    async fn run(power: &Fake, choice: &Choice, flow: &str, fail_fast: bool, cancel: CancellationToken) -> Ran {
        static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("orbit-run-on-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.yaml");
        std::fs::write(&file, flow).unwrap();
        let set = orbit_flow::load(&[file]);
        assert!(!set.has_errors(), "{:?}", set.diagnostics);
        let items = orbit_scheduler::expand(&set, &set.roots).unwrap();
        let cfg = SchedulerConfig {
            fail_fast,
            run: RunConfig { artifacts_dir: dir.join("artifacts"), ..RunConfig::default() },
            ..SchedulerConfig::default()
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let notes = Mutex::new(Vec::new());
        let note = |n: Note| notes.lock().unwrap().push(n);
        let result = run_on(power, choice, items, Arc::new(set), cfg, EventSink::new(tx), note, cancel).await;
        let mut events = Vec::new();
        while let Ok(e) = rx.try_recv() {
            events.push(e);
        }
        std::fs::remove_dir_all(dir).unwrap();
        Ran { result, events, notes: notes.into_inner().unwrap() }
    }

    fn token() -> CancellationToken {
        CancellationToken::new()
    }

    use FlowStatus::{Cancelled, Error, Failed, Passed};

    #[tokio::test(start_paused = true)]
    async fn one_by_one_has_one_device_on_at_a_time() {
        let p = Fake::new(&[]);
        let r = run(&p, &all(Order::OneByOne), PASSING, false, token()).await;
        assert_eq!(p.done(), "+A -A +B -B +C -C");
        assert_eq!(*p.most.lock().unwrap(), 1);
        assert_eq!(r.statuses(), [("A".into(), Passed), ("B".into(), Passed), ("C".into(), Passed)]);
        let whole = r.events.iter().filter(|e| matches!(e, RunEvent::RunStarted { .. } | RunEvent::RunFinished { .. }));
        assert_eq!(whole.count(), 2);
        let mut jobs: Vec<u64> = r.result.unwrap().outcomes.iter().map(|o| o.result.job).collect();
        jobs.dedup();
        assert_eq!(jobs, [1, 2, 3]);
        assert!(
            matches!(&r.notes[..3], [Note::Starting(a), Note::Ready(b, _), Note::TurnedOff(c)] if a == "A" && b == "A" && c == "A"),
            "{:?}",
            r.notes
        );
    }

    #[tokio::test(start_paused = true)]
    async fn together_starts_all_and_turns_all_off() {
        let p = Fake::new(&["B"]);
        let r = run(&p, &all(Order::Together), PASSING, false, token()).await;
        assert_eq!(p.done(), "+A +C -A -C", "B was on: it stays on");
        assert_eq!(p.on(), ["B"]);
        assert_eq!(r.statuses(), [("A".into(), Passed), ("B".into(), Passed), ("C".into(), Passed)]);
        assert!(!r.notes.iter().any(|n| matches!(n, Note::Starting(d) if d == "B")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_was_on_stays_on() {
        let p = Fake::new(&["B"]);
        run(&p, &all(Order::OneByOne), FAILING, false, token()).await;
        assert_eq!(p.done(), "+A -A +C -C");
        assert_eq!(p.on(), ["B"]);
    }

    #[tokio::test(start_paused = true)]
    async fn together_with_one_that_does_not_start_runs_nothing() {
        let p = Fake { broken: vec!["C"], ..Fake::new(&["B"]) };
        let c = Choice { stop_after: false, ..all(Order::Together) };
        let r = run(&p, &c, PASSING, false, token()).await;
        assert!(matches!(r.result, Err(PowerError::NotStarted { .. })));
        assert_eq!(p.done(), "+A -A");
        assert!(r.events.is_empty(), "{:?}", r.events);
    }

    #[tokio::test(start_paused = true)]
    async fn one_by_one_goes_on_after_one_that_does_not_start() {
        let p = Fake { broken: vec!["B"], ..Fake::new(&[]) };
        let r = run(&p, &all(Order::OneByOne), PASSING, false, token()).await;
        assert_eq!(r.statuses(), [("A".into(), Passed), ("B".into(), Error), ("C".into(), Passed)]);
        let s = r.result.unwrap();
        assert!(s.outcomes[1].result.message.as_deref().unwrap().contains("no memory"));
        assert_eq!(s.devices.len(), 3);
        assert!(r.notes.iter().any(|n| matches!(n, Note::NotStarted(d, why) if d == "B" && why.contains("no memory"))));
    }

    #[tokio::test(start_paused = true)]
    async fn fail_fast_stops_there() {
        let p = Fake { broken: vec!["B"], ..Fake::new(&[]) };
        let r = run(&p, &all(Order::OneByOne), PASSING, true, token()).await;
        assert_eq!(r.statuses(), [("A".into(), Passed), ("B".into(), Error), ("C".into(), Cancelled)]);
        assert_eq!(p.done(), "+A -A");

        let p = Fake::new(&[]);
        let r = run(&p, &all(Order::OneByOne), FAILING, true, token()).await;
        assert_eq!(r.statuses(), [("A".into(), Failed), ("B".into(), Cancelled), ("C".into(), Cancelled)]);
        assert_eq!(p.done(), "+A -A");
    }

    /// Review Focus 3.
    #[tokio::test(start_paused = true)]
    async fn cancel_while_starting_turns_off_what_was_started() {
        for order in [Order::Together, Order::OneByOne] {
            let p = Fake { endless: Some("B"), ..Fake::new(&[]) };
            let cancel = token();
            let stop = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                stop.cancel();
            });
            let r = run(&p, &all(order), PASSING, false, cancel).await;
            assert_eq!(p.done(), "+A -A", "{order}");
            match order {
                Order::Together => assert!(matches!(r.result, Err(PowerError::Cancelled { .. }))),
                Order::OneByOne => {
                    assert_eq!(r.statuses(), [("A".into(), Passed), ("B".into(), Cancelled), ("C".into(), Cancelled)])
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn without_stop_after_they_stay_on_and_a_note_says_so() {
        for order in [Order::Together, Order::OneByOne] {
            let p = Fake::new(&["B"]);
            let c = Choice { stop_after: false, ..all(order) };
            let r = run(&p, &c, PASSING, false, token()).await;
            assert_eq!(p.done(), "+A +C");
            assert!(matches!(r.notes.last(), Some(Note::StaysOn(l)) if *l == ["A", "C"]), "{:?}", r.notes);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_is_off_is_not_started_unasked() {
        for order in [Order::Together, Order::OneByOne] {
            let p = Fake::new(&["A"]);
            let r = run(&p, &Choice { start: None, ..all(order) }, PASSING, false, token()).await;
            assert!(matches!(r.result, Err(PowerError::Off { name }) if name == "B"));
            assert_eq!(p.done(), "");
        }
    }

    /// An Android device is not started for tests that are only for iOS.
    #[tokio::test(start_paused = true)]
    async fn a_device_without_a_test_for_it_is_not_started() {
        for order in [Order::Together, Order::OneByOne] {
            let p = Fake::new(&[]);
            let r = run(&p, &all(order), &format!("platform: ios\n{PASSING}"), false, token()).await;
            assert_eq!(p.done(), "");
            assert_eq!(r.statuses(), [("-".into(), FlowStatus::Skipped)]);
        }
    }

    /// Devices that are already open, such as simulated ones, need no real [`Machine`].
    #[tokio::test(start_paused = true)]
    async fn open_devices_take_turns_too() {
        let p = Fake::new(&["A", "B"]);
        let (known, _) = p.known().await;
        let open = Open(vec![p.slot(&known[0]).await.unwrap(), p.slot(&known[1]).await.unwrap()]);
        let (known, _) = open.known().await;
        assert_eq!(known.iter().map(|k| k.id.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(open.slot(&known[1]).await.unwrap().info.id, DeviceId::new("B"));
        assert_eq!(known[0].info().platform, Platform::Android);
    }
}
