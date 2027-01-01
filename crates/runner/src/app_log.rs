//! The app's own log of a recorded run, in `<job>/app.log`.

//!
//! It is read beside the test and never fails it: what goes wrong here is told as the reason
//! why the log, or a part of it, is missing.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::secrets::{Secrets, Vault};
use orbit_core::{DeviceId, MOST_CALLS, RunEvent};
use orbit_driver::{AppLine, AppLog, AppNews, Driver, DriverError};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::EventSink;
use crate::net_line::{self, Call, Open};

/// More than this is not kept for one test.
const LIMIT: u64 = 20 * 1024 * 1024;
/// How long a device may take to open a log, and to give its last news.
const OPEN: Duration = Duration::from_secs(10);
const FINISH: Duration = Duration::from_secs(5);
/// The rest of a line that was cut comes at once.
const REST: Duration = Duration::from_millis(100);
/// How often it is looked whether there are new secrets.
const TIDY: Duration = Duration::from_secs(1);

/// A log and when it was opened, or why there is none.
pub(crate) type Opened = Result<(Box<dyn AppLog>, Instant), String>;

pub(crate) async fn open(driver: &Arc<dyn Driver>, app: &str, cancel: &CancellationToken) -> Opened {
    let at = Instant::now();
    let answer = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("app log: the run was cancelled".into()),
        r = tokio::time::timeout(OPEN, driver.app_log(app)) => r,
    };
    match answer {
        Ok(Ok(log)) => Ok((log, at)),
        Ok(Err(DriverError::Unsupported { detail, .. })) => Err(format!("app log: {detail}")),
        Ok(Err(e)) => Err(format!("app log: {e}")),
        Err(_) => Err(format!("app log: the device did not open it in {} s", OPEN.as_secs())),
    }
}

enum Ask {
    Follow(Opened),
    Leave(oneshot::Sender<()>),
}

/// Which test the log belongs to.
pub(crate) struct Whose {
    pub job: u64,
    pub device: DeviceId,
    pub attempt: u32,
    /// When the test began.
    pub start: Instant,
    pub folder: PathBuf,
}

/// The log of one test while it runs.
pub(crate) struct Recording {
    to: mpsc::UnboundedSender<Ask>,
    task: JoinHandle<()>,
}

impl Recording {
    pub fn start(whose: Whose, opened: Option<Opened>, events: EventSink, vault: Vault) -> Self {
        let (to, asks) = mpsc::unbounded_channel();
        let mut desk = Desk {
            whose,
            events,
            vault,
            log: None,
            stopped: false,
            calls: 0,
            pen: None,
            missing: None,
            lost: Vec::new(),
        };
        let task = tokio::spawn(async move {
            if let Some(opened) = opened {
                desk.follow(opened);
            }
            desk.work(asks).await;
        });
        Self { to, task }
    }

    /// From now on read this one.
    pub fn follow(&self, opened: Opened) {
        let _ = self.to.send(Ask::Follow(opened));
    }

    /// Take the last news of the log that is open, before its app goes away.
    pub async fn leave(&self) {
        let (tx, rx) = oneshot::channel();
        if self.to.send(Ask::Leave(tx)).is_ok() {
            let _ = rx.await;
        }
    }

    /// The test is over. The task ends when the last news are written and told.
    pub fn end(self) -> JoinHandle<()> {
        self.task
    }
}

struct Desk {
    whose: Whose,
    events: EventSink,
    vault: Vault,
    log: Option<(Box<dyn AppLog>, Instant)>,
    /// The open log gives no more news; how the app ended can still be asked.
    stopped: bool,
    /// API calls told so far.
    calls: usize,
    pen: Option<Pen>,
    /// Why no log is open.
    missing: Option<String>,
    /// Why parts of it are not there. Opening it again does not bring them back.
    lost: Vec<String>,
}

async fn next(log: &mut Option<(Box<dyn AppLog>, Instant)>, stopped: bool) -> Option<AppNews> {
    match log {
        Some((log, _)) if !stopped => log.next().await,
        _ => std::future::pending().await,
    }
}

