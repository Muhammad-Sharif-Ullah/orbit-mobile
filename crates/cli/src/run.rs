//! `orbit run`: load flows, pick devices, run, print progress, write reports.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Args;
use orbit_adb::Adb;
use orbit_android::{AndroidDriver, list_devices};
use orbit_core::secrets::Vault;
use orbit_core::{FlowStatus, RunEvent, StepStatus, format_duration, parse_duration};
use orbit_driver::Driver;
use orbit_flow::{FlowSet, Order, RunOn, Window, parse_devices_file};
use orbit_ios::IosHost;
use orbit_mock::MockDevice;
use orbit_report::{Formats, RunMeta};
use orbit_runlog::{About, Recorder};
use orbit_runner::{EventSink, RunConfig, Video};
use orbit_scheduler::{DeviceSlot, SchedulerConfig, expand, shard};
use orbit_studio::power::{Choice, Machine, Note, Open, Power, PowerError, run_on, settle};
use orbit_studio::runs;

use crate::power::{StillOn, cancel_on_ctrl_c};
use crate::ui::Ui;
use crate::{EXIT_INFRA, EXIT_USAGE};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Flow files or directories.
    #[arg(required = true)]
    pub paths: Vec<PathBuf>,
    /// Run on this device, by name or id (repeat for several). Default: every online Android
    /// device, or those the test names in `run_on`.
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
    #[arg(long, visible_alias = "same-test")]
    pub replicate: bool,
    /// Run on all devices at once, or on one after the other (the same flows on each).
    #[arg(long, value_name = "together|one-by-one")]
    pub order: Option<Order>,
    /// Start named devices that are off, without a window or with one.
    #[arg(long, value_name = "hidden|window")]
    pub start: Option<Window>,
    /// Turn off the devices that were started for this run after it, also when it fails.
    #[arg(long)]
    pub stop_after: bool,
    /// A YAML file that names the devices and says how to run on them.
    #[arg(long = "devices", value_name = "FILE", conflicts_with = "devices")]
    pub devices_file: Option<PathBuf>,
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
    /// Measure the app under test while it runs: CPU, memory, data and slow frames, with
    /// possible leaks and the slowest steps (Android, and iOS simulators).
    #[arg(long)]
    pub perf: bool,
    /// Keep the whole run as plain files in `runs/` of the artifacts directory: every event, a
    /// picture and the elements of each step, the readings of --perf and the reports.
    #[arg(long)]
    pub save_log: bool,
    /// Frames per second the app should reach; later frames count as slow. Default: what the
    /// screen can show. Turns on --perf.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=240))]
    pub target_fps: Option<u32>,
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

/// Every Android device that is on, for a run that names none.
async fn android_slots(ui: Ui) -> anyhow::Result<Vec<DeviceSlot>> {
    // iOS simulators are used only when named: flows written for Android would not run there.
    let sims = crate::devices::booted_simulators().await;
    if let Some(sim) = sims.first() {
        eprintln!(
            "{} {} iOS simulator(s) or device(s) available; name one with -d to run on it (e.g. -d {})",
            ui.dim("note:"),
            sims.len(),
            sim.udid()
        );
    }
    let adb = Adb::discover()?;
    let mut slots = Vec::new();
    for info in list_devices(&adb).await.context("listing devices with adb")? {
        if !info.status.is_online() {
            eprintln!(
                "{} skipping {} ({:?}): {}",
                ui.yellow("note:"),
                info.id,
                info.status,
                info.status.hint().unwrap_or("check the device")
            );
            continue;
        }
        let driver: Arc<dyn Driver> = Arc::new(AndroidDriver::new(adb.clone(), info.id.as_str()));
        slots.push(DeviceSlot { driver, info });
    }
    Ok(slots)
}

