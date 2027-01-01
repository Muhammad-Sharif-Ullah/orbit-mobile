//! `orbit devices`, `orbit doctor`, `orbit inspect`: everything that talks to devices but does
//! not run flows.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use orbit_adb::Adb;
use orbit_android::{AndroidDriver, list_devices};
use orbit_core::DeviceInfo;
use orbit_driver::Driver;
use orbit_ios::{IosDriver, IosHost, Target};
use orbit_mock::MockDevice;
use orbit_studio::power::{Machine, Power};

use crate::power::off;
use crate::ui::Ui;
use crate::{EXIT_INFRA, EXIT_PASS};

/// Booted iOS simulators and connected iOS devices; none when Xcode is missing (any OS other
/// than macOS).
pub async fn booted_simulators() -> Vec<Target> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let (targets, slow) = orbit_ios::list_targets().await;
    if let Some(slow) = slow {
        eprintln!("warning: {slow}");
    }
    targets
}

/// An iOS simulator or device named by UDID or by its name.
pub fn find_simulator<'a>(targets: &'a [Target], wanted: &str) -> Option<&'a Target> {
    orbit_ios::find_target(targets, wanted)
}

pub async fn devices(json: bool, health: bool, all: bool, ui: Ui) -> anyhow::Result<u8> {
    let host = Arc::new(IosHost::new());
    let known = if all { Machine::new(Arc::clone(&host)).known().await.0 } else { Vec::new() };
    let sims = booted_simulators().await;
    let unready = crate::ios_setup::unready().await;
    let adb = Adb::discover();
    let list = match &adb {
        Ok(adb) => list_devices(adb).await.context("listing devices with adb")?,
        Err(e) if sims.is_empty() && unready.is_empty() && known.is_empty() => {
            eprintln!("{} {e}", ui.red("error:"));
            return Ok(EXIT_INFRA);
        }
        Err(e) => {
            if all {
                eprintln!("{} {e}", ui.yellow("warning:"));
            }
            Vec::new()
        }
    };
    let mut rows = Vec::new();
    // With --all every name is one that `-d` and `run_on` take, also for an emulator.
    let as_named = |mut info: DeviceInfo| {
        if let Some(k) = known.iter().find(|k| k.on.as_ref().is_some_and(|on| on.id == info.id)) {
            info.name.clone_from(&k.name);
        }
        info
    };
    for info in list.iter().cloned().chain(sims.iter().map(Target::info)).map(as_named) {
        let h = if health && info.status.is_online() {
            let d: Arc<dyn Driver> = match (&adb, info.platform) {
                (_, orbit_core::Platform::Ios) => match find_simulator(&sims, info.id.as_str()) {
                    Some(s) => Arc::new(IosDriver::new(Arc::clone(&host), s.clone())),
                    None => continue,
                },
                (Ok(adb), _) => Arc::new(AndroidDriver::new(adb.clone(), info.id.as_str())),
                (Err(_), _) => continue,
            };
            tokio::time::timeout(Duration::from_secs(20), d.health()).await.ok().and_then(Result::ok)
        } else {
            None
        };
        rows.push((info, h));
    }
    // What each iPhone or iPad that is not ready still needs.
    let mut next = std::collections::HashMap::new();
    for device in &unready {
        let steps = crate::ios_setup::steps(device).await;
        if let Some(step) = orbit_studio::setup::current(&steps) {
            next.insert(device.udid.clone(), format!("{}: {}", step.title, step.help.join(" ")));
        }
        rows.push((device.info(), None));
    }
    if json {
        for (info, h) in &rows {
            let v = serde_json::json!({
                "id": info.id.as_str(),
                "platform": info.platform.label().to_lowercase(),
                "status": info.status.label(),
                "name": info.name,
                "model": info.model,
                "os_version": info.os_version,
                "emulator": info.is_emulator,
                "health": h.as_ref().map(|h| serde_json::json!({
                    "usable": h.is_usable(),
                    "battery_percent": h.battery_percent,
                    "screen_on": h.screen_on,
                    "locked": h.locked,
                    "warnings": h.warnings,
                })),
            });
            println!("{v}");
        }
        for k in off(&known) {
            let v = serde_json::json!({
                "id": k.id,
                "platform": k.platform().label().to_lowercase(),
                "status": "off",
                "name": k.name,
                "model": "",
                "os_version": k.os,
                "emulator": true,
                "health": null,
            });
            println!("{v}");
        }
        return Ok(EXIT_PASS);
    }
    if rows.is_empty() && off(&known).next().is_none() {
        eprintln!("{}", no_devices(std::env::consts::OS));
        return Ok(EXIT_INFRA);
    }
    for (info, h) in &rows {
        let status = if info.status.is_online() { ui.green("online") } else { ui.yellow(info.status.label()) };
        print!(
            "{:<24} {:<8} {:<28} {} {:<6}",
            info.id.as_str(),
            status,
            info.name,
            info.platform.label(),
            info.os_version
        );
        if let Some(h) = h {
            let usable = if h.is_usable() { ui.green("ready") } else { ui.red("not ready") };
            print!(" {usable}");
            if let Some(b) = h.battery_percent {
                print!(" battery {b}%");
            }
        }
        println!();
        if !info.status.is_online() {
            let hint = next.get(info.id.as_str()).map(String::as_str).or(info.status.hint());
            println!("    {}", hint.unwrap_or("check the device"));
        }
        if let Some(h) = h {
            for w in &h.warnings {
                println!("    {} {w}", ui.yellow("warning:"));
            }
        }
    }
    for k in off(&known) {
        let status = ui.dim("off");
        println!("{:<24} {status:<8} {:<28} {} {:<6}", k.id, k.name, k.platform().label(), k.os);
    }
    Ok(EXIT_PASS)
}

