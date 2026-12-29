//! `orbit run`: load flows, pick devices, run, print progress, write reports.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Args;
use orbit_adb::Adb;
use orbit_android::{AndroidDriver, list_devices};
use orbit_core::{FlowStatus, RunEvent, StepStatus, format_duration, parse_duration};
use orbit_driver::Driver;
use orbit_mock::MockDevice;
use orbit_report::{Formats, RunMeta};
use orbit_runner::{EventSink, RunConfig, Video};
use orbit_scheduler::{DeviceSlot, SchedulerConfig, Strategy, expand, run_all, shard};
use tokio_util::sync::CancellationToken;

use crate::ui::Ui;
use crate::{EXIT_INFRA, EXIT_USAGE};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Flow files or directories.
    #[arg(required = true)]
    pub paths: Vec<PathBuf>,
    /// Run on this device (repeat for several). Default: every online device.
    #[arg(long = "device", short = 'd')]
    pub devices: Vec<String>,
    /// Run against a simulated app described by this YAML file instead of real devices.
    #[arg(long, value_name = "APP_YAML")]
    pub mock: Option<PathBuf>,
    /// Number of simulated devices with --mock.
    #[arg(long, default_value_t = 1, requires = "mock")]
    pub mock_devices: usize,
    /// Set a variable: --env USER=alice (overrides the flow's env).
    #[arg(long, short = 'e', value_name = "KEY=VALUE")]
    pub env: Vec<String>,
    /// Only flows with any of these tags (comma separated).
    #[arg(long, value_delimiter = ',')]
    pub tags: Vec<String>,
    /// Skip flows with any of these tags.
    #[arg(long, value_delimiter = ',')]
    pub exclude_tags: Vec<String>,
    /// Run only part of the suite: --shard 2/4 runs the second quarter (for CI machines).
    #[arg(long, value_name = "I/N")]
    pub shard: Option<String>,
    /// Run every flow on every device instead of spreading flows across devices.
    #[arg(long)]
    pub replicate: bool,
    /// Maximum flows running at once (default: one per device).
    #[arg(long)]
    pub parallel: Option<usize>,
    /// Re-run a failed flow up to N more times; a later pass is reported as flaky.
    #[arg(long, default_value_t = 0)]
    pub retries: u32,
    /// After a device or connection error, retry the flow on a different device.
    #[arg(long)]
    pub retry_other_device: bool,
    /// Stop everything after the first failure.
    #[arg(long)]
    pub fail_fast: bool,
    /// Default wait timeout for every step (overrides flow defaults), e.g. 15s.
    #[arg(long, value_name = "DURATION")]
    pub step_timeout: Option<String>,
    /// Where screenshots and reports go.
    #[arg(long, default_value = "orbit-artifacts")]
    pub artifacts_dir: PathBuf,
    /// Film every flow: one video per flow, in the artifacts directory and the HTML report.
    /// `--video=failed` keeps only the videos of flows that did not pass.
    #[arg(long, value_name = "WHICH", num_args = 0..=1, require_equals = true, default_missing_value = "all", value_parser = ["all", "failed"])]
    pub video: Option<String>,
    /// Measure the app under test while it runs: CPU, memory, data and janky frames, with
    /// possible leaks and the slowest steps (Android, and iOS simulators).
    #[arg(long)]
    pub perf: bool,
    /// Reports to write into the artifacts directory: json, junit, html, all or none.
    #[arg(long, default_value = "all")]
    pub report: String,
    /// Print events as JSON lines on stdout instead of human output.
    #[arg(long)]
    pub json: bool,
    /// Print every step, not just failures.
    #[arg(long, short = 'v')]
    pub verbose: bool,
    /// Skip the device health check before running.
    #[arg(long)]
    pub no_health_check: bool,
}

fn parse_env(pairs: &[String]) -> anyhow::Result<BTreeMap<String, String>> {
    let mut m = BTreeMap::new();
    for p in pairs {
        let Some((k, v)) = p.split_once('=') else {
            bail!("--env {p:?} must look like KEY=VALUE");
        };
        if k.is_empty() {
            bail!("--env {p:?} has an empty name");
        }
        m.insert(k.to_string(), v.to_string());
    }
    Ok(m)
}

