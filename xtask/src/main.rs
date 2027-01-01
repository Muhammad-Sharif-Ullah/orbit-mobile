//! Repository tasks. Run with `cargo run -p xtask -- <task>`.
//!
//! - `check-engine-deps`: fail if any engine crate depends (normal deps, all features) on GUI,
//!   media or mirroring crates. Enforces the "engine has no GUI deps" rule in CI.
//! - `sizes`: build the release CLI and print its size.
//! - `build-agent`: compile the Android on-device agent (agent/) with javac + d8, twice, check the
//!   two builds are byte-identical, and write `crates/android-driver/agent/orbit-agent.jar` plus
//!   its SHA-256. Needs a JDK and the Android SDK (platform 35, build-tools 35.0.0).

use std::process::{Command, ExitCode};

/// Crates that make up the headless engine and CLI.
const ENGINE: &[&str] = &[
    "orbit-core",
    "orbit-driver",
    "orbit-adb",
    "orbit-android",
    "orbit-mock",
    "orbit-ios",
    "orbit-flow",
    "orbit-runner",
    "orbit-scheduler",
    "orbit-report",
    "orbit-runlog",
    "orbit-cli",
    // GUI-free on purpose: the desktop logic is tested headless.
    "orbit-studio",
];

/// Dependency names (or prefixes) the engine must never pull in.
const FORBIDDEN: &[&str] = &[
    "gpui",
    "objc2-video-toolbox",
    "objc2-core-media",
    "cpal",
    "mp4",
    "orbit-mirror",
    "orbit-video",
    "orbit-audio",
    "orbit-recorder",
    "orbit-desktop",
    "wgpu",
    "winit",
];

fn workspace_members() -> Vec<String> {
    let out = Command::new("cargo").args(["metadata", "--no-deps", "--format-version", "1"]).output();
    let Ok(out) = out else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    // Minimal scan for `"name":"..."` of packages, to avoid a JSON dependency in xtask.
    text.split("\"name\":\"").skip(1).filter_map(|s| s.split('"').next()).map(str::to_string).collect()
}

fn check_engine_deps() -> Result<(), String> {
    let members = workspace_members();
    let mut problems = Vec::new();
    let mut checked = 0;
    for krate in ENGINE.iter().filter(|c| members.iter().any(|m| m == *c)) {
        let out = Command::new("cargo")
            .args(["tree", "-p", krate, "-e", "normal", "--all-features", "--prefix", "none", "--format", "{p}"])
            .output()
            .map_err(|e| format!("cannot run cargo tree: {e}"))?;
        if !out.status.success() {
            return Err(format!("cargo tree -p {krate} failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        checked += 1;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let name = line.split_whitespace().next().unwrap_or("");
            if FORBIDDEN
                .iter()
                .any(|f| name == *f || name.starts_with(&format!("{f}-")) || name.starts_with(&format!("{f}_")))
            {
                problems.push(format!("{krate} depends on {line}"));
            }
        }
    }
    problems.sort();
    problems.dedup();
    if problems.is_empty() {
        println!("ok: {checked} engine crates checked, none depend on GUI/media crates");
        Ok(())
    } else {
        Err(format!("engine crates must not depend on GUI/media crates:\n  {}", problems.join("\n  ")))
    }
}

fn sizes() -> Result<(), String> {
    for (profile, flag) in [("release", "--release"), ("release-o3", "--profile=release-o3")] {
        let status = Command::new("cargo")
            .args(["build", flag, "-p", "orbit-cli"])
            .status()
            .map_err(|e| format!("cannot run cargo build: {e}"))?;
        if !status.success() {
            return Err(format!("cargo build {flag} failed"));
        }
        let exe = if cfg!(windows) { "orbit.exe" } else { "orbit" };
        let path = std::path::Path::new("target").join(profile).join(exe);
        let len = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?.len();
        println!("{profile:<12} {}  {:.2} MiB ({len} bytes)", path.display(), len as f64 / 1_048_576.0);
    }
    Ok(())
}

/// Pinned so that the committed jar can be rebuilt bit for bit. The JDK counts too: 17 and 21 give the
/// same jar, 25 another one.
const AGENT_PLATFORM: &str = "android-35";
const AGENT_BUILD_TOOLS: &str = "35.0.0";
const AGENT_MIN_API: &str = "26";

fn sdk_dir() -> Result<std::path::PathBuf, String> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(var) {
            return Ok(v.into());
        }
    }
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let mac = std::path::Path::new(&home).join("Library/Android/sdk");
    let linux = std::path::Path::new(&home).join("Android/Sdk");
    [mac, linux].into_iter().find(|p| p.exists()).ok_or_else(|| "Android SDK not found: set ANDROID_HOME".to_string())
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{:?} failed:\n{}{}",
            cmd.get_program(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn java_sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let mut entries: Vec<_> =
        std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::path);
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            java_sources(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "java") {
            out.push(p);
        }
    }
    Ok(())
}

