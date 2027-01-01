//! The simulators, emulators and phones of this computer.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orbit_adb::emulator::{self, Emulator, EmulatorError};
use orbit_adb::{Adb, AdbError};
use orbit_android::AndroidDriver;
use orbit_core::DeviceInfo;
use orbit_driver::Driver;
use orbit_flow::Window;
use orbit_ios::{IosDriver, IosHost, SimError, power as simulator};
use orbit_scheduler::DeviceSlot;
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use super::{Kind, Known, Power, PowerError, Record, Started, merge};

/// For one device, from the first command until its screen was read.
const LIMIT: Duration = Duration::from_secs(180);
const POLL: Duration = Duration::from_millis(500);
/// Right after a start the first screen may not be there yet.
const SCREEN_READS: usize = 3;

pub struct Machine {
    host: Arc<IosHost>,
    record: Record,
    /// Serials of the emulators started so far. The next one gets another, so that no two in a
    /// report have the same.
    past: Mutex<Vec<String>>,
    limit: Duration,
    /// Used instead of the installed ones.
    tools: Option<(Adb, Emulator)>,
}

/// What one start has turned on so far. Only this may be turned off when the start fails.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Begun {
    Nothing,
    Simulator,
    /// With its serial: another emulator may have the same name.
    Emulator(String),
}

impl Machine {
    /// `host`: the one of the whole program, so that a helper is never built twice at once.
    pub fn new(host: Arc<IosHost>) -> Self {
        Self { host, record: Record::of_this_computer(), past: Mutex::default(), limit: LIMIT, tools: None }
    }

    fn adb(&self) -> Result<Adb, AdbError> {
        self.tools.as_ref().map_or_else(Adb::discover, |(adb, _)| Ok(adb.clone()))
    }

    fn emulator(&self, adb: &Adb) -> Result<Emulator, EmulatorError> {
        self.tools.as_ref().map_or_else(|| Emulator::discover(Some(adb)), |(_, e)| Ok(e.clone()))
    }

    /// What tells this start from another one. `None` when it is off.
    async fn mark(&self, d: &Known) -> Option<String> {
        match d.kind {
            Kind::Simulator => simulator::boot_mark(&d.id).await,
            Kind::Emulator => emulator::boot_mark(&d.id).await,
            Kind::Phone => None,
        }
    }

    /// Boot a simulator that is off. Not to be dropped halfway: only its answer tells whether
    /// Orbit or someone else turned the simulator on.
    async fn boot(&self, d: &Known) -> Result<Begun, String> {
        let was_off = self.mark(d).await.is_none();
        match simulator::boot(&d.id).await {
            Ok(true) => Ok(Begun::Simulator),
            Ok(false) => Ok(Begun::Nothing),
            Err(e) => {
                // It may go on starting although nobody waits for it any more.
                if was_off && matches!(e, SimError::Timeout(_)) {
                    let _ = simulator::shutdown(&d.id).await;
                }
                Err(e.to_string())
            }
        }
    }

    /// Turn an emulator on unless it is, then wait until it is ready.
    async fn bring_up_emulator(&self, d: &Known, w: Window, begun: &Mutex<Begun>) -> Result<(), String> {
        let from = Instant::now();
        let adb = self.adb().map_err(|e| e.to_string())?;
        // Asked now: it may have been turned on or off since it was listed.
        let listed = serial_of(&adb, &d.id).await.is_some();
        if listed || emulator::is_running(&d.id).await == Some(true) {
            // Perhaps someone started it a moment ago.
            while !is_up(&adb, &d.id).await {
                sleep(POLL).await;
            }
            return Ok(());
        }
        let past = self.past.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let start = self.emulator(&adb).map_err(|e| e.to_string())?.avoiding(past);
        // Less than the whole time, so that its own answer, with what the emulator said, comes first.
        let limit = (self.limit * 9 / 10).saturating_sub(from.elapsed());
        // Until it is ready, `start` ends what it started by itself.
        let serial = start.start(&adb, &d.id, w == Window::Hidden, limit).await.map_err(|e| e.to_string())?;
        *begun.lock().unwrap_or_else(|p| p.into_inner()) = Begun::Emulator(serial.clone());
        self.past.lock().unwrap_or_else(|p| p.into_inner()).push(serial);
        Ok(())
    }

