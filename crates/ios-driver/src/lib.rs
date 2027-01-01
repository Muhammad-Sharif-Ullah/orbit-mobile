//! iOS simulator and device [`Driver`].
//!
//! The screen tree and input go through the Orbit iOS helper (`agent-ios/` in the repository): a
//! UI-test bundle that serves HTTP. On a simulator it listens on `127.0.0.1:<port>` (simulators
//! share the Mac's network) and apps, screenshots and permissions go through `xcrun simctl`.
//! On a real device (iOS 17+, Developer Mode on) it listens on the device's CoreDevice tunnel
//! address, reachable only from the Mac it is connected to; apps and screenshots go through the
//! helper, installed-app checks through `xcrun devicectl`, and the helper is signed with your
//! development team (see [`runner::signing_team`]).
//!
//! Isolation: every simulator gets its own helper process, its own port and its own
//! `xcodebuild` log folder. The helper is built once per Xcode version into Orbit's cache (one
//! build serves every simulator), from sources embedded in this crate, so nothing prebuilt is
//! shipped. Coordinates are in points, the unit XCUITest uses; screenshots are in pixels.

pub mod app_log;
mod devicectl;
mod film;
mod http;
pub mod perf;
pub mod power;
mod runner;
mod setup;
mod simctl;
mod simframes;
mod start_lock;
mod start_once;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use orbit_core::{DeviceId, DeviceInfo, Hierarchy, Platform, Point};
use orbit_driver::{
    Driver, DriverError, FingerPhase, Frame, FrameFormat, Health, Key, LaunchOptions, PermissionMode, Result,
    SystemAlert, in_use,
};

pub use devicectl::{Device, list_devices, open_settings};
pub use runner::{
    DevTeam, IosHost, NOT_TRUSTED, SEVERAL_TEAMS, development_teams, helper_is_built, save_team, saved_team,
    signing_team, team_file,
};
pub use setup::{SetupFacts, TeamState, setup_facts, team_state};
pub use simctl::{SimError, Simulator, list_simulators, too_slow};

/// What an [`IosDriver`] drives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Simulator(Simulator),
    Device(Device),
}

impl From<Simulator> for Target {
    fn from(s: Simulator) -> Self {
        Self::Simulator(s)
    }
}

impl From<Device> for Target {
    fn from(d: Device) -> Self {
        Self::Device(d)
    }
}

impl Target {
    pub fn udid(&self) -> &str {
        match self {
            Self::Simulator(s) => &s.udid,
            Self::Device(d) => &d.udid,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Simulator(s) => &s.name,
            Self::Device(d) => &d.name,
        }
    }

    pub fn info(&self) -> DeviceInfo {
        match self {
            Self::Simulator(s) => s.info(),
            Self::Device(d) => d.info(),
        }
    }

    /// Ready to drive: a booted simulator, or a connected device with Developer Mode on.
    pub fn usable(&self) -> bool {
        match self {
            Self::Simulator(s) => s.booted,
            Self::Device(d) => d.ready(),
        }
    }
}

/// Booted simulators, then every real device this Mac knows, ready or not, and what to tell the
/// person when the simulators could not be listed in time. Either list may be empty when its tool
/// is missing (no Xcode, or Xcode older than 15 for devices).
pub async fn list_all_targets() -> (Vec<Target>, Option<String>) {
    let (sims, slow) = match list_simulators().await {
        Ok(sims) => (sims, None),
        Err(e) => (Vec::new(), simctl::too_slow(&e)),
    };
    let mut out: Vec<Target> = sims.into_iter().filter(|s| s.booted).map(Target::from).collect();
    out.extend(list_devices().await.unwrap_or_default().into_iter().map(Target::from));
    (out, slow)
}

/// The targets of [`list_all_targets`] that can be driven now.
pub async fn list_targets() -> (Vec<Target>, Option<String>) {
    let (mut out, slow) = list_all_targets().await;
    out.retain(Target::usable);
    (out, slow)
}

/// Whether macOS reports normal memory pressure (`1`; `2` is a warning, `4` critical).
fn memory_is_plenty(level: &str) -> bool {
    level.trim() == "1"
}

async fn mac_has_memory() -> bool {
    let out = tokio::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.memorystatus_vm_pressure_level"])
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(5), out).await {
        Ok(Ok(out)) => memory_is_plenty(&String::from_utf8_lossy(&out.stdout)),
        _ => false,
    }
}

/// The tunnel address of `stored` now: as just listed, or the one it had when the listing
/// failed. `None` when the device is there without a tunnel.
fn current_tunnel(stored: &Device, listed: &[Device]) -> Option<String> {
    listed.iter().find(|d| d.udid == stored.udid).unwrap_or(stored).tunnel_ip.clone()
}

/// A target by UDID or name (exact, case-insensitive for names).
pub fn find_target<'a>(targets: &'a [Target], wanted: &str) -> Option<&'a Target> {
    targets
        .iter()
        .find(|t| t.udid() == wanted)
        .or_else(|| targets.iter().find(|t| t.name().eq_ignore_ascii_case(wanted)))
}

/// Bundle id used when no app has been launched yet: the home screen.
const SPRINGBOARD: &str = "com.apple.springboard";
/// Whether a failed screen read only means that the app has not finished starting.
fn still_starting(error: &str) -> bool {
    error.contains("kAXErrorServerNotFound") || error.contains("Error getting main window")
}

/// Processes that show system alerts over an app: permission prompts, and "Save Password?".
const ALERT_HOSTS: [&str; 2] = [SPRINGBOARD, "com.apple.SafariViewService"];
/// Live-preview frames are scaled to this width (pixels).
const PREVIEW_WIDTH: u32 = 720;
/// The same for a screen on its side, which is wider than it is high.
const PREVIEW_WIDTH_ON_SIDE: u32 = 1200;
const SHORT: Duration = Duration::from_secs(15);
const LONG: Duration = Duration::from_secs(60);
/// How long a launched app may take to come to the front, and how often it is asked again.
const FRONT_TIMEOUT: Duration = Duration::from_secs(20);
const FRONT_NUDGE: Duration = Duration::from_secs(4);
/// How long an app in front may take until its screen can be read.
const READABLE_TIMEOUT: Duration = Duration::from_secs(20);

