//! What an app writes to Android's log, how long it took to start and how it ended.
//!
//! `logcat` tells the lines of the app's user id as they are written, and the system's line about
//! how long the first screen took. How the app ended is asked once, at the end.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use orbit_adb::{Adb, SHORT};
use orbit_driver::lines::Lines;
use orbit_driver::{AppEnd, AppLine, AppLog, AppNews, DriverError, LogLevel, Result};
use tokio::process::{Child, ChildStdout};
use tokio::time::Instant;

use crate::shell_quote;

/// The system's own user id: it writes how long an app took to start.
const SYSTEM: u32 = 1000;
/// The log is taken to be complete when nothing came for this long.
const QUIET: Duration = Duration::from_millis(300);
/// The most time given to an app that never stops writing.
const LAST_LINES: Duration = Duration::from_secs(2);
/// For the question how the app ended: with the line above less than a run waits for the end.
const ENDS: Duration = Duration::from_millis(2500);

/// An app's log, read by `logcat`. Dropping it ends `logcat`.
#[derive(Debug)]
pub struct AndroidLog {
    adb: Adb,
    serial: String,
    app: String,
    uid: u32,
    clock: Clock,
    cause: Cause,
    lines: Lines<ChildStdout>,
    _child: Child,
}

impl AndroidLog {
    /// The log of `app` from now on.
    pub async fn open(adb: Adb, id: &orbit_core::DeviceId, app: &str) -> Result<Self> {
        let fail = |e| crate::map_err(id, "app log", e);
        let asked = Instant::now();
        let script =
            "cmd package list packages -U; echo ORBIT_SPLIT; am get-current-user; echo ORBIT_SPLIT; date '+%s.%N %z'";
        let out = adb.shell(id.as_str(), script, SHORT).await.map_err(fail)?;
        let took = asked.elapsed();
        let mut parts = out.split("ORBIT_SPLIT").map(str::trim);
        let mut part = || parts.next().unwrap_or_default();
        let (packages, user, now) = (part(), part().parse().unwrap_or(0), part());
        if !packages.lines().any(|l| l.split_whitespace().next().and_then(|p| p.strip_prefix("package:")) == Some(app))
        {
            return Err(DriverError::AppNotInstalled { device: id.clone(), app: app.to_string() });
        }
        let unsupported = |detail: &str| DriverError::Unsupported { op: "app log".into(), detail: detail.into() };
        let uid =
            app_id(packages, app, user).ok_or_else(|| unsupported("this Android does not tell the id of an app"))?;
        if shared(packages, uid) {
            return Err(unsupported(
                "Android gives this app the same id as other apps, so its lines cannot be told apart",
            ));
        }
        // The clock is read last, just before the answer comes back.
        let clock = Clock::read(now, took).ok_or_else(|| unsupported("the device's clock cannot be read"))?;
        let (since, uids) = (clock.logcat(), format!("--uid={uid},{SYSTEM}"));
        let mut child = adb.spawn(&logcat(id.as_str(), &since, &uids)).map_err(fail)?;
        let out = child.stdout.take().ok_or_else(|| unsupported("adb gave no output"))?;
        Ok(Self {
            adb,
            serial: id.as_str().to_string(),
            app: app.to_string(),
            uid,
            clock,
            cause: Cause::default(),
            lines: Lines::new(out),
            _child: child,
        })
    }
}

/// The arguments for `adb` that give the log since `since`. Not `-v printable`: it doubles each
/// `\`, and what the app wrote could not be told from that any more.
fn logcat<'a>(serial: &'a str, since: &'a str, uids: &'a str) -> Vec<&'a str> {
    vec!["-s", serial, "logcat", "-v", "epoch", "-v", "uid", "-T", since, uids]
}

#[async_trait]
impl AppLog for AndroidLog {
    async fn next(&mut self) -> Option<AppNews> {
        loop {
            let news = line(&self.lines.next().await?, &self.app, self.uid, &self.clock);
            if let Some(AppNews::Line(l)) = &news {
                self.cause.see(l);
            }
            if news.is_some() {
                return news;
            }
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
        let ask = format!("dumpsys activity exit-info {}", shell_quote(&self.app));
        // Not on Android 10 and older: then only the lines tell of a crash.
        match self.adb.shell(&self.serial, &ask, ENDS).await {
            Ok(out) => {
                let ends = ends(&out, &self.app, &self.clock).into_iter().rev();
                news.extend(ends.map(|(pid, e)| AppNews::Ended(self.cause.tell(pid, e))));
            }
            Err(e) => news.push(AppNews::Missing(format!("the device did not say how the app ended: {e}"))),
        }
        news
    }
}

/// The device's clock when the log was opened.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// Since 1970.
    opened: Duration,
    /// Seconds the device's local time is ahead of UTC.
    ahead: i64,
}