fn build_agent_once(work: &std::path::Path) -> Result<Vec<u8>, String> {
    let sdk = sdk_dir()?;
    let android_jar = sdk.join("platforms").join(AGENT_PLATFORM).join("android.jar");
    let d8 = sdk.join("build-tools").join(AGENT_BUILD_TOOLS).join(if cfg!(windows) { "d8.bat" } else { "d8" });
    for p in [&android_jar, &d8] {
        if !p.exists() {
            return Err(format!("{} is missing: install it with sdkmanager", p.display()));
        }
    }
    let _ = std::fs::remove_dir_all(work);
    let classes = work.join("classes");
    std::fs::create_dir_all(&classes).map_err(|e| e.to_string())?;
    let mut sources = Vec::new();
    java_sources(std::path::Path::new("agent/src"), &mut sources)?;
    let mut javac = Command::new("javac");
    javac
        .args(["--release", "11", "-encoding", "UTF-8", "-g:none", "-nowarn", "-cp"])
        .arg(&android_jar)
        .arg("-d")
        .arg(&classes)
        .args(&sources);
    run(&mut javac)?;
    let mut class_files = Vec::new();
    fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let mut v: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
        v.sort();
        for p in v {
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "class") {
                out.push(p);
            }
        }
    }
    walk(&classes, &mut class_files);
    let jar = work.join("orbit-agent.jar");
    let mut d8cmd = Command::new(&d8);
    d8cmd
        .args(["--release", "--min-api", AGENT_MIN_API, "--lib"])
        .arg(&android_jar)
        .arg("--output")
        .arg(&jar)
        .args(&class_files);
    run(&mut d8cmd)?;
    std::fs::read(&jar).map_err(|e| format!("{}: {e}", jar.display()))
}

fn sha256_hex(path: &std::path::Path) -> Result<String, String> {
    for (tool, args) in [("shasum", vec!["-a", "256"]), ("sha256sum", vec![])] {
        if let Ok(out) = Command::new(tool).args(&args).arg(path).output()
            && out.status.success()
        {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(h) = s.split_whitespace().next() {
                return Ok(h.to_string());
            }
        }
    }
    Err("neither shasum nor sha256sum is available".into())
}

fn build_agent() -> Result<(), String> {
    let a = build_agent_once(std::path::Path::new("target/agent-build/a"))?;
    let b = build_agent_once(std::path::Path::new("target/agent-build/b"))?;
    if a != b {
        return Err("two builds of the agent differ: the build is not reproducible".into());
    }
    let dest_dir = std::path::Path::new("crates/android-driver/agent");
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let dest = dest_dir.join("orbit-agent.jar");
    let changed = std::fs::read(&dest).ok().as_deref() != Some(a.as_slice());
    std::fs::write(&dest, &a).map_err(|e| e.to_string())?;
    let hash = sha256_hex(&dest)?;
    std::fs::write(dest_dir.join("orbit-agent.jar.sha256"), format!("{hash}  orbit-agent.jar\n"))
        .map_err(|e| e.to_string())?;
    println!(
        "agent: {} bytes, sha256 {hash}, reproducible (2 identical builds){}",
        a.len(),
        if changed { ", UPDATED" } else { ", unchanged" }
    );
    if std::env::args().any(|a| a == "--check") && changed {
        return Err(
            "the committed agent jar does not match its sources: run `cargo run -p xtask -- build-agent` with JDK 17 or 21 and commit"
                .into(),
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let task = std::env::args().nth(1).unwrap_or_default();
    let result = match task.as_str() {
        "check-engine-deps" => check_engine_deps(),
        "sizes" => sizes(),
        "build-agent" => build_agent(),
        _ => Err("usage: cargo run -p xtask -- <check-engine-deps|sizes|build-agent [--check]>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