    /// Wait until it is ready and read its screen. An emulator is turned on here.
    async fn bring_up(&self, d: &Known, w: Window, begun: &Mutex<Begun>) -> Result<Started, String> {
        let say = |e: &dyn std::fmt::Display| e.to_string();
        match d.kind {
            Kind::Simulator => {
                simulator::wait_until_ready(&d.id, self.limit * 9 / 10).await.map_err(|e| say(&e))?;
            }
            Kind::Emulator => self.bring_up_emulator(d, w, begun).await?,
            Kind::Phone => {}
        }
        let by_orbit = *begun.lock().unwrap_or_else(|p| p.into_inner()) != Begun::Nothing;
        if by_orbit && let Some(mark) = self.mark(d).await {
            self.record.add(&d.id, &mark);
        }
        let note = match w {
            Window::Shown if !by_orbit || d.kind == Kind::Simulator => self.show(d).await.err().map(|e| say(&e)),
            _ => None,
        };
        let slot = self.slot(d).await.map_err(|e| say(&e))?;
        let mut read = slot.driver.hierarchy().await;
        for _ in 1..SCREEN_READS {
            if read.is_ok() {
                break;
            }
            sleep(Duration::from_secs(1)).await;
            read = slot.driver.hierarchy().await;
        }
        if let Err(e) = read {
            let _ = slot.driver.close().await;
            return Err(format!("it is on, but its screen could not be read: {e}"));
        }
        Ok(Started { slot, by_orbit, note })
    }

    /// Turn off what a start that failed had turned on, and nothing else.
    async fn undo(&self, d: &Known, begun: &Begun) -> Result<(), String> {
        match begun {
            Begun::Nothing => return Ok(()),
            Begun::Simulator => simulator::shutdown(&d.id).await.map_err(|e| e.to_string())?,
            Begun::Emulator(serial) => {
                let adb = self.adb().map_err(|e| e.to_string())?;
                emulator::stop(&adb, serial).await.map_err(|e| e.to_string())?;
            }
        }
        self.record.remove(&d.id);
        Ok(())
    }

    /// `Ok` also when it is off already.
    async fn turn_off(&self, d: &Known) -> Result<(), String> {
        match d.kind {
            Kind::Simulator => simulator::shutdown(&d.id).await.map_err(|e| e.to_string())?,
            Kind::Emulator => {
                let adb = self.adb().map_err(|e| e.to_string())?;
                let found = emulator::find(&adb, &d.id).await.map_err(|e| e.to_string())?;
                match found.serial {
                    Some(serial) => emulator::stop(&adb, &serial).await.map_err(|e| e.to_string())?,
                    None if emulator::is_running(&d.id).await.unwrap_or(found.unnamed) => {
                        return Err("it is still on, but it does not answer; close its window, or end it in \
                                    Activity Monitor or Task Manager"
                            .into());
                    }
                    None => {}
                }
            }
            Kind::Phone => return Err("it is a real device; turn it off by hand".into()),
        }
        self.record.remove(&d.id);
        Ok(())
    }
}

/// The serial of the running emulator called `id`; `id` may also be a serial.
async fn serial_of(adb: &Adb, id: &str) -> Option<String> {
    emulator::find(adb, id).await.ok()?.serial
}

async fn is_up(adb: &Adb, id: &str) -> bool {
    match serial_of(adb, id).await {
        Some(serial) => emulator::answers(adb, &serial).await,
        None => false,
    }
}

