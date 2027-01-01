//! What an app on an iOS simulator writes to the system's log, and how it ended.
//!
//! `log stream` tells the lines as they are written; the home screen's own line says how the app
//! went. It must be asked to end: killed, it leaves its other half running in the simulator. So
//! it runs under a shell that does so as soon as Orbit lets go of it, or is gone itself.

use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use orbit_driver::lines::Lines;
use orbit_driver::{AppEnd, AppLine, AppLog, AppNews, LogLevel};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::time::Instant;

/// The log is taken to be complete when nothing came for this long.
const QUIET: Duration = Duration::from_millis(300);
/// The most time given to an app that never stops writing.
const LAST_LINES: Duration = Duration::from_secs(2);

/// Runs the program in its arguments until its own input closes, then asks it to end.
const UNTIL_LET_GO: &str = "\"$@\" </dev/null 2>&1 & p=$!; exec >/dev/null 2>&1; read x; kill -TERM $p; wait $p";

/// An app's log, read by a program that is asked to end when this is dropped.
#[derive(Debug)]
pub struct IosLog {
    app: String,
    /// The app's folder.
    dir: String,
    /// When it was opened, since 1970.
    opened: Duration,
    /// Read, and not told yet.
    waiting: std::collections::VecDeque<AppNews>,
    /// Why the app is about to crash, in its own words.
    why: Option<String>,
    lines: Lines<ChildStdout>,
    /// Closing it is what ends the program.
    _hold: ChildStdin,
}

/// The program that writes the log of the app in the folder `dir`.
pub fn stream(udid: &str, app: &str, dir: &str) -> Vec<String> {
    let quoted = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let which = format!(
        "(processImagePath BEGINSWITH \"{0}/\" AND (messageType != info OR senderImagePath BEGINSWITH \"{0}/\")) \
         OR (process == \"SpringBoard\" AND eventMessage BEGINSWITH \
         \"Process exited:\" AND eventMessage CONTAINS \"{1}\")",
        quoted(dir),
        quoted(app)
    );
    // The app's own `info` lines too, which `log` leaves out unless asked; those of the frameworks are many.
    let log = ["log", "stream", "--style", "ndjson", "--level", "info", "--predicate", &which];
    ["xcrun", "simctl", "spawn", udid].into_iter().chain(log).map(String::from).collect()
}

impl IosLog {
    /// `program` writes the log, see [`stream`]; `opened` is now, since 1970.
    pub fn start(program: &[String], app: &str, dir: &str, opened: Duration) -> std::io::Result<Self> {
        let mut shell = tokio::process::Command::new("sh");
        shell
            .args(["-c", UNTIL_LET_GO, "sh"])
            .args(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Nobody may kill the shell before it has asked the program to end.
            .kill_on_drop(false);
        // Ctrl-C is for Orbit, which then lets go.
        #[cfg(unix)]
        shell.process_group(0);
        let mut child = shell.spawn()?;
        let (Some(hold), Some(out)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(std::io::Error::other("the log has no output"));
        };
        Ok(Self {
            app: app.to_string(),
            dir: dir.to_string(),
            opened,
            waiting: Default::default(),
            why: None,
            lines: Lines::new(out),
            _hold: hold,
        })
    }

    /// Wait for the first line, which says that the log is being read, at most `wait`.
    pub async fn ready(&mut self, wait: Duration) -> bool {
        match tokio::time::timeout(wait, self.lines.next()).await {
            Ok(Some(l)) => {
                self.take(&l);
                true
            }
            _ => false,
        }
    }

    fn take(&mut self, line: &str) {
        for said in read(line, &self.app, &self.dir, self.opened) {
            self.waiting.push_back(match said {
                Said::Line { line, why } => {
                    if why {
                        self.why = Some(line.text.clone());
                    }
                    AppNews::Line(line)
                }
                Said::Ended(end) => AppNews::Ended(match self.why.take() {
                    Some(why) if end.crash => AppEnd { how: format!("The app crashed: {why}"), ..end },
                    _ => end,
                }),
            });
        }
    }
}

#[async_trait]
impl AppLog for IosLog {
    async fn next(&mut self) -> Option<AppNews> {
        loop {
            if let Some(news) = self.waiting.pop_front() {
                return Some(news);
            }
            let line = self.lines.next().await?;
            self.take(&line);
        }
    }

