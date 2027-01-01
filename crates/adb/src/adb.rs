//! Running the adb binary, asynchronously, with a timeout on every call.
//!
//! How it differs from calling `std::process` directly:
//! - `tokio::process` with `kill_on_drop(true)`: a timed-out or cancelled call kills its adb
//!   process instead of leaving it running.
//! - Every call has a timeout.
//! - A semaphore caps simultaneous adb processes. The adb server serialises much of its work,
//!   so hundreds of parallel calls only queue up inside it; the cap keeps them queued here,
//!   where they are visible and cancellable. Override with `ORBIT_ADB_CONCURRENCY`.
//! - Discovery also looks in `ANDROID_HOME`, `ANDROID_SDK_ROOT` and the default SDK folders,
//!   and knows that the binary is `adb.exe` on Windows.
//! - stderr is classified into typed errors (unauthorized, offline, not found, server down).
//!
//! Screenshots are checked for the PNG signature, binary data goes through `exec-out`, and a
//! device's details are read in one shell call.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::error::AdbError;
use crate::parse::{self, DETAIL_SEPARATOR, Details, DeviceLine};

/// Environment variable that names the adb binary to use.
pub const ADB_OVERRIDE_ENV: &str = "ORBIT_ADB";
/// Environment variable that sets the cap on simultaneous adb processes.
pub const ADB_CONCURRENCY_ENV: &str = "ORBIT_ADB_CONCURRENCY";
const DEFAULT_CONCURRENCY: usize = 16;

/// Default timeout for quick commands (`getprop`, `input tap`).
pub const SHORT: Duration = Duration::from_secs(10);
/// Timeout for slow commands (`uiautomator dump`, `pm clear`, screenshots).
pub const LONG: Duration = Duration::from_secs(30);

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn exe_name() -> &'static str {
    if cfg!(windows) { "adb.exe" } else { "adb" }
}

/// SDK folders: those named by environment variables, then the usual ones.
pub(crate) fn sdk_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let named = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
    let mut usual = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) {
        usual.push(home.join("Library/Android/sdk")); // macOS (Android Studio)
        usual.push(home.join("Android/Sdk")); // Linux (Android Studio)
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        usual.push(PathBuf::from(local).join("Android").join("Sdk")); // Windows
    }
    (named.collect(), usual)
}

