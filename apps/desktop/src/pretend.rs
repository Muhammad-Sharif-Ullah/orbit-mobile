//! Simulated devices that can be off, so that the self-test can start them and turn them off.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Platform};
use orbit_driver::{Driver, LaunchOptions};
use orbit_flow::Window;
use orbit_mock::MockDevice;
use orbit_scheduler::DeviceSlot;
use orbit_studio::power::{Kind, Known, Power, PowerError, Started};
use tokio_util::sync::CancellationToken;

/// Kind, name, id, OS, and the id while it is on.
const DEVICES: [(Kind, &str, &str, &str, &str); 3] = [
    (Kind::Simulator, "iPhone 17", "SIM-17", "27.0", "SIM-17"),
    (Kind::Emulator, "Pixel_9a", "Pixel_9a", "16", "emulator-5554"),
    (Kind::Emulator, "Medium_Tablet", "Medium_Tablet", "16", "emulator-5556"),
];

#[derive(Default)]
struct State {
    /// By id while off: the device, and whether it has no window.
    on: BTreeMap<String, (DeviceSlot, bool)>,
    /// "start Pixel_9a hidden", "stop Pixel_9a", ...
    calls: Vec<String>,
}

#[derive(Default)]
pub struct Pretend(Mutex<State>);

impl std::fmt::Debug for Pretend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pretend")
    }
}

impl Pretend {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// What was asked for so far.
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    pub fn is_on(&self, id: &str) -> bool {
        self.state().on.contains_key(id)
    }

    /// The devices that are on, as a scan finds them.
    pub fn slots(&self) -> Vec<DeviceSlot> {
        self.state().on.values().map(|(slot, _)| slot.clone()).collect()
    }
}

#[async_trait]
impl Power for Pretend {
    async fn known(&self) -> (Vec<Known>, Vec<String>) {
        let state = self.state();
        let mut all: Vec<Known> = DEVICES
            .iter()
            .map(|(kind, name, id, os, _)| Known {
                kind: *kind,
                name: name.to_string(),
                id: id.to_string(),
                os: os.to_string(),
                on: state.on.get(*id).map(|(slot, _)| slot.info.clone()),
            })
            .collect();
        // The device that was on before, connected like a phone.
        let info = DeviceInfo {
            name: "Mock mock-1".into(),
            os_version: "15".into(),
            ..DeviceInfo::bare(DeviceId::new("mock-1"), Platform::Android, DeviceStatus::Online)
        };
        all.push(Known {
            kind: Kind::Phone,
            name: info.name.clone(),
            id: "mock-1".into(),
            os: "15".into(),
            on: Some(info),
        });
        (all, Vec::new())
    }

    async fn start(&self, d: &Known, w: Window, cancel: &CancellationToken) -> Result<Started, PowerError> {
        if let Some((slot, _)) = self.state().on.get(&d.id) {
            return Ok(Started { slot: slot.clone(), by_orbit: false, note: None });
        }
        let hidden = w == Window::Hidden;
        self.state().calls.push(format!("start {} {}", d.id, if hidden { "hidden" } else { "shown" }));
        tokio::select! {
            () = cancel.cancelled() => return Err(PowerError::Cancelled { name: d.name.clone() }),
            () = tokio::time::sleep(Duration::from_millis(900)) => {}
        }
        let why = |why: String| PowerError::NotStarted { name: d.name.clone(), why };
        let serial = DEVICES.iter().find(|x| x.2 == d.id).map_or(d.id.as_str(), |x| x.4);
        // The app of the simulated phone, so that a flow recorded there runs here too.
        let app = orbit_mock::load_spec(std::path::Path::new("examples/mock/login-app/app.yaml"))
            .map_err(|e| why(e.to_string()))?;
        let package = app.package.clone();
        let device = MockDevice::new(serial).with_platform(d.platform()).with_app(app);
        device.launch_app(&package, &LaunchOptions::default()).await.map_err(|e| why(e.to_string()))?;
        let mut info = device.device_info().await.map_err(|e| why(e.to_string()))?;
        (info.name, info.os_version, info.is_emulator) = (d.name.clone(), d.os.clone(), true);
        if d.kind == Kind::Simulator {
            info.tags = vec!["simulator".into()];
        }
        let slot = DeviceSlot { driver: Arc::new(device), info };
        self.state().on.insert(d.id.clone(), (slot.clone(), hidden));
        Ok(Started { slot, by_orbit: true, note: None })
    }

    async fn stop(&self, d: &Known) -> Result<(), PowerError> {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut state = self.state();
        state.calls.push(format!("stop {}", d.id));
        state.on.remove(&d.id);
        Ok(())
    }

    async fn show(&self, d: &Known) -> Result<(), PowerError> {
        self.state().calls.push(format!("show {}", d.id));
        Ok(())
    }

    async fn slot(&self, d: &Known) -> Result<DeviceSlot, PowerError> {
        let on = self.state().on.get(&d.id).map(|(slot, _)| slot.clone());
        on.ok_or_else(|| PowerError::Off { name: d.name.clone() })
    }

    async fn is_ours(&self, d: &Known) -> bool {
        self.is_on(&d.id)
    }

    async fn hidden(&self, d: &Known) -> Option<bool> {
        let state = self.state();
        (d.kind == Kind::Emulator).then(|| state.on.get(&d.id).map(|(_, hidden)| *hidden)).flatten()
    }
}