/// Check the whole setup and say how to fix each problem.
pub async fn doctor(ui: Ui) -> anyhow::Result<u8> {
    let mut problems = 0;
    let ok = |s: &str| println!("{} {s}", ui.green("✓"));
    let bad = |s: &str, fix: &str| println!("{} {s}\n    fix: {fix}", ui.red("✗"));

    println!("orbit {}", env!("CARGO_PKG_VERSION"));
    let adb = match Adb::discover() {
        Ok(a) => {
            ok(&format!("adb found at {}", a.binary().display()));
            Some(a)
        }
        Err(e) => {
            problems += 1;
            bad("adb not found", &e.to_string());
            None
        }
    };
    if let Some(adb) = adb {
        match adb.version().await {
            Ok(v) => ok(&format!("adb version {v}")),
            Err(e) => {
                problems += 1;
                bad("adb does not run", &e.to_string());
            }
        }
        match adb.start_server().await {
            Ok(()) => ok("adb server is running"),
            Err(e) => {
                problems += 1;
                bad("adb server did not start", &e.to_string());
            }
        }
        match list_devices(&adb).await {
            Ok(list) if list.is_empty() => {
                problems += 1;
                bad("no devices connected", "connect a phone with USB debugging enabled, or start an emulator");
            }
            Ok(list) => {
                for info in list {
                    if !info.status.is_online() {
                        problems += 1;
                        bad(
                            &format!("{} is {:?}", info.id, info.status).to_lowercase(),
                            info.status.hint().unwrap_or("check the device"),
                        );
                        continue;
                    }
                    let d = AndroidDriver::new(adb.clone(), info.id.as_str());
                    match tokio::time::timeout(Duration::from_secs(20), d.health()).await {
                        Ok(Ok(h)) if h.is_usable() => {
                            ok(&format!("{} ({}, Android {}) is ready", info.id, info.name, info.os_version));
                            for w in h.warnings {
                                println!("    {} {w}", ui.yellow("warning:"));
                            }
                            // Not a problem when it falls back: runs still work, just slower.
                            println!("    agent: {}", d.agent_status().await);
                            let _ = d.close().await;
                        }
                        Ok(Ok(h)) => {
                            problems += 1;
                            bad(&format!("{} is not ready", info.id), &h.warnings.join("; "));
                        }
                        Ok(Err(e)) => {
                            problems += 1;
                            bad(&format!("{} health check failed", info.id), &e.to_string());
                        }
                        Err(_) => {
                            problems += 1;
                            bad(
                                &format!("{} did not answer within 20s", info.id),
                                "reconnect the device or restart the emulator",
                            );
                        }
                    }
                }
            }
            Err(e) => {
                problems += 1;
                bad("could not list devices", &e.to_string());
            }
        }
    }
    if cfg!(target_os = "macos") {
        match orbit_ios::list_devices().await {
            Ok(devices) => {
                ok(&format!("Xcode's device tools work ({} real iPhone(s) or iPad(s) known)", devices.len()));
                for device in &devices {
                    let (lines, problem) =
                        crate::ios_setup::report(&device.name, &crate::ios_setup::steps(device).await);
                    problems += u32::from(problem);
                    for line in lines {
                        println!("{line}");
                    }
                }
            }
            // Only people who test on iOS need Xcode.
            Err(_) => println!("iOS: skipped (Xcode 15 or newer is not installed; only iOS testing needs it)"),
        }
    }
    let target = Path::new("orbit-artifacts");
    match std::fs::create_dir_all(target).and_then(|()| std::fs::write(target.join(".write-test"), b"")) {
        Ok(()) => {
            let _ = std::fs::remove_file(target.join(".write-test"));
            ok("artifact directory ./orbit-artifacts is writable");
        }
        Err(e) => {
            problems += 1;
            bad(
                &format!("cannot write ./orbit-artifacts: {e}"),
                "run from a writable directory or pass --artifacts-dir",
            );
        }
    }
    if problems == 0 {
        println!("\n{}", ui.green("All good."));
        Ok(EXIT_PASS)
    } else {
        println!("\n{}", ui.red(&format!("{problems} problem(s) found.")));
        Ok(EXIT_INFRA)
    }
}

