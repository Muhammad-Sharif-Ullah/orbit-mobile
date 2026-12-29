//! The `Driver` trait: everything Orbit needs from a device, and nothing more.
//!
//! Android (adb now, an on-device agent later), iOS simulators and the mock driver all implement
//! it, so the runner, scheduler and both frontends never know which one they are talking to.
//!
//! Contract for implementors:
//! - Every method must finish or fail within a bounded time. Drivers apply their own per-call
//!   timeouts; the runner adds step timeouts and cancellation on top by dropping the future.
//! - Dropping a returned future must cancel the work and leave nothing running (subprocesses
//!   are spawned with `kill_on_drop`).
//! - All state is per device. No globals.
//!
//! `async-trait` is used because, verified on rustc 1.100 (2026-12-11), a trait with native
//! `async fn` is still not dyn compatible, and the scheduler holds `Arc<dyn Driver>`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use orbit_core::{DeviceId, DeviceInfo, Hierarchy, Platform, Point};

/// Hardware and navigation keys a flow can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Back,
    Home,
    Enter,
    Tab,
    Delete,
    Space,
    Escape,
    Menu,
    AppSwitch,
    Search,
    Up,
    Down,
    Left,
    Right,
    VolumeUp,
    VolumeDown,
    Power,
}

impl Key {
    pub const ALL: [(&'static str, Key); 17] = [
        ("back", Key::Back),
        ("home", Key::Home),
        ("enter", Key::Enter),
        ("tab", Key::Tab),
        ("delete", Key::Delete),
        ("space", Key::Space),
        ("escape", Key::Escape),
        ("menu", Key::Menu),
        ("app_switch", Key::AppSwitch),
        ("search", Key::Search),
        ("up", Key::Up),
        ("down", Key::Down),
        ("left", Key::Left),
        ("right", Key::Right),
        ("volume_up", Key::VolumeUp),
        ("volume_down", Key::VolumeDown),
        ("power", Key::Power),
    ];

    pub fn parse(s: &str) -> Option<Key> {
        let s = s.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        Key::ALL.iter().find(|(k, _)| *k == s).map(|(_, v)| *v)
    }

    pub fn name(&self) -> &'static str {
        Key::ALL.iter().find(|(_, k)| k == self).map_or("?", |(n, _)| n)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An encoded picture of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub bytes: Vec<u8>,
    pub format: FrameFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameFormat {
    Png,
    Jpeg,
    /// Plain pixels, 4 bytes each, without gaps between the rows: nothing to decode.
    Bgra {
        width: u32,
        height: u32,
    },
}

/// What a finger on the screen does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FingerPhase {
    Down,
    Move,
    Up,
}

/// What to do with runtime permission prompts when launching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    /// Grant every runtime permission the app declares, before launch.
    Grant,
    /// Revoke them.
    Deny,
    /// Leave whatever state the device has.
    #[default]
    Keep,
}

/// Options for [`Driver::launch_app`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    /// Clear app data first (fresh install state).
    pub clear_state: bool,
    /// Stop the app first so it starts cold. Default true.
    pub stop_first: bool,
    pub permissions: PermissionMode,
    /// Extra launch arguments (Android intent string extras, iOS launch arguments).
    pub args: Vec<(String, String)>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self { clear_state: false, stop_first: true, permissions: PermissionMode::Keep, args: Vec::new() }
    }
}

/// A device health report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Health {
    /// The device answers commands.
    pub responsive: bool,
    pub battery_percent: Option<u8>,
    pub screen_on: Option<bool>,
    pub locked: Option<bool>,
    /// Problems that do not stop a run but are worth knowing (low battery, locked screen).
    pub warnings: Vec<String>,
}

impl Health {
    pub fn is_usable(&self) -> bool {
        self.responsive && self.locked != Some(true)
    }
}

/// A system dialog on top of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemAlert {
    pub kind: AlertKind,
    /// The dialog's text as shown, for the report.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    /// "App has stopped".
    Crash,
    /// "App isn't responding".
    Anr,
    /// A runtime permission prompt.
    Permission,
}