fn parse_shard(s: &str) -> anyhow::Result<(usize, usize)> {
    let parse = || -> Option<(usize, usize)> {
        let (a, b) = s.split_once('/')?;
        let (i, n) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (n >= 1 && (1..=n).contains(&i)).then_some((i, n))
    };
    parse().with_context(|| format!("--shard {s:?} must look like I/N with 1 <= I <= N, e.g. 2/4"))
}

async fn android_slots(wanted: &[String], ui: Ui) -> anyhow::Result<Vec<DeviceSlot>> {
    // iOS simulators are used only when named: flows written for Android would not run there.
    let sims = crate::devices::booted_simulators().await;
    let host = Arc::new(orbit_ios::IosHost::new());
    let mut slots = Vec::new();
    let mut android_wanted = Vec::new();
    for w in wanted {
        match crate::devices::find_simulator(&sims, w) {
            Some(sim) => slots.push(DeviceSlot {
                driver: Arc::new(orbit_ios::IosDriver::new(Arc::clone(&host), sim.clone())),
                info: sim.info(),
            }),
            None => {
                if let Some(why) = crate::ios_setup::why_not_ready(w).await {
                    bail!("{why}");
                }
                android_wanted.push(w.clone());
            }
        }
    }
    if !wanted.is_empty() && android_wanted.is_empty() {
        return Ok(slots);
    }
    if wanted.is_empty() && !sims.is_empty() {
        eprintln!(
            "{} {} iOS simulator(s) or device(s) available; name one with -d to run on it (e.g. -d {})",
            ui.dim("note:"),
            sims.len(),
            sims[0].udid()
        );
    }
    let wanted = &android_wanted[..];
    let adb = Adb::discover()?;
    let list = list_devices(&adb).await.context("listing devices with adb")?;
    for w in wanted {
        match list.iter().find(|d| d.id.as_str() == w) {
            None => bail!("no device {w}; `orbit devices` lists the connected ones"),
            Some(d) if !d.status.is_online() => {
                bail!("{w} is {:?}: {}", d.status, d.status.hint().unwrap_or("check the device"))
            }
            Some(_) => {}
        }
    }
    for info in list {
        let chosen =
            if wanted.is_empty() { info.status.is_online() } else { wanted.iter().any(|w| w == info.id.as_str()) };
        if !chosen {
            if !info.status.is_online() && wanted.is_empty() {
                eprintln!(
                    "{} skipping {} ({:?}): {}",
                    ui.yellow("note:"),
                    info.id,
                    info.status,
                    info.status.hint().unwrap_or("check the device")
                );
            }
            continue;
        }
        let driver: Arc<dyn Driver> = Arc::new(AndroidDriver::new(adb.clone(), info.id.as_str()));
        slots.push(DeviceSlot { driver, info });
    }
    Ok(slots)
}