/// Places adb usually lives, in the order they are tried after `ORBIT_ADB` and `PATH`.
fn sdk_candidates() -> Vec<PathBuf> {
    let (named, usual) = sdk_dirs();
    let mut dirs: Vec<PathBuf> = named.into_iter().chain(usual).map(|d| d.join("platform-tools")).collect();
    if cfg!(target_os = "macos") {
        // Homebrew: an app opened from its icon does not get the terminal's PATH.
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    dirs.into_iter().map(|d| d.join(exe_name())).collect()
}

/// A located adb binary.
#[derive(Debug, Clone)]
pub struct Adb {
    binary: PathBuf,
    limit: Arc<Semaphore>,
}

impl Adb {
    /// Locate adb: `ORBIT_ADB`, then `PATH`, then the usual SDK folders.
    pub fn discover() -> Result<Self, AdbError> {
        if let Some(path) = std::env::var_os(ADB_OVERRIDE_ENV) {
            let path = PathBuf::from(path);
            // An override that does not exist is a mistake, not a reason to silently use another adb.
            return if path.is_file() { Ok(Self::at(path)) } else { Err(AdbError::NotFound { searched: vec![path] }) };
        }
        let mut searched = Vec::new();
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(exe_name());
                if candidate.is_file() {
                    return Ok(Self::at(candidate));
                }
            }
            searched.push(PathBuf::from("$PATH"));
        }
        for candidate in sdk_candidates() {
            if candidate.is_file() {
                return Ok(Self::at(candidate));
            }
            searched.push(candidate);
        }
        Err(AdbError::NotFound { searched })
    }

    /// Use a specific binary.
    pub fn at(binary: PathBuf) -> Self {
        let n = std::env::var(ADB_CONCURRENCY_ENV)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_CONCURRENCY);
        Self { binary, limit: Arc::new(Semaphore::new(n)) }
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// Run adb and return its raw output, whatever the exit status.
    pub async fn output(&self, args: &[&str], timeout: Duration) -> Result<Output, AdbError> {
        let joined = || args.join(" ");
        // The semaphore is never closed, so this only fails if it were; treat that as "no limit".
        let _permit = self.limit.acquire().await.ok();
        let mut cmd = Command::new(&self.binary);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW: no console window flashes up for each adb call.
            cmd.creation_flags(0x0800_0000);
        }
        let child = cmd.spawn().map_err(|source| AdbError::Spawn { path: self.binary.clone(), source })?;
        match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(Ok(out)) => Ok(out),
            Ok(Err(source)) => Err(AdbError::Spawn { path: self.binary.clone(), source }),
            // Dropping the future dropped the child, and `kill_on_drop` killed it.
            Err(_) => Err(AdbError::Timeout { args: joined(), after: timeout }),
        }
    }

    /// Start a long-running adb command with piped stdin and stdout (stderr is discarded).
    ///
    /// The child is killed when it is dropped. Callers own the timeouts of each exchange.
    /// It does not take a concurrency permit: it would hold one for its whole life.
    pub fn spawn(&self, args: &[&str]) -> Result<tokio::process::Child, AdbError> {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        {
            cmd.creation_flags(0x0800_0000);
        }
        cmd.spawn().map_err(|source| AdbError::Spawn { path: self.binary.clone(), source })
    }

    /// Run adb; fail on a non-zero exit with a classified error. Returns stdout as bytes.
    pub async fn run_bytes(&self, args: &[&str], timeout: Duration) -> Result<Vec<u8>, AdbError> {
        let out = self.output(args, timeout).await?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stderr =
                if stderr.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { stderr };
            return Err(AdbError::classify(serial_of(args), args.join(" "), stderr));
        }
        Ok(out.stdout)
    }

    /// Run adb and return stdout as text.
    pub async fn run(&self, args: &[&str], timeout: Duration) -> Result<String, AdbError> {
        let bytes = self.run_bytes(args, timeout).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Run adb and return stdout and stderr joined. For `connect`/`pair`, which report their
    /// real result as text and sometimes exit 0 on failure.
    pub(crate) async fn run_capturing(&self, args: &[&str]) -> Result<String, AdbError> {
        let out = self.output(args, LONG).await?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() {
            let msg = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
            return Err(AdbError::CommandFailed { args: args.join(" "), stderr: msg.to_string() });
        }
        let mut combined = stdout.into_owned();
        if !stderr.trim().is_empty() {
            combined.push('\n');
            combined.push_str(&stderr);
        }
        Ok(combined)
    }

    /// `adb -s SERIAL shell CMD`. Modern adb (shell protocol v2) returns the remote exit status.
    pub async fn shell(&self, serial: &str, command: &str, timeout: Duration) -> Result<String, AdbError> {
        self.run(&["-s", serial, "shell", command], timeout).await
    }

    /// `adb -s SERIAL exec-out CMD`: a raw pipe, safe for binary output (no PTY newline mangling).
    pub async fn exec_out(&self, serial: &str, command: &str, timeout: Duration) -> Result<Vec<u8>, AdbError> {
        self.run_bytes(&["-s", serial, "exec-out", command], timeout).await
    }

    /// Every device adb knows about.
    pub async fn devices(&self) -> Result<Vec<DeviceLine>, AdbError> {
        let out = self.run(&["devices", "-l"], SHORT).await?;
        Ok(parse::parse_devices(&out))
    }

    /// Model, OS version and battery in a single subprocess (one round trip instead of five).
    pub async fn details(&self, serial: &str) -> Result<Details, AdbError> {
        let script = format!(
            "getprop ro.product.marketname; echo {sep}; getprop ro.product.manufacturer; echo {sep}; \
             getprop ro.product.model; echo {sep}; getprop ro.build.version.release; echo {sep}; dumpsys battery",
            sep = DETAIL_SEPARATOR
        );
        Ok(parse::parse_details(&self.shell(serial, &script, SHORT).await?))
    }

    /// A PNG of the screen.
    pub async fn screenshot(&self, serial: &str) -> Result<Vec<u8>, AdbError> {
        let png = self.exec_out(serial, "screencap -p", LONG).await?;
        if !png.starts_with(PNG_SIGNATURE) {
            return Err(AdbError::BadOutput {
                args: "exec-out screencap -p".into(),
                detail: format!("the device did not return a PNG ({} bytes)", png.len()),
            });
        }
        Ok(png)
    }

    /// Forward a host TCP port to a device socket (`tcp:N` or `localabstract:NAME`).
    pub async fn forward(&self, serial: &str, local_port: u16, remote: &str) -> Result<(), AdbError> {
        self.run(&["-s", serial, "forward", &format!("tcp:{local_port}"), remote], SHORT).await.map(|_| ())
    }

    pub async fn forward_remove(&self, serial: &str, local_port: u16) -> Result<(), AdbError> {
        self.run(&["-s", serial, "forward", "--remove", &format!("tcp:{local_port}")], SHORT).await.map(|_| ())
    }

    /// All forwards adb holds, as (serial, local, remote).
    pub async fn forward_list(&self) -> Result<Vec<(String, String, String)>, AdbError> {
        let out = self.run(&["forward", "--list"], SHORT).await?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                Some((it.next()?.to_string(), it.next()?.to_string(), it.next()?.to_string()))
            })
            .collect())
    }

    pub async fn push(&self, serial: &str, local: &Path, remote: &str) -> Result<(), AdbError> {
        let local = local.to_string_lossy().into_owned();
        self.run(&["-s", serial, "push", &local, remote], Duration::from_secs(120)).await.map(|_| ())
    }

    pub async fn pull(&self, serial: &str, remote: &str, local: &Path) -> Result<(), AdbError> {
        let local = local.to_string_lossy().into_owned();
        self.run(&["-s", serial, "pull", remote, &local], Duration::from_secs(300)).await.map(|_| ())
    }

    pub async fn install(&self, serial: &str, apk: &Path) -> Result<(), AdbError> {
        let apk = apk.to_string_lossy().into_owned();
        self.run(&["-s", serial, "install", "-r", "-g", &apk], Duration::from_secs(300)).await.map(|_| ())
    }

    /// The adb client and server versions, for `doctor`.
    pub async fn version(&self) -> Result<String, AdbError> {
        let out = self.run(&["version"], SHORT).await?;
        Ok(out.lines().next().unwrap_or_default().trim().to_string())
    }

    /// Start the adb server if it is not running.
    ///
    /// Run with no pipes attached: the server that this may start outlives the call and would
    /// inherit them, and reading a pipe the server keeps open never finishes (seen with adb on
    /// Windows). Starting it here first means later calls never start it.
    pub async fn start_server(&self) -> Result<(), AdbError> {
        #[cfg(windows)]
        keep_own_output();
        let mut cmd = Command::new(&self.binary);
        cmd.arg("start-server").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        {
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|source| AdbError::Spawn { path: self.binary.clone(), source })?;
        match tokio::time::timeout(LONG, child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) => Err(AdbError::ServerUnavailable {
                detail: format!("`adb start-server` exited with {status}; run it yourself to see why"),
            }),
            Ok(Err(source)) => Err(AdbError::Spawn { path: self.binary.clone(), source }),
            Err(_) => Err(AdbError::Timeout { args: "start-server".into(), after: LONG }),
        }
    }
}

