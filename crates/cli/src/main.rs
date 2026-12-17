//! `orbit`: mobile test automation from the command line.
//!
//! Exit codes: 0 all passed, 1 a test failed, 2 usage or configuration error, 3 device or
//! infrastructure error.

mod bench;
mod devices;
mod ios_setup;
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
    /// List connected devices.
    Devices {
        /// Print one JSON object per device.
        #[arg(long)]
        json: bool,
        /// Also check battery, screen and lock state.
        #[arg(long)]
        health: bool,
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
    },
    /// Print the JSON Schema for flow files (for editor autocompletion).
    Schema,
    /// Print shell completions.
    Completions { shell: clap_complete::Shell },
    /// Write man pages into a directory.
    Man {
        #[arg(default_value = ".")]
        dir: PathBuf,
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
            let line = std::env::args().collect::<Vec<_>>().join(" ");
            runtime()?.block_on(run::run(*args, ui, line))
        }
        Command::Devices { json, health } => runtime()?.block_on(devices::devices(json, health, ui)),
        Command::Doctor => runtime()?.block_on(devices::doctor(ui)),
        Command::Bench(args) => runtime()?.block_on(bench::bench(*args, ui)),
        Command::Inspect { device, mock, json, all } => {
            runtime()?.block_on(devices::inspect(device.as_deref(), mock.as_deref(), json, all, ui))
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
