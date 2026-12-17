//! The tools Orbit needs on this computer, for the desktop's overview page. Quick checks only
//! (versions); `orbit doctor` checks the devices too.

use std::process::Stdio;
use std::time::Duration;

/// One tool and what was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvCheck {
    pub name: &'static str,
    pub ok: bool,
    /// The version found, or what to do.
    pub detail: String,
}

/// adb, Xcode and Swift, each with a short timeout.
pub async fn environment() -> Vec<EnvCheck> {
    let mut out = Vec::new();
    out.push(match orbit_adb::Adb::discover() {
        Ok(adb) => match adb.version().await {
            Ok(v) => EnvCheck { name: "Android SDK (adb)", ok: true, detail: format!("adb {v}") },
            Err(e) => EnvCheck { name: "Android SDK (adb)", ok: false, detail: e.to_string() },
        },
        Err(e) => EnvCheck { name: "Android SDK (adb)", ok: false, detail: e.to_string() },
    });
    if cfg!(target_os = "macos") {
        out.push(match first_line("xcodebuild", &["-version"]).await {
            Ok(v) => EnvCheck { name: "Xcode", ok: true, detail: v },
            Err(_) => EnvCheck {
                name: "Xcode",
                ok: false,
                detail: "not found: install Xcode from the App Store for iOS simulators and devices".into(),
            },
        });
        out.push(match first_line("xcrun", &["swiftc", "--version"]).await {
            Ok(v) => EnvCheck { name: "Swift (fast iOS preview)", ok: true, detail: short_swift(&v) },
            Err(_) => EnvCheck {
                name: "Swift (fast iOS preview)",
                ok: false,
                detail: "not found: the iOS preview falls back to slower screenshots".into(),
            },
        });
    }
    out
}

/// "swift-driver version: 1.x Apple Swift version 6.3 (…)" → "Swift 6.3".
fn short_swift(v: &str) -> String {
    v.split("Swift version ")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .map_or_else(|| v.to_string(), |n| format!("Swift {n}"))
}

async fn first_line(program: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .map_err(|_| format!("{program} did not answer"))?
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("{program} failed"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    Ok(lines.join(" · "))
}

#[cfg(test)]
mod tests {
    #[test]
    fn swift_version_is_shortened() {
        assert_eq!(
            super::short_swift("swift-driver version: 1.120 Apple Swift version 6.3 (swiftlang-6.3.0.1)"),
            "Swift 6.3"
        );
        assert_eq!(super::short_swift("odd"), "odd");
    }
}
