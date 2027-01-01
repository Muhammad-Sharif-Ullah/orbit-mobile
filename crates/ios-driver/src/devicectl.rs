//! `xcrun devicectl` (Xcode 15+, iOS 17+ devices), with a timeout on every call.
//!
//! devicectl writes machine-readable output only to a file (`--json-output`), so each call gets
//! its own temporary file.

use std::process::Stdio;
use std::time::Duration;

use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Platform};
use serde_json::Value;
use tokio::process::Command;

use crate::simctl::SimError;

const TIMEOUT: Duration = Duration::from_secs(30);

/// A real iPhone or iPad as `devicectl list devices` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub udid: String,
    pub name: String,
    /// Marketing name, e.g. "iPad (10th generation)".
    pub model: String,
    pub os_version: String,
    /// This Mac and the device trust each other ("Trust This Computer?").
    pub paired: bool,
    /// Plugged in (or on the network) with its CoreDevice tunnel up.
    pub connected: bool,
    /// The device's address inside the CoreDevice tunnel: reachable only from this Mac.
    pub tunnel_ip: Option<String>,
    pub developer_mode: bool,
}

impl Device {
    /// Connected, with Developer Mode on: the helper can be started.
    pub fn ready(&self) -> bool {
        self.connected && self.developer_mode && self.tunnel_ip.is_some()
    }

    pub fn info(&self) -> DeviceInfo {
        let status = match (self.ready(), self.connected) {
            (true, _) => DeviceStatus::Online,
            (false, true) => DeviceStatus::Other("needs setup".into()),
            (false, false) => DeviceStatus::Offline,
        };
        let mut info = DeviceInfo::bare(DeviceId::new(&self.udid), Platform::Ios, status);
        info.name.clone_from(&self.name);
        info.model.clone_from(&self.model);
        info.os_version.clone_from(&self.os_version);
        info.tags.push("device".into());
        info
    }
}