/// Keeps the server from inheriting Orbit's own output. Windows hands a child every inheritable
/// handle, also with its own output set to nothing: a program that reads Orbit's output (a
/// script, a CI job) would then wait for as long as the server runs. Children that are meant to
/// write to Orbit's output still do: Rust gives them a copy.
#[cfg(windows)]
fn keep_own_output() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: both calls take plain values. A missing or closed handle makes the second one
        // fail, which changes nothing.
        #[allow(unsafe_code)]
        unsafe {
            SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// The `-s SERIAL` argument, if present, for error messages.
fn serial_of(args: &[&str]) -> Option<String> {
    args.iter().position(|a| *a == "-s").and_then(|i| args.get(i + 1)).map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_override_binary_is_reported_not_ignored() {
        // SAFETY-free: tests in this crate that touch the environment use distinct variables.
        let result = with_env(ADB_OVERRIDE_ENV, "/definitely/not/here/adb", Adb::discover);
        assert!(matches!(result, Err(AdbError::NotFound { .. })));
    }

    fn with_env<T>(k: &str, v: &str, f: impl FnOnce() -> T) -> T {
        // Environment mutation is process-global; this is the only test that does it.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var(k, v)
        };
        let r = f();
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var(k)
        };
        r
    }

    #[test]
    fn serial_is_found_in_args() {
        assert_eq!(serial_of(&["-s", "emulator-5554", "shell", "x"]).as_deref(), Some("emulator-5554"));
        assert_eq!(serial_of(&["devices"]), None);
    }

    /// A fake adb that sleeps proves timeouts kill the process instead of hanging.
    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_the_process() {
        let dir = std::env::temp_dir().join(format!("orbit-adb-sleep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("adb");
        std::fs::write(&fake, "#!/bin/sh\necho $$ > \"$(dirname \"$0\")/pid\"\nexec sleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let adb = Adb::at(fake);
        let started = std::time::Instant::now();
        let err = adb.run(&["devices"], Duration::from_millis(1500)).await.unwrap_err();
        assert!(matches!(err, AdbError::Timeout { .. }), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));

        // The process must be gone (give the kill a moment to land).
        tokio::time::sleep(Duration::from_millis(200)).await;
        let pid = std::fs::read_to_string(dir.join("pid")).unwrap();
        let alive = std::process::Command::new("kill").args(["-0", pid.trim()]).status().unwrap().success();
        assert!(!alive, "adb child {pid} survived the timeout");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn non_zero_exit_is_classified() {
        let dir = std::env::temp_dir().join(format!("orbit-adb-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("adb");
        std::fs::write(&fake, "#!/bin/sh\necho \"error: device unauthorized.\" >&2\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = Adb::at(fake).shell("R3CN", "echo", SHORT).await.unwrap_err();
        assert!(matches!(err, AdbError::Unauthorized { ref serial } if serial == "R3CN"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
