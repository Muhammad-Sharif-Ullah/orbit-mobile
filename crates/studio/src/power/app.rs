//! Devices as the desktop app uses them: what Run will do, said in words, and running on devices
//! whose screen the app is already showing.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orbit_core::DeviceId;
use orbit_flow::{Order, RunOn, Window};
use orbit_scheduler::DeviceSlot;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::{Choice, Known, Power, PowerError, Started, choose, settle};

/// For the app to stop using a device.
const LET_GO: Duration = Duration::from_secs(5);
/// For a device's connection to end.
const CLOSE: Duration = Duration::from_secs(20);

/// Where Run runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The one shown in the app: nobody named any.
    Selected,
    Devices {
        choice: Choice,
        /// The test names them, so the ticks do not count.
        by_test: bool,
    },
}

/// `app`: what is ticked and chosen on the Devices screen. Ticked devices that are off are
/// started, without a window unless that was chosen.
pub fn target(tests: &[(PathBuf, RunOn)], app: &RunOn) -> Result<Target, PowerError> {
    let by_test = tests.iter().any(|(_, says)| !says.devices.is_empty());
    if !by_test && app.devices.is_empty() {
        return Ok(Target::Selected);
    }
    let defaults = RunOn { start: Some(Window::Hidden), same_test: Some(true), ..RunOn::default() };
    let choice = settle(RunOn::default(), RunOn::default(), tests, app.clone().or(defaults))?;
    Ok(Target::Devices { choice, by_test })
}

/// Why the next run cannot start, in the words of the app, which has no command line options.
pub fn problem(e: &PowerError) -> String {
    match e {
        PowerError::Disagree { first, second } => {
            format!("{first} and {second} ask for different devices. Run one of them at a time.")
        }
        PowerError::DividedInTurn => {
            "The test asks for one device after the other, which cannot be combined with splitting the tests. \
             Choose the same tests on every device."
                .into()
        }
        PowerError::Off { name } => format!("{name} is off. Start it on the Devices page."),
        PowerError::Unknown { name } => {
            format!("{name} is not on this computer. The Devices page lists those that are.")
        }
        e => e.to_string(),
    }
}

/// What to write to mean this device: its name, or its id when another has the same name.
pub fn label(known: &[Known], device: &Known) -> String {
    match choose(known, std::slice::from_ref(&device.name), true) {
        Ok(found) if found.iter().all(|f| f.id == device.id) => device.name.clone(),
        _ => device.id.clone(),
    }
}

/// What the next run will do, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub title: String,
    pub text: String,
    /// Why it cannot start.
    pub problem: Option<String>,
}

pub fn plan(known: &[Known], choice: &Choice) -> Plan {
    let find = |name: &String| choose(known, std::slice::from_ref(name), choice.start.is_some());
    let mut devices: Vec<Known> = Vec::new();
    let mut problem = None;
    for name in &choice.devices {
        match find(name) {
            Ok(found) => devices.extend(found),
            Err(PowerError::Unknown { name }) => {
                problem = Some(format!("{name} is not on this computer. Remove it, or Run cannot start."));
            }
            Err(e) => problem = Some(e.to_string()),
        }
    }
    let count = choice.devices.len();
    let in_turn = choice.order == Order::OneByOne;
    let title = match (&choice.devices[..], in_turn) {
        ([], _) => "No device ticked".to_string(),
        ([one], _) => format!("The test on {one}"),
        (_, true) => format!("The same test on {count} devices, one by one"),
        (_, false) if choice.same_test => format!("The same test on {count} devices"),
        (_, false) => format!("Tests are shared out between {count} devices"),
    };
    let off: Vec<&str> = devices.iter().filter(|d| d.on.is_none()).map(|d| d.name.as_str()).collect();
    let window = match choice.start {
        Some(Window::Shown) => "with a window",
        _ => "without a window",
    };
    let mut text = match (count, off.is_empty()) {
        (0, _) => "Run uses the device chosen at the top of the window. Tick devices to run on them instead.".into(),
        (1, true) => "It is on, so the run starts at once.".to_string(),
        (_, true) => "All of them are on, so the run starts at once.".to_string(),
        (_, false) if in_turn && count > 1 => format!(
            "Orbit starts {} {window}, each just before its turn. The next device begins when the one before it \
             is done.",
            and(&off)
        ),
        (1, false) => format!("Orbit first starts it {window}, waits until an app can open, then runs."),
        (_, false) if choice.same_test => format!(
            "Orbit first starts {} {window}, waits until an app can open, then runs on all of them together.",
            and(&off)
        ),
        (_, false) => {
            format!("Orbit first starts {} {window}, waits until an app can open, then runs.", and(&off))
        }
    };
    if count > 1 && !choice.same_test {
        text.push_str(" A single test runs on one of them; several tests and rows of data are divided.");
    }
    Plan { title, text, problem }
}