    async fn finish(mut self: Box<Self>) -> Vec<AppNews> {
        let mut news = Vec::new();
        let until = Instant::now() + LAST_LINES;
        while Instant::now() < until {
            match tokio::time::timeout(QUIET, self.next()).await {
                Ok(Some(n)) => news.push(n),
                Ok(None) | Err(_) => break,
            }
        }
        news
    }
}

/// What one entry of the log tells.
#[derive(Debug, PartialEq)]
enum Said {
    /// `why`: it says why the app is about to crash.
    Line {
        line: AppLine,
        why: bool,
    },
    Ended(AppEnd),
}

/// What a line of `log stream --style ndjson` tells about `app`, which is installed in `dir`.
fn read(line: &str, app: &str, dir: &str, opened: Duration) -> Vec<Said> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return Vec::new() };
    let text = |key: &str| v.get(key).and_then(|t| t.as_str()).unwrap_or_default();
    let Some(at) = since_1970(text("timestamp")).and_then(|t| t.checked_sub(opened)) else { return Vec::new() };
    let (message, process, sender) = (text("eventMessage"), text("processImagePath"), text("senderImagePath"));
    let Some(program) = process.strip_prefix(dir).filter(|p| p.starts_with('/')) else {
        return end(message, app)
            .map(|(crash, how)| Said::Ended(AppEnd { at, crash, how, helper: false }))
            .into_iter()
            .collect();
    };
    // Put into the app by the test itself, not the app's.
    if sender.ends_with("/XCTAutomationSupport") {
        return Vec::new();
    }
    let swift = sender.ends_with("/libswiftCore.dylib");
    let level = match text("messageType") {
        // The Swift runtime says so in an ordinary line.
        _ if swift && ["Fatal error", "Could not cast"].iter().any(|t| message.contains(t)) => LogLevel::Error,
        "Debug" => LogLevel::Debug,
        "Error" | "Fault" => LogLevel::Error,
        _ => LogLevel::Info,
    };
    let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_string();
    // `NSLog` writes as Foundation.
    let own = sender.starts_with(dir) || swift || sender.ends_with("/Foundation");
    if !own && level != LogLevel::Error {
        return Vec::new();
    }
    let tag = match text("category") {
        _ if !own => name(sender),
        "" => name(program),
        category => category.to_string(),
    };
    let pid = v.get("processID").and_then(|p| p.as_u64()).and_then(|p| p.try_into().ok()).unwrap_or(0);
    let first = |i: usize| i == 0;
    let lines = message.lines().enumerate().map(|(i, l)| Said::Line {
        why: first(i) && ((swift && level == LogLevel::Error) || l.starts_with("*** Terminating app")),
        line: AppLine { at, level, tag: tag.clone(), text: l.to_string(), pid },
    });
    lines.collect()
}

/// How `app` ended, from the home screen's line. `None` when it was told to stop.
fn end(message: &str, app: &str) -> Option<(bool, String)> {
    let rest = message.strip_prefix("Process exited:")?;
    if !rest.contains(&format!("app<{app}>")) {
        return None;
    }
    let (_, how) = rest.split_once("RBSProcessExitContext|")?;
    if how.trim_start().starts_with("voluntary") {
        return Some((false, "The app quit itself".into()));
    }
    let word = |key: &str| how.split_once(key).map(|(_, r)| r.split([' ', '>']).next().unwrap_or_default());
    let (domain, code) = (word("domain:")?, word("code:")?);
    let name = code.split('(').next().unwrap_or(code);
    Some(if domain.starts_with("signal") {
        match name {
            "SIGKILL" | "SIGTERM" | "SIGINT" | "SIGHUP" => (false, format!("The app was ended by {name}")),
            _ => (true, format!("The app crashed ({name})")),
        }
    } else if name == "force-quit" {
        return None;
    } else if code.contains("8badf00d") {
        (true, "The app stopped responding: iOS ended it".into())
    } else {
        (false, format!("iOS ended the app: {code}"))
    })
}