impl Clock {
    /// From `date '+%s.%N %z'`, asked `after` the log was opened.
    pub fn read(date: &str, after: Duration) -> Option<Clock> {
        let mut words = date.split_whitespace();
        let now = seconds(words.next()?)?;
        let zone = words.next().unwrap_or("+0000");
        let (sign, digits) = zone.split_at_checked(1)?;
        let digits: i64 = digits.parse().ok()?;
        let ahead = (digits / 100 * 60 + digits % 100) * 60;
        Some(Clock { opened: now.checked_sub(after)?, ahead: if sign == "-" { -ahead } else { ahead } })
    }

    /// As `logcat -T` wants it.
    fn logcat(self) -> String {
        format!("{}.{:03}", self.opened.as_secs(), self.opened.subsec_millis())
    }

    /// Time since the log was opened; `None` before that.
    fn since(self, at: Duration) -> Option<Duration> {
        at.checked_sub(self.opened)
    }

    /// `2026-12-31 15:42:13.263` as the device shows it, since 1970.
    fn local(self, date: &str, time: &str) -> Option<Duration> {
        let mut d = date.split('-');
        let (y, m, day) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
        let (h, rest) = time.split_once(':')?;
        let (min, sec) = rest.split_once(':')?;
        let whole = orbit_core::time::days_from_civil(y, m, day) * 86_400
            + h.parse::<i64>().ok()? * 3600
            + min.parse::<i64>().ok()? * 60
            - self.ahead;
        Some(Duration::from_secs(u64::try_from(whole).ok()?) + seconds(sec)?)
    }
}

/// `12.5`: only digits and a point, so nothing can go wrong in turning it into a duration.
fn seconds(text: &str) -> Option<Duration> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let nanos: String = part.chars().chain(std::iter::repeat('0')).take(9).collect();
    Some(Duration::new(whole.parse().ok()?, nanos.parse().ok()?))
}

/// What a line of `logcat -v epoch -v uid` tells about `app`, whose user id is `uid`:
/// `1798710128.460 10123 754 772 I Tag  : text`.
pub fn line(text: &str, app: &str, uid: u32, clock: &Clock) -> Option<AppNews> {
    let mut rest = text.trim_start();
    let mut word = || {
        let (w, r) = rest.split_once(char::is_whitespace)?;
        rest = r.trim_start();
        Some(w)
    };
    let (at, whose, pid) = (seconds(word()?)?, word()?, word()?.parse().ok()?);
    word()?;
    let level = word().filter(|l| l.len() == 1)?.chars().next().and_then(LogLevel::from_letter)?;
    let (tag, said) = rest.split_once(": ").or_else(|| Some((rest.strip_suffix(':')?, "")))?;
    let (at, tag) = (clock.since(at)?, tag.trim());
    let whose = match whose {
        "system" => SYSTEM,
        w => w.parse().ok().or_else(|| app_of_name(w))?,
    };
    if whose == uid {
        return Some(AppNews::Line(AppLine { at, level, tag: tag.into(), text: said.into(), pid }));
    }
    let shown = said.strip_prefix("Displayed ").filter(|_| whose == SYSTEM && tag.starts_with("Activity"))?;
    let screen = shown.strip_prefix(app)?.strip_prefix('/')?;
    let took = screen.split_once(": +")?.1.split_whitespace().next()?;
    Some(AppNews::Started { at, took: took_of(took)? })
}

/// `u0_a123`: the 123rd app of the first person on the device.
fn app_of_name(name: &str) -> Option<u32> {
    let (user, app) = name.strip_prefix('u')?.split_once("_a")?;
    Some(user.parse::<u32>().ok()?.checked_mul(100_000)? + 10_000 + app.parse::<u32>().ok()?)
}

/// `469ms`, `1s469ms`, `1m2s3ms`.
fn took_of(text: &str) -> Option<Duration> {
    let mut total = Duration::ZERO;
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (n, unit) = rest.split_at(digits);
        let n: u64 = n.parse().ok()?;
        let end = unit.find(|c: char| c.is_ascii_digit()).unwrap_or(unit.len());
        total += match &unit[..end] {
            "ms" => Duration::from_millis(n),
            "s" => Duration::from_secs(n),
            "m" => Duration::from_secs(n.checked_mul(60)?),
            _ => return None,
        };
        rest = &unit[end..];
    }
    Some(total)
}

