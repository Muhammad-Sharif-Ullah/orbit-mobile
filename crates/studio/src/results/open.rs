//! The run on the Analytics page: which test, device, attempt, tab and moment it shows.

use std::path::{Path, PathBuf};

use orbit_core::Moment;
use orbit_runlog::Log;

use super::app::{self, LogLine, Show};
use super::{Curve, Finding, Job, Lane, Line, Shot, Step, Test, compare, findings, outcome, tests};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Timeline,
    Compare,
    Steps,
    Readings,
    Logs,
    Network,
}

impl Tab {
    pub const ALL: [Tab; 6] = [Tab::Timeline, Tab::Compare, Tab::Steps, Tab::Readings, Tab::Logs, Tab::Network];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Timeline => "Timeline",
            Tab::Compare => "Compare",
            Tab::Steps => "Steps",
            Tab::Readings => "Readings",
            Tab::Logs => "Logs",
            Tab::Network => "Network",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Open {
    pub dir: PathBuf,
    pub log: Log,
    pub tests: Vec<Test>,
    /// The last attempt of the shown test on each device: the table and Compare.
    pub jobs: Vec<Job>,
    /// An earlier attempt on the chosen device, while it is shown.
    earlier: Option<Job>,
    /// Of the shown attempt.
    pub curves: Vec<Curve>,
    pub findings: Vec<Finding>,
    /// The steps on every device.
    pub lines: Vec<Line>,
    test: usize,
    device: usize,
    /// Place in the attempts of the chosen device.
    attempt: usize,
    /// What the person chose, else the run's own.
    target: Option<u32>,
    at_ms: u64,
    /// The picture shown, for two of the same moment.
    shot: Option<usize>,
    /// The shown moment moves on by itself.
    playing: bool,
    tab: Tab,
    /// The lines of the app's log that were read, and from which file.
    app_log: Option<(PathBuf, Result<Vec<LogLine>, String>)>,
    /// The file has changed since.
    stale: bool,
    show: Show,
    only_problems: bool,
    /// What the Logs tab shows.
    pub log_lines: Vec<LogLine>,
}

impl Open {
    pub fn read(dir: &Path) -> Result<Open, String> {
        let log = orbit_runlog::open(dir).map_err(|e| e.to_string())?;
        Ok(Open::new(dir.to_path_buf(), log))
    }

    pub fn new(dir: PathBuf, log: Log) -> Open {
        let mut o = Open {
            tests: tests(&log.run),
            dir,
            log,
            jobs: Vec::new(),
            earlier: None,
            curves: Vec::new(),
            findings: Vec::new(),
            lines: Vec::new(),
            test: 0,
            device: 0,
            attempt: 0,
            target: None,
            at_ms: 0,
            shot: None,
            playing: false,
            tab: Tab::default(),
            app_log: None,
            stale: false,
            show: Show::default(),
            only_problems: false,
            log_lines: Vec::new(),
        };
        o.pick_test(0);
        o
    }

    /// The files were read again; what is shown stays as far as it is still there.
    pub fn renew(&mut self, log: Log) {
        let (attempt, at, tab, playing) = (self.attempt, self.at_ms, self.tab, self.playing);
        // At the end of a run that goes on, its newest is what the person looks at.
        let follow = self.goes_on() && !playing && at >= self.end_ms();
        let last = self.attempts().0 == self.attempts().1;
        // Tests and devices change places as results come in. A test is known by its first job:
        // two can have the same name.
        let first = |t: &Test, run: &orbit_runlog::RunFile| {
            let job = |i: &usize| run.jobs.get(*i).map(|j| (j.started_ms, j.job));
            (t.flow.clone(), t.row.clone(), t.on.iter().filter_map(|a| a.first()).filter_map(job).min())
        };
        let test = self.tests.get(self.test).map(|t| first(t, &self.log.run));
        let device = self.jobs.get(self.device).map(|j| j.file.device.clone());
        self.tests = tests(&log.run);
        self.log = log;
        self.stale = true;
        let same = self.tests.iter().position(|t| Some(first(t, &self.log.run)) == test);
        self.pick_test(same.unwrap_or(0));
        let same = self.jobs.iter().position(|j| Some(&j.file.device) == device.as_ref());
        if let Some(d) = same {
            self.pick_device(d);
        }
        if !last && same.is_some() {
            self.pick_attempt(attempt + 1);
        }
        self.show(tab);
        self.go_to(if follow { u64::MAX } else { at });
        self.playing = playing && same.is_some();
    }

    /// The run is not over yet.
    pub fn goes_on(&self) -> bool {
        self.log.run.state == orbit_runlog::State::Running && !self.log.interrupted
    }

    pub fn title(&self) -> String {
        format!("{}: {}", self.log.run.title, outcome(&self.log.run, self.log.interrupted).0)
    }

    pub fn test(&self) -> usize {
        self.test
    }