/// `2026-12-31 15:44:34.244148+0600`.
fn since_1970(text: &str) -> Option<Duration> {
    let (date, time) = text.split_once(' ')?;
    let mut d = date.split('-');
    let days =
        orbit_core::time::days_from_civil(d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let zone_at = time.rfind(['+', '-'])?;
    let (time, zone) = time.split_at(zone_at);
    let zone: i64 = zone.parse().ok()?;
    let mut t = time.split(':');
    let (h, m, s): (i64, i64, &str) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?, t.next()?);
    let (s, part) = s.split_once('.').unwrap_or((s, ""));
    let nanos: String = part.chars().chain(std::iter::repeat('0')).take(9).collect();
    let ahead = (zone / 100 * 60 + zone % 100) * 60;
    let whole = days * 86_400 + h * 3600 + m * 60 + s.parse::<i64>().ok()? - ahead;
    Some(Duration::new(u64::try_from(whole).ok()?, nanos.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "com.example.app";
    const DIR: &str = "/Users/me/Devices/U/data/Containers/Bundle/Application/A-1/Runner.app";

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// 2026-12-31 15:44:34 in +0600.
    const OPENED: Duration = Duration::from_secs(1_798_710_274);

    fn entry(sender: &str, kind: Option<&str>, message: &str) -> String {
        let mut v = serde_json::json!({
            "timestamp": "2026-12-31 15:44:34.244148+0600", "eventMessage": message, "senderImagePath": sender,
            "processImagePath": format!("{DIR}/Runner"), "processID": 77, "category": "",
        });
        if let Some(k) = kind {
            v["messageType"] = k.into();
        }
        v.to_string()
    }

    fn told(text: &str) -> Vec<(LogLevel, String, String)> {
        let lines = read(text, APP, DIR, OPENED).into_iter();
        lines
            .map(|n| match n {
                Said::Line { line, .. } => (line.level, line.tag, line.text),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn what_the_app_says_is_kept() {
        let foundation = "/Runtime/System/Library/Frameworks/Foundation.framework/Foundation";
        let said = |text: &str| vec![(LogLevel::Info, "Runner".to_string(), text.to_string())];
        assert_eq!(told(&entry(foundation, Some("Default"), "from NSLog")), said("from NSLog"));
        assert_eq!(told(&entry(&format!("{DIR}/Runner"), Some("Default"), "from os_log")), said("from os_log"));
        assert_eq!(
            told(&entry(&format!("{DIR}/Frameworks/Flutter.framework/Flutter"), None, "flutter: hi")),
            said("flutter: hi")
        );
        let swift = told(&entry("/usr/lib/swift/libswiftCore.dylib", Some("Fault"), "Fatal error: no user"));
        assert_eq!(swift, [(LogLevel::Error, "Runner".into(), "Fatal error: no user".into())]);
        // As iOS 27 writes it: an ordinary line, which is none.
        let swift = told(&entry("/usr/lib/swift/libswiftCore.dylib", Some("Default"), "a.swift:1: Fatal error: no"));
        assert_eq!(swift, [(LogLevel::Error, "Runner".into(), "a.swift:1: Fatal error: no".into())]);
        let two = told(&entry(foundation, Some("Default"), "one\ntwo"));
        assert_eq!(two.iter().map(|l| l.2.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        let news = read(&entry(foundation, Some("Default"), "x"), APP, DIR, OPENED);
        assert!(
            matches!(&news[..], [Said::Line { line, .. }] if line.at == Duration::from_micros(244_148) && line.pid == 77)
        );
        // From before the log was opened.
        assert!(read(&entry(foundation, None, "x"), APP, DIR, OPENED + ms(1000)).is_empty());
    }

    #[test]
    fn of_the_frameworks_only_what_went_wrong() {
        let net = "/Runtime/System/Library/Frameworks/CFNetwork.framework/CFNetwork";
        assert!(told(&entry(net, Some("Default"), "Task <1> resuming")).is_empty());
        assert_eq!(
            told(&entry(net, Some("Error"), "Task <1> failed")),
            [(LogLevel::Error, "CFNetwork".into(), "Task <1> failed".into())]
        );
        // Put into the app by the test itself.
        let test = "/Developer/Library/PrivateFrameworks/XCTAutomationSupport.framework/XCTAutomationSupport";
        assert!(told(&entry(test, Some("Error"), "XCTAS Error: no main window")).is_empty());
        for other in ["Filtering the log data using …", "", "{", "[1]", "{}"] {
            assert!(read(other, APP, DIR, OPENED).is_empty(), "{other}");
        }
    }

    #[test]
    fn lines_of_the_info_level_are_asked_for() {
        let args = stream("U", APP, DIR);
        let level = args.iter().position(|a| a == "--level").map(|i| args[i + 1].as_str());
        assert_eq!(level, Some("info"));
        assert_eq!(told(&entry(&format!("{DIR}/Runner"), Some("Info"), "from info"))[0].2, "from info");
    }

    fn exit(app: &str, status: &str) -> String {
        serde_json::json!({
            "timestamp": "2026-12-31 15:44:35.000000+0600", "messageType": "Default", "processID": 5,
            "senderImagePath": "/x/FrontBoard", "processImagePath": "/x/SpringBoard.app/SpringBoard",
            "eventMessage": format!("Process exited: <FBApplicationProcess: 0x1; app<{app}>:77(v1)> -> <RBSProcessExitContext| {status}>"),
        })
        .to_string()
    }

    #[test]
    fn how_an_app_ended() {
        let of = |status: &str| match &read(&exit(APP, status), APP, DIR, OPENED)[..] {
            [Said::Ended(e)] => Some((e.at, e.crash, e.how.clone())),
            [] => None,
            other => panic!("{other:?}"),
        };
        let signal = |code: &str| of(&format!("specific, status:<RBSProcessExitStatus| domain:signal(2) code:{code}>"));
        let board =
            |code: &str| of(&format!("specific, status:<RBSProcessExitStatus| domain:frontboard(10) code:{code}>"));
        let said = |crash, how: &str| Some((ms(1000), crash, how.to_string()));
        assert_eq!(signal("SIGSEGV(11)"), said(true, "The app crashed (SIGSEGV)"));
        assert_eq!(signal("SIGKILL(9)"), said(false, "The app was ended by SIGKILL"));
        assert_eq!(of("voluntary"), said(false, "The app quit itself"));
        assert_eq!(board("force-quit(0xfbfbfbfb)"), None);
        assert_eq!(board("watchdog(0x8badf00d)"), said(true, "The app stopped responding: iOS ended it"));
        assert_eq!(board("odd(0x1)"), said(false, "iOS ended the app: odd(0x1)"));
        assert!(read(&exit("com.example.app2", "voluntary"), APP, DIR, OPENED).is_empty());
        assert!(read(&exit("com.example", "voluntary"), APP, DIR, OPENED).is_empty());
    }

    #[cfg(unix)]
    fn open(script: &str) -> IosLog {
        IosLog::start(&["sh".into(), "-c".into(), script.into()], APP, DIR, OPENED).unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_crash_is_told_with_its_reason() {
        let swift =
            entry("/usr/lib/swift/libswiftCore.dylib", Some("Default"), "Tiny/main.swift:12: Fatal error: no user");
        let gone = exit(APP, "specific, status:<RBSProcessExitStatus| domain:signal(2) code:SIGTRAP(5)>");
        let mut log = open(&format!("echo header; echo '{swift}'; echo '{gone}'; sleep 60"));
        assert!(matches!(log.next().await, Some(AppNews::Line(_))));
        let rest = Box::new(log).finish().await;
        assert!(
            matches!(&rest[..], [AppNews::Ended(e)] if e.how == "The app crashed: Tiny/main.swift:12: Fatal error: no user"),
            "{rest:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_program_ends_when_the_log_is_dropped() {
        let file = std::env::temp_dir().join(format!("orbit-ioslog-{}", std::process::id()));
        // SIGKILL would leave no trace: the program must be told to end.
        let script = format!(
            "trap 'echo told > {0}; exit' TERM; echo $$ > {0}; echo header; while :; do sleep 0.1; done",
            file.display()
        );
        let mut log = open(&script);
        assert!(log.ready(Duration::from_secs(10)).await);
        let pid = std::fs::read_to_string(&file).unwrap();
        drop(log);
        let alive = || std::process::Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success();
        for _ in 0..50 {
            if !alive() {
                break;
            }
            tokio::time::sleep(ms(100)).await;
        }
        let said = std::fs::read_to_string(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(!alive());
        assert_eq!(said, "told\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_log_that_stops_ends() {
        let mut log = open("echo header; exit 1");
        assert_eq!(log.next().await, None);
    }
}