/// One booted iOS simulator or connected device, addressed by UDID.
#[derive(Debug, Clone)]
pub struct IosDriver {
    id: DeviceId,
    target: Target,
    host: Arc<IosHost>,
    runner: Arc<start_once::StartOnce<runner::Runner, DriverError>>,
    /// The app whose tree is read: the last one launched (XCUITest needs a bundle id).
    app: Arc<std::sync::Mutex<String>>,
    /// Simulators: the fast framebuffer stream for the live preview.
    frames: Arc<tokio::sync::Mutex<FastPreview>>,
    /// The app was on its side when its tree was last read.
    on_side: Arc<AtomicBool>,
    film: film::FilmSlot,
    /// Simulators: counts the network bytes of the measured app.
    net: Arc<tokio::sync::Mutex<Option<perf::NetWatch>>>,
    /// What the moments of CPU readings count from.
    began: std::time::Instant,
    /// The simulator takes live touches.
    touch_ready: Arc<AtomicBool>,
    /// Orbit set a pretend location, to be removed on close.
    location_set: Arc<AtomicBool>,
}

/// State of a simulator's framebuffer stream.
#[derive(Debug, Default)]
struct FastPreview {
    stream: Option<simframes::Stream>,
    /// The newest frame already handed out.
    served: u64,
    /// After a failure the slower helper frames are used until then.
    retry_at: Option<std::time::Instant>,
}

impl IosDriver {
    pub fn new(host: Arc<IosHost>, target: impl Into<Target>) -> Self {
        let target = target.into();
        Self {
            id: DeviceId::new(target.udid()),
            target,
            host,
            runner: Arc::default(),
            app: Arc::new(std::sync::Mutex::new(SPRINGBOARD.to_string())),
            frames: Arc::new(tokio::sync::Mutex::new(FastPreview::default())),
            on_side: Arc::default(),
            film: Arc::default(),
            net: Arc::default(),
            began: std::time::Instant::now(),
            touch_ready: Arc::default(),
            location_set: Arc::default(),
        }
    }

    fn udid(&self) -> &str {
        self.target.udid()
    }

    fn device(&self) -> Option<&Device> {
        match &self.target {
            Target::Device(d) => Some(d),
            Target::Simulator(_) => None,
        }
    }

    /// Where the helper runs, signed for this device when it is a real one.
    async fn run_on(&self) -> Result<runner::RunOn> {
        match &self.target {
            Target::Simulator(s) => Ok(runner::RunOn {
                udid: s.udid.clone(),
                kind: runner::BuildFor::Simulator,
                address: "127.0.0.1".into(),
            }),
            Target::Device(d) => {
                // The tunnel gets a new address when the device is plugged in again: ask now.
                let listed = list_devices().await.unwrap_or_default();
                let address = current_tunnel(d, &listed).ok_or_else(|| DriverError::Disconnected {
                    device: self.id.clone(),
                    detail: "the device has no CoreDevice tunnel: connect it with a cable, unlock it, and check `xcrun devicectl list devices`".into(),
                })?;
                let team = signing_team().await.map_err(|e| self.cmd_err("helper", e))?;
                Ok(runner::RunOn {
                    udid: d.udid.clone(),
                    kind: runner::BuildFor::Device { udid: d.udid.clone(), team },
                    address,
                })
            }
        }
    }

    fn current_app(&self) -> String {
        self.app.lock().map(|a| a.clone()).unwrap_or_else(|_| SPRINGBOARD.to_string())
    }

    fn set_app(&self, app: &str) {
        if let Ok(mut a) = self.app.lock() {
            *a = app.to_string();
        }
    }

    fn cmd_err(&self, op: &str, detail: impl Into<String>) -> DriverError {
        DriverError::Command { device: self.id.clone(), op: op.to_string(), detail: detail.into() }
    }

    async fn simctl(&self, op: &str, args: &[&str], timeout: Duration) -> Result<String> {
        simctl::run(args, timeout).await.map_err(|e| self.map(op, e))
    }

    fn map(&self, op: &str, e: simctl::SimError) -> DriverError {
        match e {
            simctl::SimError::Missing(hint) => DriverError::ToolMissing { tool: "xcrun simctl".into(), hint },
            simctl::SimError::Timeout(after) => DriverError::Timeout { device: self.id.clone(), op: op.into(), after },
            simctl::SimError::Failed(detail) if detail.contains("Unable to lookup in current state: Shutdown") => {
                DriverError::Disconnected { device: self.id.clone(), detail: "the simulator was shut down".into() }
            }
            simctl::SimError::Failed(detail) => self.cmd_err(op, detail),
        }
    }

    /// One request to the helper; starts it on first use and restarts it once if it went away.
    async fn helper(&self, op: &str, path: &str, timeout: Duration) -> Result<String> {
        for attempt in 0..2 {
            // A driver of its own for the start: one that held this runner would keep the start
            // alive after everyone let go of the device.
            let (me, what) = (Self::new(Arc::clone(&self.host), self.target.clone()), op.to_string());
            let slot = self
                .runner
                .get(async move {
                    let on = me.run_on().await?;
                    runner::Runner::start(&me.host, &on).await.map_err(|e| me.cmd_err(&what, e))
                })
                .await?;
            let Some(mut slot) = slot else {
                return Err(self.cmd_err(op, "the connection to the device was closed"));
            };
            let Some(r) = slot.as_mut() else { continue };
            if r.ended() {
                *slot = None;
                continue;
            }
            let t = std::time::Instant::now();
            let answer = http::get(r.address(), r.port(), path, timeout).await;
            if std::env::var_os("ORBIT_IOS_TRACE").is_some() {
                let size = answer.as_ref().map_or(0, |(_, b)| b.len());
                eprintln!("ios-trace {op} {path} -> {} ms, {size} bytes", t.elapsed().as_millis());
            }
            match answer {
                Ok((200, body)) => return Ok(body),
                Ok((_, body)) => return Err(self.cmd_err(op, body)),
                Err(e) => {
                    // The helper is gone (or hung): drop it, which kills its xcodebuild.
                    *slot = None;
                    if attempt == 1 {
                        return Err(self.cmd_err(op, format!("the iOS helper stopped answering: {e}")));
                    }
                }
            }
        }
        Err(self.cmd_err(op, "the iOS helper could not be started"))
    }