pub async fn run(args: RunArgs, ui: Ui, command_line: String) -> anyhow::Result<u8> {
    let env = parse_env(&args.env)?;
    let step_timeout = match &args.step_timeout {
        Some(s) => Some(parse_duration(s).map_err(|e| anyhow::anyhow!("--step-timeout: {e}"))?),
        None => None,
    };
    let formats = if args.report == "none" {
        Formats::default()
    } else {
        Formats::parse(&args.report).map_err(anyhow::Error::msg)?
    };

    // 1. Flows: load and validate everything before touching a device.
    let set = orbit_flow::load(&args.paths);
    for d in &set.diagnostics {
        if d.is_error() || args.verbose {
            eprintln!("{d}\n");
        }
    }
    if set.has_errors() {
        eprintln!("{}", ui.red(&format!("{} error(s) in flow files; nothing was run. Fix them, then run again (`orbit validate` shows the same).", set.errors())));
        return Ok(EXIT_USAGE);
    }
    let roots: Vec<PathBuf> = set
        .roots
        .iter()
        .filter(|p| {
            let Some(f) = set.flows.get(*p) else { return false };
            (args.tags.is_empty() || f.tags.iter().any(|t| args.tags.contains(t)))
                && !f.tags.iter().any(|t| args.exclude_tags.contains(t))
        })
        .cloned()
        .collect();
    let mut items = expand(&set, &roots).map_err(|e| anyhow::anyhow!("{e}. Check the data file path in the flow."))?;
    if let Some(s) = &args.shard {
        let (i, n) = parse_shard(s)?;
        items = shard(items, i, n);
    }
    if items.is_empty() {
        eprintln!("{}", ui.yellow("No flows to run (check the paths and --tags)."));
        return Ok(EXIT_USAGE);
    }

    // 2. Devices.
    let slots = match &args.mock {
        Some(spec) => {
            let mut v = Vec::new();
            for i in 1..=args.mock_devices.max(1) {
                let dev = MockDevice::from_spec(&format!("mock-{i}"), spec)
                    .with_context(|| format!("loading mock app {}", spec.display()))?;
                let info = dev.device_info().await?;
                v.push(DeviceSlot { driver: Arc::new(dev), info });
            }
            v
        }
        None => match android_slots(&args.devices, ui).await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{} {e:#}", ui.red("error:"));
                return Ok(EXIT_INFRA);
            }
        },
    };
    if slots.is_empty() {
        eprintln!(
            "{} no online device. Connect a phone with USB debugging, start an emulator, or try `--mock examples/mock/login-app/app.yaml`.",
            ui.red("error:")
        );
        return Ok(EXIT_INFRA);
    }
    if !args.json {
        let names: Vec<String> = slots.iter().map(|s| format!("{} ({})", s.info.id, s.info.name)).collect();
        eprintln!("Running {} flow(s) on {}", items.len(), names.join(", "));
    }

    // 3. Run, with Ctrl-C = graceful cancel (teardown runs), twice = immediate exit.
    let cancel = CancellationToken::new();
    {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                eprintln!("\nCancelling: finishing teardown steps. Press Ctrl-C again to stop immediately.");
                cancel.cancel();
                if tokio::signal::ctrl_c().await.is_ok() {
                    std::process::exit(i32::from(EXIT_INFRA));
                }
            }
        });
    }
    let video = match args.video.as_deref() {
        None => Video::Off,
        Some("failed") => Video::Failed,
        Some(_) => Video::All,
    };
    let cfg = SchedulerConfig {
        strategy: if args.replicate { Strategy::Replicate } else { Strategy::Shard },
        parallel: args.parallel,
        retries: args.retries,
        retry_on_other_device: args.retry_other_device,
        fail_fast: args.fail_fast,
        health_checks: !args.no_health_check,
        health_timeout: Duration::from_secs(20),
        run: RunConfig {
            env,
            step_timeout,
            artifacts_dir: args.artifacts_dir.clone(),
            video,
            perf: args.perf,
            ..RunConfig::default()
        },
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let multi = slots.len() > 1;
    let (json, verbose) = (args.json, args.verbose);
    let printer = tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            print_event(&e, json, verbose, multi, ui);
        }
    });
    let meta = RunMeta::now(env!("CARGO_PKG_VERSION"), &command_line);
    let summary = run_all(slots, items, Arc::new(set), cfg, EventSink::new(tx), cancel).await;
    let _ = printer.await;

    // 4. Reports and summary.
    let written = orbit_report::write_all(&args.artifacts_dir, &summary, &meta, formats);
    if !args.json {
        eprintln!();
        for o in &summary.outcomes {
            let r = &o.result;
            if let Some(p) = &r.perf {
                let name = r.row.as_ref().map_or_else(|| r.flow.clone(), |row| format!("{} [{row}]", r.flow));
                eprint!("{name} on {}: {}", r.device, p.text());
            }
            if r.status.is_ok() && r.status != FlowStatus::Flaky {
                continue;
            }
            let name = r.row.as_ref().map_or_else(|| r.flow.clone(), |row| format!("{} [{row}]", r.flow));
            eprintln!("{} {name} on {}: {}", badge(r.status, ui), r.device, r.message.as_deref().unwrap_or(""));
            if let Some(shot) = r.steps.iter().rev().find_map(|s| s.screenshot.as_ref()) {
                eprintln!("    screenshot: {}", shot.display());
            }
        }
        let parts: Vec<String> = [
            FlowStatus::Passed,
            FlowStatus::Flaky,
            FlowStatus::Failed,
            FlowStatus::Error,
            FlowStatus::Skipped,
            FlowStatus::Cancelled,
        ]
        .iter()
        .filter_map(|s| {
            let n = summary.count(*s);
            (n > 0).then(|| paint(*s, &format!("{n} {}", s.label()), ui))
        })
        .collect();
        eprintln!("{} in {}", parts.join(", "), format_duration(summary.duration));
        match &written {
            Ok(files) if !files.is_empty() => {
                eprintln!("reports: {}", files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
            }
            Ok(_) => {}
            Err(e) => eprintln!("{} {e}", ui.red("error:")),
        }
    }
    if written.is_err() && summary.exit_code() == 0 {
        return Ok(EXIT_INFRA);
    }
    Ok(summary.exit_code())
}

