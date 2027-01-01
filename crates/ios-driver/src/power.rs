//! Starting simulators, turning them off, and showing their window.

use std::path::Path;
use std::time::Duration;

use crate::simctl::{SimError, developer_dir, run, tool_output};

const CALL: Duration = Duration::from_secs(60);
/// Device Hub was seen to crash a few seconds after it was asked for a window (Xcode 27.3).
const HUB_SETTLES: Duration = Duration::from_secs(3);

/// What simctl calls a simulator that is on, or about to be.
const ON: [&str; 2] = ["Booted", "Booting"];

/// The state `simctl list devices --json` gives for a simulator.
fn state_in(json: &str, udid: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut all = v["devices"].as_object()?.values().filter_map(|d| d.as_array()).flatten();
    all.find(|d| d["udid"] == udid)?["state"].as_str().map(str::to_string)
}

/// Start the simulator, without a window. `false`: it was on, or someone else was starting it.
///
/// Let this finish even when the person stops the run: only its answer tells who started it.
pub async fn boot(udid: &str) -> Result<bool, SimError> {
    // Asked first: with Xcode 27.3 `simctl boot` succeeds also when the simulator is on.
    let listed = run(&["list", "devices", "--json"], CALL).await?;
    if state_in(&listed, udid).is_some_and(|s| ON.contains(&s.as_str())) {
        return Ok(false);
    }
    changed(run(&["boot", udid], CALL).await, &ON)
}

/// Wait until a simulator that was booted has finished starting.
pub async fn wait_until_ready(udid: &str, limit: Duration) -> Result<(), SimError> {
    match run(&["bootstatus", udid], limit).await {
        Err(SimError::Timeout(_)) => Err(SimError::Failed(format!(
            "the simulator did not finish starting within {} s; close other programs or start it once in Xcode, then try again",
            limit.as_secs()
        ))),
        r => r.map(drop),
    }
}

/// Turn the simulator off. What is installed and stored on it stays.
pub async fn shutdown(udid: &str) -> Result<(), SimError> {
    changed(run(&["shutdown", udid], CALL).await, &["Shutdown"]).map(drop)
}

/// `false` when simctl refused because the simulator already is in one of the `wanted` states.
fn changed(r: Result<String, SimError>, wanted: &[&str]) -> Result<bool, SimError> {
    let is_so = |m: &str| m.split_once("current state: ").is_some_and(|(_, s)| wanted.iter().any(|w| s.starts_with(w)));
    match r {
        Err(SimError::Failed(m)) if is_so(&m) => Ok(false),
        r => r.map(|_| true),
    }
}

/// Show the window of a simulator that is on.
pub async fn show_window(udid: &str) -> Result<(), SimError> {
    let developer = developer_dir().await.map_err(SimError::Failed)?;
    let developer = Path::new(&developer);
    let has_hub = developer.parent().is_some_and(|c| c.join(DEVICE_HUB).exists());
    let args = window_command(developer, udid, has_hub);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let open = || async { tool_output("open", &args, CALL).await.map_err(SimError::Failed) };
    open().await?;
    if has_hub {
        tokio::time::sleep(HUB_SETTLES).await;
        if tool_output("pgrep", &["-x", "DeviceHub"], CALL).await.is_err() {
            open().await?;
        }
    }
    Ok(())
}

/// In Xcode's `Contents` folder. Xcode 27 has it in place of the Simulator app.
const DEVICE_HUB: &str = "Applications/DeviceHub.app";

/// The arguments of `open` that show the simulator's window.
fn window_command(developer: &Path, udid: &str, has_device_hub: bool) -> Vec<String> {
    let app = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
    if has_device_hub {
        let hub = developer.parent().unwrap_or(developer).join(DEVICE_HUB);
        vec!["-a".into(), app(hub), format!("devices://device/open?id={udid}")]
    } else {
        let simulator = developer.join("Applications/Simulator.app");
        vec!["-a".into(), app(simulator), "--args".into(), "-CurrentDeviceUDID".into(), udid.into()]
    }
}

/// Something that differs between two starts of the same simulator. `None` when it is off.
pub async fn boot_mark(udid: &str) -> Option<String> {
    // `LC_ALL`: the same text from a terminal and from the app, whatever the computer's language.
    let ps = ["LC_ALL=C", "ps", "-axww", "-o", "lstart=,command="];
    mark_in(&tool_output("env", &ps, CALL).await.ok()?, udid)
}