/// Everything that can go wrong talking to a device.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DriverError {
    #[error("device {device} disconnected: {detail}. Reconnect it and check `orbit devices`")]
    Disconnected { device: DeviceId, detail: String },

    #[error("{op} timed out after {}ms on {device}; the device may be frozen or overloaded", after.as_millis())]
    Timeout { device: DeviceId, op: String, after: Duration },

    #[error("cancelled")]
    Cancelled,

    #[error("device {device} is unauthorized: accept the \"Allow USB debugging?\" prompt on the device")]
    Unauthorized { device: DeviceId },

    #[error("{tool} was not found. {hint}")]
    ToolMissing { tool: String, hint: String },

    #[error(
        "app {app} is not installed on {device}. Install it first (Android: `adb install <apk>`; iOS simulator: `xcrun simctl install <udid> <App.app>`)"
    )]
    AppNotInstalled { device: DeviceId, app: String },

    #[error("{0}")]
    InvalidInput(String),

    #[error("{op} is not supported by this driver: {detail}")]
    Unsupported { op: String, detail: String },

    #[error("{op} failed on {device}: {detail}")]
    Command { device: DeviceId, op: String, detail: String },

    /// The device works, but this screen cannot be read: on Android, `uiautomator dump` gives
    /// up when the UI never goes idle (something on screen updates continuously). Counted as a
    /// test failure, not an infrastructure error: another device would show the same screen.
    #[error(
        "the screen on {device} cannot be read: {detail}. Something on it updates continuously, and \
         `uiautomator dump` only reads idle screens. Avoid waiting on this screen (act and move on), \
         or stop the animation in a test build"
    )]
    ScreenNotIdle { device: DeviceId, detail: String },
}

impl DriverError {
    /// Infrastructure failures (as opposed to problems with the test or the app). The scheduler
    /// uses this to mark a job `error` instead of `failed` and, if asked, retry elsewhere.
    pub fn is_infra(&self) -> bool {
        matches!(
            self,
            DriverError::Disconnected { .. }
                | DriverError::Timeout { .. }
                | DriverError::Unauthorized { .. }
                | DriverError::ToolMissing { .. }
                | DriverError::Command { .. }
        )
    }
}

/// Android's system dialogs, recognised by resource id so detection works in every locale.
///
/// Ids verified against AOSP `frameworks/base/core/res/res/layout/app_error_dialog.xml`
/// and `app_anr_dialog.xml` naming (`aerr_*`), and the permission controller package.
pub fn detect_android_alert(h: &Hierarchy) -> Option<SystemAlert> {
    let has = |id: &str| h.nodes.iter().any(|e| e.id == id);
    let dialog_text = || {
        h.nodes
            .iter()
            .filter(|e| !e.text.is_empty() && (e.package == "android" || e.package.contains("permissioncontroller")))
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    if has("android:id/aerr_wait") {
        return Some(SystemAlert { kind: AlertKind::Anr, text: dialog_text() });
    }
    if has("android:id/aerr_close") || has("android:id/aerr_restart") || has("android:id/aerr_app_info") {
        return Some(SystemAlert { kind: AlertKind::Crash, text: dialog_text() });
    }
    if h.nodes.iter().any(|e| {
        e.id.ends_with(":id/permission_allow_button") || e.id.ends_with(":id/permission_allow_foreground_only_button")
    }) {
        return Some(SystemAlert { kind: AlertKind::Permission, text: dialog_text() });
    }
    None
}

pub type Result<T, E = DriverError> = std::result::Result<T, E>;

fn unsupported(op: &str) -> DriverError {
    DriverError::Unsupported { op: op.into(), detail: "this device type cannot do it".into() }
}

/// One reading of an app's work. Counters only grow while the app runs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppStats {
    /// CPU time used since the app started, all cores together.
    pub cpu_time: Duration,
    /// Memory the system counts against the app, in bytes (Android: PSS; iOS: footprint).
    pub memory: u64,
    /// Bytes received and sent since some point before (per app); `None` when not measurable.
    pub rx: Option<u64>,
    pub tx: Option<u64>,
    /// Frames the app showed recently, when the device can say.
    pub frames: Option<Frames>,
    /// Why a measure is missing, for the person (one line each).
    pub missing: Vec<String>,
}