impl Desk {
    async fn work(mut self, mut asks: mpsc::UnboundedReceiver<Ask>) {
        let mut tidy = tokio::time::interval(TIDY);
        tidy.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                ask = asks.recv() => match ask {
                    Some(Ask::Follow(opened)) => self.follow(opened),
                    Some(Ask::Leave(done)) => {
                        self.leave().await;
                        let _ = done.send(());
                    }
                    None => break,
                },
                news = next(&mut self.log, self.stopped) => match news {
                    Some(news) => self.take(news),
                    None => {
                        self.stopped = true;
                        self.lose("the device stopped giving it during the test");
                    }
                },
                _ = tidy.tick() => {
                    let done = self.pen.as_mut().map_or(Ok(()), Pen::catch_up);
                    self.wrote(done);
                }
            }
        }
        self.leave().await;
        let file = self.pen.as_ref().map(|p| p.path.display().to_string());
        let (job, device) = (self.whose.job, self.whose.device.clone());
        self.lost.extend(self.missing);
        let missing = (!self.lost.is_empty()).then(|| self.lost.join("; "));
        self.events.send(RunEvent::AppLog { job, device, file, missing });
    }

    fn follow(&mut self, opened: Opened) {
        let (log, at) = match opened {
            Ok(o) => o,
            Err(why) => {
                self.missing = Some(why);
                return;
            }
        };
        self.missing = None;
        self.log = Some((log, at));
        self.stopped = false;
        if self.pen.is_none() {
            let again = if self.whose.attempt > 1 { format!("attempt{}-", self.whose.attempt) } else { String::new() };
            let path = self.whose.folder.join(format!("{again}app.log"));
            match Pen::new(&path, self.vault.clone(), LIMIT) {
                Ok(pen) => self.pen = Some(pen),
                Err(e) => self.wrote(Err(e)),
            }
        }
    }

    async fn leave(&mut self) {
        let Some((log, opened)) = self.log.take() else { return };
        let Ok(last) = tokio::time::timeout(FINISH, log.finish()).await else {
            self.lose("the device did not give the end of it in time");
            return;
        };
        for news in last {
            self.tell(news, opened);
        }
    }

    fn take(&mut self, news: AppNews) {
        if let Some((_, opened)) = &self.log {
            let opened = *opened;
            self.tell(news, opened);
        }
    }

    fn tell(&mut self, news: AppNews, opened: Instant) {
        let start = self.whose.start;
        // What was before the test is not part of it.
        let when = |at: Duration| (opened + at).checked_duration_since(start);
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let (job, device) = (self.whose.job, self.whose.device.clone());
        match news {
            AppNews::Line(line) => {
                let Some(at) = when(line.at) else { return };
                let Some(pen) = &mut self.pen else { return };
                let (call, wrote) = pen.line(at, &line);
                self.wrote(wrote);
                if call.is_some() {
                    self.calls += 1;
                }
                if self.calls > MOST_CALLS {
                    self.lose(&format!("only the first {MOST_CALLS} API calls are kept"));
                } else if let Some(c) = call {
                    self.events.send(RunEvent::ApiCall {
                        job,
                        device,
                        at_ms: ms(at),
                        method: c.method,
                        url: c.url,
                        status: c.status,
                        ms: c.ms,
                        sent: c.sent,
                        received: c.received,
                        error: c.error,
                    });
                }
            }
            AppNews::Started { at, took } => {
                let Some(at) = when(at) else { return };
                self.events.send(RunEvent::AppStarted { job, device, at_ms: ms(at), took_ms: ms(took) });
            }
            AppNews::Ended(end) => {
                let Some(at) = when(end.at) else { return };
                let how = end.how;
                self.events.send(RunEvent::AppEnded {
                    job,
                    device,
                    at_ms: ms(at),
                    crash: end.crash,
                    how,
                    helper: end.helper,
                });
            }
            AppNews::Missing(why) => self.lose(&why),
        }
    }

    fn wrote(&mut self, result: Result<(), String>) {
        if let Err(why) = result {
            self.lose(&format!("it could not be saved: {why}"));
        }
    }

    /// A part is not there: say why, once.
    fn lose(&mut self, why: &str) {
        let why = if self.lost.is_empty() { format!("app log: {why}") } else { why.to_string() };
        if !self.lost.iter().any(|l| l.ends_with(&why)) {
            self.lost.push(why);
        }
    }
}