async fn android(m: &Machine) -> (Vec<(DeviceInfo, Option<String>)>, Vec<String>, Option<String>) {
    let adb = match m.adb() {
        Ok(adb) => adb,
        Err(e) => return (Vec::new(), Vec::new(), Some(e.to_string())),
    };
    let (listed, avds) = tokio::join!(orbit_android::list_devices(&adb), async {
        // Without the emulator program there are none to start, which is no problem to report.
        match m.emulator(&adb) {
            Ok(e) => e.avds().await.map_err(|e| e.to_string()),
            Err(_) => Ok(Vec::new()),
        }
    });
    let mut problem = None;
    let mut devices = Vec::new();
    match listed {
        Ok(list) => {
            for info in list {
                let avd = emulator::avd_of(&adb, info.id.as_str()).await;
                devices.push((info, avd));
            }
        }
        Err(e) => problem = Some(e.to_string()),
    }
    let avds = avds.unwrap_or_else(|e| {
        problem.get_or_insert(e);
        Vec::new()
    });
    (devices, avds, problem)
}

async fn apple() -> (Vec<orbit_ios::Simulator>, Vec<orbit_ios::Device>, Option<String>) {
    if !cfg!(target_os = "macos") {
        return Default::default();
    }
    let (simulators, phones) = tokio::join!(orbit_ios::list_simulators(), orbit_ios::list_devices());
    // No Xcode is not a problem worth showing: most people test only Android.
    let (simulators, slow) = match simulators {
        Ok(list) => (list, None),
        Err(e) => (Vec::new(), orbit_ios::too_slow(&e)),
    };
    (simulators, phones.unwrap_or_default(), slow)
}

#[async_trait]
impl Power for Machine {
    async fn known(&self) -> (Vec<Known>, Vec<String>) {
        let ((simulators, iphones, slow), (devices, avds, problem)) = tokio::join!(apple(), android(self));
        (merge(&simulators, &iphones, devices, avds), slow.into_iter().chain(problem).collect())
    }

    async fn start(&self, d: &Known, w: Window, cancel: &CancellationToken) -> Result<Started, PowerError> {
        if d.kind == Kind::Phone && d.on.is_none() {
            return Err(PowerError::NotReady { name: d.name.clone() });
        }
        let not_started = |why: String| PowerError::NotStarted { name: d.name.clone(), why };
        let cancelled = || PowerError::Cancelled { name: d.name.clone() };
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let begun = match d.kind {
            Kind::Simulator => self.boot(d).await.map_err(not_started)?,
            Kind::Emulator | Kind::Phone => Begun::Nothing,
        };
        let begun = Mutex::new(begun);
        let result = tokio::select! {
            r = timeout(self.limit, self.bring_up(d, w, &begun)) => match r {
                Ok(r) => r.map_err(not_started),
                Err(_) => Err(not_started(format!(
                    "it was not ready within {} s; close other programs, or start it once by hand and look at it",
                    self.limit.as_secs()
                ))),
            },
            () = cancel.cancelled() => Err(cancelled()),
        };
        let Err(e) = result else { return result };
        let begun = begun.into_inner().unwrap_or_else(|p| p.into_inner());
        match (self.undo(d, &begun).await, e) {
            (Ok(()), e) => Err(e),
            (Err(on), PowerError::NotStarted { name, why }) => {
                Err(PowerError::NotStarted { name, why: format!("{why}\nIt could not be turned off either: {on}") })
            }
            (Err(why), _) => Err(PowerError::NotStopped { name: d.name.clone(), why }),
        }
    }

    async fn stop(&self, d: &Known) -> Result<(), PowerError> {
        self.turn_off(d).await.map_err(|why| PowerError::NotStopped { name: d.name.clone(), why })
    }

    async fn show(&self, d: &Known) -> Result<(), PowerError> {
        let failed = |why: String| Err(PowerError::NoWindow { name: d.name.clone(), why });
        match d.kind {
            Kind::Simulator => simulator::show_window(&d.id).await.or_else(|e| failed(e.to_string())),
            Kind::Emulator if emulator::is_hidden(&d.id).await == Some(true) => {
                failed("it was started without one; turn it off and start it with a window".into())
            }
            Kind::Emulator | Kind::Phone => Ok(()),
        }
    }

