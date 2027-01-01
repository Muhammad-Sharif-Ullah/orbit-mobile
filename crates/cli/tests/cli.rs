#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! End-to-end tests of the `orbit` binary: exit codes and output shape.

use std::path::PathBuf;
use std::process::{Command, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn orbit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_orbit")).args(args).current_dir(root()).env("NO_COLOR", "1").output().unwrap()
}

#[test]
fn validate_examples_passes() {
    let out = orbit(&["validate", "examples/flows"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(err.contains("0 error(s)"), "{err}");
}

#[test]
fn validate_broken_flow_exits_2_with_positions() {
    let out = orbit(&["validate", "tests/fixtures/flows/broken.yaml"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2));
    assert!(err.contains("broken.yaml:3:5: unknown step key `tapp`"), "{err}");
    assert!(err.contains("did you mean `tap`?"), "{err}");
    assert!(!err.contains("\x1b["), "NO_COLOR respected");
}

#[test]
fn validate_json_is_one_object_per_line() {
    let out = orbit(&["validate", "--json", "tests/fixtures/flows/broken.yaml"]);
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["line"], 3);
}

#[test]
fn strict_turns_warnings_into_failure() {
    let dir = std::env::temp_dir().join(format!("orbit-cli-strict-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("w.yaml");
    std::fs::write(&f, "steps:\n  - wait: 1s\n").unwrap();
    assert_eq!(orbit(&["validate", f.to_str().unwrap()]).status.code(), Some(0));
    assert_eq!(orbit(&["validate", "--strict", f.to_str().unwrap()]).status.code(), Some(2));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn usage_errors_exit_2_and_schema_prints_json() {
    assert_eq!(orbit(&["frobnicate"]).status.code(), Some(2));
    let out = orbit(&["schema"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["title"], "Orbit flow (format version 1)");
    assert_eq!(orbit(&["completions", "bash"]).status.code(), Some(0));
}

fn scratch(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("orbit-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p
}

#[test]
fn run_mock_suite_passes_and_writes_reports() {
    let art = scratch("run");
    let out = orbit(&[
        "run",
        "examples/flows",
        "--mock",
        "examples/mock/login-app/app.yaml",
        "--mock-devices",
        "2",
        "--artifacts-dir",
        art.to_str().unwrap(),
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(err.contains("3 passed"), "{err}");
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(art.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["schema"], "orbit.report.v1");
    assert_eq!(report["totals"]["passed"], 3);
    assert_eq!(report["results"][0]["file"], "examples/flows/login-data.yaml");
    let junit = std::fs::read_to_string(art.join("junit.xml")).unwrap();
    assert!(junit.contains(r#"<testsuites name="orbit" tests="3" failures="0""#), "{junit}");
    assert!(std::fs::read_to_string(art.join("report.html")).unwrap().contains("Orbit run"));
    let _ = std::fs::remove_dir_all(art);
}

#[test]
fn run_perf_prints_and_reports_performance() {
    let art = scratch("perf");
    let out = orbit(&[
        "run",
        "examples/flows/login.yaml",
        "--mock",
        "examples/mock/login-app/app.yaml",
        "--perf",
        "--artifacts-dir",
        art.to_str().unwrap(),
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(err.contains("performance: memory"), "{err}");
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(art.join("report.json")).unwrap()).unwrap();
    assert!(report["results"][0]["perf"]["memory_peak"].as_u64().unwrap_or(0) > 0, "{report}");
    assert!(std::fs::read_to_string(art.join("report.html")).unwrap().contains("<b>Performance</b>"));
    let _ = std::fs::remove_dir_all(art);
}

#[test]
fn run_failure_exits_1_with_screenshot_and_junit_failure() {
    let art = scratch("fail");
    std::fs::create_dir_all(&art).unwrap();
    let flow = art.join("bad.yaml");
    std::fs::write(&flow, "app: com.example.login\nsteps:\n  - launch\n  - tap: \"Sing in\"\n    timeout: 1s\n")
        .unwrap();
    let out = orbit(&[
        "run",
        flow.to_str().unwrap(),
        "--mock",
        "examples/mock/login-app/app.yaml",
        "--artifacts-dir",
        art.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let events: Vec<serde_json::Value> =
        String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(events.first().unwrap()["event"], "run_started");
    assert_eq!(events.last().unwrap()["event"], "run_finished");
    assert!(events.iter().any(|e| e["event"] == "artifact"));
    let junit = std::fs::read_to_string(art.join("junit.xml")).unwrap();
    assert!(junit.contains("<failure"), "{junit}");
    assert!(junit.contains("Sign in"), "near-miss hint in the failure: {junit}");
    let _ = std::fs::remove_dir_all(art);
}

#[test]
fn run_with_invalid_flow_exits_2_before_touching_devices() {
    let out = orbit(&["run", "tests/fixtures/flows/broken.yaml", "--mock", "examples/mock/login-app/app.yaml"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("nothing was run"));
}

#[test]
fn run_rejects_bad_shard_and_env() {
    let out = orbit(&["run", "examples/flows", "--mock", "examples/mock/login-app/app.yaml", "--shard", "5/4"]);
    assert_eq!(out.status.code(), Some(2));
    let out = orbit(&["run", "examples/flows", "--mock", "examples/mock/login-app/app.yaml", "--env", "NOEQUALS"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("KEY=VALUE"));
}

#[test]
fn inspect_mock_suggests_selectors() {
    let out = orbit(&["inspect", "--mock", "examples/mock/login-app/app.yaml"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("→ { id: username }"), "{text}");
}

#[test]
fn inspect_lists_missing_labels_for_developers() {
    let out = orbit(&["inspect", "--mock", "examples/mock/login-app/app.yaml", "--missing-labels"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.starts_with("com.example.login: "), "{text}");
    assert!(text.lines().next().is_some_and(|l| l.ends_with("without an ID or label")), "{text}");
    assert!(text.contains("Semantics(identifier"), "{text}");
    // Not with the element list's own switches.
    let both = orbit(&["inspect", "--mock", "examples/mock/login-app/app.yaml", "--missing-labels", "--json"]);
    assert_eq!(both.status.code(), Some(2));
}

/// Regression guard for parallel scaling: simulated devices with a fixed delay per call must
/// get nearly linear throughput (devices never wait on each other or on a shared lock).
#[test]
fn bench_scales_with_devices() {
    let out = orbit(&[
        "bench",
        "--mock",
        "examples/mock/login-app/app.yaml",
        "--mock-devices",
        "1,4",
        "--mock-latency",
        "20ms",
        "--reads",
        "15",
        "--json",
    ]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["schema"], "orbit.bench.v1");
    let rate = |i: usize| v["rounds"][i]["reads_per_s"].as_f64().unwrap();
    assert_eq!(v["rounds"][1]["devices"], 4);
    assert!(rate(1) > rate(0) * 3.0, "4 devices: {} reads/s, 1 device: {} reads/s", rate(1), rate(0));
}

#[test]
fn the_shop_example_passes_on_its_simulated_phone() {
    let art = scratch("shop");
    let out = orbit(&[
        "run",
        "examples/shop",
        "--mock",
        "examples/mock/shop-app/app.yaml",
        "--artifacts-dir",
        art.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(art);
}

/// Every text file under `dir`, with its content.
fn texts(dir: &std::path::Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(texts(&p));
        } else {
            let t = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
            out.push((p, t));
        }
    }
    out
}

/// A password reaches a run in nine ways; none of them may leave it in a report.
#[test]
fn reports_hold_no_password() {
    let (dir, files) = run_with_passwords("secrets", &[]);
    let reports = files.iter().filter(|(p, _)| p.extension().is_none_or(|e| e != "png")).count();
    assert_eq!(reports, 3, "json, junit and html");
    let _ = std::fs::remove_dir_all(dir);
}

/// The same for every file of a saved run, pictures and names included.
#[test]
fn a_saved_run_holds_no_password() {
    let (dir, files) = run_with_passwords("secrets-saved", &["--save-log", "--video"]);
    // The app printed all nine as it started: those of the test's own scripts before Orbit knew them.
    let log = files.iter().find(|(p, _)| p.ends_with("app.log")).unwrap().1.clone();
    assert_eq!(log.lines().filter(|l| l.contains("the app prints •••")).count(), 9, "{log}");
    for name in ["run.json", "events.jsonl", ".elements.json"] {
        assert!(files.iter().any(|(p, _)| p.to_string_lossy().ends_with(name)), "no {name}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Run a flow with nine passwords, and check that no file has one. Gives the files.
fn run_with_passwords(name: &str, more: &[&str]) -> (PathBuf, Vec<(PathBuf, String)>) {
    let dir = scratch(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".env"), "DOT_SECRET=dotenv-pw-3\n").unwrap();
    std::fs::write(
        dir.join("sub.yaml"),
        "app: com.example.login\nsteps:\n  - tap: \"${SUB_OTP}\"\n    timeout: 100ms\n    optional: true\n",
    )
    .unwrap();
    let flow = dir.join("secret.yaml");
    std::fs::write(
        &flow,
        r#"name: Signs in with flow-pw-4
app: com.example.login
env: { MY_TOKEN: flow-pw-4 }
data:
  - { name: row, user_pin: "row-pw\"<5" }
steps:
  - launch
  - tap: "${LOGIN_PASSWORD}"
    timeout: 100ms
    optional: true
  - tap: "${SHELL_PASS}"
    timeout: 100ms
    optional: true
  - tap: "${DOT_SECRET}"
    timeout: 100ms
    optional: true
  - tap: "${MY_TOKEN}"
    timeout: 100ms
    optional: true
  - run: { file: sub.yaml, env: { SUB_OTP: sub-pw-6 } }
  - set: { sessionKey: set-pw-7 }
  - tap: "${sessionKey}"
    timeout: 100ms
    optional: true
  - script: |
      let password = "script-" + "pw-8";
      let user_pins = ["list-" + "pw-9"];
  - tap: "${password}"
    timeout: 100ms
    optional: true
  - tap: "${user_pins[0]}"
    timeout: 100ms
    optional: true
  - tap: "${row.user_pin}"
    timeout: 100ms
"#,
    )
    .unwrap();
    // An app that prints them all to its log.
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    for e in std::fs::read_dir(root().join("examples/mock/login-app")).unwrap().flatten() {
        std::fs::copy(e.path(), app.join(e.file_name())).unwrap();
    }
    // Git on Windows may check the example out with Windows line ends.
    let spec = std::fs::read_to_string(app.join("app.yaml")).unwrap().replace("\r\n", "\n");
    let printed: String = [
        "flag-pw-1",
        "shell-pw-2",
        "dotenv-pw-3",
        "flow-pw-4",
        "row-pw\"<5",
        "sub-pw-6",
        "set-pw-7",
        "script-pw-8",
        "list-pw-9",
    ]
    .iter()
    .map(|p| format!("  - 'the app prints {p}'\n"))
    .collect();
    let own = "\nlog: [\"flutter: the app starts\"]\n";
    assert!(spec.contains(own), "the example's log has changed");
    std::fs::write(app.join("app.yaml"), spec.replace(own, &format!("\nlog:\n{printed}"))).unwrap();
    let art = dir.join("out");
    let out = Command::new(env!("CARGO_BIN_EXE_orbit"))
        .args(["run", flow.to_str().unwrap(), "--mock", app.join("app.yaml").to_str().unwrap()])
        .args(["-e", "LOGIN_PASSWORD=flag-pw-1", "--artifacts-dir", art.to_str().unwrap()])
        .args(more)
        .current_dir(root())
        .env("ORBIT_SHELL_PASS", "shell-pw-2")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    let files = texts(&art);
    for (path, text) in &files {
        let text = &format!("{} {text}", path.display());
        for part in
            ["flag-pw", "shell-pw", "dotenv-pw", "flow-pw", "row-pw", "sub-pw", "set-pw", "script-pw", "list-pw"]
        {
            assert!(!text.contains(part), "{} holds {part}:\n{text}", path.display());
        }
    }
    let json = files.iter().find(|(p, _)| p.ends_with("report.json")).unwrap().1.clone();
    assert!(json.contains("LOGIN_PASSWORD=•••"), "{json}");
    // Every tap is still in the report, only without its text.
    assert!(json.matches("•••").count() >= 8, "{json}");
    (dir, files)
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const MOCK: &str = "examples/mock/login-app/app.yaml";

/// The login example with `extra` lines before its steps.
fn login_with(dir: &std::path::Path, extra: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let flow = dir.join("several.yaml");
    std::fs::write(&flow, format!("name: Several\napp: com.example.login\n{extra}\nsteps:\n  - launch\n")).unwrap();
    flow
}

#[test]
fn a_devices_file_and_named_devices_exclude_each_other() {
    let out = orbit(&["run", "examples/flows", "--devices", "devices.yaml", "-d", "Pixel_9a"]);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    assert!(err(&out).contains("cannot be used with"), "{}", err(&out));
}

#[test]
fn starting_needs_named_devices() {
    let out = orbit(&["run", "examples/flows", "--start", "hidden"]);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    assert!(err(&out).contains("name them with -d"), "{}", err(&out));
}

#[test]
fn a_broken_devices_file_says_where() {
    let dir = scratch("devices-file");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("devices.yaml");
    std::fs::write(&file, "version: 1\ndevice: [Pixel_9a]\n").unwrap();
    let out = orbit(&["run", "examples/flows", "--devices", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    assert!(err(&out).contains("devices.yaml:2:"), "{}", err(&out));
    let missing = orbit(&["run", "examples/flows", "--devices", "no-such-file.yaml"]);
    assert_eq!(missing.status.code(), Some(2), "{}", err(&missing));
    assert!(err(&missing).contains("no-such-file.yaml"), "{}", err(&missing));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn one_by_one_in_the_test_is_one_report_in_order() {
    let dir = scratch("one-by-one");
    // With --mock the names, `start` and `stop_after` mean nothing; the order does.
    let flow = login_with(
        &dir,
        "run_on: { devices: [iPhone 18 Pro, Pixel_9a], order: one-by-one, start: hidden, stop_after: true }",
    );
    let art = dir.join("out");
    let out = orbit(&[
        "run",
        flow.to_str().unwrap(),
        "--mock",
        MOCK,
        "--mock-devices",
        "3",
        "--artifacts-dir",
        art.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(err(&out).contains("one after the other"), "{}", err(&out));
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(art.join("report.json")).unwrap()).unwrap();
    let devices: Vec<&str> =
        report["results"].as_array().unwrap().iter().map(|r| r["device"].as_str().unwrap()).collect();
    assert_eq!(devices, ["mock-1", "mock-2", "mock-3"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_command_line_wins_over_the_test() {
    let dir = scratch("cli-wins");
    let flow = login_with(&dir, "run_on: { order: one-by-one }");
    let art = dir.join("out");
    let out = orbit(&[
        "run",
        flow.to_str().unwrap(),
        "--mock",
        MOCK,
        "--mock-devices",
        "2",
        "--order",
        "together",
        "--same-test",
        "--artifacts-dir",
        art.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(!err(&out).contains("one after the other"), "{}", err(&out));
    assert!(err(&out).contains("2 passed"), "{}", err(&out));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tests_that_disagree_are_both_named() {
    let dir = scratch("disagree");
    std::fs::create_dir_all(&dir).unwrap();
    for (file, device) in [("first.yaml", "Pixel_9a"), ("second.yaml", "iPhone 18 Pro")] {
        std::fs::write(dir.join(file), format!("app: a.b\nrun_on: [{device}]\nsteps:\n  - launch\n")).unwrap();
    }
    let out = orbit(&["run", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    assert!(err(&out).contains("first.yaml") && err(&out).contains("second.yaml"), "{}", err(&out));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn devices_help_keeps_its_options_and_names_the_new_ones() {
    let out = orbit(&["devices", "--help"]);
    let text = String::from_utf8_lossy(&out.stdout);
    for word in ["--json", "--health", "--all", "start", "stop"] {
        assert!(text.contains(word), "{word} is missing: {text}");
    }
    for what in ["start", "stop"] {
        assert_eq!(orbit(&["devices", what]).status.code(), Some(2), "{what} needs a name");
    }
}

/// The one saved run in this artifacts directory.
fn saved(art: &std::path::Path) -> orbit_runlog::Saved {
    let mut all = orbit_runlog::list(&art.join("runs"));
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

const LOGIN: [&str; 4] = ["run", "examples/flows/login.yaml", "--mock", "examples/mock/login-app/app.yaml"];

#[test]
fn save_log_keeps_the_run() {
    let art = scratch("save");
    let mut args = LOGIN.to_vec();
    args.extend(["--save-log", "--target-fps", "30", "--video", "--artifacts-dir", art.to_str().unwrap()]);
    let out = orbit(&args);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let one = saved(&art);
    assert!(err(&out).contains(&format!("saved run: {}", one.dir.display())), "{}", err(&out));
    assert!(one.dir.to_string_lossy().ends_with("-login"), "{one:?}");
    for f in ["run.json", "events.jsonl", "report.json", "report.html", "junit.xml"] {
        assert!(one.dir.join(f).is_file(), "no {f}");
    }
    assert!(!one.dir.join("running.lock").exists());
    for f in ["report.json", "report.html", "junit.xml"] {
        assert!(art.join(f).is_file(), "no {f} where it always was");
    }
    let log = orbit_runlog::open(&one.dir).unwrap();
    assert_eq!(
        (log.run.title.as_str(), log.run.keep, log.run.target_fps, log.run.state),
        ("Login", true, Some(30), orbit_runlog::State::Done)
    );
    assert_eq!((log.run.devices.len(), log.run.jobs.len()), (1, 1));
    assert!(log.run.jobs[0].totals.memory_peak.is_some(), "readings are on: {:?}", log.run.jobs[0]);
    // Every file an event names is there.
    let mut files = 0;
    for at in &log.events {
        let named: Vec<&String> = match &at.event {
            orbit_core::RunEvent::Screen { picture, elements, .. } => picture.iter().chain(elements).collect(),
            orbit_core::RunEvent::Artifact { path, .. } => vec![path],
            _ => Vec::new(),
        };
        for f in named {
            assert!(!std::path::Path::new(f).is_absolute() && one.dir.join(f).is_file(), "{f}");
            files += 1;
        }
    }
    assert!(files > 10, "{files}");
    let _ = std::fs::remove_dir_all(art);
}

#[test]
fn without_save_log_nothing_is_saved() {
    let art = scratch("nosave");
    let mut args = LOGIN.to_vec();
    args.extend(["--artifacts-dir", art.to_str().unwrap()]);
    let out = orbit(&args);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(!err(&out).contains("saved run"), "{}", err(&out));
    let mut names: Vec<_> = std::fs::read_dir(&art).unwrap().flatten().map(|e| e.file_name()).collect();
    names.sort();
    assert_eq!(names, ["junit.xml", "report.html", "report.json"]);
    let _ = std::fs::remove_dir_all(art);
}

#[test]
fn a_run_that_cannot_be_saved_still_runs() {
    let art = scratch("cannot-save");
    std::fs::create_dir_all(&art).unwrap();
    std::fs::write(art.join("runs"), "a file where the folder should be").unwrap();
    let mut args = LOGIN.to_vec();
    args.extend(["--save-log", "--artifacts-dir", art.to_str().unwrap()]);
    let out = orbit(&args);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert_eq!(err(&out).matches("not saved").count(), 1, "{}", err(&out));
    assert!(art.join("report.json").is_file());
    let _ = std::fs::remove_dir_all(art);
}

#[cfg(unix)]
#[test]
fn a_cancelled_run_is_saved_whole() {
    use std::io::BufRead;
    let dir = scratch("cancel-save");
    std::fs::create_dir_all(&dir).unwrap();
    let flow = dir.join("wait.yaml");
    std::fs::write(&flow, "app: com.example.login\nsteps:\n  - launch\n  - tap: Nowhere\n    timeout: 60s\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit"))
        .args(["run", flow.to_str().unwrap(), "--mock", "examples/mock/login-app/app.yaml", "--save-log", "-v"])
        .args(["--artifacts-dir", dir.to_str().unwrap()])
        .current_dir(root())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stderr.take().unwrap()).lines().map_while(Result::ok);
    assert!(lines.any(|l| l.contains("launch")), "the first step never ended");
    Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let rest: Vec<String> = lines.collect();
    assert_ne!(child.wait().unwrap().code(), Some(0));
    assert!(rest.iter().any(|l| l.contains("saved run:")), "{rest:?}");
    let one = saved(&dir);
    assert_eq!((one.run.state, one.interrupted), (orbit_runlog::State::Done, false));
    assert_eq!(one.run.jobs[0].result, Some(orbit_core::FlowStatus::Cancelled), "{:?}", one.run);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_run_without_a_device_leaves_no_saved_run() {
    let art = scratch("no-device-save");
    let out = Command::new(env!("CARGO_BIN_EXE_orbit"))
        .args(["run", "examples/flows/login.yaml", "-d", "no such device", "--save-log"])
        .args(["--artifacts-dir", art.to_str().unwrap()])
        .current_dir(root())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", err(&out));
    assert!(orbit_runlog::list(&art.join("runs")).is_empty());
    let _ = std::fs::remove_dir_all(art);
}

#[cfg(unix)]
#[test]
fn a_reader_that_leaves_early_does_not_end_the_run() {
    let art = scratch("pipe-save");
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit"))
        .args(LOGIN)
        .args(["--json", "--save-log", "--artifacts-dir", art.to_str().unwrap()])
        .current_dir(root())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let one = saved(&art);
    assert_eq!(one.run.jobs[0].result, Some(orbit_core::FlowStatus::Passed), "{}", err(&out));
    let _ = std::fs::remove_dir_all(art);
}

#[test]
fn target_fps_has_limits() {
    for bad in ["0", "241", "fast"] {
        let out = orbit(&[&LOGIN[..], &["--target-fps", bad]].concat());
        assert_eq!(out.status.code(), Some(2), "{bad}: {}", err(&out));
        assert!(err(&out).contains("--target-fps"), "{}", err(&out));
    }
}