/// How `app` ended since the log was opened, newest first, from `dumpsys activity exit-info`.
/// Ends that were asked for (`stop`, an update, clearing its data) are left out. Each with the
/// number of its process.
pub fn ends(info: &str, app: &str, clock: &Clock) -> Vec<(u32, AppEnd)> {
    info.split("ApplicationExitInfo #").skip(1).filter_map(|e| end(e, app, clock)).collect()
}

fn end(entry: &str, app: &str, clock: &Clock) -> Option<(u32, AppEnd)> {
    let after = |key: &str| Some(&entry[entry.find(key)? + key.len()..]);
    let mut when = after("timestamp=")?.split_whitespace();
    let at = clock.since(clock.local(when.next()?, when.next()?)?)?;
    let pid = after("pid=")?.split_whitespace().next()?.parse().ok()?;
    let process = after("process=")?.split_whitespace().next()?;
    let reason: u32 = after(" reason=")?.split_whitespace().next()?.parse().ok()?;
    let signal = after("status=").and_then(|s| s.split_whitespace().next()).unwrap_or("?");
    let why = after("description=").and_then(|d| d.lines().next()).map_or("", |d| match d.find(" state=") {
        Some(end) => d[..end].trim(),
        None => d.trim(),
    });
    let who = if process == app { "The app".to_string() } else { format!("The app's process {process}") };
    // `crash` says nothing the word before does not.
    let because = if why.is_empty() || why == "crash" || why == "null" { String::new() } else { format!(": {why}") };
    // The numbers of `ApplicationExitInfo.REASON_…`.
    let (crash, how) = match reason {
        4 => (true, format!("{who} crashed{because}")),
        5 => (true, format!("{who} crashed in native code (signal {signal})")),
        6 => (true, format!("{who} stopped responding{because}")),
        7 => (true, format!("{who} could not start{because}")),
        _ if process != app => return None,
        1 => (false, "The app quit itself".to_string()),
        2 => (false, format!("The app was ended by signal {signal}")),
        3 => (false, "Android ended the app: the phone was out of memory".to_string()),
        _ => return None,
    };
    Some((pid, AppEnd { at, crash, how, helper: process != app }))
}

/// The user id of an installed app, from `cmd package list packages -U`:
/// `package:com.example.app uid:10123`, with one id more for each other person on the device. For
/// each person (`user`) the app has another one, 100000 apart.
pub fn app_id(packages: &str, app: &str, user: u32) -> Option<u32> {
    packages.lines().find_map(|l| {
        let (name, ids) = l.trim().strip_prefix("package:")?.split_once(" uid:")?;
        let first: u32 = (name == app).then(|| ids.split(',').next()?.trim().parse().ok())??;
        user.checked_mul(100_000)?.checked_add(first % 100_000)
    })
}

/// Whether `uid` is not one app's alone: the system's ids, and apps of one maker may share one.
fn shared(packages: &str, uid: u32) -> bool {
    let id = uid.to_string();
    let has = |l: &&str| l.split_once(" uid:").is_some_and(|(_, ids)| ids.split(',').any(|i| i.trim() == id));
    uid % 100_000 < 10_000 || packages.lines().filter(has).count() > 1
}

/// What each crash threw, from the app's lines: `exit-info` only says that it crashed.
#[derive(Debug, Default)]
struct Cause {
    /// The process whose next line names it.
    next: Option<u32>,
    /// By process.
    thrown: HashMap<u32, String>,
}

impl Cause {
    fn see(&mut self, l: &AppLine) {
        if l.tag != "AndroidRuntime" {
            return;
        }
        if self.next.take() == Some(l.pid) {
            self.thrown.insert(l.pid, l.text.trim().to_string());
        }
        if l.text.starts_with("Process: ") {
            self.next = Some(l.pid);
        }
    }