/// "A, B and C"
fn and(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// What a run tells the app about devices.
pub enum News {
    On(DeviceSlot),
    /// It is about to be turned off: stop using it, then answer. A picture asked for later could
    /// start a simulator again.
    Leaving {
        id: DeviceId,
        done: oneshot::Sender<()>,
    },
}

/// Uses the connections the app has already, and hands it those of devices that come on.
pub struct Reusing {
    inner: Arc<dyn Power>,
    open: Vec<DeviceSlot>,
    /// By [`Known::id`].
    brought: Mutex<Vec<(String, DeviceSlot)>>,
    app: UnboundedSender<News>,
}

impl Reusing {
    pub fn new(inner: Arc<dyn Power>, open: Vec<DeviceSlot>, app: UnboundedSender<News>) -> Self {
        Self { inner, open, brought: Mutex::default(), app }
    }

    fn opened(&self, d: &Known) -> Option<DeviceSlot> {
        let id = &d.on.as_ref()?.id;
        self.open.iter().find(|s| s.info.id == *id && s.info.status.is_online()).cloned()
    }

    fn bring(&self, d: &Known, slot: &DeviceSlot) {
        self.brought.lock().unwrap_or_else(|p| p.into_inner()).push((d.id.clone(), slot.clone()));
        // The app may be closing; the run goes on without it.
        let _ = self.app.send(News::On(slot.clone()));
    }

    fn take(&self, d: &Known) -> Option<DeviceSlot> {
        let mut brought = self.brought.lock().unwrap_or_else(|p| p.into_inner());
        let at = brought.iter().position(|(id, _)| *id == d.id)?;
        Some(brought.swap_remove(at).1)
    }
}

#[async_trait]
impl Power for Reusing {
    async fn known(&self) -> (Vec<Known>, Vec<String>) {
        self.inner.known().await
    }

    async fn start(&self, d: &Known, w: Window, cancel: &CancellationToken) -> Result<Started, PowerError> {
        if let Some(slot) = self.opened(d) {
            let note = match w {
                Window::Shown => self.inner.show(d).await.err().map(|e| e.to_string()),
                Window::Hidden => None,
            };
            return Ok(Started { slot, by_orbit: false, note });
        }
        let started = self.inner.start(d, w, cancel).await?;
        self.bring(d, &started.slot);
        Ok(started)
    }

    async fn stop(&self, d: &Known) -> Result<(), PowerError> {
        if let Some(slot) = self.take(d).or_else(|| self.opened(d)) {
            let (done, let_go) = oneshot::channel();
            if self.app.send(News::Leaving { id: slot.info.id.clone(), done }).is_ok() {
                let _ = timeout(LET_GO, let_go).await;
            }
            // What the app asked for a moment ago may have opened it again.
            let _ = timeout(CLOSE, slot.driver.close()).await;
        }
        self.inner.stop(d).await
    }

    async fn show(&self, d: &Known) -> Result<(), PowerError> {
        self.inner.show(d).await
    }

    async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError> {
        if let Some(slot) = self.opened(d) {
            return Ok(slot);
        }
        let slot = self.inner.slot(d).await?;
        self.bring(d, &slot);
        Ok(slot)
    }

    async fn is_ours(&self, d: &Known) -> bool {
        self.inner.is_ours(d).await
    }

    async fn hidden(&self, d: &Known) -> Option<bool> {
        self.inner.hidden(d).await
    }
}

#[cfg(test)]
mod tests {
    use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Platform};
    use orbit_mock::MockDevice;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::power::Kind;

    fn device(name: &str, id: &str, on: bool) -> Known {
        let info = DeviceInfo::bare(DeviceId::new(id), Platform::Ios, DeviceStatus::Online);
        Known { kind: Kind::Simulator, name: name.into(), id: id.into(), os: "27.2".into(), on: on.then_some(info) }
    }

    fn ticked(devices: &[&str]) -> RunOn {
        RunOn { devices: devices.iter().map(|d| d.to_string()).collect(), ..RunOn::default() }
    }

    fn test(says: RunOn) -> Vec<(PathBuf, RunOn)> {
        vec![("login.yaml".into(), says)]
    }

    /// The command line's words name options that the app does not have.
    #[test]
    fn a_problem_names_no_option_of_the_command_line() {
        let in_turn = RunOn { order: Some(Order::OneByOne), ..RunOn::default() };
        let split = RunOn { same_test: Some(false), ..ticked(&["A", "B"]) };
        let two = [test(ticked(&["A"])), test(ticked(&["B"]))].concat();
        let two = [("a.yaml".into(), two[0].1.clone()), ("b.yaml".into(), two[1].1.clone())];
        let errors = [target(&test(in_turn), &split).unwrap_err(), target(&two, &RunOn::default()).unwrap_err()];
        assert!(matches!(errors, [PowerError::DividedInTurn, PowerError::Disagree { .. }]));
        for e in errors.into_iter().chain([PowerError::Off { name: "A".into() }]) {
            let text = problem(&e);
            assert!(!text.contains('`') && !text.contains("--"), "{text}");
        }
    }

    #[test]
    fn nothing_ticked_and_nothing_in_the_test_is_the_selected_device() {
        // Also with settings that were left behind when the last tick was removed.
        let app = RunOn { stop_after: Some(true), start: Some(Window::Shown), ..ticked(&[]) };
        assert_eq!(target(&[], &app).unwrap(), Target::Selected);
        let only_order = test(RunOn { order: Some(Order::OneByOne), start: Some(Window::Hidden), ..ticked(&[]) });
        assert_eq!(target(&only_order, &app).unwrap(), Target::Selected);
    }

    #[test]
    fn the_test_wins_over_the_ticks() {
        let app = RunOn { stop_after: Some(true), ..ticked(&["A", "B"]) };
        let Target::Devices { choice, by_test } = target(&[], &app).unwrap() else { panic!("selected") };
        assert_eq!((choice.devices.len(), by_test, choice.stop_after), (2, false, true));
        assert_eq!(choice.start, Some(Window::Hidden), "the app starts what is ticked and off");
        assert!(choice.same_test, "ticks mean the same test unless splitting was chosen");

        let says = test(RunOn { start: Some(Window::Shown), same_test: Some(true), ..ticked(&["C"]) });
        let Target::Devices { choice, by_test } = target(&says, &app).unwrap() else { panic!("selected") };
        assert_eq!((choice.devices, by_test, choice.start), (vec!["C".to_string()], true, Some(Window::Shown)));
    }

    #[test]
    fn splitting_and_taking_turns_cannot_both_be_chosen_by_ticking() {
        // The app never stores both, but the file may be edited by hand.
        let app = RunOn { order: Some(Order::OneByOne), same_test: Some(false), ..ticked(&["A", "B"]) };
        assert!(matches!(target(&[], &app), Err(PowerError::DividedInTurn)));
    }

    #[test]
    fn a_label_finds_the_device_again() {
        let known = [device("iPhone 17", "1", false), device("iPhone 17", "2", true), device("iPad", "3", false)];
        let labels: Vec<String> = known.iter().map(|k| label(&known, k)).collect();
        assert_eq!(labels, ["1", "2", "iPad"]);
        for (k, l) in known.iter().zip(labels) {
            assert_eq!(choose(&known, &[l], true).unwrap()[0].id, k.id);
        }
    }

    fn said(devices: &[&str], known: &[Known], change: impl Fn(&mut Choice)) -> Plan {
        let mut choice = Choice { devices: ticked(devices).devices, start: Some(Window::Hidden), ..Choice::default() };
        choice.same_test = true;
        change(&mut choice);
        plan(known, &choice)
    }

    #[test]
    fn the_plan_says_what_run_will_do() {
        let known = [device("A", "1", false), device("B", "2", true), device("C", "3", false)];
        let p = said(&["A", "B", "C"], &known, |_| {});
        assert_eq!(p.title, "The same test on 3 devices");
        assert_eq!(
            p.text,
            "Orbit first starts A and C without a window, waits until an app can open, then runs on all of them \
             together."
        );
        let p = said(&["A", "B"], &known, |c| c.start = Some(Window::Shown));
        assert!(p.text.starts_with("Orbit first starts A with a window"), "{}", p.text);
        let p = said(&["B"], &known, |_| {});
        assert_eq!((p.title.as_str(), p.text.as_str()), ("The test on B", "It is on, so the run starts at once."));
        let p = said(&["A", "B"], &known, |c| c.order = Order::OneByOne);
        assert_eq!(p.title, "The same test on 2 devices, one by one");
        assert!(p.text.contains("just before its turn"), "{}", p.text);
        let p = said(&["A", "B"], &known, |c| c.same_test = false);
        assert_eq!(p.title, "Tests are shared out between 2 devices");
        assert!(p.text.contains("single test runs on one of them"), "{}", p.text);
        let p = said(&[], &known, |_| {});
        assert_eq!(p.title, "No device ticked");
    }

    #[test]
    fn the_plan_names_what_cannot_be_found() {
        let p = said(&["A", "Gone"], &[device("A", "1", true)], |_| {});
        assert_eq!(p.problem.as_deref(), Some("Gone is not on this computer. Remove it, or Run cannot start."));
    }

    /// Counts what reaches the real one.
    #[derive(Default)]
    struct Inner(std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl Power for Inner {
        async fn known(&self) -> (Vec<Known>, Vec<String>) {
            (vec![device("A", "A", true), device("B", "B", false)], vec![])
        }
        async fn start(&self, d: &Known, _: Window, _: &CancellationToken) -> Result<Started, PowerError> {
            self.0.lock().unwrap().push(format!("start {}", d.id));
            Ok(Started { slot: slot(&d.id).await, by_orbit: true, note: None })
        }
        async fn stop(&self, d: &Known) -> Result<(), PowerError> {
            self.0.lock().unwrap().push(format!("stop {}", d.id));
            Ok(())
        }
        async fn show(&self, d: &Known) -> Result<(), PowerError> {
            self.0.lock().unwrap().push(format!("show {}", d.id));
            Err(PowerError::NoWindow { name: d.name.clone(), why: "closed".into() })
        }
        async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError> {
            self.0.lock().unwrap().push(format!("slot {}", d.id));
            Ok(slot(&d.id).await)
        }
        async fn is_ours(&self, _: &Known) -> bool {
            false
        }
    }

    async fn slot(id: &str) -> DeviceSlot {
        let dev = MockDevice::new(id);
        let info = orbit_driver::Driver::device_info(&dev).await.unwrap();
        DeviceSlot { driver: Arc::new(dev), info }
    }

    /// The live picture asks an iPhone's helper for the screen, and starting that helper would boot
    /// the simulator again.
    #[tokio::test]
    async fn the_app_lets_go_before_a_device_is_turned_off() {
        let inner = Arc::new(Inner::default());
        let (tx, mut rx) = unbounded_channel();
        let power = Reusing::new(Arc::clone(&inner) as Arc<dyn Power>, vec![], tx);
        let (known, _) = power.known().await;
        power.start(&known[1], Window::Hidden, &CancellationToken::new()).await.unwrap();
        let Some(News::On(_)) = rx.recv().await else { panic!("not brought") };
        let log = Arc::clone(&inner);
        let app = tokio::spawn(async move {
            let Some(News::Leaving { id, done }) = rx.recv().await else { panic!("not told") };
            log.0.lock().unwrap().push(format!("let go {id}"));
            done.send(()).unwrap();
        });
        power.stop(&known[1]).await.unwrap();
        app.await.unwrap();
        assert_eq!(*inner.0.lock().unwrap(), ["start B", "let go B", "stop B"]);
        // The window was closed meanwhile: it is turned off all the same.
        power.stop(&known[1]).await.unwrap();
        assert_eq!(inner.0.lock().unwrap().last().unwrap(), "stop B");
    }

    /// A second connection to a device would fight the first one over its screen.
    #[tokio::test]
    async fn an_open_device_is_not_opened_twice() {
        let inner = Arc::new(Inner::default());
        let open = slot("A").await;
        let (tx, mut rx) = unbounded_channel();
        let power = Reusing::new(Arc::clone(&inner) as Arc<dyn Power>, vec![open.clone()], tx);
        let (known, _) = power.known().await;
        let cancel = CancellationToken::new();

        let same = |s: &DeviceSlot| Arc::ptr_eq(&s.driver, &open.driver);
        assert!(same(&power.slot(&known[0]).await.unwrap()));
        let started = power.start(&known[0], Window::Hidden, &cancel).await.unwrap();
        assert!(same(&started.slot) && !started.by_orbit);
        assert!(inner.0.lock().unwrap().is_empty());
        let started = power.start(&known[0], Window::Shown, &cancel).await.unwrap();
        assert!(started.note.unwrap().contains("closed"));
        assert!(rx.try_recv().is_err(), "the app has this one already");

        let started = power.start(&known[1], Window::Hidden, &cancel).await.unwrap();
        assert!(started.by_orbit);
        assert_eq!(*inner.0.lock().unwrap(), ["show A", "start B"]);
        let Ok(News::On(brought)) = rx.try_recv() else { panic!("not brought") };
        assert!(Arc::ptr_eq(&brought.driver, &started.slot.driver));
    }
}