/// Why the run did not start, and what to do.
async fn explain(e: PowerError) -> String {
    // Why was said when it happened.
    if let PowerError::NotStarted { name, .. } = &e {
        return format!("no test was run, because {name} did not start");
    }
    let PowerError::NotReady { name } = &e else { return e.to_string() };
    if let Some(why) = crate::ios_setup::why_not_ready(name).await {
        return why;
    }
    let listed = match Adb::discover() {
        Ok(adb) => list_devices(&adb).await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let hint = listed.iter().find(|d| d.name == *name || d.id.as_str() == name).and_then(|d| d.status.hint());
    hint.map_or_else(|| e.to_string(), |hint| format!("{name} is not ready: {hint}"))
}

/// The devices and the order, from the command line, the devices file and the tests.
fn choice(args: &RunArgs, set: &FlowSet, roots: &[PathBuf]) -> anyhow::Result<Choice> {
    let cli = RunOn {
        devices: args.devices.clone(),
        order: args.order,
        start: args.start,
        stop_after: args.stop_after.then_some(true),
        same_test: args.replicate.then_some(true),
    };
    let file = match &args.devices_file {
        None => RunOn::default(),
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read the devices file {}; check its path", path.display()))?;
            parse_devices_file(&text, path).map_err(|problems| {
                let all: Vec<String> = problems.iter().map(ToString::to_string).collect();
                anyhow::anyhow!("{}", all.join("\n"))
            })?
        }
    };
    // Simulated devices have no names and are always on.
    let real = |r: RunOn| match args.mock {
        Some(_) => RunOn { devices: Vec::new(), start: None, stop_after: None, ..r },
        None => r,
    };
    let tests: Vec<(PathBuf, RunOn)> =
        roots.iter().filter_map(|p| Some((p.clone(), real(set.flows.get(p)?.run_on.clone()?)))).collect();
    Ok(settle(real(cli), real(file), &tests, RunOn::default())?)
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

    // 2. Devices: simulated, named (perhaps off), or every Android device that is on.
    let mut choice = choice(&args, &set, &roots)?;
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
        None if !choice.devices.is_empty() => Vec::new(),
        None => match android_slots(ui).await {
            Ok(v) if v.is_empty() => {
                eprintln!(
                    "{} no online device. Connect a phone with USB debugging, name a device to start (`-d Pixel_9a --start hidden`; `orbit devices --all` lists them), or try `--mock examples/mock/login-app/app.yaml`.",
                    ui.red("error:")
                );
                return Ok(EXIT_INFRA);
            }
            Ok(v) => v,
            Err(e) => {
                eprintln!("{} {e:#}", ui.red("error:"));
                return Ok(EXIT_INFRA);
            }
        },
    };
    let (power, names): (Box<dyn Power>, Vec<String>) = if slots.is_empty() {
        (Box::new(Machine::new(Arc::new(IosHost::new()))), choice.devices.clone())
    } else {
        choice.devices = slots.iter().map(|s| s.info.id.to_string()).collect();
        let names = slots.iter().map(|s| format!("{} ({})", s.info.id, s.info.name)).collect();
        (Box::new(Open(slots)), names)
    };
    let multi = names.len() > 1;
    if !args.json {
        let order = if multi && choice.order == Order::OneByOne { ", one after the other" } else { "" };
        eprintln!("Running {} flow(s) on {}{order}", items.len(), names.join(", "));
    }

    // 3. Run, with Ctrl-C = graceful cancel (teardown runs), twice = immediate exit.
    let on = Arc::new(Mutex::new(StillOn::default()));
    let cancel = cancel_on_ctrl_c("Cancelling: finishing teardown steps.", Arc::clone(&on));
    let notes = |n: Note| {
        on.lock().unwrap_or_else(|p| p.into_inner()).note(&n);
        crate::power::print(&n, ui);
    };
    let video = match args.video.as_deref() {
        None => Video::Off,
        Some("failed") => Video::Failed,
        Some(_) => Video::All,
    };
    // Files of a saved run belong in its folder. Without one the tests still run.
    let vault = Vault::default();
    let mut recorder = if args.save_log {
        vault.extend(&runs::known_secrets(&set, &env));
        let about = About {
            title: runs::title(&items),
            command: command_line.clone(),
            version: env!("CARGO_PKG_VERSION").into(),
            target_fps: args.target_fps,
            keep: true,
        };
        match Recorder::begin(&args.artifacts_dir.join("runs"), about, vault.clone()) {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!("{} the run is not saved: {e}", ui.yellow("warning:"));
                None
            }
        }
    } else {
        None
    };
    let cfg = SchedulerConfig {
        parallel: args.parallel,
        retries: args.retries,
        retry_on_other_device: args.retry_other_device,
        fail_fast: args.fail_fast,
        health_checks: !args.no_health_check,
        health_timeout: Duration::from_secs(20),
        run: RunConfig {
            env,
            step_timeout,
            artifacts_dir: recorder.as_ref().map_or_else(|| args.artifacts_dir.clone(), |r| r.dir().to_path_buf()),
            video,
            perf: args.perf || args.save_log || args.target_fps.is_some(),
            target_fps: args.target_fps,
            record: recorder.is_some(),
            vault,
            ..RunConfig::default()
        },
        ..SchedulerConfig::default()
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (json, verbose) = (args.json, args.verbose);
    let printer = tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            if let Some(why) = recorder.as_mut().and_then(|r| r.record(&e)) {
                eprintln!("{} saving stopped, the run goes on: {why}", ui.yellow("warning:"));
            }
            print_event(&e, json, verbose, multi, ui);
        }
        recorder
    });
    let meta = RunMeta::now(env!("CARGO_PKG_VERSION"), &command_line);
    let ran = run_on(&*power, &choice, items, Arc::new(set), cfg, EventSink::new(tx), notes, cancel).await;
    let recorder = printer.await.ok().flatten();
    let summary = match ran {
        Ok(s) => s,
        Err(e) => {
            // No test ran: there is nothing to look at later.
            if let Some(Err(e)) = recorder.map(Recorder::discard) {
                eprintln!("{} {e}", ui.yellow("warning:"));
            }
            eprintln!("{} {}", ui.red("error:"), explain(e).await);
            return Ok(EXIT_INFRA);
        }
    };

    // 4. Reports and summary.
    let written = orbit_report::write_all(&args.artifacts_dir, &summary, &meta, formats);
    let saved = recorder.map(|r| runs::finish(r, &summary, &meta));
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
    if let Some((dir, whole)) = saved {
        if let Err(why) = whole {
            eprintln!("{} the saved run is not whole: {why}", ui.yellow("warning:"));
        }
        eprintln!("saved run: {}", dir.display());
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
            // A reader that has seen enough (`| head`) must not end the tests.
            let _ = writeln!(std::io::stdout(), "{line}");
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

// Its one test needs a Unix shell.
#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use clap::Parser;
    use orbit_studio::power::view::as_command;

    use super::*;

    #[derive(Parser)]
    struct Line {
        #[command(flatten)]
        run: RunArgs,
    }

    /// The command the desktop app offers to copy, read by a real shell and by this program.
    #[test]
    fn the_copied_command_says_the_same() {
        let all = Choice {
            devices: ["iPhone 18 Pro", "Sam's \"big\" $HOME `phone`", "Pixel_9a", "-odd", "a\\b*"]
                .map(String::from)
                .to_vec(),
            order: Order::OneByOne,
            start: Some(Window::Hidden),
            stop_after: true,
            same_test: true,
        };
        let split = Choice { order: Order::Together, start: None, stop_after: false, same_test: false, ..all.clone() };
        let same = Choice { same_test: true, start: Some(Window::Shown), ..split.clone() };
        let path = Path::new("my tests/it's $1.yaml");
        for choice in [all, split, same] {
            let text = as_command(&choice, path);
            let words = text.strip_prefix("orbit run ").unwrap();
            let out = Command::new("sh").arg("-c").arg(format!("printf '%s\\0' {words}")).output().unwrap();
            let words = String::from_utf8(out.stdout).unwrap();
            let args = Line::try_parse_from(["run"].into_iter().chain(words.trim_end_matches('\0').split('\0')));
            let args = args.unwrap_or_else(|e| panic!("{text}\n{e}")).run;
            assert_eq!(args.paths, [path], "{text}");
            assert_eq!(super::choice(&args, &FlowSet::default(), &[]).unwrap(), choice, "{text}");
        }
    }
}
