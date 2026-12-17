//! adb errors, each with a message that says what to do.

use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum AdbError {
    #[error(
        "adb was not found (looked in: {}). Install Android platform-tools (macOS: `brew install android-platform-tools`; Linux: your package manager or the SDK; Windows: the SDK Manager), or set ORBIT_ADB to the adb binary",
        searched.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    )]
    NotFound { searched: Vec<PathBuf> },

    #[error(
        "could not run adb at {path}: {source}. Check the file is executable; antivirus software can also block it"
    )]
    Spawn {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("adb {args} timed out after {}ms; the device may be frozen, or the adb server stuck (try `adb kill-server`)", after.as_millis())]
    Timeout { args: String, after: Duration },

    #[error("device {serial} is unauthorized: unlock it and accept the \"Allow USB debugging?\" prompt")]
    Unauthorized { serial: String },

    #[error("device {serial} is offline: reconnect the cable or Wi-Fi, then retry")]
    Offline { serial: String },

    #[error("device {serial} not found: it was disconnected. Check `orbit devices`")]
    DeviceNotFound { serial: String },

    #[error("the adb server is not reachable ({detail}). Run `adb start-server`; a firewall can block port 5037")]
    ServerUnavailable { detail: String },

    #[error("adb {args} failed: {stderr}")]
    CommandFailed { args: String, stderr: String },

    #[error("adb {args} returned unexpected output: {detail}")]
    BadOutput { args: String, detail: String },
}

impl AdbError {
    /// Turn adb's stderr into a typed error. Matching is on stable adb phrases.
    pub fn classify(serial: Option<String>, args: String, stderr: String) -> AdbError {
        let lower = stderr.to_lowercase();
        let serial_or = |s: Option<String>| s.unwrap_or_else(|| "(unknown)".into());
        if lower.contains("unauthorized") {
            AdbError::Unauthorized { serial: serial_or(serial) }
        } else if lower.contains("device offline") {
            AdbError::Offline { serial: serial_or(serial) }
        } else if lower.contains("not found") && lower.contains("device")
            || lower.contains("no devices/emulators found")
        {
            AdbError::DeviceNotFound { serial: serial_or(serial) }
        } else if lower.contains("cannot connect to daemon")
            || lower.contains("failed to start daemon")
            || lower.contains("daemon not running") && !lower.contains("started successfully")
        {
            AdbError::ServerUnavailable { detail: stderr }
        } else {
            AdbError::CommandFailed { args, stderr }
        }
    }

    /// Whether the device itself is gone or unusable (as opposed to one command failing).
    pub fn is_disconnect(&self) -> bool {
        matches!(self, AdbError::DeviceNotFound { .. } | AdbError::Offline { .. } | AdbError::ServerUnavailable { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_adb_messages() {
        let c = |s: &str| AdbError::classify(Some("X".into()), "shell".into(), s.into());
        assert!(matches!(c("error: device unauthorized."), AdbError::Unauthorized { .. }));
        assert!(matches!(c("error: device offline"), AdbError::Offline { .. }));
        assert!(matches!(c("error: device 'X' not found"), AdbError::DeviceNotFound { .. }));
        assert!(matches!(c("adb: no devices/emulators found"), AdbError::DeviceNotFound { .. }));
        assert!(matches!(c("cannot connect to daemon at tcp:5037"), AdbError::ServerUnavailable { .. }));
        assert!(matches!(c("Error: Activity class does not exist."), AdbError::CommandFailed { .. }));
        assert!(c("error: device offline").is_disconnect());
    }

    #[test]
    fn not_found_lists_where_it_looked() {
        let e = AdbError::NotFound { searched: vec!["/a/adb".into(), "/b/adb".into()] };
        let s = e.to_string();
        assert!(s.contains("/a/adb, /b/adb") && s.contains("ORBIT_ADB"), "{s}");
    }
}
