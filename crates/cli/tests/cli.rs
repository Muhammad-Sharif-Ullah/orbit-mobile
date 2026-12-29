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