    fn app_query(&self) -> String {
        format!("app={}", http::enc(&self.current_app()))
    }

    /// When this driver has not launched an app (`orbit inspect`, the desktop app), find the
    /// one in front: running apps come from launchd, the helper asks each for its state.
    async fn follow_foreground(&self) -> Result<()> {
        if self.current_app() != SPRINGBOARD {
            return Ok(());
        }
        let candidates = if self.device().is_some() {
            // No launchctl on a device: ask about every installed app (about 1 s).
            let mut all = devicectl::apps(self.udid(), None, true).await.map_err(|e| self.map("hierarchy", e))?;
            all.retain(|id| check_bundle(id).is_ok() && !id.starts_with("dev.orbit.runner"));
            all
        } else {
            let list = self.simctl("hierarchy", &["spawn", self.udid(), "launchctl", "list"], SHORT).await?;
            running_apps(&list)
        };
        if candidates.is_empty() {
            return Ok(());
        }
        let path = format!("/foreground?candidates={}", http::enc(&candidates.join(",")));
        let front = self.helper("hierarchy", &path, SHORT).await?;
        if front != SPRINGBOARD && check_bundle(&front).is_ok() {
            self.set_app(&front);
        }
        Ok(())
    }
}

/// The helper adds a SpringBoard alert on top of the app's tree. iOS shows no crash dialog (a
/// crashed app just disappears), so every system alert is reported as a permission prompt;
/// flows answer it with `tap: Allow` (or the button they want).
fn detect_ios_alert(h: &Hierarchy) -> Option<SystemAlert> {
    let i = h.nodes.iter().position(|e| ALERT_HOSTS.contains(&e.package.as_str()) && e.class == "Alert")?;
    let alert = &h.nodes[i];
    let mut text: Vec<&str> = Vec::new();
    for e in &h.nodes[i..] {
        if e.package != alert.package || !alert.bounds.contains(e.bounds.center()) {
            continue;
        }
        // Scroll bars ("Vertical scroll bar, 1 page") are accessibility noise.
        if !e.text.is_empty() && !e.text.contains("scroll bar") && !text.contains(&e.text.as_str()) {
            text.push(&e.text);
        }
    }
    Some(SystemAlert { kind: orbit_driver::AlertKind::Permission, text: text.join(" · ") })
}

/// UIKit's own switch for how long its animations take (1 is normal).
const ANIMATION_SPEED: &str = "UIAnimationDragCoefficient";

/// What `simctl privacy` does to an app before it starts. An app whose data is cleared also asks
/// for everything anew, as on Android.
fn privacy_verb(permissions: PermissionMode, clear: bool) -> Option<&'static str> {
    match permissions {
        PermissionMode::Keep if clear => Some("reset"),
        PermissionMode::Keep => None,
        PermissionMode::Grant => Some("grant"),
        PermissionMode::Deny => Some("revoke"),
    }
}

/// The flow's launch arguments, plus UIKit animations ten times faster: a test then waits less
/// for pages to slide in. A flow that sets the argument itself keeps its value.
fn simulator_args(args: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = args.to_vec();
    if !out.iter().any(|(k, _)| k == ANIMATION_SPEED) {
        out.push((ANIMATION_SPEED.into(), "0.1".into()));
    }
    out
}

/// Bundle ids of running apps from `launchctl list` (`UIKitApplication:<id>[...]`).
fn running_apps(launchctl: &str) -> Vec<String> {
    let mut out: Vec<String> = launchctl
        .lines()
        .filter_map(|l| l.split_whitespace().last()?.strip_prefix("UIKitApplication:"))
        .filter_map(|rest| rest.split('[').next())
        .filter(|id| check_bundle(id).is_ok() && !id.contains("WidgetRenderer"))
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The pixels of a frame, copied out of the stream.
fn plain(p: &simframes::Picture) -> Frame {
    Frame { bytes: p.pixels.clone(), format: FrameFormat::Bgra { width: p.width, height: p.height } }
}

/// Bundle ids go into URLs and simctl arguments: keep them to the characters Apple allows.
fn check_bundle(app: &str) -> Result<()> {
    let ok = !app.is_empty() && app.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(DriverError::InvalidInput(format!("{app:?} is not a valid iOS bundle id (e.g. com.example.app)")))
    }
}

#[async_trait]
impl Driver for IosDriver {
    fn id(&self) -> &DeviceId {
        &self.id
    }

    fn in_use_folder(&self) -> Option<std::path::PathBuf> {
        Some(in_use::folder())
    }

    fn platform(&self) -> Platform {
        Platform::Ios
    }

    async fn device_info(&self) -> Result<DeviceInfo> {
        Ok(self.target.info())
    }

    async fn health(&self) -> Result<Health> {
        let mut warnings = Vec::new();
        let ok = if self.device().is_some() {
            let devices = list_devices().await.map_err(|e| self.map("health", e))?;
            let now = devices.into_iter().find(|d| d.udid == self.udid());
            match now {
                Some(d) if d.connected && d.developer_mode => true,
                Some(d) if !d.developer_mode => {
                    warnings.push("Developer Mode is off: Settings > Privacy & Security > Developer Mode".into());
                    false
                }
                _ => {
                    warnings.push("device is not connected: plug it in, unlock it and trust this Mac".into());
                    false
                }
            }
        } else {
            let sims = list_simulators().await.map_err(|e| self.map("health", e))?;
            let booted = sims.iter().any(|s| s.udid == self.udid() && s.booted);
            if !booted {
                warnings.push(format!("simulator is not booted: run `xcrun simctl boot {}`", self.udid()));
            }
            booted
        };
        Ok(Health { responsive: ok, battery_percent: None, screen_on: Some(ok), locked: None, warnings })
    }