    async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError> {
        let off = || match d.kind {
            Kind::Phone => PowerError::NotReady { name: d.name.clone() },
            Kind::Simulator | Kind::Emulator => PowerError::Off { name: d.name.clone() },
        };
        // An emulator is not one of Apple's; asking takes a while.
        let apple = cfg!(target_os = "macos") && d.kind != Kind::Emulator;
        let (targets, _) = if apple { orbit_ios::list_targets().await } else { Default::default() };
        if let Some(t) = targets.into_iter().find(|t| t.udid() == d.id) {
            let info = t.info();
            return Ok(DeviceSlot { driver: Arc::new(IosDriver::new(Arc::clone(&self.host), t)), info });
        }
        if d.kind == Kind::Simulator {
            return Err(off());
        }
        let adb = self.adb().map_err(|_| off())?;
        let serial = serial_of(&adb, &d.id).await.ok_or_else(off)?;
        let listed = orbit_android::list_devices(&adb).await.map_err(|_| off())?;
        let info = listed.into_iter().find(|i| i.id.as_str() == serial && i.status.is_online()).ok_or_else(off)?;
        let driver: Arc<dyn Driver> = Arc::new(AndroidDriver::new(adb, &serial));
        Ok(DeviceSlot { driver, info })
    }

    async fn is_ours(&self, d: &Known) -> bool {
        self.record.is_ours(&d.id, self.mark(d).await.as_deref())
    }