/// When recent frames reached the screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Frames {
    /// The screen's refresh period in nanoseconds (16,666,666 at 60 Hz).
    pub refresh_ns: u64,
    /// Present times in nanoseconds, oldest first; the same frame may be in the next reading.
    pub presents: Vec<i64>,
}

/// A video being recorded. Dropping it stops the recording and throws it away.
#[async_trait]
pub trait Film: Send + Sync {
    /// Stop, and write the video (MP4) to `to`. Returns the files: a device that cannot record
    /// for long gives further parts, named by [`part_file`].
    async fn save(self: Box<Self>, to: &Path) -> Result<Vec<PathBuf>>;
}

/// The file of part `n` of a video: `login.mp4`, `login-part2.mp4`, …
pub fn part_file(to: &Path, n: usize) -> PathBuf {
    if n <= 1 {
        return to.to_path_buf();
    }
    let stem = to.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    to.with_file_name(format!("{stem}-part{n}.mp4"))
}

/// A device Orbit can drive.
#[async_trait]
pub trait Driver: Send + Sync {
    fn id(&self) -> &DeviceId;

    fn platform(&self) -> Platform;

    async fn device_info(&self) -> Result<DeviceInfo>;

    async fn health(&self) -> Result<Health>;

    /// Start what the first call would otherwise wait for (the iOS helper takes 10-20 s), and
    /// keep it from ending itself while idle. Does nothing where there is nothing to start.
    async fn warm_up(&self) -> Result<()> {
        Ok(())
    }

    /// The current element tree.
    async fn hierarchy(&self) -> Result<Hierarchy>;

    /// Whether [`Driver::hierarchy`] already waits for the UI to be idle before answering.
    ///
    /// `uiautomator dump` does (it waits for accessibility idle), so one dump counts as a settled
    /// screen and the runner skips the second comparison dump, which would double the cost of
    /// every step. Drivers that return a raw snapshot keep the default `false`, and the runner
    /// compares two consecutive snapshots instead.
    fn hierarchy_is_settled(&self) -> bool {
        false
    }

    async fn tap(&self, at: Point) -> Result<()>;

    async fn long_press(&self, at: Point, hold: Duration) -> Result<()>;

    async fn double_tap(&self, at: Point) -> Result<()> {
        self.tap(at).await?;
        self.tap(at).await
    }

    async fn swipe(&self, from: Point, to: Point, duration: Duration) -> Result<()>;

    /// Whether [`Driver::finger`] works now; until it does, whole gestures are sent.
    fn has_finger(&self) -> bool {
        false
    }

    /// Put a finger on the screen, move it or lift it, right away. `x` and `y` are parts of the
    /// screen, from 0 to 1. For using the device by hand; flows send whole gestures.
    async fn finger(&self, _phase: FingerPhase, _x: f32, _y: f32) -> Result<()> {
        Err(DriverError::Unsupported { op: "live touch".into(), detail: "use a tap or a swipe".into() })
    }

    /// Type into the focused field.
    async fn type_text(&self, text: &str) -> Result<()>;

    async fn key(&self, key: Key) -> Result<()>;

    /// Delete `count` characters before the cursor.
    async fn erase(&self, count: u32) -> Result<()> {
        for _ in 0..count {
            self.key(Key::Delete).await?;
        }
        Ok(())
    }

    async fn keyboard_visible(&self) -> Result<bool>;

    async fn hide_keyboard(&self) -> Result<()>;