    async fn warm_up(&self) -> Result<()> {
        // A real device's helper takes over its screen, and starting one on a simulator that was
        // shut down would boot it again: neither is for Orbit to decide.
        if self.device().is_some() || !self.health().await?.responsive {
            return Ok(());
        }
        // Not asked for: when memory is short the helper is left to end itself (it does after five
        // minutes without requests), and starts when the simulator is used.
        if !mac_has_memory().await {
            return Ok(());
        }
        self.helper("warm_up", "/ping", SHORT).await.map(|_| ())
    }

    async fn hierarchy(&self) -> Result<Hierarchy> {
        let started = std::time::Instant::now();
        loop {
            match self.read_tree().await {
                Err(e) if still_starting(&e.to_string()) => {
                    if started.elapsed() >= READABLE_TIMEOUT {
                        return Err(self.cmd_err(
                            "reading the screen",
                            format!(
                                "the app is in front but iOS could not read its screen for {} s: check that it is not frozen, then run again ({e})",
                                READABLE_TIMEOUT.as_secs()
                            ),
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                other => {
                    if let Ok(h) = &other {
                        self.on_side.store(h.screen.width > h.screen.height, Ordering::Relaxed);
                    }
                    return other;
                }
            }
        }
    }

    fn hierarchy_is_settled(&self) -> bool {
        // A snapshot is taken as it is; the runner checks that two reads agree.
        false
    }

    async fn tap(&self, at: Point) -> Result<()> {
        self.helper("tap", &format!("/tap?x={}&y={}", at.x, at.y), SHORT).await.map(|_| ())
    }

    async fn long_press(&self, at: Point, hold: Duration) -> Result<()> {
        let path = format!("/press?x={}&y={}&ms={}", at.x, at.y, hold.as_millis());
        self.helper("long_press", &path, SHORT + hold).await.map(|_| ())
    }

    async fn swipe(&self, from: Point, to: Point, duration: Duration) -> Result<()> {
        let path =
            format!("/swipe?x1={}&y1={}&x2={}&y2={}&ms={}", from.x, from.y, to.x, to.y, duration.as_millis().max(1));
        self.helper("swipe", &path, SHORT + duration).await.map(|_| ())
    }

    fn has_finger(&self) -> bool {
        // On its side, the framebuffer and its touches stay upright.
        self.touch_ready.load(Ordering::Relaxed) && !self.on_side.load(Ordering::Relaxed)
    }

    async fn finger(&self, phase: FingerPhase, x: f32, y: f32) -> Result<()> {
        let what = match phase {
            FingerPhase::Down => 'D',
            FingerPhase::Move => 'M',
            FingerPhase::Up => 'U',
        };
        let frames = self.frames.lock().await;
        if frames.stream.as_ref().is_some_and(|s| s.touch(format!("{what} {x:.5} {y:.5}\n"))) {
            return Ok(());
        }
        Err(self.cmd_err("live touch", "the connection to the simulator's screen ended; try again"))
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let path = format!("/type?{}&text={}", self.app_query(), http::enc(&orbit_core::base64(text.as_bytes())));
        let budget = SHORT + Duration::from_millis(50 * text.chars().count() as u64);
        self.helper("type_text", &path, budget).await.map(|_| ())
    }

    async fn key(&self, key: Key) -> Result<()> {
        let name = match key {
            Key::Home => "home",
            Key::Back => "back",
            Key::Enter => "enter",
            Key::Delete => "delete",
            other => {
                return Err(DriverError::Unsupported {
                    op: format!("key {other:?}"),
                    detail: "iOS has no such key; supported: home, back (navigation bar), enter, delete".into(),
                });
            }
        };
        self.helper("key", &format!("/key?{}&name={name}", self.app_query()), SHORT).await.map(|_| ())
    }

    async fn erase(&self, count: u32) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let path = format!("/key?{}&name=delete&count={}", self.app_query(), count.min(500));
        self.helper("erase", &path, LONG).await.map(|_| ())
    }

    async fn keyboard_visible(&self) -> Result<bool> {
        Ok(self.helper("keyboard_visible", &format!("/keyboard?{}", self.app_query()), SHORT).await? == "true")
    }

    async fn hide_keyboard(&self) -> Result<()> {
        if !self.keyboard_visible().await? {
            return Ok(());
        }
        self.helper("hide_keyboard", &format!("/hidekeyboard?{}", self.app_query()), LONG).await.map(|_| ())
    }

    async fn rotate(&self) -> Result<()> {
        self.helper("rotate", "/rotate", LONG).await.map(|_| ())
    }

    async fn screenshot(&self) -> Result<Vec<u8>> {
        if self.device().is_some() {
            let b64 = self.helper("screenshot", "/screenshot", LONG).await?;
            return orbit_core::base64_decode(&b64).map_err(|e| self.cmd_err("screenshot", e));
        }
        // simctl cannot write a PNG to stdout (it writes 0 bytes), so use a per-device file.
        let file = std::env::temp_dir().join(format!("orbit-ios-shot-{}-{}.png", std::process::id(), self.udid()));
        let path = file.to_string_lossy().to_string();
        self.simctl("screenshot", &["io", self.udid(), "screenshot", "--type=png", &path], SHORT).await?;
        let png = tokio::fs::read(&file).await.map_err(|e| self.cmd_err("screenshot", e.to_string()));
        let _ = tokio::fs::remove_file(&file).await;
        png
    }

    async fn film(&self) -> Result<Box<dyn orbit_driver::Film>> {
        // The helper's way can be tried on a simulator too.
        if self.device().is_some() || std::env::var_os("ORBIT_IOS_FILM_BY_HELPER").is_some() {
            return Ok(Box::new(film::helper(self.clone()).await?));
        }
        Ok(Box::new(film::simulator(self.clone()).await?))
    }

    async fn preview_frame(&self) -> Result<Frame> {
        // A simulator's framebuffer is always upright: on its side the picture would not match.
        let on_side = self.on_side.load(Ordering::Relaxed);
        if self.device().is_none()
            && !on_side
            && let Some(frame) = self.fast_frame().await
        {
            return Ok(frame);
        }
        let width = if on_side { PREVIEW_WIDTH_ON_SIDE } else { PREVIEW_WIDTH };
        // The helper's scaled JPEG: ~0.2 s on a simulator, against ~0.45 s for `simctl io
        // screenshot` (a new process and a full-size image each time).
        let b64 = self.helper("preview_frame", &format!("/frame?w={width}&q=70"), SHORT).await?;
        let bytes = orbit_core::base64_decode(&b64).map_err(|e| self.cmd_err("preview_frame", e))?;
        Ok(Frame { bytes, format: FrameFormat::Jpeg })
    }

    fn pictures_apart(&self) -> bool {
        // The helper of a real device takes them on a thread of its own.
        self.device().is_some()
    }

    async fn picture(&self) -> Result<Frame> {
        // The stream has the screen as it is; on a still screen no newer frame would come.
        if self.device().is_none()
            && !self.on_side.load(Ordering::Relaxed)
            && let Some(frame) = self.latest_frame().await
        {
            return Ok(frame);
        }
        self.preview_frame().await
    }

    async fn app_version(&self, app: &str) -> Result<Option<String>> {
        check_bundle(app)?;
        if self.device().is_some() {
            return devicectl::app_version(self.udid(), app).await.map_err(|e| self.map("app version", e));
        }
        let dir = self.simctl("app version", &["get_app_container", self.udid(), app], SHORT).await?;
        Ok(simctl::bundle_version(std::path::Path::new(dir.trim())).await)
    }

    async fn launch_app(&self, app: &str, options: &LaunchOptions) -> Result<()> {
        check_bundle(app)?;
        if self.device().is_some() {
            return self.launch_on_device(app, options).await;
        }
        let installed = self.simctl("launch", &["get_app_container", self.udid(), app], SHORT).await;
        if installed.is_err() {
            return Err(DriverError::AppNotInstalled { device: self.id.clone(), app: app.into() });
        }
        if options.clear_state {
            self.clear_data(app).await?;
        }
        if let Some(verb) = privacy_verb(options.permissions, options.clear_state) {
            let done = self.simctl("permissions", &["privacy", self.udid(), verb, "all", app], SHORT).await;
            // The reset comes with `clear: true` and nobody asked for it by name.
            if options.permissions != PermissionMode::Keep {
                done?;
            }
        }
        let mut args: Vec<String> = vec!["launch".into()];
        if options.stop_first {
            args.push("--terminate-running-process".into());
        }
        args.push(self.udid().into());
        args.push(app.into());
        // Launch arguments as `-key value`: iOS reads them into UserDefaults.
        for (k, v) in simulator_args(&options.args) {
            args.push(format!("-{k}"));
            args.push(v);
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        // Start the helper before the app (10–20 s the first time): that time must not count
        // against the first step, and nothing may start between the app and its first step.
        self.helper("launch", "/ping", SHORT).await?;
        self.simctl("launch", &refs, LONG).await?;
        self.set_app(app);
        self.wait_in_front(app, &refs).await
    }

    async fn stop_app(&self, app: &str) -> Result<()> {
        check_bundle(app)?;
        if self.device().is_some() {
            return self.helper("stop_app", &format!("/terminate?app={}", http::enc(app)), LONG).await.map(|_| ());
        }
        // As long as a launch may take: on a busy Mac (GitHub's) this took over 15 s.
        match self.simctl("stop_app", &["terminate", self.udid(), app], LONG).await {
            Ok(_) => Ok(()),
            // Not running is the state we wanted.
            Err(DriverError::Command { detail, .. }) if detail.contains("found nothing to terminate") => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn clear_data(&self, app: &str) -> Result<()> {
        check_bundle(app)?;
        if self.device().is_some() {
            return Err(DriverError::Unsupported {
                op: "clear_data".into(),
                detail: "iOS does not let other apps clear an app's data on a real device; reinstall the app (`xcrun devicectl device uninstall app` then install) or use a simulator".into(),
            });
        }
        self.stop_app(app).await?;
        let dir = self.simctl("clear_data", &["get_app_container", self.udid(), app, "data"], SHORT).await?;
        let dir = std::path::PathBuf::from(dir.trim());
        // Only inside the app's own data container of this simulator.
        if !dir.to_string_lossy().contains("/Containers/Data/Application/") {
            return Err(self.cmd_err("clear_data", format!("unexpected data folder {}", dir.display())));
        }
        for sub in ["Documents", "Library", "tmp"] {
            let p = dir.join(sub);
            if p.exists() {
                tokio::fs::remove_dir_all(&p).await.map_err(|e| self.cmd_err("clear_data", e.to_string()))?;
                tokio::fs::create_dir_all(&p).await.map_err(|e| self.cmd_err("clear_data", e.to_string()))?;
            }
        }
        Ok(())
    }

    fn detect_alert(&self, hierarchy: &Hierarchy) -> Option<SystemAlert> {
        detect_ios_alert(hierarchy)
    }

    async fn open_link(&self, url: &str) -> Result<()> {
        if url.trim().is_empty() {
            return Err(DriverError::InvalidInput(
                "open_link needs a link, like https://example.com or myapp://home".into(),
            ));
        }
        self.helper("open_link", &format!("/open?url={}", http::enc(url)), LONG).await.map(|_| ())
    }

    async fn set_location(&self, at: Option<(f64, f64)>) -> Result<()> {
        match at {
            Some((lat, lon)) => {
                if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                    return Err(DriverError::InvalidInput(format!(
                        "location {lat}, {lon} is not on Earth: latitude goes from -90 to 90, longitude from -180 to 180"
                    )));
                }
                self.helper("set_location", &format!("/location?lat={lat}&lon={lon}"), SHORT).await?;
                self.location_set.store(true, Ordering::SeqCst);
            }
            None => {
                if self.location_set.swap(false, Ordering::SeqCst) {
                    self.helper("set_location", "/location", SHORT).await?;
                }
            }
        }
        Ok(())
    }

    async fn set_appearance(&self, dark: bool) -> Result<()> {
        self.helper("appearance", &format!("/appearance?dark={}", u8::from(dark)), SHORT).await.map(|_| ())
    }

    async fn install_app(&self, file: &std::path::Path) -> Result<()> {
        if !file.exists() {
            return Err(DriverError::InvalidInput(format!("{} does not exist: check the path", file.display())));
        }
        let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let path = file.to_string_lossy().into_owned();
        match self.device() {
            None if ext == "app" => {
                self.simctl("install", &["install", self.udid(), &path], Duration::from_secs(300)).await.map(|_| ())
            }
            None => Err(DriverError::InvalidInput(format!(
                "{} is not a simulator app: install takes the .app folder Xcode builds for the simulator",
                file.display()
            ))),
            Some(_) if ext == "app" || ext == "ipa" => simctl::xcrun_output(
                &["devicectl", "device", "install", "app", "--device", self.udid(), &path],
                Duration::from_secs(600),
            )
            .await
            .map(|_| ())
            .map_err(|e| self.cmd_err("install", format!("{e}. Is the app signed for this device?"))),
            Some(_) => Err(DriverError::InvalidInput(format!(
                "{} is not an iPhone or iPad app: install takes an .ipa or .app signed for this device",
                file.display()
            ))),
        }
    }

    async fn uninstall_app(&self, app: &str) -> Result<()> {
        check_bundle(app)?;
        match self.device() {
            None => self.simctl("uninstall", &["uninstall", self.udid(), app], LONG).await.map(|_| ()),
            Some(_) => simctl::xcrun_output(
                &["devicectl", "device", "uninstall", "app", "--device", self.udid(), app],
                Duration::from_secs(120),
            )
            .await
            .map(|_| ())
            .map_err(|e| self.cmd_err("uninstall", e)),
        }
    }

    async fn app_stats(&self, app: &str) -> Result<orbit_driver::AppStats> {
        check_bundle(app)?;
        if self.device().is_some() {
            return Err(DriverError::Unsupported {
                op: "performance".into(),
                detail: "a real iPhone or iPad is measured only by Instruments, which Orbit does not use yet; \
                         measure on a simulator or an Android device"
                    .into(),
            });
        }
        let list = self.simctl("performance", &["spawn", self.udid(), "launchctl", "list"], SHORT).await?;
        let Some(pid) = perf::app_pid(&list, app) else {
            self.net.lock().await.take();
            return Err(DriverError::AppNotRunning { device: self.id.clone(), app: app.into(), net: None });
        };
        let p = pid.to_string();
        let ps_args = ["-o", "time=", "-p", &p];
        let fp_args = ["-p", &p];
        let ((ps, ps_at), fp, net) = tokio::join!(
            async { (simctl::tool_output("ps", &ps_args, SHORT).await, self.began.elapsed()) },
            simctl::tool_output("footprint", &fp_args, SHORT),
            self.net_use(pid),
        );
        let mut stats = orbit_driver::AppStats {
            cpu_time: ps.ok().and_then(|t| perf::cpu_time(&t)).map(|t| [(pid, t)].into()),
            cpu_at: Some(ps_at),
            net_process: Some(pid),
            memory: fp.ok().and_then(|t| perf::footprint(&t)),
            ..Default::default()
        };
        if stats.memory.is_none() {
            stats.missing.push("memory: the Mac gave no number for the app".into());
        }
        if stats.cpu_time.is_none() {
            stats.missing.push("CPU: the Mac gave no number for the app".into());
        }
        match net {
            Some(((rx, tx), servers)) => {
                stats.rx = Some(rx);
                stats.tx = Some(tx);
                stats.servers = Some(servers);
            }
            None => stats.missing.push("network: nettop gave no numbers for the app".into()),
        }
        stats.missing.push("frames: a simulator's frames are the Mac's, not a phone's".into());
        Ok(stats)
    }

    async fn app_log(&self, app: &str) -> Result<Box<dyn orbit_driver::AppLog>> {
        check_bundle(app)?;
        if self.device().is_some() {
            return Err(DriverError::Unsupported {
                op: "app log".into(),
                detail: "a real iPhone or iPad does not give it to Orbit yet; use a simulator or an Android device"
                    .into(),
            });
        }
        let opened = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let dir = self.simctl("app log", &["get_app_container", self.udid(), app], SHORT).await;
        let Ok(dir) = dir else {
            return Err(DriverError::AppNotInstalled { device: self.id.clone(), app: app.into() });
        };
        let dir = dir.trim();
        let mut log = app_log::IosLog::start(&app_log::stream(self.udid(), app, dir), app, dir, opened)
            .map_err(|e| self.cmd_err("app log", e.to_string()))?;
        // Lines written before it reads are lost, so it is given a moment.
        log.ready(Duration::from_secs(5)).await;
        Ok(Box::new(log))
    }

    async fn close(&self) -> Result<()> {
        let _ = self.set_location(None).await;
        self.frames.lock().await.stream = None;
        self.net.lock().await.take();
        film::rescue(self).await;
        if let Some(r) = self.runner.take().await {
            r.stop().await;
        }
        Ok(())
    }
}

impl IosDriver {
    /// Network bytes of a simulator app's process since it began, and whom it was connected to
    /// since this was last asked.
    async fn net_use(&self, pid: u32) -> Option<((u64, u64), BTreeSet<SocketAddr>)> {
        let mut watch = self.net.lock().await;
        if watch.as_ref().is_none_or(|w| w.pid != pid || w.ended()) {
            // The one of the process before ends here.
            *watch = perf::NetWatch::start("script", &perf::nettop_args(pid), pid).ok();
        }
        let watch = watch.as_mut()?;
        let bytes = watch.bytes(Duration::from_secs(2)).await?;
        Some((bytes, watch.servers()))
    }

    /// Read the screen once.
    async fn read_tree(&self) -> Result<Hierarchy> {
        // The app may have sent the person elsewhere (its SETTINGS button opens iOS Settings,
        // a link opens Safari): XCUITest would still answer with the app's old screen. When it
        // is no longer in front, read the app that is.
        let app = self.current_app();
        if app != SPRINGBOARD {
            let path = format!("/foreground?candidates={}", http::enc(&app));
            if self.helper("hierarchy", &path, SHORT).await? != app {
                self.set_app(SPRINGBOARD);
            }
        }
        self.follow_foreground().await?;
        let xml = match self.helper("hierarchy", &format!("/tree?{}", self.app_query()), LONG).await {
            // The followed app quit, crashed or is still starting: read what is in front now.
            // A step waiting for the app's element simply reads again (and finds it once the
            // app is up), instead of failing the run.
            Err(e) if e.to_string().contains("is not running") => {
                self.set_app(SPRINGBOARD);
                self.follow_foreground().await?;
                self.helper("hierarchy", &format!("/tree?{}", self.app_query()), LONG).await?
            }
            other => other?,
        };
        orbit_core::uix::parse(&xml, None).map_err(|e| self.cmd_err("hierarchy", e.to_string()))
    }

    /// Wait until `app` is in front. A simulator that has just booted can accept the launch and
    /// still show the home screen: the app is then brought to the front again.
    async fn wait_in_front(&self, app: &str, launch: &[&str]) -> Result<()> {
        let path = format!("/foreground?candidates={}", http::enc(app));
        let started = std::time::Instant::now();
        let mut nudged = started;
        while started.elapsed() < FRONT_TIMEOUT {
            if self.helper("launch", &path, SHORT).await? == app {
                return Ok(());
            }
            if nudged.elapsed() > FRONT_NUDGE {
                // Without --terminate-running-process this only activates a running app.
                let again: Vec<&str> = launch.iter().copied().filter(|a| *a != "--terminate-running-process").collect();
                self.simctl("launch", &again, LONG).await?;
                nudged = std::time::Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err(self.cmd_err(
            "launch",
            format!(
                "{app} was started but did not come to the front within {} s: check on the simulator that it does not crash or close at start, then run again",
                FRONT_TIMEOUT.as_secs()
            ),
        ))
    }

    /// The newest frame of the running stream, also one that was seen before. Starts the stream
    /// when there is none.
    async fn latest_frame(&self) -> Option<Frame> {
        let latest = {
            let st = self.frames.lock().await;
            st.stream.as_ref().map(|s| s.latest.borrow().clone())
        };
        match latest {
            Some(simframes::Latest::Frame(p, _)) => Some(plain(&p)),
            _ => self.fast_frame().await,
        }
    }

    /// The next simulator frame from the framebuffer stream: waits up to a second for the
    /// picture to change, then returns the current one. None when the stream cannot run (the
    /// caller then asks the helper; the stream is tried again later).
    async fn fast_frame(&self) -> Option<Frame> {
        let (mut rx, served) = {
            let mut st = self.frames.lock().await;
            if st.retry_at.is_some_and(|t| std::time::Instant::now() < t) {
                return None;
            }
            if st.stream.as_ref().and_then(simframes::Stream::failed).is_some() {
                st.stream = None;
                st.retry_at = Some(std::time::Instant::now() + Duration::from_secs(30));
                return None;
            }
            if st.stream.is_none() {
                let started = async {
                    let bin = self.host.simframes().await?;
                    let dev = simctl::developer_dir().await?;
                    Ok::<_, String>(simframes::Stream::start(
                        bin,
                        self.udid(),
                        &dev,
                        PREVIEW_WIDTH,
                        Arc::clone(&self.touch_ready),
                    ))
                };
                match started.await {
                    Ok(stream) => {
                        st.stream = Some(stream);
                        // A new stream counts from the start.
                        st.served = 0;
                    }
                    Err(_) => {
                        st.retry_at = Some(std::time::Instant::now() + Duration::from_secs(300));
                        return None;
                    }
                }
            }
            let stream = st.stream.as_ref()?;
            (stream.latest.clone(), st.served)
        };
        let newer = |l: &simframes::Latest| matches!(l, simframes::Latest::Frame(_, n) if *n > served);
        if !newer(&rx.borrow()) {
            let wait = if served == 0 { Duration::from_secs(3) } else { Duration::from_secs(1) };
            let _ = tokio::time::timeout(wait, rx.wait_for(newer)).await;
        }
        let latest = rx.borrow().clone();
        match latest {
            simframes::Latest::Frame(p, n) => {
                let mut st = self.frames.lock().await;
                st.served = st.served.max(n);
                Some(plain(&p))
            }
            _ => None,
        }
    }

    /// Devices have no simctl: check the app is installed, then let the helper (re)start it.
    async fn launch_on_device(&self, app: &str, options: &LaunchOptions) -> Result<()> {
        let installed = devicectl::apps(self.udid(), Some(app), true).await.map_err(|e| self.map("launch", e))?;
        if !installed.iter().any(|id| id == app) {
            return Err(DriverError::AppNotInstalled { device: self.id.clone(), app: app.into() });
        }
        if options.clear_state {
            self.clear_data(app).await?;
        }
        if options.permissions != PermissionMode::Keep {
            return Err(DriverError::Unsupported {
                op: "launch permissions".into(),
                detail: "granting or revoking permissions needs a simulator; on a device answer the system prompt in the flow (tap \"Allow\")".into(),
            });
        }
        // XCUIApplication.launch() always restarts a running app, so `stop_first` holds either way.
        let mut args = Vec::new();
        for (k, v) in &options.args {
            args.push(format!("-{k}"));
            args.push(v.clone());
        }
        let joined = args.join("\0");
        let path = format!("/launch?app={}&args={}", http::enc(app), http::enc(&orbit_core::base64(joined.as_bytes())));
        // The first request also starts the helper (signing build the first time: minutes).
        self.helper("launch", &path, LONG + LONG).await?;
        self.set_app(app);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replugged_device_uses_its_new_tunnel() {
        let dev = |udid: &str, ip: Option<&str>| Device {
            udid: udid.into(),
            name: "Test iPad".into(),
            model: "iPad".into(),
            os_version: "27.2".into(),
            paired: true,
            connected: ip.is_some(),
            tunnel_ip: ip.map(str::to_string),
            developer_mode: true,
        };
        let stored = dev("A", Some("fd00::1"));
        let listed = [dev("B", Some("fd00::9")), dev("A", Some("fd00::2"))];
        assert_eq!(current_tunnel(&stored, &listed).as_deref(), Some("fd00::2"));
        assert_eq!(current_tunnel(&stored, &[dev("A", None)]), None, "unplugged: the old address is dead");
        assert_eq!(current_tunnel(&stored, &[]).as_deref(), Some("fd00::1"), "the listing failed");
    }

    #[test]
    fn finds_running_apps() {
        let list = "PID\tStatus\tLabel\n52623\t0\tUIKitApplication:com.apple.Spotlight[1b45][rb-legacy]\n61456\t0\tUIKitApplication:com.apple.Preferences[47f3][rb-legacy]\n52607\t0\tUIKitApplication:com.apple.chrono.WidgetRenderer-Default[940a][rb-legacy]\n1\t0\tcom.apple.other\n";
        assert_eq!(running_apps(list), vec!["com.apple.Preferences", "com.apple.Spotlight"]);
    }

    #[test]
    fn reports_springboard_alerts() {
        let xml = r#"<?xml version='1.0' ?><hierarchy rotation="0"><node index="0" text="Maps" resource-id="" class="Application" package="com.apple.Maps" content-desc="" bounds="[0,0][402,874]"/><node index="1" text="Allow “Maps” to use your location?" resource-id="" class="Alert" package="com.apple.springboard" content-desc="" bounds="[60,300][342,560]"><node index="0" text="Allow Once" resource-id="" class="Button" package="com.apple.springboard" content-desc="" clickable="true" bounds="[60,460][342,500]"/></node></hierarchy>"#;
        let h = orbit_core::uix::parse(xml, None).unwrap();
        let a = detect_ios_alert(&h).unwrap();
        assert_eq!(a.kind, orbit_driver::AlertKind::Permission);
        assert!(a.text.contains("use your location") && a.text.contains("Allow Once"), "{}", a.text);
        let plain = r#"<hierarchy><node index="0" text="Maps" class="Application" package="com.apple.Maps" bounds="[0,0][402,874]"/></hierarchy>"#;
        assert!(detect_ios_alert(&orbit_core::uix::parse(plain, None).unwrap()).is_none());
    }

    /// Right after a (re)start iOS says the app is in front before its screen can be read.
    #[test]
    fn a_starting_app_is_read_again() {
        let seen = r#"Error Domain=com.apple.dt.xctest.automation-support.error Code=8 "Error getting main window kAXErrorServerNotFound" UserInfo={NSLocalizedDescription=Error getting main window kAXErrorServerNotFound}"#;
        assert!(still_starting(seen));
        assert!(!still_starting("Application com.example.app is not running"));
        assert!(!still_starting("the iOS helper stopped answering: connection refused"));
    }

    /// After a login iOS asks "Save Password?" from its own process, not from SpringBoard.
    #[test]
    fn the_save_password_prompt_is_an_alert() {
        let xml = r#"<hierarchy rotation="0"><node class="Application" package="com.example.app" bounds="[0,0][744,1133]"/><node class="Alert" text="Save Password?" package="com.apple.SafariViewService" bounds="[212,430][532,715]"><node class="Button" text="Not Now" package="com.apple.SafariViewService" bounds="[228,651][368,699]"/></node></hierarchy>"#;
        let a = detect_ios_alert(&orbit_core::uix::parse(xml, None).unwrap()).expect("an alert");
        assert_eq!(a.text, "Save Password? · Not Now");
        // The helper must look in every process the driver knows.
        for p in ALERT_HOSTS {
            assert!(runner::SWIFT.contains(p), "the helper does not look for alerts in {p}");
        }
    }

    /// On the main thread a live picture waited for every step, and a step for every picture.
    #[test]
    fn live_pictures_do_not_wait_for_steps() {
        let swift = runner::SWIFT;
        let enqueue = swift.split("private func enqueue(").nth(1).and_then(|s| s.split("private func later(").next());
        let enqueue = enqueue.expect("the helper takes requests");
        let own_queue = enqueue.find("pictures.async").expect("pictures have a queue of their own");
        assert!(enqueue.find("guard path == \"/frame\" else { return later(").is_some_and(|i| i < own_queue));
        // A device that does not give pictures this way still gets XCTest's own.
        assert!(enqueue[own_queue..].contains("else { later(path, q, reply) }"));
        assert!(swift.contains("case \"/frame\":"));
    }

    #[test]
    fn a_cleared_app_asks_for_permissions_again() {
        use PermissionMode::{Deny, Grant, Keep};
        assert_eq!(privacy_verb(Keep, true), Some("reset"));
        assert_eq!(privacy_verb(Keep, false), None);
        assert_eq!((privacy_verb(Grant, true), privacy_verb(Deny, true)), (Some("grant"), Some("revoke")));
    }

    #[test]
    fn animations_are_fast_unless_the_flow_says_otherwise() {
        let own = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(simulator_args(&[own("a", "1")]), vec![own("a", "1"), own(ANIMATION_SPEED, "0.1")]);
        assert_eq!(simulator_args(&[own(ANIMATION_SPEED, "1")]), vec![own(ANIMATION_SPEED, "1")]);
    }

    #[test]
    fn bundle_ids_are_checked() {
        assert!(check_bundle("com.apple.Preferences").is_ok());
        assert!(check_bundle("com.example.my-app").is_ok());
        assert!(check_bundle("com.x; rm -rf /").is_err());
        assert!(check_bundle("").is_err());
    }

    /// Each helper kept ready takes about 115 MB: worth it only while the Mac has memory to spare.
    #[test]
    fn extra_helpers_only_while_memory_is_plenty() {
        assert!(memory_is_plenty("1\n"));
        assert!(!memory_is_plenty("2\n"), "warning");
        assert!(!memory_is_plenty("4\n"), "critical");
        assert!(!memory_is_plenty(""), "unknown");
    }
}