    async fn hidden(&self, d: &Known) -> Option<bool> {
        match d.kind {
            Kind::Emulator => emulator::is_hidden(&d.id).await,
            Kind::Simulator | Kind::Phone => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    mod with_fakes {
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};

        use super::*;

        struct Fake {
            dir: PathBuf,
            machine: Machine,
        }

        impl Drop for Fake {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        /// Both scripts find the test's folder in `$d`. Each `emu kill` is written to `killed`.
        fn fake(name: &str, emulator: &str, adb: &str) -> Fake {
            let dir = std::env::temp_dir().join(format!("orbit-machine-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let script = |path: &Path, body: String| {
                std::fs::write(path, format!("#!/bin/sh\nd='{}'\n{body}\n", dir.display())).unwrap();
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            script(&dir.join("emulator"), emulator.into());
            script(
                &dir.join("adb"),
                format!("case \"$*\" in *'emu kill'*) echo \"$*\" >> \"$d/killed\";; esac\n{adb}"),
            );
            let mut machine = Machine::new(Arc::new(IosHost::new()));
            machine.record = Record::at(dir.join("record"));
            machine.limit = Duration::from_secs(4);
            machine.tools = Some((Adb::at(dir.join("adb")), Emulator::at(dir.join("emulator"))));
            Fake { dir, machine }
        }

        impl Fake {
            fn killed(&self) -> String {
                std::fs::read_to_string(self.dir.join("killed")).unwrap_or_default()
            }

            async fn start(&self, name: &str) -> String {
                let d = avd(name);
                self.machine.start(&d, Window::Hidden, &CancellationToken::new()).await.err().unwrap().to_string()
            }
        }

        fn avd(name: &str) -> Known {
            Known { kind: Kind::Emulator, name: name.into(), id: name.into(), os: String::new(), on: None }
        }

        /// The person starts the same emulator in Android Studio at the same moment.
        #[tokio::test]
        async fn a_start_that_fails_leaves_the_emulator_of_someone_else_on() {
            let f = fake(
                "theirs",
                "touch \"$d/up\"; echo 'ERROR | Running multiple emulators with the same AVD'; exit 1",
                "[ -e \"$d/up\" ] || exit 0\n\
                 case \"$*\" in\n\
                 *devices*) printf 'List of devices attached\\nemulator-5554\\tdevice\\n';;\n\
                 *name*) echo OrbitTheirs; echo OK;;\nesac",
            );
            let e = f.start("OrbitTheirs").await;
            assert!(e.contains("same AVD"), "{e}");
            assert_eq!(f.killed(), "");
        }

        const READY: &str = "*boot_completed*) echo 1; echo package:/x;;";

        #[tokio::test]
        async fn one_that_started_but_is_of_no_use_is_turned_off() {
            let f = fake("useless", "exec sleep 20", &format!("case \"$*\" in {READY} esac"));
            let e = f.start("OrbitUseless").await;
            assert!(!e.contains("turned off either"), "{e}");
            let serial = f.machine.past.lock().unwrap()[0].clone();
            assert_eq!(f.killed().trim(), format!("-s {serial} emu kill"));
        }

        #[tokio::test]
        async fn an_emulator_that_stays_on_after_a_failed_start_is_named() {
            let f = fake("stays", "exec sleep 20", &format!("case \"$*\" in {READY} *kill*) exit 1;; esac"));
            let e = f.start("OrbitStays").await;
            assert!(e.contains("could not be turned off either"), "{e}");
        }

        #[tokio::test]
        async fn a_slow_emulator_is_quoted() {
            let mut f = fake("slow", "echo 'WARNING | low on memory'; exec sleep 20", "exit 1");
            f.machine.limit = Duration::from_secs(8);
            let e = f.start("OrbitSlow").await;
            assert!(e.contains("It said:") && e.contains("low on memory"), "{e}");
        }

        /// It runs, but adb has lost it for a moment.
        #[tokio::test]
        async fn a_running_emulator_that_does_not_answer_is_not_called_off() {
            for (name, adb) in [("OrbitLost", "exit 0"), ("OrbitNoAdb", "exit 1")] {
                let f = fake(name, "exit 0", adb);
                f.machine.record.add(name, "mark");
                let run = format!("exec -a qemu-system-fake perl -e 'sleep 20' -- -avd {name}");
                let mut process = std::process::Command::new("bash").args(["-c", &run]).spawn().unwrap();
                while emulator::is_running(name).await != Some(true) {
                    sleep(Duration::from_millis(50)).await;
                }
                let e = f.machine.stop(&avd(name)).await;
                process.kill().unwrap();
                process.wait().unwrap();
                assert!(matches!(e, Err(PowerError::NotStopped { .. })), "{name}");
                assert!(f.machine.record.is_ours(name, Some("mark")), "{name}");
            }
        }

        #[tokio::test]
        async fn one_that_is_off_needs_no_turning_off() {
            let f = fake("off", "exit 0", "exit 0");
            f.machine.record.add("OrbitOff", "mark");
            f.machine.stop(&avd("OrbitOff")).await.unwrap();
            assert!(!f.machine.record.is_ours("OrbitOff", Some("mark")));
        }
    }

    /// Real devices, one after the other, each off before: `ORBIT_TEST_DEVICES="iPad (A16),Pixel_9a"`.
    #[tokio::test]
    #[ignore = "needs simulators or emulators that are off"]
    async fn real_devices_start_and_stop() {
        let m = Machine::new(Arc::new(IosHost::new()));
        let (known, problems) = m.known().await;
        assert!(problems.is_empty(), "{problems:?}");
        let wanted: Vec<String> = std::env::var("ORBIT_TEST_DEVICES").unwrap().split(',').map(String::from).collect();
        for d in super::super::choose(&known, &wanted, true).unwrap() {
            assert!(d.on.is_none(), "{} is on", d.name);
            let from = std::time::Instant::now();
            let s = m.start(&d, Window::Hidden, &CancellationToken::new()).await.unwrap();
            println!("{} ready after {:?}, note {:?}", d.name, from.elapsed(), s.note);
            assert!(s.by_orbit && m.is_ours(&d).await);
            let _ = s.slot.driver.close().await;
            let again = m.start(&d, Window::Hidden, &CancellationToken::new()).await.unwrap();
            assert!(!again.by_orbit, "it was on already");
            let _ = again.slot.driver.close().await;
            m.stop(&d).await.unwrap();
            assert!(!m.is_ours(&d).await && m.mark(&d).await.is_none());

            // Stopped halfway: nothing stays on.
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            tokio::spawn(async move {
                sleep(Duration::from_secs(3)).await;
                stop.cancel();
            });
            let e = m.start(&d, Window::Hidden, &cancel).await.err().unwrap();
            assert!(matches!(e, PowerError::Cancelled { .. }), "{e}");
            sleep(Duration::from_secs(6)).await;
            assert_eq!(m.mark(&d).await, None);
        }
    }
}