/// Pick a device: the given serial, or the only online device.
pub async fn pick_device(serial: Option<&str>) -> anyhow::Result<(Arc<dyn Driver>, DeviceInfo)> {
    if let Some(wanted) = serial {
        let sims = booted_simulators().await;
        if let Some(sim) = find_simulator(&sims, wanted) {
            return Ok((Arc::new(IosDriver::new(Arc::new(IosHost::new()), sim.clone())), sim.info()));
        }
        if let Some(why) = crate::ios_setup::why_not_ready(wanted).await {
            bail!("{why}");
        }
    }
    // Without a name: the only device that is on, Android or a running simulator.
    let adb = Adb::discover();
    if serial.is_none() {
        let sims = booted_simulators().await;
        let android = match &adb {
            Ok(adb) => list_devices(adb).await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let mut ids: Vec<String> = android.iter().filter(|d| d.status.is_online()).map(|d| d.id.to_string()).collect();
        ids.extend(sims.iter().map(|s| s.info().id.to_string()));
        match (ids.as_slice(), sims.as_slice()) {
            ([_], [sim]) => return Ok((Arc::new(IosDriver::new(Arc::new(IosHost::new()), sim.clone())), sim.info())),
            ([], _) => {
                bail!("no device is on; connect one, start an emulator or a simulator, then check with `orbit devices`")
            }
            ([_], []) => {}
            (many, _) => bail!("{} devices are on ({}); choose one with --device", many.len(), many.join(", ")),
        }
    }
    let adb = adb?;
    let list = list_devices(&adb).await?;
    let online: Vec<&DeviceInfo> = list.iter().filter(|d| d.status.is_online()).collect();
    let info = match serial {
        Some(s) => match list.iter().find(|d| d.id.as_str() == s) {
            Some(d) if d.status.is_online() => d,
            Some(d) => bail!("{s} is {:?}: {}", d.status, d.status.hint().unwrap_or("check the device")),
            None => bail!("no device {s}; `orbit devices` lists the connected ones"),
        },
        None => match online.as_slice() {
            [one] => one,
            [] => bail!("no online device; connect one or start an emulator, then check with `orbit devices`"),
            many => bail!(
                "{} devices are connected ({}); choose one with --device",
                many.len(),
                many.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(", ")
            ),
        },
    };
    Ok((Arc::new(AndroidDriver::new(adb.clone(), info.id.as_str())), info.clone()))
}

/// What `orbit inspect` prints.
#[derive(Debug, Clone, Copy)]
pub enum Show {
    Elements {
        json: bool,
        all: bool,
    },
    /// The elements without an ID or label, for the app's developers.
    MissingLabels,
}

pub async fn inspect(device: Option<&str>, mock: Option<&Path>, what: Show, ui: Ui) -> anyhow::Result<u8> {
    let (json, all) = match what {
        Show::Elements { json, all } => (json, all),
        Show::MissingLabels => (false, false),
    };
    let driver: Arc<dyn Driver> = match mock {
        Some(spec) => {
            let app = orbit_mock::load_spec(spec).with_context(|| format!("loading mock app {}", spec.display()))?;
            let package = app.package.clone();
            let dev = MockDevice::new("mock-1").with_app(app);
            // A simulated device starts on its launcher; show the app's first screen instead.
            dev.launch_app(&package, &orbit_driver::LaunchOptions::default()).await?;
            Arc::new(dev)
        }
        None => pick_device(device).await?.0,
    };
    let started = tokio::time::Instant::now();
    // On iOS this may also start the helper (10-20 s, more on a busy Mac), and the first time on
    // a real iPhone or iPad build and install it.
    let ios = driver.platform() == orbit_core::Platform::Ios;
    let real_ios = ios && driver.device_info().await.is_ok_and(|info| !info.is_emulator);
    let limit = Duration::from_secs(match (ios, real_ios) {
        (_, true) => 15 * 60,
        (true, false) => 120,
        _ => 30,
    });
    let h = tokio::time::timeout(limit, driver.hierarchy())
        .await
        .with_context(|| format!("reading the screen took over {}s; is the device responsive?", limit.as_secs()))??;
    let took = started.elapsed();
    if matches!(what, Show::MissingLabels) {
        let list = orbit_studio::tree::missing_labels(&h);
        print!("{}", orbit_studio::tree::missing_report(&h, &list, driver.platform()));
        return Ok(EXIT_PASS);
    }
    if json {
        for (i, e) in h.nodes.iter().enumerate() {
            if !all && !h.is_visible(i) {
                continue;
            }
            let mut v = serde_json::to_value(e)?;
            if let Some(o) = v.as_object_mut() {
                o.insert("index".into(), i.into());
                o.insert("visible".into(), h.is_visible(i).into());
                o.insert("selector".into(), orbit_flow::suggest::selector_for(&h, i).into());
            }
            println!("{v}");
        }
        return Ok(EXIT_PASS);
    }
    println!(
        "{} {}x{} · {} elements · read in {} ms{}",
        driver.id(),
        h.screen.width,
        h.screen.height,
        h.nodes.len(),
        took.as_millis(),
        h.foreground_package().map(|p| format!(" · app {p}")).unwrap_or_default()
    );
    for (i, e) in h.nodes.iter().enumerate() {
        let interesting = !e.id.is_empty()
            || !e.text.is_empty()
            || !e.desc.is_empty()
            || !e.hint.is_empty()
            || e.clickable
            || e.scrollable;
        if !all && (!h.is_visible(i) || !interesting) {
            continue;
        }
        let indent = "  ".repeat(usize::from(e.depth.min(12)));
        let mut flags = Vec::new();
        for (on, name) in [
            (e.clickable, "clickable"),
            (e.scrollable, "scrollable"),
            (!e.enabled, "disabled"),
            (e.checked, "checked"),
            (e.focused, "focused"),
        ] {
            if on {
                flags.push(name);
            }
        }
        let flags = if flags.is_empty() { String::new() } else { format!(" [{}]", flags.join(",")) };
        let sel =
            orbit_flow::suggest::selector_for(&h, i).map(|s| format!("  {} {s}", ui.green("→"))).unwrap_or_default();
        println!("{indent}{}{flags}{sel}", e.describe());
    }
    Ok(EXIT_PASS)
}

/// What to do when nothing is connected, for this computer.
fn no_devices(os: &str) -> String {
    let mut out = String::from("No devices. How to connect one:\n");
    for g in orbit_studio::setup::connect_guides(os) {
        out.push_str(&format!("\n{}\n", g.title));
        for (i, s) in g.steps.iter().enumerate() {
            let mark = if g.works { format!("{}.", i + 1) } else { "!".into() };
            out.push_str(&format!("  {mark} {}\n", s.replace("Press Refresh Devices", "Run `orbit devices` again")));
        }
    }
    out
}