/// Writes the lines: cleaned, without secrets, and not without end.
struct Pen {
    path: PathBuf,
    /// `None` after a write failed, or when the limit is reached.
    out: Option<File>,
    vault: Vault,
    /// The secrets hidden in the file so far.
    hidden: Secrets,
    limit: u64,
    written: u64,
    /// Calls that were cut, by process and tag, and when: their rest is still to come.
    cut: HashMap<(u32, String), (Open, Duration)>,
}

impl Pen {
    fn new(path: &Path, vault: Vault, limit: u64) -> Result<Pen, String> {
        let cannot = |e: std::io::Error| format!("{}: {e}", path.display());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(cannot)?;
        }
        let out = Some(File::create(path).map_err(cannot)?);
        let hidden = vault.get();
        Ok(Pen { path: path.to_path_buf(), out, vault, hidden, limit, written: 0, cut: HashMap::new() })
    }

    /// Write one line, `at` after the start of the test. Gives the API call it tells of, if it
    /// does, and how the writing went.
    fn line(&mut self, at: Duration, line: &AppLine) -> (Option<Call>, Result<(), String>) {
        let who = (line.pid, line.tag.clone());
        let mut net = net_line::read(&line.text);
        let cut = self.cut.remove(&who).filter(|(_, since)| line.at.saturating_sub(*since) <= REST);
        if net.is_none()
            && let Some((open, since)) = cut
        {
            if let Some(open) = open.read(&line.text) {
                self.cut.insert(who, (open, since));
            }
            return (None, Ok(()));
        }
        if let Some(open) = net.as_ref().and_then(|n| n.open) {
            self.cut.insert(who, (open, line.at));
        }
        let text = net.as_ref().map_or(line.text.as_str(), |n| &n.text).replace(char::is_control, " ");
        let (level, tag) = (line.level.letter(), line.tag.replace(char::is_control, " "));
        let whole = format!("{}.{:03} {level} {tag}: {text}\n", at.as_secs(), at.subsec_millis());
        let wrote = self.write(&whole);
        (net.take().and_then(|n| n.call), wrote)
    }

    fn write(&mut self, line: &str) -> Result<(), String> {
        self.catch_up()?;
        let Some(out) = &mut self.out else { return Ok(()) };
        let mut line = self.hidden.hide(line);
        let full = self.written + line.len() as u64 > self.limit;
        if full {
            line = "Log limit reached\n".into();
        }
        self.written += line.len() as u64;
        let wrote = out.write_all(line.as_bytes()).map_err(|e| format!("{}: {e}", self.path.display()));
        if full || wrote.is_err() {
            self.out = None;
        }
        wrote
    }

    /// Hide in the lines so far what became a secret since.
    fn catch_up(&mut self) -> Result<(), String> {
        let now = self.vault.get();
        if now == self.hidden {
            return Ok(());
        }
        let cannot = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let old = std::fs::read_to_string(&self.path).map_err(cannot)?;
        let new = now.hide(&old);
        if new != old {
            // Beside it first: a full disk must not cost what is there.
            let beside = self.path.with_extension("log.new");
            let made = File::create(&beside).and_then(|mut out| {
                out.write_all(new.as_bytes())?;
                std::fs::rename(&beside, &self.path)?;
                Ok(out)
            });
            let out = made.map_err(|e| {
                let _ = std::fs::remove_file(&beside);
                cannot(e)
            })?;
            if self.out.is_some() {
                self.out = Some(out);
            }
        }
        self.hidden = now;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::secrets::Secrets;
    use orbit_driver::LogLevel;

    struct Gone(PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn pen(name: &str, limit: u64) -> (Pen, Gone, Vault) {
        let path = std::env::temp_dir().join(format!("orbit-app-log-{name}-{}", std::process::id()));
        let vault = Vault::default();
        (Pen::new(&path, vault.clone(), limit).unwrap(), Gone(path), vault)
    }

    fn line(ms: u64, pid: u32, text: &str) -> AppLine {
        AppLine { at: Duration::from_millis(ms), level: LogLevel::Info, tag: "flutter".into(), text: text.into(), pid }
    }

    fn write(pen: &mut Pen, l: AppLine) -> Option<Call> {
        let (call, wrote) = pen.line(l.at, &l);
        wrote.unwrap();
        call
    }

    fn secret(value: &str) -> Secrets {
        let mut s = Secrets::default();
        s.add("PASSWORD", value);
        s
    }

    #[test]
    fn the_rest_of_a_cut_call_is_dropped() {
        let (mut p, f, _) = pen("cut", LIMIT);
        write(&mut p, line(1000, 7, r#"ORBIT_NET {"method":"GET","url":"https://h/a?token=hun"#));
        write(&mut p, line(1000, 8, "of another process"));
        write(&mut p, line(1001, 7, r#"ter2","status":200}"#));
        write(&mut p, line(1002, 7, "after it"));
        let text = std::fs::read_to_string(&f.0).unwrap();
        assert_eq!(
            text,
            "1.000 I flutter: ORBIT_NET (not readable)\n1.000 I flutter: of another process\n1.002 I flutter: after it\n"
        );
    }

    #[test]
    fn a_call_whose_rest_never_comes_takes_no_other_lines() {
        let (mut p, f, _) = pen("lost", LIMIT);
        write(&mut p, line(1000, 7, r#"ORBIT_NET {"method":"GET","url":"https://h/a?to"#));
        write(&mut p, line(1500, 7, "much later"));
        let again = write(&mut p, line(1501, 7, r#"ORBIT_NET {"method":"GET","url":"/b"}"#));
        assert_eq!(again.unwrap().url, "/b");
        assert!(std::fs::read_to_string(&f.0).unwrap().contains("much later"));
    }

    #[test]
    fn a_new_call_right_after_a_cut_one_is_read() {
        let (mut p, _f, _) = pen("next", LIMIT);
        write(&mut p, line(1000, 7, r#"ORBIT_NET {"method":"GET","url":"/a?to"#));
        assert!(write(&mut p, line(1000, 7, r#"ORBIT_NET {"method":"GET","url":"/b"}"#)).is_some());
    }

    #[test]
    fn the_log_ends_at_its_limit_with_one_line() {
        let (mut p, f, _) = pen("limit", 100);
        for n in 0..50 {
            write(&mut p, line(n, 7, "twenty characters...."));
        }
        // The calls go to the timeline all the same.
        assert!(write(&mut p, line(60, 7, r#"ORBIT_NET {"method":"GET","url":"/b"}"#)).is_some());
        let text = std::fs::read_to_string(&f.0).unwrap();
        assert!(text.ends_with("....\nLog limit reached\n"), "{text}");
        assert_eq!(text.matches("limit").count(), 1);
        assert!(text.len() < 150);
    }

    #[test]
    fn a_secret_learned_late_is_hidden_and_writing_goes_on() {
        let (mut p, f, vault) = pen("late", LIMIT);
        write(&mut p, line(1, 7, "hunter2 one"));
        vault.extend(&secret("hunter2"));
        p.catch_up().unwrap();
        assert_eq!(std::fs::read_to_string(&f.0).unwrap(), "0.001 I flutter: ••• one\n");
        vault.extend(&secret("swordfish"));
        write(&mut p, line(2, 7, "swordfish two"));
        let text = std::fs::read_to_string(&f.0).unwrap();
        assert_eq!(text, "0.001 I flutter: ••• one\n0.002 I flutter: ••• two\n");
    }

    #[test]
    fn hiding_a_late_secret_never_leaves_half_a_file() {
        use std::io::Read;
        let (mut p, f, vault) = pen("whole", LIMIT);
        write(&mut p, line(1, 7, "hunter2 one"));
        let mut before = File::open(&f.0).unwrap();
        vault.extend(&secret("hunter2"));
        p.catch_up().unwrap();
        // The new text came beside the old one, and took its place when it was whole.
        let mut text = String::new();
        before.read_to_string(&mut text).unwrap();
        assert_eq!(text, "0.001 I flutter: hunter2 one\n");
        assert_eq!(std::fs::read_to_string(&f.0).unwrap(), "0.001 I flutter: ••• one\n");
    }

    /// Gives its news, then says that the log is over.
    struct Fake {
        news: std::collections::VecDeque<AppNews>,
        last: Vec<AppNews>,
        /// Else it goes on without news.
        stops: bool,
    }

    #[async_trait::async_trait]
    impl AppLog for Fake {
        async fn next(&mut self) -> Option<AppNews> {
            match self.news.pop_front() {
                None if !self.stops => std::future::pending().await,
                news => news,
            }
        }
        async fn finish(self: Box<Self>) -> Vec<AppNews> {
            self.last
        }
    }

    /// What is told when the test reads these logs one after the other.
    async fn told(name: &str, logs: Vec<(Vec<AppNews>, Vec<AppNews>, bool)>) -> (Vec<RunEvent>, Option<String>) {
        let folder = std::env::temp_dir().join(format!("orbit-app-desk-{name}-{}", std::process::id()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let start = Instant::now();
        let whose = Whose { job: 1, device: DeviceId::new("d"), attempt: 1, start, folder: folder.clone() };
        let rec = Recording::start(whose, None, EventSink::new(tx), Vault::default());
        for (news, last, stops) in logs {
            rec.follow(Ok((Box::new(Fake { news: news.into(), last, stops }), start)));
            tokio::time::sleep(Duration::from_millis(50)).await;
            rec.leave().await;
        }
        rec.end().await.unwrap();
        let _ = std::fs::remove_dir_all(&folder);
        let mut events = Vec::new();
        while let Ok(e) = rx.try_recv() {
            events.push(e);
        }
        let missing = events.iter().find_map(|e| match e {
            RunEvent::AppLog { missing, .. } => Some(missing.clone()),
            _ => None,
        });
        (events, missing.unwrap())
    }

    #[tokio::test]
    async fn a_crash_is_told_also_when_the_log_stopped() {
        let how = "The app crashed".to_string();
        let end = AppNews::Ended(orbit_driver::AppEnd { at: Duration::ZERO, crash: true, how, helper: false });
        let (events, missing) = told("stopped", vec![(vec![], vec![end], true)]).await;
        assert!(events.iter().any(|e| matches!(e, RunEvent::AppEnded { crash: true, .. })), "{events:?}");
        assert!(missing.unwrap().contains("stopped giving it"));
    }

    #[tokio::test]
    async fn a_lost_part_is_told_also_when_the_log_was_opened_again() {
        let one = || AppNews::Line(line(1, 7, "x"));
        let (_, missing) = told("again", vec![(vec![one()], vec![], true), (vec![one()], vec![], false)]).await;
        assert!(missing.unwrap().contains("stopped giving it"));
    }

    #[tokio::test]
    async fn what_the_device_could_not_tell_is_said() {
        let (_, missing) = told("untold", vec![(vec![], vec![AppNews::Missing("no answer".into())], false)]).await;
        assert!(missing.unwrap().contains("no answer"));
    }

    #[tokio::test]
    async fn calls_without_end_are_not_all_kept() {
        let call = AppNews::Line(line(1, 7, r#"ORBIT_NET {"method":"GET","url":"/b"}"#));
        let many = vec![call; orbit_core::MOST_CALLS + 2];
        let (events, missing) = told("many", vec![(vec![], many, false)]).await;
        let calls = events.iter().filter(|e| matches!(e, RunEvent::ApiCall { .. })).count();
        assert_eq!(calls, orbit_core::MOST_CALLS);
        assert!(missing.unwrap().contains("API calls"));
    }

    #[test]
    fn a_secret_in_the_address_or_the_tag_is_hidden() {
        let (mut p, f, vault) = pen("url", LIMIT);
        vault.extend(&secret("hunter2"));
        write(&mut p, line(1, 7, r#"ORBIT_NET {"method":"GET","url":"/reset/hunter2"}"#));
        write(&mut p, AppLine { tag: "hunter2".into(), ..line(2, 7, "x") });
        let text = std::fs::read_to_string(&f.0).unwrap();
        assert!(text.contains("/reset/•••") && text.contains("I •••: x") && !text.contains("hunter2"), "{text}");
    }

    #[test]
    fn one_line_stays_one_line() {
        let (mut p, f, _) = pen("breaks", LIMIT);
        write(&mut p, line(1, 7, "a\rb\nc"));
        assert_eq!(std::fs::read_to_string(&f.0).unwrap().lines().count(), 1);
    }
}