    /// Turn the screen: from upright to its side, and back. An app that supports only one
    /// direction keeps it.
    async fn rotate(&self) -> Result<()> {
        Err(DriverError::Unsupported { op: "rotate".into(), detail: "turn the device by hand".into() })
    }

    /// Open a link (a web address or the app's own deep link) the way tapping it would.
    async fn open_link(&self, _url: &str) -> Result<()> {
        Err(unsupported("open a link"))
    }

    /// Pretend the device is at `(latitude, longitude)`, or `None` to use its real position.
    /// A driver that set one puts the real position back in [`Driver::close`].
    async fn set_location(&self, _at: Option<(f64, f64)>) -> Result<()> {
        Err(unsupported("set the location"))
    }

    /// Switch the whole device to dark or light appearance.
    async fn set_appearance(&self, _dark: bool) -> Result<()> {
        Err(unsupported("change the appearance"))
    }

    /// Install an app from a file on this computer (Android `.apk`; iOS `.app`, or `.ipa` on a
    /// real device). An installed app is replaced, keeping its data.
    async fn install_app(&self, _file: &Path) -> Result<()> {
        Err(unsupported("install an app"))
    }

    async fn uninstall_app(&self, _app: &str) -> Result<()> {
        Err(unsupported("remove an app"))
    }

    /// How hard `app` works now: counters since it started, for [`AppStats`]' users to turn
    /// into rates. Fails when the app is not running.
    async fn app_stats(&self, _app: &str) -> Result<AppStats> {
        Err(unsupported("performance"))
    }

    /// A PNG of the screen.
    async fn screenshot(&self) -> Result<Vec<u8>>;

    /// Film the screen from now on, until the film is saved or dropped.
    async fn film(&self) -> Result<Box<dyn Film>> {
        Err(DriverError::Unsupported { op: "video".into(), detail: "take screenshots instead".into() })
    }

    /// A quick picture for a live preview: may be smaller and lossy (JPEG), never used in
    /// reports. Defaults to [`Driver::screenshot`].
    async fn preview_frame(&self) -> Result<Frame> {
        Ok(Frame { bytes: self.screenshot().await?, format: FrameFormat::Png })
    }

    async fn launch_app(&self, app: &str, options: &LaunchOptions) -> Result<()>;

    async fn stop_app(&self, app: &str) -> Result<()>;

    async fn clear_data(&self, app: &str) -> Result<()>;

    /// Recognise a crash, ANR or permission dialog in a hierarchy this driver produced.
    /// Platform knowledge (resource ids of system dialogs) stays in the driver.
    fn detect_alert(&self, hierarchy: &Hierarchy) -> Option<SystemAlert>;

    /// Wait until no window slides or fades any more. The runner asks before it touches a system
    /// dialog. True: elements may have moved since the last read, so read again before touching.
    async fn finish_window_animations(&self) -> Result<bool> {
        Ok(false)
    }

    /// Release everything this driver holds on the device and host (forwards, agents).
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_parse_loosely_and_round_trip() {
        assert_eq!(Key::parse("Back"), Some(Key::Back));
        assert_eq!(Key::parse("volume-up"), Some(Key::VolumeUp));
        assert_eq!(Key::parse("app switch"), Some(Key::AppSwitch));
        assert_eq!(Key::parse("warp"), None);
        for (name, k) in Key::ALL {
            assert_eq!(k.name(), name);
        }
    }

    #[test]
    fn parts_of_a_video_are_numbered() {
        assert_eq!(part_file(Path::new("a/login.mp4"), 1), Path::new("a/login.mp4"));
        assert_eq!(part_file(Path::new("a/login.mp4"), 2), Path::new("a/login-part2.mp4"));
    }

    #[test]
    fn infra_classification() {
        let d = DeviceId::new("x");
        assert!(DriverError::Disconnected { device: d.clone(), detail: String::new() }.is_infra());
        assert!(!DriverError::AppNotInstalled { device: d, app: "a".into() }.is_infra());
        assert!(!DriverError::Cancelled.is_infra());
    }
}
