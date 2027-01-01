//! Starting devices, turning them off, and running tests on several of them.

mod app;
mod machine;
pub mod names;
pub mod record;
mod run;
pub mod view;

use async_trait::async_trait;
use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Platform};
use orbit_flow::Window;
use orbit_ios::{Device, Simulator};
use orbit_scheduler::DeviceSlot;
use tokio_util::sync::CancellationToken;

pub use app::{News, Plan, Reusing, Target, label, plan, problem, target};
pub use machine::Machine;
pub use names::choose;
pub use record::Record;
pub use run::{Choice, Note, Open, run_on, settle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Simulator,
    Emulator,
    /// A real phone or tablet: a person turns it on.
    Phone,
}

/// A device of this computer, on or off.
#[derive(Debug, Clone)]
pub struct Known {
    pub kind: Kind,
    pub name: String,
    /// The same whether it is on or off: UDID, emulator name, or serial of a phone.
    pub id: String,
    /// "27.2"; empty when it is not known.
    pub os: String,
    /// `None` when it is off, or a phone that is not ready.
    pub on: Option<DeviceInfo>,
}

impl Known {
    pub fn platform(&self) -> Platform {
        match (&self.on, self.kind) {
            (Some(info), _) => info.platform,
            (None, Kind::Simulator) => Platform::Ios,
            (None, _) => Platform::Android,
        }
    }

    /// For results, also while it is off.
    pub fn info(&self) -> DeviceInfo {
        self.on.clone().unwrap_or_else(|| DeviceInfo {
            name: self.name.clone(),
            os_version: self.os.clone(),
            is_emulator: self.kind != Kind::Phone,
            ..DeviceInfo::bare(DeviceId::new(&self.id), self.platform(), DeviceStatus::Offline)
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PowerError {
    #[error(
        "{first} and {second} say something different in `run_on`; run them separately, or decide for both with \
         -d, --same-test, --order, --start or --stop-after"
    )]
    Disagree { first: String, second: String },
    #[error("starting devices needs to know which devices; name them with -d or in `run_on: {{ devices: [...] }}`")]
    StartWhat,
    #[error(
        "one-by-one runs the same tests on every device, but `same_test: false` divides them; \
         remove it, or use `order: together`"
    )]
    DividedInTurn,
    #[error("no device {name}; `orbit devices --all` lists those that are on and those that can be started")]
    Unknown { name: String },
    #[error("more than one device is called {name}: {list}. Use the id in brackets")]
    Ambiguous { name: String, list: String },
    #[error("{name} is off; start it, or add `--start hidden` (`start: hidden` in `run_on`) and Orbit starts it")]
    Off { name: String },
    #[error("{name} is a real device that is not ready; connect it and unlock it, then check with `orbit doctor`")]
    NotReady { name: String },
    #[error("{name} did not start: {why}")]
    NotStarted { name: String, why: String },
    #[error("{name} could not be turned off: {why}")]
    NotStopped { name: String, why: String },
    #[error("the window of {name} was not opened: {why}")]
    NoWindow { name: String, why: String },
    #[error("stopped before {name} had started")]
    Cancelled { name: String },
}

/// A device that is ready: apps can be opened and its screen was read once.
pub struct Started {
    pub slot: DeviceSlot,
    /// `false`: it was on already, so it is not turned off afterwards.
    pub by_orbit: bool,
    /// Something to tell the person, such as a window that did not open.
    pub note: Option<String>,
}

/// Turning devices on and off. [`Machine`] does it for real.
#[async_trait]
pub trait Power: Send + Sync {
    /// All devices, and what to tell the person when some could not be listed.
    async fn known(&self) -> (Vec<Known>, Vec<String>);
    /// Start a device, or use it as it is when it is on. After an error, also after `cancel`, it
    /// is off again if it was off before.
    async fn start(&self, d: &Known, w: Window, cancel: &CancellationToken) -> Result<Started, PowerError>;
    /// Returns once it is off.
    async fn stop(&self, d: &Known) -> Result<(), PowerError>;
    /// Bring the window of a device that is on to the front.
    async fn show(&self, d: &Known) -> Result<(), PowerError>;
    /// A device that is on, for running tests.
    async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError>;
    /// Whether it is on because Orbit started it.
    async fn is_ours(&self, d: &Known) -> bool;
    /// Whether it runs without a window; `None` when that cannot be told.
    async fn hidden(&self, _: &Known) -> Option<bool> {
        None
    }
}

