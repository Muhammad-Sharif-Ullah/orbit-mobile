//! `orbit`: mobile test automation from the command line.
//!
//! Exit codes: 0 all passed, 1 a test failed, 2 usage or configuration error, 3 device or
//! infrastructure error.

mod bench;
mod devices;
mod ios_setup;
mod power;
mod run;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use orbit_flow::Severity;

use crate::ui::Ui;

pub const EXIT_PASS: u8 = 0;
pub const EXIT_TEST_FAILURE: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_INFRA: u8 = 3;

#[derive(Debug, Parser)]
#[command(name = "orbit", version, about = "Orbit: mobile test automation", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check flow files without a device: syntax, step names, selectors, sub-flows, data files.
    Validate {
        /// Flow files or directories (searched recursively).
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Print diagnostics as JSON lines.
        #[arg(long)]
        json: bool,
        /// Treat warnings as errors.
        #[arg(long)]
        strict: bool,
    },
    /// Run flows on devices (or a simulated app with --mock).
    Run(Box<run::RunArgs>),
    /// List connected devices; start simulators and emulators, or turn them off.
    #[command(args_conflicts_with_subcommands = true)]
    Devices {
        /// Print one JSON object per device.
        #[arg(long)]
        json: bool,
        /// Also check battery, screen and lock state.
        #[arg(long)]
        health: bool,
        /// Also the simulators and emulators that are off.
        #[arg(long)]
        all: bool,
        #[command(subcommand)]
        what: Option<DevicesCommand>,
    },
    /// Check the setup (adb, devices, permissions) and explain how to fix problems.
    Doctor,
    /// Time screen reads and taps on each device, all devices at once.
    Bench(Box<bench::BenchArgs>),
    /// Print what is on screen now, with a selector for each element.
    Inspect {
        /// The device to read (default: the only connected one).
        #[arg(long, short = 'd')]
        device: Option<String>,
        /// Read a simulated app instead.
        #[arg(long, value_name = "APP_YAML")]
        mock: Option<PathBuf>,
        /// One JSON object per element.
        #[arg(long)]
        json: bool,
        /// Include invisible and uninteresting elements.
        #[arg(long)]
        all: bool,
        /// List only what a person can tap or read but a flow cannot find by ID or label,
        /// as text for the app's developers.
        #[arg(long, conflicts_with_all = ["json", "all"])]
        missing_labels: bool,
    },
    /// Print the JSON Schema for flow files (for editor autocompletion).
    Schema,
    /// Print shell completions.
    Completions { shell: clap_complete::Shell },
    /// Install the newest orbit from the internet, or say that this one is up to date.
    Update,
    /// Remove this orbit program, and the line its installer added to PATH.
    Uninstall,
    /// Write man pages into a directory.
    Man {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum DevicesCommand {
    /// Start simulators or emulators, one after the other. They stay on.
    Start {
        /// Names or ids, as `orbit devices --all` lists them.
        #[arg(required = true)]
        names: Vec<String>,
        /// With a window (default: without one, which uses less memory).
        #[arg(long)]
        window: bool,
    },
    /// Turn simulators or emulators off.
    Stop {
        /// Names or ids, as `orbit devices` lists them.
        #[arg(required = true)]
        names: Vec<String>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ui = Ui::detect();
    let code = match run(cli, ui) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{} {e:#}", ui.red("error:"));
            EXIT_USAGE
        }
    };
    ExitCode::from(code)
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

fn run(cli: Cli, ui: Ui) -> anyhow::Result<u8> {
    match cli.command {
        Command::Run(args) => {
            let line = orbit_core::secrets::hide_in_command(&std::env::args().collect::<Vec<_>>());
            runtime()?.block_on(run::run(*args, ui, line))
        }
        Command::Devices { json, health, all, what } => runtime()?.block_on(async {
            match what {
                None => devices::devices(json, health, all, ui).await,
                Some(DevicesCommand::Start { names, window }) => Ok(power::start(&names, window, ui).await),
                Some(DevicesCommand::Stop { names }) => Ok(power::stop(&names, ui).await),
            }
        }),
        Command::Doctor => runtime()?.block_on(devices::doctor(ui)),
        Command::Bench(args) => runtime()?.block_on(bench::bench(*args, ui)),
        Command::Inspect { device, mock, json, all, missing_labels } => {
            let what =
                if missing_labels { devices::Show::MissingLabels } else { devices::Show::Elements { json, all } };
            runtime()?.block_on(devices::inspect(device.as_deref(), mock.as_deref(), what, ui))
        }
        Command::Validate { paths, json, strict } => Ok(validate(&paths, json, strict, ui)),
        Command::Schema => {
            println!("{}", orbit_flow::SCHEMA_V1.trim_end());
            Ok(EXIT_PASS)
        }
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "orbit", &mut std::io::stdout());
            Ok(EXIT_PASS)
        }
        Command::Update => runtime()?.block_on(update()),
        Command::Uninstall => runtime()?.block_on(uninstall()),
        Command::Man { dir } => {
            std::fs::create_dir_all(&dir)?;
            clap_mangen::generate_to(Cli::command(), &dir)?;
            println!("man pages written to {}", dir.display());
            Ok(EXIT_PASS)
        }
    }
}