    fn tell(&self, pid: u32, end: AppEnd) -> AppEnd {
        match self.thrown.get(&pid) {
            Some(t) if end.crash && end.how.ends_with(" crashed") => AppEnd { how: format!("{}: {t}", end.how), ..end },
            _ => end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "com.example.app";

    fn clock() -> Clock {
        // 2026-12-31 15:42:08 in +0600.
        Clock::read("1798710128.000000000 +0600\n", Duration::from_millis(100)).unwrap()
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_line_of_the_app() {
        let l = "   1798710128.460 10123   754   772 W My Tag  : login: ok: \\t 1";
        let news = line(l, APP, 10123, &clock());
        let want = AppLine {
            at: ms(560),
            level: LogLevel::Warn,
            tag: "My Tag".into(),
            text: "login: ok: \\t 1".into(),
            pid: 754,
        };
        assert_eq!(news, Some(AppNews::Line(want)));
        let of = |l: &str| match line(l, APP, 10123, &clock()) {
            Some(AppNews::Line(l)) => (l.level, l.tag, l.text),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            of("1798710128.460 10123 7 7 F libc    : Fatal signal 11"),
            (LogLevel::Error, "libc".into(), "Fatal signal 11".into())
        );
        assert_eq!(of("1798710128.460 10123 7 7 I flutter : "), (LogLevel::Info, "flutter".into(), String::new()));
        assert_eq!(of("1798710128.460 u0_a123 7 7 I flutter : by name").2, "by name");
        // Written before the log was opened.
        assert_eq!(line("1798710127.000 10123 7 7 I a: b", APP, 10123, &clock()), None);
        for other in ["--------- beginning of main", "", "1798710128.460 10123 7"] {
            assert_eq!(line(other, APP, 10123, &clock()), None, "{other}");
        }
    }

    #[test]
    fn of_the_system_only_the_start_of_the_app() {
        let of = |text: &str| line(&format!("1798710128.460  1000   754   772 I {text}"), APP, 10123, &clock());
        let started = |took| Some(AppNews::Started { at: ms(560), took: ms(took) });
        assert_eq!(of("ActivityTaskManager: Displayed com.example.app/.Main for user 0: +469ms"), started(469));
        assert_eq!(of("ActivityTaskManager: Displayed com.example.app/.Main: +1s469ms"), started(1469));
        assert_eq!(of("ActivityManager: Displayed com.example.app/.Main: +469ms (total +1s2ms)"), started(469));
        assert_eq!(of("ActivityTaskManager: Displayed com.example.app2/.Main: +469ms"), None);
        assert_eq!(of("ActivityManager: Killing 1:com.example.app/u0a1"), None);
    }

    fn entry(at: &str, process: &str, reason: &str, rest: &str) -> String {
        format!(
            "        ApplicationExitInfo #0:\n          timestamp={at} pid=4512 realUid=10123 packageUid=10123 definingUid=10123 user=0\n          process={process} reason={reason} {rest}\n"
        )
    }

    #[test]
    fn only_ends_after_the_start_count() {
        let crash = "4 (APP CRASH(EXCEPTION))";
        let rest = "subreason=0 (UNKNOWN) status=0\n          importance=100 pss=0.00 rss=0.00 description=crash state=empty trace=null";
        let text =
            entry("2026-12-31 15:42:10.500", APP, crash, rest) + &entry("2026-12-31 15:42:07.800", APP, crash, rest);
        assert_eq!(
            ends(&text, APP, &clock()),
            [(4512, AppEnd { at: ms(2600), crash: true, how: "The app crashed".into(), helper: false })]
        );
        // The same moment, on a phone in another time zone.
        let utc = Clock::read("1798710128.000000000 +0000", Duration::ZERO).unwrap();
        assert_eq!(ends(&text, APP, &utc).len(), 2);
    }

    #[test]
    fn how_an_app_ended() {
        let of = |process: &str, reason: &str, rest: &str| {
            let e = ends(&entry("2026-12-31 15:42:10.000", process, reason, rest), APP, &clock());
            e.into_iter().next().map(|(_, e)| (e.crash, e.how))
        };
        let said = |crash, how: &str| Some((crash, how.to_string()));
        let why = "status=0 description=java.lang.IllegalStateException: no user state=empty trace=null";
        assert_eq!(
            of(APP, "4 (APP CRASH(EXCEPTION))", why),
            said(true, "The app crashed: java.lang.IllegalStateException: no user")
        );
        assert_eq!(
            of(APP, "5 (APP CRASH(NATIVE))", "status=11"),
            said(true, "The app crashed in native code (signal 11)")
        );
        assert_eq!(
            of(APP, "6 (ANR)", "status=0 description=Input dispatching timed out state=empty"),
            said(true, "The app stopped responding: Input dispatching timed out")
        );
        assert_eq!(of(APP, "7 (INITIALIZATION FAILURE)", "status=0"), said(true, "The app could not start"));
        assert_eq!(
            of(APP, "3 (LOW_MEMORY)", "status=0"),
            said(false, "Android ended the app: the phone was out of memory")
        );
        assert_eq!(of(APP, "1 (EXIT_SELF)", "status=2"), said(false, "The app quit itself"));
        assert_eq!(of(APP, "2 (SIGNALED)", "status=9"), said(false, "The app was ended by signal 9"));
        assert_eq!(of(APP, "10 (USER REQUESTED)", "subreason=21 (FORCE STOP) status=0"), None);
        assert_eq!(of(APP, "12 (DEPENDENCY DIED)", "status=0"), None);
        // Helpers come and go; only their crashes matter.
        let helper = "com.example.app:push";
        assert_eq!(of(helper, "1 (EXIT_SELF)", "status=0"), None);
        assert_eq!(
            of(helper, "4 (APP CRASH(EXCEPTION))", "status=0"),
            said(true, "The app's process com.example.app:push crashed")
        );
    }

    #[test]
    fn whose_log_it_is() {
        let list = "package:com.example.app2 uid:10200\npackage:com.example.app uid:10123,1010123\n";
        assert_eq!(app_id(list, APP, 0), Some(10123));
        // The app of the person who uses the device now, also when Android tells only the first.
        assert_eq!(app_id(list, APP, 10), Some(1_010_123));
        assert_eq!(app_id("package:com.example.app uid:10123", APP, 10), Some(1_010_123));
        assert_eq!(app_id(list, "com.example", 0), None);
        assert!(!shared(list, 10123));
        assert!(shared("package:a.b uid:10123\npackage:a.c uid:10123\n", 10123));
        assert!(shared("package:com.android.settings uid:1000\n", 1000));
    }

    /// `printable` doubles each `\`, and what the app said could not be read any more.
    #[test]
    fn the_lines_come_as_the_app_wrote_them() {
        assert!(!logcat("s", "1.0", "--uid=1").contains(&"printable"));
        let l = r#"1798710128.460 10123 7 7 I x: ORBIT_NET {"url":"https:\/\/h\/a"}"#;
        let Some(AppNews::Line(l)) = line(l, APP, 10123, &clock()) else { panic!() };
        assert_eq!(l.text, r#"ORBIT_NET {"url":"https:\/\/h\/a"}"#);
    }

    #[test]
    fn the_end_of_a_helper_is_not_that_of_the_app() {
        let helper = |process: &str| {
            let text = entry("2026-12-31 15:42:10.000", process, "4 (APP CRASH(EXCEPTION))", "status=0");
            ends(&text, APP, &clock())[0].1.helper
        };
        assert!(helper("com.example.app:push"));
        assert!(!helper(APP));
    }

    fn crash_of(cause: &mut Cause, pid: u32, thrown: &str) {
        for text in
            ["FATAL EXCEPTION: main", "Process: com.example.app, PID: 7", thrown, "\tat a.b.c(D.kt:1)", "Caused by: x"]
        {
            cause.see(&AppLine {
                at: ms(1),
                level: LogLevel::Error,
                tag: "AndroidRuntime".into(),
                text: text.into(),
                pid,
            });
        }
    }

    #[test]
    fn a_crash_is_told_with_what_was_thrown() {
        let mut cause = Cause::default();
        crash_of(&mut cause, 7, "java.lang.IllegalStateException: no user");
        let crash = AppEnd { at: ms(5), crash: true, how: "The app crashed".into(), helper: false };
        assert_eq!(cause.tell(7, crash.clone()).how, "The app crashed: java.lang.IllegalStateException: no user");
        let known = AppEnd { how: "The app crashed: known".into(), ..crash.clone() };
        assert_eq!(cause.tell(7, known.clone()), known);
        assert_eq!(Cause::default().tell(7, crash.clone()), crash);
    }

    #[test]
    fn each_crash_has_its_own_reason() {
        let mut cause = Cause::default();
        crash_of(&mut cause, 7, "A: first");
        crash_of(&mut cause, 8, "B: second");
        crash_of(&mut cause, 9, "C: of a helper");
        let crash = AppEnd { at: ms(5), crash: true, how: "The app crashed".into(), helper: false };
        assert_eq!(cause.tell(7, crash.clone()).how, "The app crashed: A: first");
        assert_eq!(cause.tell(8, crash.clone()).how, "The app crashed: B: second");
        assert_eq!(cause.tell(6, crash.clone()), crash);
        let push = AppEnd { how: "The app's process a:push crashed".into(), helper: true, ..crash };
        assert_eq!(cause.tell(9, push).how, "The app's process a:push crashed: C: of a helper");
    }
}