    pub fn pick_test(&mut self, test: usize) {
        if test >= self.tests.len() {
            return;
        }
        self.test = test;
        self.read_jobs();
        self.device =
            self.jobs.iter().position(|j| !j.passed() && (j.failed_step().is_some() || !j.started())).unwrap_or(0);
        self.pick_attempt(usize::MAX);
        self.show(self.tab);
    }

    fn read_jobs(&mut self) {
        let last = self.tests.get(self.test).map(Test::last).unwrap_or_default();
        self.jobs = last.into_iter().filter_map(|at| Job::read(&self.log, &self.dir, at, self.target)).collect();
        let all: Vec<_> = self.jobs.iter().map(compare::of_job).collect();
        self.lines = compare::compare(&all);
    }

    pub fn device(&self) -> usize {
        self.device
    }

    /// Another device at the same step, if it ran there.
    pub fn pick_device(&mut self, device: usize) {
        if device >= self.jobs.len() {
            return;
        }
        let path = self.step().map(|s| s.path.clone());
        self.device = device;
        self.pick_attempt(usize::MAX);
        let at = self.job().zip(path).and_then(|(j, p)| {
            let step = j.steps.iter().rposition(|s| s.path == p)?;
            Some(j.moment_of(step))
        });
        if let Some(at) = at {
            self.go_to(at);
        }
    }

    fn tries(&self) -> &[usize] {
        self.tests.get(self.test).and_then(|t| t.on.get(self.device)).map_or(&[], Vec::as_slice)
    }

    /// Which attempt is shown, counted from 1, and how many there are.
    pub fn attempts(&self) -> (usize, usize) {
        let all = self.tries().len();
        ((self.attempt + 1).min(all), all)
    }

    /// `n` counts from 1; past the end is the last one.
    pub fn pick_attempt(&mut self, n: usize) {
        let last = self.tries().len().saturating_sub(1);
        self.attempt = n.saturating_sub(1).min(last);
        self.read_earlier();
        self.look();
        let at = self.job().map(|j| j.failed_step().map_or(j.end_ms(), |s| j.moment_of(s)));
        self.go_to(at.unwrap_or(0));
    }

    fn read_earlier(&mut self) {
        let last = self.tries().len().saturating_sub(1);
        let at = self.tries().get(self.attempt).copied().filter(|_| self.attempt != last);
        self.earlier = at.and_then(|at| Job::read(&self.log, &self.dir, at, self.target));
    }

    /// Work out the curves and the findings of the shown attempt.
    fn look(&mut self) {
        self.curves = self.job().map(|j| Lane::ALL.map(|l| Curve::of(j, l)).to_vec()).unwrap_or_default();
        self.findings = match &self.earlier {
            Some(j) => findings(std::slice::from_ref(j), 0),
            None => findings(&self.jobs, self.device),
        };
        self.join_logs();
    }

    /// The shown attempt on the chosen device.
    pub fn job(&self) -> Option<&Job> {
        self.earlier.as_ref().or(self.jobs.get(self.device))
    }

    /// Frames per second to reach.
    pub fn target(&self) -> Option<u32> {
        self.job()?.target.map(|t| t.round() as u32)
    }

    pub fn aim(&mut self, fps: u32) {
        self.target = Some(fps);
        self.read_jobs();
        self.read_earlier();
        self.look();
    }

    pub fn at_ms(&self) -> u64 {
        self.at_ms
    }

    fn end_ms(&self) -> u64 {
        self.job().map_or(0, Job::end_ms)
    }

