//! `xcrun simctl`, with a timeout on every call.

use std::process::Stdio;
use std::time::Duration;

use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Platform};
use tokio::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum SimError {
    #[error("{0}")]
    Missing(String),
    #[error("simctl timed out after {0:?}")]
    Timeout(Duration),
    #[error("{0}")]
    Failed(String),
}

pub async fn run(args: &[&str], timeout: Duration) -> Result<String, SimError> {
    let mut cmd = Command::new("xcrun");
    cmd.arg("simctl").args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| {
        SimError::Missing(format!(
            "cannot run xcrun ({e}); iOS simulators need Xcode on macOS: install it and run `xcode-select --install`"
        ))
    })?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = err.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(" ");
            Err(SimError::Failed(if msg.is_empty() { format!("simctl {} failed", args.join(" ")) } else { msg }))
        }
        Ok(Err(e)) => Err(SimError::Failed(e.to_string())),
        Err(_) => Err(SimError::Timeout(timeout)),
    }
}

/// Stdout of `program args…`, with a timeout.
pub async fn tool_output(program: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| format!("cannot run {program} ({e}); install Xcode"))?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        Ok(Ok(out)) => {
            Err(format!("{program} {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("{program} {} did not finish within {timeout:?}", args.join(" "))),
    }
}

/// `xcrun <args>` stdout.
pub async fn xcrun_output(args: &[&str], timeout: Duration) -> Result<String, String> {
    tool_output("xcrun", args, timeout).await
}

/// The version in the `Info.plist` of an installed app.
pub async fn bundle_version(bundle: &std::path::Path) -> Option<String> {
    let plist = bundle.join("Info.plist");
    let args = ["-extract", "CFBundleShortVersionString", "raw", "-o", "-", plist.to_str()?];
    let out = tool_output("plutil", &args, Duration::from_secs(5)).await.ok()?;
    let v = out.trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// The active Xcode's Developer folder (`DEVELOPER_DIR`, else `xcode-select -p`).
pub async fn developer_dir() -> Result<String, String> {
    if let Some(d) = std::env::var_os("DEVELOPER_DIR") {
        return Ok(d.to_string_lossy().into_owned());
    }
    tool_output("xcode-select", &["-p"], Duration::from_secs(10)).await
}

/// A simulator as `simctl list` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simulator {
    pub udid: String,
    pub name: String,
    /// "27.2" from the runtime id `...SimRuntime.iOS-27-2`.
    pub os_version: String,
    pub booted: bool,
}

impl Simulator {
    pub fn info(&self) -> DeviceInfo {
        let status = if self.booted { DeviceStatus::Online } else { DeviceStatus::Offline };
        let mut info = DeviceInfo::bare(DeviceId::new(&self.udid), Platform::Ios, status);
        info.name.clone_from(&self.name);
        info.model.clone_from(&self.name);
        info.os_version.clone_from(&self.os_version);
        info.is_emulator = true;
        info.tags.push("simulator".into());
        info
    }
}

/// Long enough for a busy Mac: right after a simulator starts, listing took over 20 s on GitHub's.
const LIST_TIMEOUT: Duration = Duration::from_secs(60);

/// What to tell the person when the simulators could not be listed in time.
pub fn too_slow(e: &SimError) -> Option<String> {
    let SimError::Timeout(after) = e else { return None };
    Some(format!(
        "this Mac did not list its iOS simulators within {} s, so they are missing here: it may be busy; close other programs or wait a little, then try again",
        after.as_secs()
    ))
}

/// Every available iOS simulator (booted or not), from `simctl list devices --json`.
pub async fn list_simulators() -> Result<Vec<Simulator>, SimError> {
    let json = run(&["list", "devices", "--json"], LIST_TIMEOUT).await?;
    parse_list(&json).map_err(SimError::Failed)
}

pub fn parse_list(json: &str) -> Result<Vec<Simulator>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("unexpected simctl output: {e}"))?;
    let mut out = Vec::new();
    let Some(devices) = v.get("devices").and_then(|d| d.as_object()) else {
        return Err("unexpected simctl output: no \"devices\"".into());
    };
    for (runtime, list) in devices {
        let Some(version) = runtime.rsplit_once(".iOS-").map(|(_, v)| v.replace('-', ".")) else {
            continue; // watchOS, tvOS, visionOS
        };
        for d in list.as_array().into_iter().flatten() {
            if d.get("isAvailable").and_then(|a| a.as_bool()) == Some(false) {
                continue;
            }
            let field = |k: &str| d.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            out.push(Simulator {
                udid: field("udid"),
                name: field("name"),
                os_version: version.clone(),
                booted: field("state") == "Booted",
            });
        }
    }
    out.sort_by(|a, b| (!a.booted, &a.name).cmp(&(!b.booted, &b.name)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slow Mac must not look like a Mac without devices; no Xcode is nothing to warn about.
    #[test]
    fn only_a_list_that_took_too_long_is_told() {
        let told = too_slow(&SimError::Timeout(LIST_TIMEOUT)).unwrap_or_default();
        assert!(told.contains("60 s") && told.contains("try again"), "{told}");
        assert_eq!(too_slow(&SimError::Missing("no xcrun".into())), None);
        assert_eq!(too_slow(&SimError::Failed("no simctl".into())), None);
    }

    #[test]
    fn parses_simctl_list() {
        let json = r#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-27-2":[
                {"udid":"A","name":"iPhone 18 Pro","state":"Booted","isAvailable":true},
                {"udid":"B","name":"iPad","state":"Shutdown","isAvailable":true},
                {"udid":"C","name":"Broken","state":"Shutdown","isAvailable":false}],
            "com.apple.CoreSimulator.SimRuntime.watchOS-12-0":[
                {"udid":"W","name":"Watch","state":"Booted","isAvailable":true}]}}"#;
        let sims = parse_list(json).unwrap();
        assert_eq!(sims.len(), 2);
        assert_eq!(
            sims[0],
            Simulator { udid: "A".into(), name: "iPhone 18 Pro".into(), os_version: "27.2".into(), booted: true }
        );
        assert!(!sims[1].booted);
        let info = sims[0].info();
        assert_eq!(info.platform, Platform::Ios);
        assert!(info.is_emulator && info.tags.contains(&"simulator".to_string()));
        assert!(parse_list("nope").is_err());
    }
}
