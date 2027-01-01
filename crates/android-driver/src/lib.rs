//! Android [`Driver`] over adb.
//!
//! Screen reads and input go through the Orbit agent ([`agent`]): a small jar that runs under
//! `app_process` for as long as the driver lives. Nothing is installed. A read takes
//! milliseconds instead of the ~2 s of `uiautomator dump`. If the agent cannot start (very old
//! Android, a locked-down device) or stops answering twice in a row, the driver falls back to
//! `uiautomator dump` and `input` for the rest of its life. Set `ORBIT_ANDROID_AGENT=0` to
//! skip the agent. Apps are managed through `am`/`pm` either way.
//!
//! Every command goes through [`orbit_adb::Adb`], so each has a timeout and is killed when the
//! caller's future is dropped (Ctrl-C, UI Stop, step timeout).

pub mod agent;
pub mod app_log;
mod film;
pub mod perf;
mod text;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use orbit_adb::{Adb, AdbError, LONG, SHORT};
use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Hierarchy, Platform, Point};
use orbit_driver::{
    Driver, DriverError, FingerPhase, Frame, FrameFormat, Health, Key, LaunchOptions, PermissionMode, Result,
    SystemAlert, in_use,
};

pub use text::{escape_input_text, shell_quote};

/// How many times a failing `uiautomator dump` is retried. It fails transiently while the
/// screen animates ("could not get idle state") or while the accessibility bridge restarts.
const DUMP_ATTEMPTS: u32 = 3;

/// How long `launch` waits for the app's activity to come to the front. Later steps wait for
/// their elements anyway, so running out of time is not an error.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);

/// Preview frames are scaled to this width: sharp in the desktop window, a fraction of the bytes.
const PREVIEW_WIDTH: u32 = 720;

/// Environment variable: `0`, `off` or `false` turns the on-device agent off.
pub const AGENT_ENV: &str = "ORBIT_ANDROID_AGENT";

/// The agent of one driver (and its clones). Never shared between devices.
#[derive(Debug)]
struct AgentSlot {
    enabled: bool,
    state: tokio::sync::Mutex<AgentState>,
    /// The last screen read came from the agent (which does not wait for idle).
    active: AtomicBool,
    /// The connection for live pictures. Started by the first one, so only for a live screen.
    pictures: tokio::sync::Mutex<AgentState>,
    /// Live pictures come over that connection now.
    apart: AtomicBool,
    /// Held while one of the two starts: both may have to put the jar on the device.
    starting: tokio::sync::Mutex<()>,
}

#[derive(Debug)]
enum AgentState {
    Idle,
    Running(Box<agent::AgentConn>),
    /// Not used for the rest of this driver's life; the reason is shown by `agent_status`.
    Off(String),
}

/// One Android device or emulator, addressed by serial.
#[derive(Debug, Clone)]
pub struct AndroidDriver {
    adb: Adb,
    id: DeviceId,
    agent: Arc<AgentSlot>,
    /// The person's own rotation settings (`accelerometer_rotation`, `user_rotation`), kept
    /// while Orbit turns the screen and put back on close.
    rotation: Arc<tokio::sync::Mutex<Option<(String, String)>>>,
    /// Orbit set a pretend location, to be removed on close.
    location_set: Arc<AtomicBool>,
    /// The screen layer an app's frames were last read from.
    layer: Arc<tokio::sync::Mutex<Option<(String, String)>>>,
}

impl AndroidDriver {
    pub fn new(adb: Adb, serial: &str) -> Self {
        let enabled = !std::env::var(AGENT_ENV)
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        Self::with_agent(adb, serial, enabled)
    }

    /// Like [`AndroidDriver::new`], choosing whether to use the on-device agent.
    pub fn with_agent(adb: Adb, serial: &str, enabled: bool) -> Self {
        let state = if enabled { AgentState::Idle } else { AgentState::Off(format!("turned off ({AGENT_ENV}=0)")) };
        Self {
            adb,
            id: DeviceId::new(serial),
            agent: Arc::new(AgentSlot {
                enabled,
                state: tokio::sync::Mutex::new(state),
                active: AtomicBool::new(false),
                pictures: tokio::sync::Mutex::new(AgentState::Idle),
                apart: AtomicBool::new(false),
                starting: tokio::sync::Mutex::default(),
            }),
            rotation: Arc::default(),
            location_set: Arc::default(),
            layer: Arc::default(),
        }
    }

    /// Start the agent now (instead of on first use) and say how screen reads will be done.
    pub async fn agent_status(&self) -> String {
        match self.agent("agent", "PING", SHORT).await {
            Ok(Some(v)) => format!("{} (screen reads and input on the device)", String::from_utf8_lossy(&v)),
            _ => match &*self.agent.state.lock().await {
                AgentState::Off(why) => format!("not used, falling back to uiautomator: {why}"),
                _ => "not used, falling back to uiautomator".into(),
            },
        }
    }