/// The start time of the simulator's own first process, from `ps -axo lstart=,command=`.
fn mark_in(ps: &str, udid: &str) -> Option<String> {
    let folder = format!("/{udid}/");
    ps.lines()
        .find_map(|l| l.split_once("launchd_sim ").filter(|(_, rest)| rest.contains(&folder)))
        .map(|(start, _)| start.trim().to_string())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// With `/` between folders also where the tests run on Windows.
    fn window_args(has_hub: bool) -> Vec<String> {
        let args = window_command(Path::new("/X.app/Contents/Developer"), "U-1", has_hub);
        args.iter().map(|a| a.replace('\\', "/")).collect()
    }

    #[test]
    fn device_hub_gets_the_address_of_the_simulator() {
        assert_eq!(
            window_args(true),
            ["-a", "/X.app/Contents/Applications/DeviceHub.app", "devices://device/open?id=U-1"]
        );
    }

    #[test]
    fn an_older_xcode_has_the_simulator_app() {
        assert_eq!(
            window_args(false),
            ["-a", "/X.app/Contents/Developer/Applications/Simulator.app", "--args", "-CurrentDeviceUDID", "U-1"]
        );
    }

    #[test]
    fn nothing_to_do_counts_as_done() {
        let e = |m: &str| Err(SimError::Failed(m.into()));
        assert!(!changed(e("Unable to shutdown device in current state: Shutdown"), &["Shutdown"]).unwrap());
        assert!(changed(e("Invalid device: U-1"), &["Shutdown"]).is_err());
        assert!(changed(Ok(String::new()), &["Shutdown"]).unwrap());
    }

    /// Only a simulator that this call turned on may be turned off again.
    #[test]
    fn one_that_is_on_or_starting_was_not_started_here() {
        let e = |m: &str| changed(Err(SimError::Failed(m.into())), &ON);
        assert!(!e("Unable to boot device in current state: Booted").unwrap());
        assert!(!e("Unable to boot device in current state: Booting").unwrap());
        assert!(e("Unable to boot device in current state: Shutting Down").is_err());
        assert!(changed(Ok(String::new()), &ON).unwrap());
    }

    #[test]
    fn the_state_is_that_of_the_simulator_asked_for() {
        let json = r#"{"devices":{"iOS-26-4":[{"udid":"A","state":"Booting"}],
            "iOS-27-2":[{"udid":"B","state":"Shutdown"},{"udid":"C","state":"Booted"}]}}"#;
        let state = |udid| state_in(json, udid);
        assert_eq!(state("A").as_deref(), Some("Booting"));
        assert_eq!(state("B").as_deref(), Some("Shutdown"));
        assert_eq!(state("C").as_deref(), Some("Booted"));
        assert_eq!((state("D"), state_in("nope", "A")), (None, None));
    }

    #[test]
    fn the_mark_is_the_start_time_of_the_simulator_itself() {
        let ps = "Thu Dec 31 09:00:00 2026     /usr/bin/other /Devices/U-1/data\n\
                  Thu Dec 31 10:26:30 2026     launchd_sim /Library/CoreSimulator/Devices/U-1/data/var/run/x\n\
                  Thu Dec 31 10:30:00 2026     launchd_sim /Library/CoreSimulator/Devices/U-2/data/var/run/x\n";
        assert_eq!(mark_in(ps, "U-1").as_deref(), Some("Thu Dec 31 10:26:30 2026"));
        assert_eq!(mark_in(ps, "U-3"), None);
    }

    /// Real start, window and stop: `ORBIT_TEST_SIMULATOR=<UDID> cargo test … -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a simulator that is off"]
    async fn a_real_simulator_starts_and_stops() {
        let udid = std::env::var("ORBIT_TEST_SIMULATOR").unwrap();
        assert_eq!(boot_mark(&udid).await, None, "the simulator is already on");
        assert!(boot(&udid).await.unwrap());
        wait_until_ready(&udid, Duration::from_secs(180)).await.unwrap();
        let first = boot_mark(&udid).await.unwrap();
        assert!(!boot(&udid).await.unwrap());
        assert_eq!(boot_mark(&udid).await.unwrap(), first, "it was not started again");
        show_window(&udid).await.unwrap();
        shutdown(&udid).await.unwrap();
        shutdown(&udid).await.unwrap();
        assert_eq!(boot_mark(&udid).await, None);
    }
}