    pub fn go_to(&mut self, ms: u64) {
        self.playing = false;
        self.at_ms = ms.min(self.end_ms());
        self.shot = self.job().and_then(|j| j.shot_at(self.at_ms));
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Let the run play from the shown moment, or hold it. From the end it starts again.
    pub fn play(&mut self, on: bool) {
        if on && self.at_ms >= self.end_ms() {
            self.go_to(0);
        }
        self.playing = on && self.job().is_some();
    }

    /// So much time of the run has gone by while it plays.
    pub fn advance(&mut self, ms: u64) {
        if self.playing {
            let to = self.at_ms.saturating_add(ms);
            self.go_to(to);
            self.playing = to < self.end_ms();
        }
    }

    /// The step at the shown moment.
    pub fn step(&self) -> Option<&Step> {
        let j = self.job()?;
        // At a picture, the step it was taken for: the next one can start in the same millisecond.
        let of = self.shot.and_then(|i| j.shots.get(i)).filter(|s| s.at_ms == self.at_ms);
        of.and_then(|s| j.leaves().filter(|(_, x)| x.path == s.path && x.at_ms <= s.at_ms).last())
            .map(|(_, s)| s)
            .or_else(|| j.steps.get(j.step_at(self.at_ms)?))
    }

    /// The picture shown, as a place in the job's pictures.
    pub fn shot(&self) -> Option<usize> {
        self.shot
    }

    pub fn picture(&self) -> Option<&Shot> {
        self.job()?.shots.get(self.shot?)
    }

    /// Go some pictures on or back.
    pub fn turn(&mut self, by: i64) {
        let Some(last) = self.job().and_then(|j| j.shots.len().checked_sub(1)) else { return };
        let now = self.shot.map_or(-1, |i| i as i64);
        self.pick_shot((now + by).clamp(0, last as i64) as usize);
    }

    pub fn pick_shot(&mut self, i: usize) {
        if let Some(at) = self.job().and_then(|j| j.shots.get(i)).map(|s| s.at_ms) {
            self.playing = false;
            self.at_ms = at;
            self.shot = Some(i);
        }
    }

    /// The pictures that fit side by side on a lane, each at its time, and always the shown one:
    /// place in the job's pictures, and left edge.
    pub fn strip(&self, lane: f32, picture: f32) -> Vec<(usize, f32)> {
        let Some(j) = self.job() else { return Vec::new() };
        let left = |i: usize| {
            let at = j.shots.get(i).map_or(0, |s| s.at_ms) as f32 / j.end_ms() as f32;
            (at * lane - picture / 2.).min(lane - picture).max(0.)
        };
        let mut out: Vec<(usize, f32)> = self.shot.map(|i| (i, left(i))).into_iter().collect();
        for i in 0..j.shots.len() {
            let x = left(i);
            if out.iter().all(|(_, o)| (o - x).abs() >= picture + 2.) {
                out.push((i, x));
            }
        }
        out.sort_unstable_by_key(|(i, _)| *i);
        out
    }

    /// Where it ran and what app was tested: "on 2 devices, app: com.shop 1.2".
    pub fn about(&self) -> String {
        let mut out = match &self.jobs[..] {
            [] => String::new(),
            [one] => format!("on {}", one.name),
            all => format!("on {} devices", all.len()),
        };
        let same = |of: fn(&Job) -> Option<&String>| {
            let first = self.jobs.first().and_then(of)?;
            self.jobs.iter().all(|j| of(j) == Some(first)).then_some(first)
        };
        if let Some(app) = same(|j| j.file.app.as_ref()) {
            out += &format!(", app: {app}");
            if let Some(v) = same(|j| j.file.app_version.as_ref()) {
                out += &format!(" {v}");
            }
        }
        if self.log.interrupted {
            out += if out.is_empty() { "The run did not finish." } else { ". The run did not finish." };
        }
        out
    }

    /// Why the step failed, while the picture of its failure is shown.
    pub fn failure(&self) -> Option<&str> {
        if let Some(j) = self.job().filter(|j| !j.started()) {
            return j.file.message.as_deref();
        }
        self.picture().filter(|s| s.moment == Moment::Failure)?;
        self.step().filter(|s| s.failed())?.message.as_deref()
    }

    /// The app's log to be read now, with [`super::app::read`]: only for the Logs tab.
    pub fn log_to_read(&self) -> Option<PathBuf> {
        let file = self.job()?.app_log.file.clone().filter(|_| self.tab == Tab::Logs)?;
        let have = !self.stale && self.app_log.as_ref().is_some_and(|(f, _)| *f == file);
        (!have).then_some(file)
    }

    pub fn take_log(&mut self, file: PathBuf, lines: Result<Vec<LogLine>, String>) {
        if self.job().and_then(|j| j.app_log.file.as_ref()) == Some(&file) {
            self.app_log = Some((file, lines));
            self.stale = false;
            self.join_logs();
        }
    }

    /// What was read of the shown attempt's file.
    fn read_log(&self) -> Option<&Result<Vec<LogLine>, String>> {
        let file = self.job()?.app_log.file.as_ref()?;
        self.app_log.as_ref().filter(|(f, _)| f == file).map(|(_, r)| r)
    }

    fn join_logs(&mut self) {
        let app = self.read_log().and_then(|r| r.as_ref().ok()).map_or(&[][..], Vec::as_slice);
        let orbit = self.job().map_or(&[][..], |j| &j.lines);
        self.log_lines = app::lines(orbit, app, self.show, self.only_problems);
    }

    /// Why the app's log, or a part of it, is not shown.
    pub fn log_problem(&self) -> Option<String> {
        match self.read_log() {
            Some(Err(e)) => Some(e.clone()),
            _ => self.job()?.app_log.missing.clone(),
        }
    }

    pub fn shown_lines(&self) -> (Show, bool) {
        (self.show, self.only_problems)
    }

    pub fn show_lines(&mut self, show: Show, only_problems: bool) {
        (self.show, self.only_problems) = (show, only_problems);
        self.join_logs();
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn tabs(&self) -> Vec<Tab> {
        Tab::ALL.into_iter().filter(|t| *t != Tab::Compare || self.jobs.len() > 1).collect()
    }

    pub fn show(&mut self, tab: Tab) {
        self.tab = if self.tabs().contains(&tab) { tab } else { Tab::Timeline };
    }
}