    /// Run one agent request. `Ok(None)`: the agent is not available, use the adb path.
    ///
    /// A broken connection is restarted once; if that fails too, the agent is switched off for
    /// this driver. An `ERR` answer is a real failure on the device and is returned as one.
    /// Wait until an activity of `app` is resumed (in front), polling `dumpsys` (~40 ms a call).
    async fn wait_resumed(&self, app: &str, budget: Duration) {
        let started = std::time::Instant::now();
        let needle = format!(" {app}/");
        while started.elapsed() < budget {
            let cmd = "dumpsys activity activities | grep -m 2 -E 'topResumedActivity|mResumedActivity'";
            match self.sh("launch", cmd, SHORT).await {
                Ok(out) if out.contains(&needle) => return,
                Ok(_) => {}
                Err(_) => return,
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// The phone's small picture, or a full one when it gave none.
    async fn jpeg_or_screenshot(&self, b64: Option<Vec<u8>>) -> Result<Frame> {
        if let Some(b64) = b64
            && let Ok(bytes) = orbit_core::base64_decode(&String::from_utf8_lossy(&b64))
            && bytes.starts_with(&[0xff, 0xd8])
        {
            return Ok(Frame { bytes, format: FrameFormat::Jpeg });
        }
        Ok(Frame { bytes: self.screenshot().await?, format: FrameFormat::Png })
    }

    async fn start(&self, program: agent::Program) -> std::result::Result<agent::AgentConn, agent::AgentError> {
        let _one = self.agent.starting.lock().await;
        agent::AgentConn::start(&self.adb, self.serial(), program).await
    }

    /// A live picture that waits for no step. `None`: take it the way the agent does.
    async fn live_picture(&self, request: &str) -> Option<Vec<u8>> {
        if !self.agent.enabled {
            return None;
        }
        let mut state = self.agent.pictures.lock().await;
        for attempt in 0..2 {
            if matches!(*state, AgentState::Idle) {
                *state = match self.start(agent::Program::Pictures).await {
                    Ok(conn) => AgentState::Running(Box::new(conn)),
                    Err(e) => AgentState::Off(e.to_string()),
                };
            }
            let AgentState::Running(conn) = &mut *state else { break };
            match conn.request(request, SHORT).await {
                Ok(body) => {
                    self.agent.apart.store(true, Ordering::Relaxed);
                    return Some(body);
                }
                // The screen is off, for example: it may be on for the next one.
                Err(agent::AgentError::Remote(_)) => break,
                Err(e) => *state = if attempt == 0 { AgentState::Idle } else { AgentState::Off(e.to_string()) },
            }
        }
        self.agent.apart.store(false, Ordering::Relaxed);
        None
    }

    async fn agent(&self, op: &str, line: &str, timeout: Duration) -> Result<Option<Vec<u8>>> {
        if !self.agent.enabled {
            return Ok(None);
        }
        let mut state = self.agent.state.lock().await;
        for attempt in 0..2 {
            if matches!(*state, AgentState::Idle) {
                match self.start(agent::Program::Agent).await {
                    Ok(conn) => *state = AgentState::Running(Box::new(conn)),
                    Err(e) => {
                        *state = AgentState::Off(e.to_string());
                        self.agent.active.store(false, Ordering::Relaxed);
                        return Ok(None);
                    }
                }
            }
            let AgentState::Running(conn) = &mut *state else {
                return Ok(None);
            };
            match conn.request(line, timeout).await {
                Ok(body) => return Ok(Some(body)),
                Err(agent::AgentError::Remote(detail)) => {
                    return Err(DriverError::Command { device: self.id.clone(), op: op.to_string(), detail });
                }
                Err(e) => {
                    // Dropping the connection kills its adb process (and with it the agent).
                    *state = if attempt == 0 { AgentState::Idle } else { AgentState::Off(e.to_string()) };
                }
            }
        }
        self.agent.active.store(false, Ordering::Relaxed);
        // Unavailable now: the adb path will either work or report what is wrong (e.g. the
        // device was unplugged). An input event the agent may have sent just before it died
        // could be repeated by the fallback; that needs the agent to crash mid-request.
        Ok(None)
    }

    fn serial(&self) -> &str {
        self.id.as_str()
    }

    fn map(&self, op: &str, e: AdbError) -> DriverError {
        map_err(&self.id, op, e)
    }

    async fn sh(&self, op: &str, cmd: &str, timeout: Duration) -> Result<String> {
        self.adb.shell(self.serial(), cmd, timeout).await.map_err(|e| self.map(op, e))
    }

    async fn frames_of(&self, layer: &str) -> Option<orbit_driver::Frames> {
        let script = format!("dumpsys SurfaceFlinger --latency {}", shell_quote(layer));
        let out = self.sh("performance", &script, SHORT).await.ok()?;
        perf::latency(&out).map(|(refresh_ns, presents)| orbit_driver::Frames { refresh_ns, presents })
    }

    /// Recent frames of the layer `app` drew into at the last reading, with its name.
    async fn known_frames(&self, app: &str) -> Option<(String, orbit_driver::Frames)> {
        let (_, layer) = self.layer.lock().await.clone().filter(|(a, _)| a == app)?;
        let frames = self.frames_of(&layer).await?;
        Some((layer, frames))
    }

    /// Recent frames of `app`'s screen layer, with those `before` had, or why there are none.
    /// The layer is looked up again when it shows none.
    async fn frames(
        &self,
        app: &str,
        before: Option<(String, orbit_driver::Frames)>,
    ) -> std::result::Result<orbit_driver::Frames, &'static str> {
        if let Some((layer, now)) = self.known_frames(app).await {
            let first = before.filter(|(l, _)| *l == layer).map(|(_, f)| f.presents).unwrap_or_default();
            return Ok(orbit_driver::Frames { presents: perf::together(first, now.presents), ..now });
        }
        let none = "no screen layer of the app was found";
        let list = self.sh("performance", "dumpsys SurfaceFlinger --list", SHORT).await.map_err(|_| none)?;
        let layers = perf::layers(&list, app);
        if layers.is_empty() {
            return Err(none);
        }
        let mut best: Option<(String, orbit_driver::Frames)> = None;
        for name in layers.into_iter().take(4) {
            if let Some(f) = self.frames_of(&name).await
                && best.as_ref().is_none_or(|(_, b)| f.presents.len() > b.presents.len())
            {
                best = Some((name, f));
            }
        }
        let (name, frames) =
            best.ok_or("the device told of none; it tells of the newest only after more were drawn")?;
        *self.layer.lock().await = Some((app.to_string(), name));
        Ok(frames)
    }

    async fn ensure_installed(&self, app: &str) -> Result<()> {
        let out = self.sh("launch", &format!("pm path {} 2>/dev/null || true", shell_quote(app)), SHORT).await?;
        if out.trim().is_empty() {
            return Err(DriverError::AppNotInstalled { device: self.id.clone(), app: app.to_string() });
        }
        Ok(())
    }

    /// Back to "never asked": revoked, and the "the person decided" flags gone.
    async fn reset_permissions(&self, app: &str) {
        let Ok(dump) = self.sh("permissions", &format!("dumpsys package {}", shell_quote(app)), LONG).await else {
            return;
        };
        let script: Vec<String> = runtime_permissions(&dump)
            .iter()
            .map(|p| {
                let (a, p) = (shell_quote(app), shell_quote(p));
                format!(
                    "pm revoke {a} {p} 2>/dev/null; pm clear-permission-flags {a} {p} user-set user-fixed 2>/dev/null"
                )
            })
            .collect();
        if !script.is_empty() {
            let _ = self.sh("permissions", &format!("{}; true", script.join("; ")), LONG).await;
        }
    }

    async fn set_permissions(&self, app: &str, mode: PermissionMode) -> Result<()> {
        let verb = match mode {
            PermissionMode::Keep => return Ok(()),
            PermissionMode::Grant => "grant",
            PermissionMode::Deny => "revoke",
        };
        let dump = self.sh("permissions", &format!("dumpsys package {}", shell_quote(app)), LONG).await?;
        let perms = runtime_permissions(&dump);
        if perms.is_empty() {
            return Ok(());
        }
        // One round trip for all permissions; individual failures (non-runtime permissions)
        // are expected and ignored.
        // Some phones (OPPO, realme, OnePlus, Xiaomi) refuse grants over USB until a developer
        // option is turned on: say so instead of reporting a launch that granted nothing.
        let script: Vec<String> = perms
            .iter()
            .map(|p| {
                format!(
                    "pm {verb} {} {} 2>&1 | grep -q GRANT_RUNTIME_PERMISSIONS && echo BLOCKED",
                    shell_quote(app),
                    shell_quote(p)
                )
            })
            .collect();
        let out = self.sh("permissions", &format!("{}; true", script.join("; ")), LONG).await?;
        if blocked(&out) {
            return Err(DriverError::Unsupported { op: "launch permissions".into(), detail: BLOCKED_HINT.into() });
        }
        Ok(())
    }
}

/// What to do when the phone refuses to grant permissions over USB.
const BLOCKED_HINT: &str = "this phone does not let USB grant permissions. In Settings › Developer options, turn on \"Disable permission monitoring\" (OPPO, realme, OnePlus) or \"USB debugging (Security settings)\" (Xiaomi), then run again; or use `permissions: keep` and tap \"Allow\" in the flow";

/// Whether a grant script's output says the phone refused.
fn blocked(out: &str) -> bool {
    out.lines().any(|l| l.trim() == "BLOCKED")
}

/// Map adb failures to driver errors.
pub fn map_err(id: &DeviceId, op: &str, e: AdbError) -> DriverError {
    match e {
        AdbError::Timeout { after, .. } => DriverError::Timeout { device: id.clone(), op: op.to_string(), after },
        AdbError::Unauthorized { .. } => DriverError::Unauthorized { device: id.clone() },
        // The Disconnected message already says how to recover; keep the detail to the cause.
        AdbError::Offline { .. } => DriverError::Disconnected { device: id.clone(), detail: "it went offline".into() },
        AdbError::DeviceNotFound { .. } => {
            DriverError::Disconnected { device: id.clone(), detail: "adb no longer lists it".into() }
        }
        e @ AdbError::ServerUnavailable { .. } => {
            DriverError::Disconnected { device: id.clone(), detail: e.to_string() }
        }
        e @ AdbError::NotFound { .. } => DriverError::ToolMissing { tool: "adb".into(), hint: e.to_string() },
        e => DriverError::Command { device: id.clone(), op: op.to_string(), detail: e.to_string() },
    }
}

/// Validate a package name before it goes into a shell command.
fn check_package(app: &str) -> Result<()> {
    let ok =
        !app.is_empty() && app.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') && app.contains('.');
    if ok {
        Ok(())
    } else {
        Err(DriverError::InvalidInput(format!("{app:?} is not a valid Android package name (e.g. com.example.app)")))
    }
}

fn keycode(key: Key) -> &'static str {
    match key {
        Key::Back => "KEYCODE_BACK",
        Key::Home => "KEYCODE_HOME",
        Key::Enter => "KEYCODE_ENTER",
        Key::Tab => "KEYCODE_TAB",
        Key::Delete => "KEYCODE_DEL",
        Key::Space => "KEYCODE_SPACE",
        Key::Escape => "KEYCODE_ESCAPE",
        Key::Menu => "KEYCODE_MENU",
        Key::AppSwitch => "KEYCODE_APP_SWITCH",
        Key::Search => "KEYCODE_SEARCH",
        Key::Up => "KEYCODE_DPAD_UP",
        Key::Down => "KEYCODE_DPAD_DOWN",
        Key::Left => "KEYCODE_DPAD_LEFT",
        Key::Right => "KEYCODE_DPAD_RIGHT",
        Key::VolumeUp => "KEYCODE_VOLUME_UP",
        Key::VolumeDown => "KEYCODE_VOLUME_DOWN",
        Key::Power => "KEYCODE_POWER",
    }
}

/// Android `KeyEvent.KEYCODE_*` values (checked against the SDK's KeyEvent.java, 2026-12-11).
fn keycode_number(key: Key) -> u32 {
    match key {
        Key::Back => 4,
        Key::Home => 3,
        Key::Enter => 66,
        Key::Tab => 61,
        Key::Delete => KEYCODE_DEL,
        Key::Space => 62,
        Key::Escape => 111,
        Key::Menu => 82,
        Key::AppSwitch => 187,
        Key::Search => 84,
        Key::Up => 19,
        Key::Down => 20,
        Key::Left => 21,
        Key::Right => 22,
        Key::VolumeUp => 24,
        Key::VolumeDown => 25,
        Key::Power => 26,
    }
}

const KEYCODE_DEL: u32 = 67;

/// Runtime permissions an app requests, from `dumpsys package`.
pub fn runtime_permissions(dumpsys: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_requested = false;
    for line in dumpsys.lines() {
        let t = line.trim();
        if t.starts_with("requested permissions:") {
            in_requested = true;
            continue;
        }
        if in_requested {
            if t.is_empty() || t.ends_with(':') {
                in_requested = false;
                continue;
            }
            let name = t.split([':', ',']).next().unwrap_or("").trim();
            if name.contains(".permission.") && !out.iter().any(|p: &String| p == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// Whether the soft keyboard is shown, from `dumpsys input_method`.
/// Prints the keyboard's screen area and the input method's own flags.
const KEYBOARD_PROBE: &str = "dumpsys window | grep -m1 -E 'InsetsSource.*type=ime'; dumpsys input_method | grep -E 'InputShown|InputViewShown'; true";

pub fn parse_keyboard_shown(dumpsys: &str) -> bool {
    // The keyboard's screen area (`dumpsys window`) wins: with a hardware keyboard attached
    // (an emulator typing from the Mac's keys) every flag says shown, but the area is zero
    // pixels tall and nothing is on screen; Back would then leave the app (verified on
    // Android 17, 2026-12-11).
    if let Some(tall) = ime_inset_height(dumpsys) {
        return tall > 0;
    }
    // `mInputShown` is the authoritative flag. `mIsInputViewShown` stays true while the IME view
    // merely exists (verified on Android 17: `mInputShown=false` with `mIsInputViewShown=true`).
    let value =
        |key: &str| dumpsys.split_whitespace().find_map(|tok| tok.strip_prefix(key)).map(|v| v.starts_with("true"));
    value("mInputShown=").or_else(|| value("isInputViewShown=")).unwrap_or(false)
}

/// Height in pixels of the keyboard's area from an `InsetsSource … type=ime frame=[l,t][r,b]
/// … visible=…` line; 0 when it is not visible. None when there is no such line.
fn ime_inset_height(dumpsys: &str) -> Option<i64> {
    let line = dumpsys.lines().find(|l| l.contains("InsetsSource") && l.contains("type=ime"))?;
    let frame = line.split_whitespace().find_map(|t| t.strip_prefix("frame="))?;
    let nums: Vec<i64> = frame
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse().ok())
        .collect();
    let [_, top, _, bottom] = nums[..] else { return None };
    let visible = !line.contains("visible=false");
    Some(if visible { (bottom - top).max(0) } else { 0 })
}

/// Screen-on and lock state from `dumpsys power` + `dumpsys window` output.
pub fn parse_screen_state(power: &str, window: &str) -> (Option<bool>, Option<bool>) {
    // `mWakefulness` is printed as a word (`Awake`) and, on Android 17, also as a number
    // (`1` = awake).
    let screen_on = power.lines().find_map(|l| {
        let t = l.trim();
        t.strip_prefix("mWakefulness=")
            .map(|v| matches!(v.trim(), "Awake" | "1"))
            .or_else(|| t.strip_prefix("Display Power: state=").map(|v| v.trim() == "ON"))
    });
    // Locked if any keyguard flag is true; unknown if none is printed.
    let mut locked = None;
    for tok in window.split_whitespace() {
        for k in ["isKeyguardShowing=", "mDreamingLockscreen=", "mShowingLockscreen="] {
            if let Some(v) = tok.strip_prefix(k) {
                locked = Some(locked.unwrap_or(false) || v.starts_with("true"));
            }
        }
    }
    (screen_on, locked)
}

#[async_trait]
impl Driver for AndroidDriver {
    fn id(&self) -> &DeviceId {
        &self.id
    }

    fn in_use_folder(&self) -> Option<std::path::PathBuf> {
        Some(in_use::folder())
    }

    fn platform(&self) -> Platform {
        Platform::Android
    }

    async fn device_info(&self) -> Result<DeviceInfo> {
        let details = self.adb.details(self.serial()).await.map_err(|e| self.map("device_info", e))?;
        let mut info = DeviceInfo::bare(self.id.clone(), Platform::Android, DeviceStatus::Online);
        info.name = details.display_name().unwrap_or_else(|| self.id.to_string());
        info.model = details.model.clone().unwrap_or_default();
        info.os_version = details.os_version.clone().unwrap_or_default();
        info.is_emulator = self.serial().starts_with("emulator-") || info.model.starts_with("sdk_");
        if info.is_emulator {
            info.tags.push("emulator".into());
        }
        Ok(info)
    }

    async fn health(&self) -> Result<Health> {
        let sep = "---ORBIT-HEALTH---";
        let script = format!(
            "echo ok; echo {sep}; dumpsys battery | grep -m1 ' level:'; echo {sep}; dumpsys power | grep -E 'mWakefulness=|Display Power: state='; echo {sep}; dumpsys window | grep -E 'isKeyguardShowing=|mDreamingLockscreen='"
        );
        let out = self.sh("health", &script, SHORT).await?;
        let parts: Vec<&str> = out.split(sep).collect();
        let responsive = parts.first().is_some_and(|p| p.trim() == "ok");
        let battery = parts.get(1).and_then(|p| orbit_adb::parse::parse_battery_level(p));
        let (screen_on, locked) =
            parse_screen_state(parts.get(2).copied().unwrap_or(""), parts.get(3).copied().unwrap_or(""));
        let mut warnings = Vec::new();
        if battery.is_some_and(|b| b < 15) {
            warnings.push(format!("battery is low ({}%)", battery.unwrap_or(0)));
        }
        if screen_on == Some(false) {
            warnings.push("screen is off; Orbit will wake it before running".into());
        }
        if locked == Some(true) {
            warnings.push("screen is locked: unlock the device (Orbit cannot enter PINs)".into());
        }
        Ok(Health { responsive, battery_percent: battery, screen_on, locked, warnings })
    }

    async fn hierarchy(&self) -> Result<Hierarchy> {
        if let Some(xml) = self.agent("hierarchy", "DUMP", LONG).await? {
            let parsed = orbit_core::uix::parse(&String::from_utf8_lossy(&xml), None);
            self.agent.active.store(true, Ordering::Relaxed);
            return parsed.map_err(|e| DriverError::Command {
                device: self.id.clone(),
                op: "hierarchy".into(),
                detail: e.to_string(),
            });
        }
        let mut last = String::new();
        for attempt in 0..DUMP_ATTEMPTS {
            // `/dev/tty` makes uiautomator print the XML to stdout: one round trip, no temp file.
            let out = self
                .adb
                .exec_out(self.serial(), "uiautomator dump --compressed /dev/tty", LONG)
                .await
                .map_err(|e| self.map("hierarchy", e))?;
            let text = String::from_utf8_lossy(&out);
            if text.contains("<hierarchy") {
                return orbit_core::uix::parse(&text, None).map_err(|e| DriverError::Command {
                    device: self.id.clone(),
                    op: "hierarchy".into(),
                    detail: e.to_string(),
                });
            }
            last = text.trim().to_string();
            // Deterministic for this screen and already took ~10 s on the device: do not retry.
            if last.contains("could not get idle state") {
                return Err(DriverError::ScreenNotIdle { device: self.id.clone(), detail: last });
            }
            tokio::time::sleep(Duration::from_millis(150 * u64::from(attempt + 1))).await;
        }
        Err(DriverError::Command {
            device: self.id.clone(),
            op: "hierarchy".into(),
            detail: if last.is_empty() {
                // Android allows one UI-automation client: usually another Orbit window or
                // run, Appium or Maestro is connected to this device.
                format!(
                    "uiautomator dump failed {DUMP_ATTEMPTS} times with no output: another tool (another Orbit window or run, Appium, Maestro) is probably using this device; close it and retry"
                )
            } else {
                format!("uiautomator dump failed {DUMP_ATTEMPTS} times: {last}")
            },
        })
    }

    fn hierarchy_is_settled(&self) -> bool {
        // uiautomator waits for the screen to go idle before it answers; the agent does not, so
        // the runner then checks for itself that two reads agree.
        !self.agent.active.load(Ordering::Relaxed)
    }

    async fn tap(&self, at: Point) -> Result<()> {
        if self.agent("tap", &format!("TAP {} {}", at.x, at.y), SHORT).await?.is_some() {
            return Ok(());
        }
        self.sh("tap", &format!("input tap {} {}", at.x, at.y), SHORT).await.map(|_| ())
    }

    async fn long_press(&self, at: Point, hold: Duration) -> Result<()> {
        let ms = hold.as_millis();
        let line = format!("SWIPE {x} {y} {x} {y} {ms}", x = at.x, y = at.y);
        if self.agent("long_press", &line, SHORT + hold).await?.is_some() {
            return Ok(());
        }
        self.sh("long_press", &format!("input swipe {x} {y} {x} {y} {ms}", x = at.x, y = at.y), SHORT + hold)
            .await
            .map(|_| ())
    }

    async fn double_tap(&self, at: Point) -> Result<()> {
        let line = format!("TAP {} {}", at.x, at.y);
        if self.agent("double_tap", &line, SHORT).await?.is_some() {
            self.agent("double_tap", &line, SHORT).await?;
            return Ok(());
        }
        // Two taps in one shell call, so the gap between them stays short enough to register.
        self.sh("double_tap", &format!("input tap {x} {y}; input tap {x} {y}", x = at.x, y = at.y), SHORT)
            .await
            .map(|_| ())
    }

    async fn swipe(&self, from: Point, to: Point, duration: Duration) -> Result<()> {
        let ms = duration.as_millis().max(1);
        let line = format!("SWIPE {} {} {} {} {ms}", from.x, from.y, to.x, to.y);
        if self.agent("swipe", &line, SHORT + duration).await?.is_some() {
            return Ok(());
        }
        self.sh("swipe", &format!("input swipe {} {} {} {} {ms}", from.x, from.y, to.x, to.y), SHORT + duration)
            .await
            .map(|_| ())
    }

    fn has_finger(&self) -> bool {
        self.agent.active.load(Ordering::Relaxed)
    }

    async fn finger(&self, phase: FingerPhase, x: f32, y: f32) -> Result<()> {
        let what = match phase {
            FingerPhase::Down => "DOWN",
            FingerPhase::Move => "MOVE",
            FingerPhase::Up => "UP",
        };
        match self.agent("live touch", &format!("FINGER {what} {x:.5} {y:.5}"), SHORT).await? {
            Some(_) => Ok(()),
            None => Err(DriverError::Unsupported {
                op: "live touch".into(),
                detail: "Orbit's helper on the device stopped; scroll again".into(),
            }),
        }
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        // Key events for what a keyboard can type; any other text (other scripts, emoji) is
        // appended to the focused field.
        let budget = SHORT + Duration::from_millis(20 * text.chars().count() as u64);
        if self.agent("type_text", &format!("TYPE {}", agent::base64(text.as_bytes())), budget).await?.is_some() {
            return Ok(());
        }
        if !text.is_ascii() {
            return Err(DriverError::InvalidInput(format!(
                "cannot type {text:?}: Android's `input text` only supports ASCII, and the Orbit agent is not running on this device (see `orbit doctor`)"
            )));
        }
        // Long strings are sent in chunks; very long `input text` arguments are dropped by some
        // devices.
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(80) {
            let s: String = chunk.iter().collect();
            self.sh("type_text", &format!("input text {}", escape_input_text(&s)), SHORT).await?;
        }
        Ok(())
    }

    async fn key(&self, key: Key) -> Result<()> {
        if self.agent("key", &format!("KEY {}", keycode_number(key)), SHORT).await?.is_some() {
            return Ok(());
        }
        self.sh("key", &format!("input keyevent {}", keycode(key)), SHORT).await.map(|_| ())
    }

    async fn erase(&self, count: u32) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        if self.agent("erase", &format!("ERASE {}", count.min(500)), LONG).await?.is_some() {
            return Ok(());
        }
        // `input keyevent` accepts many keycodes in one call: one round trip.
        let keys = vec!["KEYCODE_DEL"; count.min(500) as usize].join(" ");
        self.sh("erase", &format!("input keyevent KEYCODE_MOVE_END {keys}"), LONG).await.map(|_| ())
    }

    async fn keyboard_visible(&self) -> Result<bool> {
        // Not the agent's window list: with a hardware keyboard the keyboard's window is
        // "visible" but draws nothing. The keyboard's screen area tells (see
        // `parse_keyboard_shown`).
        let out = self.sh("keyboard_visible", KEYBOARD_PROBE, SHORT).await;
        match out {
            Ok(s) => Ok(parse_keyboard_shown(&s)),
            // grep exits 1 when nothing matched: no keyboard.
            Err(DriverError::Command { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn hide_keyboard(&self) -> Result<()> {
        // Back closes the keyboard, but with no keyboard it leaves the app. Ask the input
        // method service itself (authoritative) right before pressing it.
        let shown = match self.sh("hide_keyboard", KEYBOARD_PROBE, SHORT).await {
            Ok(s) => parse_keyboard_shown(&s),
            Err(DriverError::Command { .. }) => false,
            Err(e) => return Err(e),
        };
        if shown {
            self.key(Key::Back).await?;
        }
        Ok(())
    }

    async fn rotate(&self) -> Result<()> {
        let out = self.sh("rotate", ROTATION_PROBE, SHORT).await?;
        let now = parse_rotation(&out).ok_or_else(|| DriverError::Unsupported {
            op: "rotate".into(),
            detail: "this device does not say how its screen is turned; turn it by hand".into(),
        })?;
        let mut kept = self.rotation.lock().await;
        self.sh("rotate", &set_rotation("0", if now.turned { "0" } else { "1" }), SHORT).await?;
        kept.get_or_insert((now.auto, now.user));
        Ok(())
    }

    async fn screenshot(&self) -> Result<Vec<u8>> {
        self.adb.screenshot(self.serial()).await.map_err(|e| self.map("screenshot", e))
    }

    async fn film(&self) -> Result<Box<dyn orbit_driver::Film>> {
        Ok(Box::new(film::start(&self.adb, &self.id).await?))
    }

    async fn preview_frame(&self) -> Result<Frame> {
        // A mirrored screen (about 30 a second, apart from steps), else the agent's JPEG (≈60 ms),
        // else `screencap` + PNG over adb (≈400–600 ms).
        let request = format!("FRAME {PREVIEW_WIDTH} 70");
        let b64 = match self.live_picture(&request).await {
            Some(b64) => Some(b64),
            None => self.agent("preview_frame", &request, SHORT).await.ok().flatten(),
        };
        self.jpeg_or_screenshot(b64).await
    }

    fn pictures_apart(&self) -> bool {
        self.agent.apart.load(Ordering::Relaxed)
    }

    async fn picture(&self) -> Result<Frame> {
        // For the record of a run: taken now, not prepared a moment ago.
        let b64 = self.agent("picture", &format!("FRAME {PREVIEW_WIDTH} 70"), SHORT).await.ok().flatten();
        self.jpeg_or_screenshot(b64).await
    }

    async fn app_version(&self, app: &str) -> Result<Option<String>> {
        check_package(app)?;
        let cmd = format!("dumpsys package {} | grep -m 1 versionName=", shell_quote(app));
        // `grep` finds nothing for an app that is not installed.
        Ok(self.sh("app version", &cmd, SHORT).await.ok().and_then(|out| parse_version(&out)))
    }

    async fn launch_app(&self, app: &str, options: &LaunchOptions) -> Result<()> {
        check_package(app)?;
        self.ensure_installed(app).await?;
        let q = shell_quote(app);
        let mut prep = Vec::new();
        if options.stop_first {
            prep.push(format!("am force-stop {q}"));
        }
        if options.clear_state {
            prep.push(format!("pm clear {q} >/dev/null"));
        }
        prep.push(format!("cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {q} | tail -n 1"));
        let activity = self.sh("launch", &prep.join("; "), LONG).await?;
        let activity = activity.lines().last().unwrap_or("").trim().to_string();
        // `pm clear` keeps the permissions the person gave: a fresh start should ask again, like
        // a new install. Best effort: phones that refuse USB grants refuse this too.
        if options.clear_state && options.permissions == PermissionMode::Keep {
            self.reset_permissions(app).await;
        }
        self.set_permissions(app, options.permissions).await?;
        let mut cmd = if activity.contains('/') {
            // Start it the way the launcher does. For a fresh start, also clear the task:
            // force-stop does not remove activities of *other* packages that live in the app's
            // task (Settings search is `settings.intelligence`), and they would come back on top.
            // 0x10008000 = FLAG_ACTIVITY_NEW_TASK | FLAG_ACTIVITY_CLEAR_TASK.
            let flags = if options.stop_first { " -f 0x10008000" } else { "" };
            // No `-W`: it waits for the app to report "fully drawn", which some apps (Flutter
            // among them) never do, so every launch sat out its 12 s timeout. We wait for the
            // activity to be in front instead (below).
            format!(
                "am start -a android.intent.action.MAIN -c android.intent.category.LAUNCHER{flags} -n {}",
                shell_quote(&activity)
            )
        } else {
            // Fallback when resolve-activity is unavailable (very old Android).
            format!("monkey -p {q} -c android.intent.category.LAUNCHER 1")
        };
        for (k, v) in &options.args {
            if activity.contains('/') {
                cmd.push_str(&format!(" --es {} {}", shell_quote(k), shell_quote(v)));
            }
        }
        let out = self.sh("launch", &cmd, LONG).await?;
        if out.contains("Error") || out.contains("monkey aborted") {
            return Err(DriverError::Command {
                device: self.id.clone(),
                op: "launch".into(),
                detail: out
                    .lines()
                    .filter(|l| l.contains("Error") || l.contains("aborted"))
                    .collect::<Vec<_>>()
                    .join("; "),
            });
        }
        self.wait_resumed(app, LAUNCH_WAIT).await;
        Ok(())
    }

    async fn stop_app(&self, app: &str) -> Result<()> {
        check_package(app)?;
        self.sh("stop_app", &format!("am force-stop {}", shell_quote(app)), SHORT).await.map(|_| ())
    }

    async fn clear_data(&self, app: &str) -> Result<()> {
        check_package(app)?;
        self.sh("clear_data", &format!("pm clear {}", shell_quote(app)), LONG).await.map(|_| ())
    }

    fn detect_alert(&self, hierarchy: &Hierarchy) -> Option<SystemAlert> {
        orbit_driver::detect_android_alert(hierarchy)
    }

    async fn finish_window_animations(&self) -> Result<bool> {
        if !matches!(self.agent("wait for windows", "STILL", SHORT).await, Ok(Some(_))) {
            // An older Android cannot say: a dialog slides in for just under half a second.
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        Ok(true)
    }

    async fn open_link(&self, url: &str) -> Result<()> {
        if url.trim().is_empty() {
            return Err(DriverError::InvalidInput(
                "open_link needs a link, like https://example.com or myapp://home".into(),
            ));
        }
        let out = self
            .sh("open_link", &format!("am start -a android.intent.action.VIEW -d {}", shell_quote(url)), LONG)
            .await?;
        if out.contains("Error") {
            return Err(DriverError::Command {
                device: self.id.clone(),
                op: "open_link".into(),
                detail: format!(
                    "no app opens {url}: {}. Check the link, and that the app that handles it is installed",
                    out.lines().filter(|l| l.contains("Error")).collect::<Vec<_>>().join("; ")
                ),
            });
        }
        Ok(())
    }

    async fn set_location(&self, at: Option<(f64, f64)>) -> Result<()> {
        let Some((lat, lon)) = at else {
            if self.location_set.swap(false, Ordering::SeqCst) {
                self.sh(
                    "set_location",
                    "cmd location providers remove-test-provider gps; appops set com.android.shell android:mock_location default",
                    SHORT,
                )
                .await?;
            }
            return Ok(());
        };
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(DriverError::InvalidInput(format!(
                "location {lat}, {lon} is not on Earth: latitude goes from -90 to 90, longitude from -180 to 180"
            )));
        }
        // The shell pretends to be a location app: Android 12 and later.
        let script = format!(
            "appops set com.android.shell android:mock_location allow && \
             cmd location providers add-test-provider gps 2>/dev/null; \
             cmd location providers set-test-provider-enabled gps true && \
             cmd location providers set-test-provider-location gps --location {lat},{lon} && echo ORBIT_OK"
        );
        let out = self.sh("set_location", &script, SHORT).await?;
        if out.contains("ORBIT_OK") {
            self.location_set.store(true, Ordering::SeqCst);
            return Ok(());
        }
        Err(DriverError::Unsupported {
            op: "set_location".into(),
            detail: format!(
                "this Android cannot pretend a location from the shell ({}). It needs Android 12 or later",
                out.lines().last().unwrap_or("no answer").trim()
            ),
        })
    }

    async fn set_appearance(&self, dark: bool) -> Result<()> {
        let want = if dark { "yes" } else { "no" };
        let out = self.sh("appearance", &format!("cmd uimode night {want}"), SHORT).await?;
        if out.contains(&format!("Night mode: {want}")) {
            return Ok(());
        }
        Err(DriverError::Unsupported {
            op: "appearance".into(),
            detail: format!("this Android has no dark mode to switch ({}). It came with Android 10", out.trim()),
        })
    }

    async fn install_app(&self, file: &Path) -> Result<()> {
        if file.extension().is_none_or(|e| !e.eq_ignore_ascii_case("apk")) {
            return Err(DriverError::InvalidInput(format!(
                "{} is not an Android app: install takes an .apk file",
                file.display()
            )));
        }
        if !file.is_file() {
            return Err(DriverError::InvalidInput(format!("{} does not exist: check the path", file.display())));
        }
        self.adb.install(self.serial(), file).await.map_err(|e| self.map("install", e))
    }

    async fn uninstall_app(&self, app: &str) -> Result<()> {
        check_package(app)?;
        let out =
            self.adb.run(&["-s", self.serial(), "uninstall", app], LONG).await.map_err(|e| self.map("uninstall", e))?;
        if out.contains("Success") {
            return Ok(());
        }
        Err(DriverError::AppNotInstalled { device: self.id.clone(), app: app.into() })
    }

    async fn app_stats(&self, app: &str) -> Result<orbit_driver::AppStats> {
        check_package(app)?;
        let q = shell_quote(app);
        // One round trip for everything but frames. Sections are split by a marker line. An app
        // may run in several processes: all of its user id, or `app` and `app:name` when it
        // shares that id with other apps. Not running, only its bytes are read: they count on
        // over a start. `--local`: without it the app itself is asked, and cleans up its memory
        // (a garbage collection) every time.
        let script = format!(
            "app={q}; pid=$(pidof $app | cut -d' ' -f1); \
             if [ -n \"$pid\" ]; then uid=$(stat -c %u /proc/$pid); else echo ORBIT_NOPID; \
             uid=$(cmd package list packages -U --user $(am get-current-user) $app 2>/dev/null | sed -n \"s/^package:$app uid:\\([0-9]*\\).*/\\1/p\"); fi; \
             if [ -z \"$uid\" ]; then exit 0; fi; \
             all=$(cmd package list packages --user $((uid / 100000)) --uid $uid 2>/dev/null); \
             own=; if [ $((uid % 100000)) -ge 10000 ] && [ \"$(echo \"$all\" | grep -c '^package:')\" = 1 ]; then own=$uid; fi; \
             ids=; if [ -n \"$pid\" ]; then \
             ids=$(ps -A -o PID=,UID=,NAME= | while read p u n; do case \"$u $n\" in \"$own \"*|*\" $app\"|*\" $app:\"*) echo $p;; esac; done); fi; \
             for p in $ids; do cat /proc/$p/stat 2>/dev/null; done; echo ORBIT_SPLIT; cat /proc/uptime 2>/dev/null; echo ORBIT_SPLIT; \
             total() {{ dumpsys meminfo \"$@\" </dev/null | grep -m2 -E 'TOTAL PSS:|^ *TOTAL '; }}; \
             for p in $ids; do echo ORBIT_PROC; total --local $p || total $p; done; \
             echo ORBIT_SPLIT; getconf CLK_TCK 2>/dev/null || echo 100; echo ORBIT_SPLIT; \
             echo $uid; echo ORBIT_SPLIT; echo \"$all\"; echo ORBIT_SPLIT; \
             dumpsys netstats | grep -A100000 'mAppUidStatsMap:$' | grep -m3 -E 'mAppUidStatsMap:$|uid rxBytes|^ *'$uid' '; echo ORBIT_SPLIT; \
             grep ' '$uid' ' /proc/net/xt_qtaguid/stats 2>/dev/null; echo ORBIT_SPLIT; \
             head -n1 /proc/net/tcp >/dev/null 2>&1 || echo ORBIT_CLOSED; \
             cat /proc/net/tcp /proc/net/tcp6 /proc/net/udp /proc/net/udp6 2>/dev/null | grep ' '$uid' '; true"
        );
        // Frames before and after the rest, so that few are lost while it is read.
        let (out, before) = tokio::join!(self.sh("performance", &script, LONG), self.known_frames(app));
        let out = out?;
        let mut stats = match perf::reading(&out, app) {
            perf::Reading::Running(stats) => stats,
            perf::Reading::NotRunning(net) => {
                return Err(DriverError::AppNotRunning { device: self.id.clone(), app: app.into(), net });
            }
        };
        match self.frames(app, before).await {
            Ok(frames) => stats.frames = Some(frames),
            Err(why) => stats.missing.push(format!("frames: {why}")),
        }
        Ok(stats)
    }

    async fn app_log(&self, app: &str) -> Result<Box<dyn orbit_driver::AppLog>> {
        check_package(app)?;
        Ok(Box::new(app_log::AndroidLog::open(self.adb.clone(), &self.id, app).await?))
    }

    async fn close(&self) -> Result<()> {
        let mut state = self.agent.state.lock().await;
        if let AgentState::Running(conn) = std::mem::replace(&mut *state, AgentState::Idle) {
            conn.quit().await;
        }
        drop(state);
        let mut pictures = self.agent.pictures.lock().await;
        if let AgentState::Running(conn) = std::mem::replace(&mut *pictures, AgentState::Idle) {
            conn.quit().await;
        }
        drop(pictures);
        if let Some((auto, user)) = self.rotation.lock().await.take() {
            self.sh("rotate", &set_rotation(&auto, &user), SHORT).await?;
        }
        self.set_location(None).await?;
        Ok(())
    }
}

/// The rotation settings, then the screen's natural and current size.
const ROTATION_PROBE: &str = "settings get system accelerometer_rotation; settings get system user_rotation; \
     dumpsys window displays | grep -m1 'init='";

#[derive(Debug, PartialEq, Eq)]
struct Rotation {
    /// `1` when the screen follows the way the device is held.
    auto: String,
    user: String,
    /// Not in the direction the device was made for.
    turned: bool,
}

/// `1.2.3` from `    versionName=1.2.3`.
fn parse_version(out: &str) -> Option<String> {
    let v = out.trim().strip_prefix("versionName=")?.trim();
    (!v.is_empty() && v != "null").then(|| v.to_string())
}

/// Reads the answer to [`ROTATION_PROBE`], e.g. `1`, `0`, `init=1080x2424 420dpi cur=2424x1080 …`.
fn parse_rotation(out: &str) -> Option<Rotation> {
    let mut lines = out.lines().map(str::trim);
    // A setting never changed reads `null`.
    let digit = |s: &str, default: &str| match s {
        "0" | "1" | "2" | "3" => s.to_string(),
        _ => default.to_string(),
    };
    let auto = digit(lines.next()?, "1");
    let user = digit(lines.next()?, "0");
    let sizes = lines.find(|l| l.contains("init="))?;
    let upright = |key: &str| {
        let (w, h) = sizes.split_whitespace().find_map(|f| f.strip_prefix(key))?.split_once('x')?;
        Some(h.parse::<u32>().ok()? >= w.parse::<u32>().ok()?)
    };
    Some(Rotation { auto, user, turned: upright("init=")? != upright("cur=")? })
}

/// The shell command for both rotation settings.
fn set_rotation(auto: &str, user: &str) -> String {
    format!("settings put system accelerometer_rotation {auto}; settings put system user_rotation {user}")
}

/// Discover Android devices with their details. Details are fetched concurrently.
pub async fn list_devices(adb: &Adb) -> std::result::Result<Vec<DeviceInfo>, AdbError> {
    // Start the server without pipes first (see `Adb::start_server`); a failure shows up below.
    let _ = adb.start_server().await;
    let lines = adb.devices().await?;
    let mut tasks = Vec::new();
    for line in lines {
        let adb = adb.clone();
        tasks.push(tokio::spawn(async move {
            let id = DeviceId::new(&line.serial);
            let mut info = DeviceInfo::bare(id, Platform::Android, line.status.clone());
            if let Some(model) = &line.model {
                info.name.clone_from(model);
                info.model.clone_from(model);
            }
            info.is_emulator = line.serial.starts_with("emulator-");
            if line.status.is_online()
                && let Ok(d) = AndroidDriver::new(adb, &line.serial).device_info().await
            {
                info = DeviceInfo { status: line.status, ..d };
            }
            info
        }));
    }
    let mut out = Vec::new();
    for t in tasks {
        if let Ok(info) = t.await {
            out.push(info);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pretend `adb`: the agent needs 3 s for every answer, the pictures come at once.
    #[cfg(unix)]
    fn pretend_adb(dir: &std::path::Path, pictures: &str) -> Adb {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("adb");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n\
             *agent.Pictures*) {pictures};;\n\
             *agent.Agent*) echo 'READY 1'; while read -r l; do sleep 3; printf 'OK 4\\n/9j/'; done;;\n\
             *'test -f'*) echo present;;\nesac\n"
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Adb::at(path)
    }

    /// The live screen stood still while a step used the phone: both shared one connection.
    #[cfg(unix)]
    #[tokio::test]
    async fn live_pictures_do_not_wait_for_steps() {
        let dir = tempfile::tempdir().unwrap();
        let adb = pretend_adb(dir.path(), "echo 'READY 1'; while read -r l; do printf 'OK 4\\n/9j/'; done");
        let d = AndroidDriver::with_agent(adb, "pretend", true);
        let step = tokio::spawn({
            let d = d.clone();
            async move { d.agent("step", "TAP 1 1", LONG).await }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let started = std::time::Instant::now();
        let frame = d.preview_frame().await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(frame.bytes, [0xff, 0xd8, 0xff]);
        assert!(d.pictures_apart());
        step.await.unwrap().unwrap();
    }

    /// A phone that does not allow mirroring still shows its screen, the slower way.
    #[cfg(unix)]
    #[tokio::test]
    async fn without_mirroring_the_agent_takes_the_live_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let d = AndroidDriver::with_agent(pretend_adb(dir.path(), "echo 'FAILED no mirror'"), "pretend", true);
        assert_eq!(d.preview_frame().await.unwrap().bytes, [0xff, 0xd8, 0xff]);
        assert!(!d.pictures_apart());
    }

    /// Some phones give no picture until the screen moves: the mirror takes over from then on.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_mirror_without_a_first_picture_is_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let late =
            "echo 'READY 1'; read -r l; echo 'ERR no picture yet'; while read -r l; do printf 'OK 4\\n/9j/'; done";
        let d = AndroidDriver::with_agent(pretend_adb(dir.path(), late), "pretend", true);
        assert_eq!(d.preview_frame().await.unwrap().bytes, [0xff, 0xd8, 0xff]);
        assert!(!d.pictures_apart());
        assert_eq!(d.preview_frame().await.unwrap().bytes, [0xff, 0xd8, 0xff]);
        assert!(d.pictures_apart());
    }

    #[test]
    fn reads_the_version_of_an_app() {
        assert_eq!(parse_version("    versionName=1.4.0 (12)\n").as_deref(), Some("1.4.0 (12)"));
        assert_eq!(parse_version("    versionName=null\n"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn rotation_is_read_from_the_settings_and_the_screen_size() {
        let r = |auto: &str, user: &str, turned| Some(Rotation { auto: auto.into(), user: user.into(), turned });
        let up = "1\n0\n    init=1080x2424 420dpi cur=1080x2424 app=1080x2361 rng=1080x1017-2424x2361\n";
        assert_eq!(parse_rotation(up), r("1", "0", false));
        assert_eq!(parse_rotation("0\r\n1\r\n init=1080x2424 420dpi cur=2424x1080 app=1\r\n"), r("0", "1", true));
        // A tablet made to lie on its side, with settings never changed.
        assert_eq!(parse_rotation("null\nnull\ninit=2560x1600 320dpi cur=2560x1600"), r("1", "0", false));
        assert_eq!(parse_rotation("1\n0\n"), None);
        assert_eq!(
            set_rotation("1", "0"),
            "settings put system accelerometer_rotation 1; settings put system user_rotation 0"
        );
    }

    #[test]
    fn package_names_are_validated() {
        assert!(check_package("com.example.app").is_ok());
        assert!(check_package("com.example; rm -rf /").is_err());
        assert!(check_package("noDots").is_err());
    }

    #[test]
    fn parses_runtime_permissions() {
        let dump = "Packages:\n  Package [com.x]\n    requested permissions:\n      android.permission.CAMERA\n      android.permission.INTERNET\n      android.permission.CAMERA\n    install permissions:\n      android.permission.INTERNET: granted=true\n";
        assert_eq!(runtime_permissions(dump), vec!["android.permission.CAMERA", "android.permission.INTERNET"]);
    }

    #[test]
    fn keyboard_state() {
        assert!(parse_keyboard_shown("  mInputShown=true mShowRequested=true"));
        assert!(!parse_keyboard_shown("  mInputShown=false"));
        assert!(parse_keyboard_shown("isInputViewShown=true"));
        // Real Android 17 output with the keyboard hidden.
        assert!(!parse_keyboard_shown("      mInputShown=false\n  mIsInputViewShown=true mStatusIcon=0"));
        // Hardware keyboard: every flag says shown, the area is zero pixels tall.
        let hw = "        InsetsSource id=3 type=ime frame=[0,2424][1080,2424] visibleFrame=[0,2424][1080,2424] visible=true flags= sideHint=NONE\n      mInputShown=true\n  mIsInputViewShown=true";
        assert!(!parse_keyboard_shown(hw));
        let soft = "InsetsSource id=3 type=ime frame=[0,1500][1080,2424] visibleFrame=[0,1500][1080,2424] visible=true\n mInputShown=true";
        assert!(parse_keyboard_shown(soft));
        let gone = "InsetsSource id=3 type=ime frame=[0,1500][1080,2424] visible=false\n mInputShown=true";
        assert!(!parse_keyboard_shown(gone));
    }

    #[test]
    fn screen_state() {
        let (on, locked) =
            parse_screen_state("  mWakefulness=Awake\n", "    mShowingLockscreen=false mShowingDream=false\n");
        assert_eq!((on, locked), (Some(true), Some(false)));
        let (on, locked) = parse_screen_state("mWakefulness=Asleep", "isKeyguardShowing=true");
        assert_eq!((on, locked), (Some(false), Some(true)));
        // Real Android 17 output.
        let (on, locked) = parse_screen_state(
            "  mWakefulness=Awake\nmWakefulness=1",
            "    mShowingDream=false mDreamingLockscreen=false\n    isKeyguardShowing=false",
        );
        assert_eq!((on, locked), (Some(true), Some(false)));
        let (on, locked) = parse_screen_state("mWakefulness=Asleep", "isKeyguardShowing=true");
        assert_eq!((on, locked), (Some(false), Some(true)));
        assert_eq!(parse_screen_state("", ""), (None, None));
    }

    #[test]
    fn errors_map_to_driver_errors() {
        let id = DeviceId::new("x");
        assert!(matches!(
            map_err(&id, "t", AdbError::Offline { serial: "x".into() }),
            DriverError::Disconnected { .. }
        ));
        assert!(map_err(&id, "t", AdbError::Timeout { args: String::new(), after: SHORT }).is_infra());
    }

    #[test]
    fn a_refused_grant_is_noticed() {
        assert!(super::blocked("BLOCKED\n"));
        assert!(!super::blocked(""));
        assert!(super::BLOCKED_HINT.contains("Disable permission monitoring"));
    }
}