fn validate(paths: &[PathBuf], json: bool, strict: bool, ui: Ui) -> u8 {
    let set = orbit_flow::load(paths);
    for d in &set.diagnostics {
        if json {
            let v = serde_json::json!({
                "severity": if d.is_error() { "error" } else { "warning" },
                "file": d.file.display().to_string(),
                "line": d.line,
                "col": d.col,
                "message": d.message,
                "hint": d.hint,
            });
            println!("{v}");
        } else {
            let text = d.to_string();
            let (head, rest) = text.split_once(':').unwrap_or((&text, ""));
            let head = match d.severity {
                Severity::Error => ui.red(head),
                Severity::Warning => ui.yellow(head),
            };
            eprintln!("{head}:{rest}\n");
        }
    }
    let (errors, warnings) = (set.errors(), set.warnings());
    let failed = errors > 0 || (strict && warnings > 0);
    if !json {
        let summary = format!(
            "{} flow file(s), {} runnable: {} error(s), {} warning(s)",
            set.flows.len(),
            set.roots.len(),
            errors,
            warnings
        );
        if failed {
            eprintln!("{}", ui.red(&summary));
        } else {
            eprintln!("{} {}", ui.green("ok"), summary);
        }
    }
    if failed { EXIT_USAGE } else { EXIT_PASS }
}

/// Run the installer for this computer: it checks the newest version and updates if needed.
async fn update() -> anyhow::Result<u8> {
    let windows = std::env::consts::OS == "windows";
    let line = orbit_studio::cli_setup::install_command(std::env::consts::OS);
    let mut cmd = if windows {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", line]);
        c
    } else {
        // Downloaded first: `curl | sh` would call a failed download a success.
        let url = line.split_whitespace().find(|w| w.starts_with("https://")).unwrap_or_default();
        let script = format!(
            "f=$(mktemp) && trap 'rm -f \"$f\"' EXIT && curl -fsSL --max-time 60 {url} -o \"$f\" \
             || {{ echo 'orbit update: cannot download the installer; check the internet connection, or see https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases' >&2; exit 1; }}; sh \"$f\""
        );
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", &script]);
        c
    };
    cmd.kill_on_drop(true);
    let status = match tokio::time::timeout(std::time::Duration::from_secs(600), cmd.status()).await {
        Ok(s) => s.map_err(|e| anyhow::anyhow!("cannot start the installer: {e}; run it by hand: {line}"))?,
        Err(_) => {
            anyhow::bail!("the update took longer than 10 minutes; check the internet connection and run: orbit update")
        }
    };
    Ok(if status.success() { EXIT_PASS } else { 1 })
}

async fn uninstall() -> anyhow::Result<u8> {
    let me = std::env::current_exe()?;
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    let done = orbit_studio::cli_setup::uninstall(&me, std::env::consts::OS, std::path::Path::new(&home))
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    println!("{done}. Install it again any time: {}", orbit_studio::cli_setup::install_command(std::env::consts::OS));
    Ok(EXIT_PASS)
}