fn paint(s: FlowStatus, text: &str, ui: Ui) -> String {
    match s {
        FlowStatus::Passed => ui.green(text),
        FlowStatus::Failed | FlowStatus::Error => ui.red(text),
        _ => ui.yellow(text),
    }
}

fn badge(s: FlowStatus, ui: Ui) -> String {
    paint(s, &format!("{:<5}", s.label().to_uppercase()), ui)
}

fn print_event(e: &RunEvent, json: bool, verbose: bool, multi: bool, ui: Ui) {
    if json {
        if let Ok(line) = serde_json::to_string(e) {
            println!("{line}");
        }
        return;
    }
    let tag = |d: &orbit_core::DeviceId| if multi { format!("[{d}] ") } else { String::new() };
    match e {
        RunEvent::JobStarted { device, flow, row, attempt, .. } => {
            let row = row.as_ref().map(|r| format!(" [{r}]")).unwrap_or_default();
            let again = if *attempt > 1 { format!(" (attempt {attempt})") } else { String::new() };
            eprintln!("{}▶ {flow}{row}{again}", tag(device));
        }
        RunEvent::StepFinished { device, path, label, status, duration_ms, message, .. } => {
            let show = verbose || !matches!(status, StepStatus::Passed | StepStatus::Skipped);
            if !show {
                return;
            }
            let mark = match status {
                StepStatus::Passed => ui.green("✓"),
                StepStatus::Failed | StepStatus::Error => ui.red("✗"),
                StepStatus::Warned => ui.yellow("!"),
                StepStatus::Skipped | StepStatus::Cancelled => "-".to_string(),
            };
            let indent = path.matches(['.', '[']).count();
            let msg = match (status, message) {
                (StepStatus::Passed, _) | (_, None) => String::new(),
                (_, Some(m)) => format!("\n{}      {m}", "  ".repeat(indent)),
            };
            eprintln!(
                "{}  {}{mark} {path} {label} {}{msg}",
                tag(device),
                "  ".repeat(indent),
                ui.dim(&format!("{duration_ms} ms"))
            );
        }
        RunEvent::JobFinished { device, flow, status, duration_ms, .. } => {
            eprintln!(
                "{}{} {flow} {}",
                tag(device),
                badge(*status, ui),
                ui.dim(&format_duration(Duration::from_millis(*duration_ms)))
            );
        }
        RunEvent::Artifact { device, kind, path, .. } if kind == "video" => {
            eprintln!("{}  video: {path}", tag(device));
        }
        RunEvent::DeviceState { device, state, message } if state != "ready" => {
            eprintln!(
                "{} {device} {state}{}",
                ui.yellow("device:"),
                message.as_ref().map(|m| format!(": {m}")).unwrap_or_default()
            );
        }
        RunEvent::Log { device, message, .. } if verbose => eprintln!("{}  {}", tag(device), ui.dim(message)),
        _ => {}
    }
}