/// One list from what each tool knows. `android`: what adb lists, with the name of an emulator.
fn merge(
    simulators: &[Simulator],
    iphones: &[Device],
    android: Vec<(DeviceInfo, Option<String>)>,
    avds: Vec<String>,
) -> Vec<Known> {
    let ready = |i: DeviceInfo| i.status.is_online().then_some(i);
    let mut all: Vec<Known> = Vec::new();
    all.extend(simulators.iter().map(|s| Known {
        kind: Kind::Simulator,
        name: s.name.clone(),
        id: s.udid.clone(),
        os: s.os_version.clone(),
        on: ready(s.info()),
    }));
    all.extend(iphones.iter().map(|d| Known {
        kind: Kind::Phone,
        name: d.name.clone(),
        id: d.udid.clone(),
        os: d.os_version.clone(),
        on: ready(d.info()),
    }));
    all.extend(android.into_iter().map(|(info, avd)| Known {
        kind: if info.is_emulator || avd.is_some() { Kind::Emulator } else { Kind::Phone },
        name: avd.clone().unwrap_or_else(|| info.name.clone()),
        id: avd.unwrap_or_else(|| info.id.to_string()),
        os: info.os_version.clone(),
        on: ready(info),
    }));
    for avd in avds {
        if !all.iter().any(|k| k.kind == Kind::Emulator && k.id == avd) {
            all.push(Known { kind: Kind::Emulator, name: avd.clone(), id: avd, os: String::new(), on: None });
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use orbit_ios::Simulator;

    use super::*;

    fn android(serial: &str, status: DeviceStatus) -> DeviceInfo {
        let mut i = DeviceInfo::bare(DeviceId::new(serial), Platform::Android, status);
        i.name = "Pixel 8 Pro".into();
        i.os_version = "17".into();
        i
    }

    /// Review Focus 5.
    #[test]
    fn a_running_avd_is_matched_by_name() {
        let on = DeviceStatus::Online;
        let running = vec![
            (android("emulator-5560", on.clone()), Some("Pixel_9a".into())),
            (android("PHONE1", on), None),
            (android("PHONE2", DeviceStatus::Offline), None),
        ];
        let avds = vec!["Pixel_9a".to_string(), "Tablet".into()];
        let all = merge(&[], &[], running, avds);
        let short: Vec<_> = all
            .iter()
            .map(|k| (k.kind, k.name.as_str(), k.id.as_str(), k.on.as_ref().map(|i| i.id.as_str())))
            .collect();
        assert_eq!(
            short,
            [
                (Kind::Emulator, "Pixel_9a", "Pixel_9a", Some("emulator-5560")),
                (Kind::Phone, "Pixel 8 Pro", "PHONE1", Some("PHONE1")),
                (Kind::Phone, "Pixel 8 Pro", "PHONE2", None),
                (Kind::Emulator, "Tablet", "Tablet", None),
            ]
        );
    }

    #[test]
    fn a_simulator_is_on_when_booted() {
        let s = |udid: &str, booted| Simulator {
            udid: udid.into(),
            name: "iPhone 17".into(),
            os_version: "27.2".into(),
            booted,
        };
        let all = merge(&[s("A", true), s("B", false)], &[], vec![], vec![]);
        assert_eq!(
            all.iter().map(|k| (k.os.as_str(), k.on.is_some())).collect::<Vec<_>>(),
            [("27.2", true), ("27.2", false)]
        );
    }

    /// An emulator adb does not know by name (its console does not answer) is still usable by
    /// its serial.
    #[test]
    fn an_emulator_without_a_name_keeps_its_serial() {
        let mut emulator = android("emulator-5554", DeviceStatus::Online);
        emulator.is_emulator = true;
        let all = merge(&[], &[], vec![(emulator, None)], vec![]);
        assert_eq!((all[0].kind, all[0].id.as_str()), (Kind::Emulator, "emulator-5554"));
    }
}
