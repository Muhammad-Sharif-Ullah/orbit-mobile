//! The device model.
//!
//! `DeviceId`, `Platform` and `DeviceStatus` (with a `hint()` that says what to do) name a device;
//! `DeviceInfo` adds what a scheduler needs to match jobs to devices (emulator flag, OS version,
//! tags).

use std::fmt;

use serde::{Deserialize, Serialize};

/// A stable identifier for a device: the adb serial on Android, the UDID on iOS.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A version of the id that is safe as a file or directory name on every OS.
    ///
    /// Wireless serials look like `192.168.1.5:5555`, and `:` is illegal in Windows paths.
    pub fn file_safe(&self) -> String {
        self.0
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
            .collect()
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which mobile platform a device runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Android,
    Ios,
}

impl Platform {
    pub fn label(&self) -> &'static str {
        match self {
            Platform::Android => "Android",
            Platform::Ios => "iOS",
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The debugging connection's state, as the platform tool reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "state", content = "detail")]
pub enum DeviceStatus {
    /// Authorised and ready to use.
    Online,
    /// Detected, but the "Allow USB debugging?" prompt has not been accepted.
    Unauthorized,
    /// Seen, but not responding.
    Offline,
    /// A state we do not recognise; the message is the tool's own word.
    Other(String),
}

impl DeviceStatus {
    /// Parse one of adb's state words. Unknown states are kept, not dropped.
    pub fn from_adb_state(state: &str) -> Self {
        match state {
            "device" => DeviceStatus::Online,
            "unauthorized" => DeviceStatus::Unauthorized,
            "offline" => DeviceStatus::Offline,
            other => DeviceStatus::Other(other.to_string()),
        }
    }

    pub fn is_online(&self) -> bool {
        matches!(self, DeviceStatus::Online)
    }

    pub fn label(&self) -> &str {
        match self {
            DeviceStatus::Online => "online",
            DeviceStatus::Unauthorized => "unauthorized",
            DeviceStatus::Offline => "offline",
            DeviceStatus::Other(msg) => msg,
        }
    }

    /// What the user should do about this state; `None` when nothing is needed.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            DeviceStatus::Online => None,
            DeviceStatus::Unauthorized => Some("accept the \"Allow USB debugging?\" prompt on the device, then retry"),
            DeviceStatus::Offline => {
                Some("the device is not responding: reconnect the cable, or run `adb kill-server` and retry")
            }
            DeviceStatus::Other(_) => Some("unexpected state reported by adb; reconnect the device"),
        }
    }
}

/// Everything known about one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub platform: Platform,
    pub status: DeviceStatus,
    /// Human name ("Pixel 8 Pro"), or the model code when nothing better is known.
    pub name: String,
    pub model: String,
    /// The OS version string as the device reports it ("15", "17.2").
    pub os_version: String,
    pub is_emulator: bool,
    /// Free-form labels used by job requirements (`--device-tags`).
    pub tags: Vec<String>,
}

impl DeviceInfo {
    /// A minimal record for a device we know only by id.
    pub fn bare(id: DeviceId, platform: Platform, status: DeviceStatus) -> Self {
        let name = id.to_string();
        Self {
            id,
            platform,
            status,
            name,
            model: String::new(),
            os_version: String::new(),
            is_emulator: false,
            tags: Vec::new(),
        }
    }

    /// The OS major version as a number, when it parses ("14" → 14, "17.2" → 17).
    pub fn os_major(&self) -> Option<u32> {
        self.os_version.split('.').next()?.trim().parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_states_map_and_unknown_states_are_kept() {
        assert_eq!(DeviceStatus::from_adb_state("device"), DeviceStatus::Online);
        assert_eq!(DeviceStatus::from_adb_state("unauthorized"), DeviceStatus::Unauthorized);
        assert_eq!(DeviceStatus::from_adb_state("offline"), DeviceStatus::Offline);
        assert_eq!(DeviceStatus::from_adb_state("recovery"), DeviceStatus::Other("recovery".into()));
    }

    #[test]
    fn only_online_needs_no_hint() {
        assert!(DeviceStatus::Online.hint().is_none());
        assert!(DeviceStatus::Unauthorized.hint().is_some());
        assert!(DeviceStatus::Offline.hint().is_some());
    }

    #[test]
    fn wireless_serials_become_file_safe() {
        assert_eq!(DeviceId::new("192.168.1.5:5555").file_safe(), "192.168.1.5_5555");
        assert_eq!(DeviceId::new("emulator-5554").file_safe(), "emulator-5554");
    }

    #[test]
    fn os_major_parses_common_forms() {
        let mut d = DeviceInfo::bare(DeviceId::new("x"), Platform::Android, DeviceStatus::Online);
        d.os_version = "17.2".into();
        assert_eq!(d.os_major(), Some(17));
        d.os_version = "".into();
        assert_eq!(d.os_major(), None);
    }
}