/// Run devicectl with `--json-output` and return the `result` object.
async fn json(args: &[&str]) -> Result<Value, SimError> {
    let file = std::env::temp_dir().join(format!(
        "orbit-devicectl-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default()
    ));
    let mut cmd = Command::new("xcrun");
    cmd.arg("devicectl")
        .args(args)
        .arg("--json-output")
        .arg(&file)
        .arg("--quiet")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| {
        SimError::Missing(format!("cannot run xcrun ({e}); real iOS devices need Xcode 15 or newer on macOS"))
    })?;
    let out = tokio::time::timeout(TIMEOUT, child.wait_with_output()).await;
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    let out = match out {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(SimError::Failed(e.to_string())),
        Err(_) => return Err(SimError::Timeout(TIMEOUT)),
    };
    let v: Value = serde_json::from_str(&text).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        SimError::Failed(format!("devicectl {} failed: {}", args.join(" "), err.trim()))
    })?;
    if !out.status.success() {
        let msg = v.pointer("/error/userInfo/NSLocalizedDescription/string").and_then(Value::as_str);
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(SimError::Failed(msg.map_or_else(|| err.trim().to_string(), str::to_string)));
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

/// How long waking one device may take (it may be locked or just being unplugged).
const WAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Physical iOS devices paired with this Mac (simulators are listed by simctl). The tunnel to a
/// plugged-in device nobody is using may be closed: asking the device something opens it.
pub async fn list_devices() -> Result<Vec<Device>, SimError> {
    let listed = json(&["list", "devices"]).await?;
    let mut waking = tokio::task::JoinSet::new();
    for udid in asleep(&listed) {
        waking.spawn(async move {
            tokio::time::timeout(WAKE_TIMEOUT, json(&["device", "info", "details", "--device", &udid])).await.is_ok()
        });
    }
    if waking.is_empty() {
        return Ok(parse_devices(&listed));
    }
    while waking.join_next().await.is_some() {}
    Ok(parse_devices(&json(&["list", "devices"]).await.unwrap_or(listed)))
}

/// Paired real devices on a cable whose tunnel is closed.
fn asleep(result: &Value) -> Vec<String> {
    let at = |d: &Value, new: &str, old: &str| {
        d.pointer(new).or_else(|| d.pointer(old)).and_then(Value::as_str).unwrap_or_default().to_string()
    };
    let on_cable = |d: &Value| {
        at(d, "/properties/connection/transportType", "/connectionProperties/transportType") == "wired"
            && at(d, "/properties/connection/state", "/connectionProperties/tunnelState") == "disconnected"
    };
    let all = result.get("devices").and_then(Value::as_array).into_iter().flatten();
    let cabled: Vec<String> =
        all.filter(|d| on_cable(d)).map(|d| at(d, "/properties/hardware/udid", "/hardwareProperties/udid")).collect();
    parse_devices(result).into_iter().filter(|d| d.paired && cabled.contains(&d.udid)).map(|d| d.udid).collect()
}

/// Xcode 27.2 moves the device's fields into `properties` and calls the older groups deprecated:
/// each field is looked up in the new place first, then in the old one. Where the new layout
/// keeps the tunnel address and Developer Mode is not known yet (only a real device shows
/// them), so those two are read from the old groups.
pub fn parse_devices(result: &Value) -> Vec<Device> {
    let s = |v: &Value, paths: &[&str]| {
        paths
            .iter()
            .filter_map(|p| v.pointer(p).and_then(Value::as_str))
            .find(|x| !x.is_empty())
            .unwrap_or_default()
            .to_string()
    };
    result
        .get("devices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| s(d, &["/properties/hardware/reality", "/hardwareProperties/reality"]) == "physical")
        .filter(|d| s(d, &["/properties/hardware/platform", "/hardwareProperties/platform"]) == "iOS")
        .map(|d| {
            let tunnel = s(d, &["/connectionProperties/tunnelIPAddress"]);
            let connected = s(d, &["/properties/connection/state", "/connectionProperties/tunnelState"]) == "connected";
            let pairing = s(d, &["/properties/connection/pairingState", "/connectionProperties/pairingState"]);
            Device {
                udid: s(d, &["/properties/hardware/udid", "/hardwareProperties/udid"]),
                name: s(d, &["/properties/state/name", "/deviceProperties/name"]),
                model: s(d, &["/properties/hardware/marketingName", "/hardwareProperties/marketingName"]),
                os_version: s(
                    d,
                    &["/properties/software/osVersionNumber/stringValue", "/deviceProperties/osVersionNumber"],
                ),
                // A tunnel exists only to a paired device.
                paired: pairing == "paired" || (pairing.is_empty() && connected),
                connected,
                tunnel_ip: (!tunnel.is_empty()).then_some(tunnel),
                developer_mode: s(d, &["/deviceProperties/developerModeStatus"]) == "enabled",
            }
        })
        .filter(|d| !d.udid.is_empty())
        .collect()
}

/// Opens the Settings app on a real device, so the person can trust the developer or turn
/// on Developer Mode (those taps cannot be automated: Apple requires a person).
pub async fn open_settings(udid: &str) -> Result<(), SimError> {
    json(&["device", "process", "launch", "--device", udid, "com.apple.Preferences"]).await.map(|_| ())
}

/// Bundle ids installed on the device: one app, or with `all` also the built-in ones.
pub async fn apps(udid: &str, bundle: Option<&str>, all: bool) -> Result<Vec<String>, SimError> {
    let mut args = vec!["device", "info", "apps", "--device", udid];
    if let Some(b) = bundle {
        args.extend(["--bundle-id", b]);
    }
    if all {
        args.push("--include-all-apps");
    }
    let v = json(&args).await?;
    Ok(v.get("apps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("bundleIdentifier").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// The version of one app, `None` when the device does not say.
pub async fn app_version(udid: &str, bundle: &str) -> Result<Option<String>, SimError> {
    let args = ["device", "info", "apps", "--device", udid, "--bundle-id", bundle, "--include-all-apps"];
    let v = json(&args).await?;
    let version = v.pointer("/apps/0/version").and_then(Value::as_str);
    Ok(version.filter(|v| !v.is_empty()).map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_physical_devices_only() {
        let v: Value = serde_json::from_str(
            r#"{"devices":[
              {"hardwareProperties":{"udid":"00008101-000A1B2C3D4E001E","reality":"physical","platform":"iOS","marketingName":"iPad (10th generation)"},
               "connectionProperties":{"tunnelState":"connected","tunnelIPAddress":"fdb7:bcdc:afd::1"},
               "deviceProperties":{"name":"Test iPad","osVersionNumber":"27.2.1","developerModeStatus":"enabled"}},
              {"hardwareProperties":{"udid":"00008110-000F5E4D3C2B001E","reality":"physical","platform":"iOS","marketingName":"iPhone 13"},
               "connectionProperties":{"tunnelState":"unavailable"},
               "deviceProperties":{"name":"Phone","osVersionNumber":"27.0","developerModeStatus":"enabled"}},
              {"hardwareProperties":{"udid":"11112222","reality":"simulated","platform":"iOS"},
               "connectionProperties":{"tunnelState":"connected"},"deviceProperties":{"name":"Sim"}}
            ]}"#,
        )
        .unwrap();
        let d = parse_devices(&v);
        assert_eq!(d.len(), 2);
        assert!(d[0].connected && d[0].developer_mode);
        assert_eq!(d[0].tunnel_ip.as_deref(), Some("fdb7:bcdc:afd::1"));
        assert_eq!(d[0].info().model, "iPad (10th generation)");
        assert!(!d[1].connected && d[1].tunnel_ip.is_none());
    }

    fn one(json: &str) -> Device {
        let v: Value = serde_json::from_str(&format!(r#"{{"devices":[{json}]}}"#)).unwrap();
        let mut d = parse_devices(&v);
        assert_eq!(d.len(), 1, "{d:?}");
        d.remove(0)
    }

    const NEW: &str = r#""properties":{
        "hardware":{"udid":"00001111-000000000000000A","reality":"physical","platform":"iOS","marketingName":"iPhone 18"},
        "connection":{"pairingState":"paired","state":"connected"},
        "state":{"name":"Test Phone"},
        "software":{"osVersionNumber":{"stringValue":"27.2"}}}"#;

    #[test]
    fn parses_the_new_properties_layout() {
        let d = one(&format!("{{{NEW}}}"));
        assert_eq!((d.name.as_str(), d.model.as_str(), d.os_version.as_str()), ("Test Phone", "iPhone 18", "27.2"));
        assert_eq!(d.udid, "00001111-000000000000000A");
        assert!(d.paired && d.connected);
    }

    #[test]
    fn old_layout_fills_what_the_new_one_lacks() {
        let d = one(&format!(
            r#"{{{NEW},"connectionProperties":{{"tunnelIPAddress":"fd00::1"}},"deviceProperties":{{"developerModeStatus":"enabled"}}}}"#
        ));
        assert_eq!(d.tunnel_ip.as_deref(), Some("fd00::1"));
        assert!(d.developer_mode && d.ready());
        assert!(d.info().status.is_online());
    }

    #[test]
    fn a_plugged_in_device_with_a_closed_tunnel_is_woken() {
        let dev = |udid: &str, state: &str, transport: &str| {
            format!(
                r#"{{"hardwareProperties":{{"udid":"{udid}","reality":"physical","platform":"iOS"}},
                    "connectionProperties":{{"pairingState":"paired","tunnelState":"{state}","transportType":"{transport}"}}}}"#
            )
        };
        let json = format!(
            r#"{{"devices":[{},{},{}]}}"#,
            dev("IDLE", "disconnected", "wired"),
            dev("USED", "connected", "wired"),
            dev("AWAY", "unavailable", "")
        );
        assert_eq!(asleep(&serde_json::from_str(&json).unwrap()), vec!["IDLE"]);
    }

    #[test]
    fn unready_devices_are_kept() {
        let d = one(
            r#"{"hardwareProperties":{"udid":"00001111-000000000000000B","reality":"physical","platform":"iOS","marketingName":"iPad"},
                "connectionProperties":{"pairingState":"paired","tunnelState":"connected","tunnelIPAddress":"fd00::2"},
                "deviceProperties":{"name":"Test iPad","osVersionNumber":"27.0","developerModeStatus":"disabled"}}"#,
        );
        assert!(d.paired && d.connected && !d.ready());
        assert!(!d.info().status.is_online());
        assert_eq!(d.info().status.label(), "needs setup", "plugged in, unlike an offline one");
    }
}
