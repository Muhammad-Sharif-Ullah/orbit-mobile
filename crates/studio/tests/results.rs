//! The Results page, read from runs written as a real run writes them.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::{DeviceId, FlowStatus, Moment, Platform, Point, RunEvent, Size, StepStatus, TouchKind};
use orbit_runlog::{At, DeviceFile, JobFile, Log, RunFile, SCHEMA, Saved, State, Totals};
use orbit_runner::perf::Sample;
use orbit_studio::results::{
    Call, Curve, Job, Lane, LogLine, Open, Pick, Server, Shelf, Show, Tab, Tone, Took, app, compare, findings, outcome,
    slow_of, targets, tests, zip,
};

fn job(id: u64, device: &str, flow: &str, attempt: u32, result: Option<FlowStatus>) -> JobFile {
    JobFile {
        job: id,
        device: DeviceId::new(device),
        flow: flow.into(),
        row: None,
        attempt,
        app: None,
        app_version: None,
        started_ms: 0,
        result,
        message: None,
        duration_ms: 5000,
        totals: Totals::default(),
        missing: Vec::new(),
        folder: None,
    }
}

fn run(jobs: Vec<JobFile>) -> RunFile {
    let mut devices: Vec<DeviceFile> = Vec::new();
    for j in &jobs {
        if !devices.iter().any(|d| d.id == j.device) {
            devices.push(DeviceFile {
                id: j.device.clone(),
                name: format!("Phone {}", j.device),
                platform: Platform::Android,
                os_version: "16".into(),
                simulator: false,
                screen: None,
                refresh_us: Some(16_667),
            });
        }
    }
    RunFile {
        schema: SCHEMA.into(),
        title: "Login".into(),
        started: "2026-12-31T06:40:12Z".into(),
        duration_ms: 5000,
        state: State::Done,
        keep: true,
        command: "orbit run".into(),
        version: "0.2.0".into(),
        target_fps: None,
        pid: 1,
        stopped: None,
        devices,
        jobs,
    }
}

const OK: Option<FlowStatus> = Some(FlowStatus::Passed);
const BAD: Option<FlowStatus> = Some(FlowStatus::Failed);

#[test]
fn a_retry_belongs_to_its_test_and_failed_tests_come_first() {
    let r = run(vec![
        job(1, "a", "Login", 1, OK),
        job(2, "b", "Login", 1, BAD),
        job(3, "b", "Login", 2, OK),
        job(4, "a", "Pay", 1, BAD),
    ]);
    let t = tests(&r);
    assert_eq!(t.iter().map(|t| t.flow.as_str()).collect::<Vec<_>>(), ["Pay", "Login"]);
    assert_eq!(t[1].on, [vec![0], vec![1, 2]]);
    assert_eq!(t[1].last(), [0, 2]);
    assert_eq!(t[1].tone, Tone::Good);
}

#[test]
fn a_retry_on_another_device_stays_one_try_of_the_same_test() {
    let r = run(vec![job(1, "a", "Login", 1, BAD), job(2, "b", "Login", 2, OK)]);
    let t = tests(&r);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].on, [vec![0, 1]]);
}

#[test]
fn the_same_name_twice_on_one_device_is_two_tests() {
    let r = run(vec![job(1, "a", "Login", 1, OK), job(2, "a", "Login", 1, BAD)]);
    let t = tests(&r);
    assert_eq!(t.iter().map(|t| t.on.clone()).collect::<Vec<_>>(), [vec![vec![1]], vec![vec![0]]]);
}

#[test]
fn devices_stand_by_name_whoever_was_first() {
    let r = run(vec![job(1, "10", "Login", 1, OK), job(2, "2", "Login", 1, BAD), job(3, "1", "Login", 1, OK)]);
    let on: Vec<_> = tests(&r)[0].on.iter().map(|a| r.jobs[a[0]].device.to_string()).collect();
    assert_eq!(on, ["1", "2", "10"]);
}

#[test]
fn the_outcome_in_words() {
    let three = |x| run(vec![job(1, "a", "L", 1, OK), job(2, "b", "L", 1, x), job(3, "c", "L", 1, x)]);
    assert_eq!(outcome(&three(BAD), false), ("1 of 3 devices passed".into(), Tone::Bad));
    assert_eq!(outcome(&three(OK), false), ("Passed".into(), Tone::Good));
    let two = run(vec![job(1, "a", "L", 1, OK), job(2, "a", "M", 1, BAD)]);
    assert_eq!(outcome(&two, false).0, "1 of 2 tests passed");
    assert_eq!(outcome(&run(vec![job(1, "a", "L", 1, BAD)]), false).0, "Failed");
    assert_eq!(outcome(&run(vec![job(1, "a", "L", 1, None)]), true).0, "Interrupted");
    let stopped = run(vec![job(1, "a", "L", 1, Some(FlowStatus::Cancelled))]);
    assert_eq!(outcome(&stopped, false), ("Stopped".into(), Tone::Plain));
    assert_eq!(outcome(&run(vec![]), false).0, "No test ran");
    // Nothing went wrong, and yet not all of it was tested.
    let skipped = Some(FlowStatus::Skipped);
    let mut part = run(vec![job(1, "a", "L", 1, OK), job(0, "-", "M", 1, skipped)]);
    part.devices.retain(|d| d.id.to_string() == "a");
    assert_eq!(outcome(&part, false), ("1 of 2 tests passed".into(), Tone::Plain));
    assert_eq!(outcome(&run(vec![job(0, "-", "M", 1, skipped)]), false), ("Skipped".into(), Tone::Plain));
}

#[test]
fn a_screen_cannot_reach_more_than_its_rate() {
    assert_eq!(targets(Some(16_667)), [(30, true), (60, true), (90, false), (120, false)]);
    assert_eq!(targets(Some(8_333)), [(30, true), (60, true), (90, true), (120, true)]);
    assert!(targets(None).iter().all(|t| t.1));
}

/// Writes the events of a job.
struct Tape {
    job: u64,
    events: Vec<At>,
}

impl Tape {
    fn new(job: u64) -> Self {
        Self { job, events: Vec::new() }
    }

    fn add(&mut self, at_ms: u64, event: RunEvent) {
        self.events.push(At { at_ms, event });
    }

    fn start(&mut self, at: u64, path: &str, label: &str) {
        let (job, device) = (self.job, DeviceId::new("a"));
        self.add(at, RunEvent::StepStarted { job, device, path: path.into(), label: label.into() });
    }

    fn end(&mut self, at: u64, path: &str, label: &str, status: StepStatus, ms: u64) {
        self.add(
            at,
            RunEvent::StepFinished {
                job: self.job,
                device: DeviceId::new("a"),
                path: path.into(),
                label: label.into(),
                status,
                duration_ms: ms,
                message: (status == StepStatus::Failed).then(|| "not found".into()),
            },
        );
    }

    fn shot(&mut self, at: u64, path: &str, moment: Moment, picture: &str) {
        self.add(
            at,
            RunEvent::Screen {
                job: self.job,
                device: DeviceId::new("a"),
                path: path.into(),
                moment,
                picture: Some(picture.into()),
                elements: None,
                screen: Some(Size { width: 100, height: 200 }),
                missing: None,
                took_ms: 20,
            },
        );
    }

    fn tap(&mut self, at: u64) {
        self.add(
            at,
            RunEvent::Touch {
                job: self.job,
                device: DeviceId::new("a"),
                kind: TouchKind::Tap,
                at: Point { x: 10, y: 20 },
                to: None,
                screen: Some(Size { width: 100, height: 200 }),
                duration_ms: 0,
            },
        );
    }

    fn sample(&mut self, at: u64, cpu: f32, memory: u64, data: u64, gaps: &[u32]) {
        self.add(
            at + 1000,
            RunEvent::PerfSample {
                job: self.job,
                device: DeviceId::new("a"),
                at_ms: at,
                cpu: Some(cpu),
                memory: Some(memory),
                rx: Some(data),
                tx: Some(0),
                frames: Some(gaps.len() as u32),
                janky: Some(0),
                gaps: Some(gaps.to_vec()),
                refresh_us: Some(16_667),
                servers: Vec::new(),
            },
        );
    }

    fn call(&mut self, at: u64, method: &str, url: &str, status: Option<u16>, error: Option<&str>) {
        self.add(
            at,
            RunEvent::ApiCall {
                job: self.job,
                device: DeviceId::new("a"),
                at_ms: at,
                method: method.into(),
                url: url.into(),
                status,
                ms: Some(180),
                sent: None,
                received: Some(2048),
                error: error.map(Into::into),
            },
        );
    }
}

/// A test that began one second into the run: launch, a loop of one tap, a failing assert.
fn log(target: Option<u32>) -> Log {
    let mut t = Tape::new(1);
    t.start(1000, "1", "launch");
    t.shot(3000, "1", Moment::End, "a/1/steps/1.jpg");
    t.end(3050, "1", "launch", StepStatus::Passed, 2000);
    t.start(3050, "2", "repeat 1 time");
    t.start(3060, "2[1].1", "tap Login");
    t.shot(3100, "2[1].1", Moment::Touch, "a/1/steps/2.jpg");
    t.tap(3120);
    t.end(3200, "2[1].1", "tap Login", StepStatus::Passed, 100);
    t.end(3210, "2", "repeat 1 time", StepStatus::Passed, 160);
    t.start(3210, "3", "assert visible \"Home\"");
    t.sample(1000, 30.0, 100 << 20, 500, &[16_667, 33_333, 33_333, 16_667]);
    t.sample(2200, 101.0, 120 << 20, 300_000, &[33_333, 0, 0, 900_000]);
    t.shot(5900, "3", Moment::Failure, "../../secret.jpg");
    t.end(5950, "3", "assert visible \"Home\"", StepStatus::Failed, 2690);
    let mut j = job(1, "a", "Login", 1, BAD);
    j.started_ms = 1000;
    j.duration_ms = 4950;
    let mut r = run(vec![j]);
    r.target_fps = target;
    Log { run: r, events: t.events, interrupted: false }
}

fn read(log: &Log, target: Option<u32>) -> Job {
    Job::read(log, Path::new("/run"), 0, target).unwrap()
}

#[test]
fn times_count_from_the_start_of_the_test() {
    let j = read(&log(None), None);
    let steps: Vec<_> = j.steps.iter().map(|s| (s.path.as_str(), s.at_ms, s.end_ms, s.took_ms, s.leaf)).collect();
    assert_eq!(
        steps,
        [
            ("1", 0, Some(2050), 2000, true),
            ("2", 2050, Some(2210), 160, false),
            ("2[1].1", 2060, Some(2200), 100, true),
            ("3", 2210, Some(4950), 2690, true),
        ]
    );
    assert_eq!(j.end_ms(), 4950);
    assert_eq!(j.result(), "Failed at step 3");
    assert_eq!(j.time().unwrap(), "5.0 s");
}

#[test]
fn a_moment_finds_its_step_and_picture() {
    let j = read(&log(None), None);
    assert_eq!(j.step_at(0), Some(0));
    assert_eq!(j.step_at(2100), Some(2), "the step in the loop, not the loop");
    assert_eq!(j.step_at(9999), Some(3));
    assert_eq!(j.shot_at(1000), None, "no picture existed yet");
    assert_eq!(j.shot_at(2105), Some(1));
    assert_eq!(j.moment_of(3), 4900);
    assert_eq!(j.shots[1].touch, Some(0));
    assert_eq!(j.touches[0].at, Point { x: 10, y: 20 });
    assert_eq!(j.shots[0].touch, None);
}

#[test]
fn nothing_outside_the_run_is_opened() {
    let j = read(&log(None), None);
    assert_eq!(j.shots[0].picture.as_deref(), Some(Path::new("/run/a/1/steps/1.jpg")));
    assert_eq!(j.shots[2].picture, None);
}

#[test]
fn a_screen_that_drew_nothing_was_still() {
    assert_eq!(slow_of(0, 0), "still");
    assert_eq!(slow_of(0, 62), "0 of 62");
}

#[test]
fn slow_frames_follow_the_target() {
    let l = log(None);
    // The first gap has nothing before it; the pause of 900 ms is no frame.
    assert_eq!(read(&l, None).slow_frames().unwrap(), "3 of 8", "the screen's own 60");
    assert_eq!(read(&l, Some(30)).slow_frames().unwrap(), "0 of 8");
    assert_eq!(read(&log(Some(30)), None).slow_frames().unwrap(), "0 of 8", "the target of the run");
    assert_eq!(read(&log(Some(30)), Some(60)).slow_frames().unwrap(), "3 of 8", "the one chosen now wins");
    assert_eq!(read(&l, None).fps().unwrap(), "34 FPS");
}

#[test]
fn curves_carry_the_readings_and_the_limit() {
    let j = read(&log(None), Some(60));
    let cpu = Curve::of(&j, Lane::Cpu);
    assert_eq!(cpu.points, [(1000, 30.0), (2200, 101.0)]);
    assert_eq!(cpu.peak_text(), "peak 101%");
    assert_eq!(cpu.at(500), Some(30.0));
    assert_eq!(cpu.at(1500), Some(101.0));
    assert_eq!(cpu.at(3000), Some(101.0), "the next reading is not due yet");
    assert_eq!(cpu.at(9999), None, "nobody read then");
    let frames = Curve::of(&j, Lane::Frames);
    assert_eq!(frames.limit, Some(25.0));
    assert!((frames.peak - 33.333).abs() < 0.001);
    assert!(frames.top > 25.0);
}

/// A run whose memory was read at these times, and whose app ended at those.
fn memory(at: &[u64], ends: &[u64]) -> Curve {
    let mut j = read(&log(None), None);
    let sample = j.perf.samples[0].clone();
    j.perf.samples = at.iter().map(|ms| Sample { at_ms: *ms, memory: Some(*ms), ..sample.clone() }).collect();
    j.ends = ends
        .iter()
        .map(|ms| app::End { at_ms: *ms, crash: true, how: "The app crashed".into(), helper: false })
        .collect();
    Curve::of(&j, Lane::Memory)
}

#[test]
fn an_app_that_ended_has_no_readings() {
    let c = memory(&[1000, 2000, 3000], &[3400]);
    assert_eq!(c.at(3300), Some(3000.0));
    assert_eq!(c.at(3500), None, "it had just crashed");
    assert_eq!(c.at(0), Some(1000.0));
    let late = memory(&[17_000, 18_000], &[]);
    assert_eq!(late.at(5000), None, "it was not started yet");
    assert_eq!(late.at(16_500), Some(17_000.0));
}

#[test]
fn a_helper_that_ended_does_not_cut_the_curve() {
    let mut j = read(&log(None), None);
    let sample = j.perf.samples[0].clone();
    j.perf.samples =
        [1000, 2000, 3000].iter().map(|ms| Sample { at_ms: *ms, memory: Some(*ms), ..sample.clone() }).collect();
    let how = "The app's process com.x:push crashed".to_string();
    j.ends = vec![app::End { at_ms: 2300, crash: true, how, helper: true }];
    assert_eq!(Curve::of(&j, Lane::Memory).parts().len(), 1);
}

#[test]
fn a_curve_is_not_drawn_through_a_time_without_readings() {
    let times = |c: &Curve| c.parts().iter().map(|p| p.iter().map(|x| x.0).collect::<Vec<_>>()).collect::<Vec<_>>();
    assert_eq!(times(&memory(&[1000, 2000, 9000, 10_000], &[])), [vec![1000, 2000], vec![9000, 10_000]]);
    // It crashed and was started again between two readings.
    assert_eq!(times(&memory(&[1000, 2000, 3000], &[2300])), [vec![1000, 2000], vec![3000]]);
    // A slow device, read every four seconds, is no gap.
    assert_eq!(times(&memory(&[1000, 5000, 9000], &[])), [vec![1000, 5000, 9000]]);
    assert!(times(&memory(&[], &[])).is_empty());
}

#[test]
fn a_reading_that_is_missing_says_why() {
    let mut l = log(None);
    l.events.retain(|e| !matches!(e.event, RunEvent::PerfSample { .. }));
    l.run.jobs[0].missing = vec!["frames: a simulator draws on the Mac".into(), "performance: too short".into()];
    let j = read(&l, None);
    assert_eq!(j.slow_frames(), Err("a simulator draws on the Mac".into()));
    assert_eq!(j.cpu_peak(), Err("too short".into()));
    let c = Curve::of(&j, Lane::Frames);
    assert!(c.points.is_empty());
    assert_eq!(c.missing.as_deref(), Some("a simulator draws on the Mac"));
}

#[test]
fn a_step_the_run_never_ended_stays_open() {
    let mut l = log(None);
    l.events.truncate(l.events.len() - 2);
    l.run.jobs[0].result = None;
    l.interrupted = true;
    let j = read(&l, None);
    assert_eq!(j.steps[3].end_ms, None);
    assert_eq!(j.result(), "Did not finish");
    assert!(j.time().is_err());
}

/// A folder for one test, empty, with one whole run in it.
fn one_run(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("orbit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let one = dir.join("2026-12-31T06-40-12Z-login");
    fs::create_dir_all(one.join("a/1")).unwrap();
    let mut file = run(vec![job(1, "a", "Login", 1, OK)]);
    file.keep = false;
    fs::write(one.join("run.json"), serde_json::to_string(&file).unwrap()).unwrap();
    fs::write(one.join("events.jsonl"), "").unwrap();
    fs::write(one.join("a/1/shot.jpg"), [7; 3000]).unwrap();
    (dir, one)
}

#[test]
fn an_exported_run_opens_in_orbit_again() {
    let (dir, one) = one_run("import");
    let to = dir.join("run.zip");
    zip::write(std::slice::from_ref(&one), &to).unwrap();
    let runs = dir.join("other project/runs");
    let got = zip::read(&to, &runs).unwrap();
    assert_eq!(got, [runs.join(one.file_name().unwrap())]);
    assert_eq!(fs::read(got[0].join("a/1/shot.jpg")).unwrap(), [7; 3000]);
    assert!(Open::read(&got[0]).unwrap().log.run.keep, "the next run does not take it away");
    assert_eq!(orbit_runlog::list(&runs).len(), 1);
    // Once more: the one that is there is shown, as it is.
    fs::write(got[0].join("mine.txt"), "x").unwrap();
    assert_eq!(zip::read(&to, &runs).unwrap(), got);
    assert!(got[0].join("mine.txt").exists());
    let left: Vec<_> = fs::read_dir(&runs).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left.len(), 2, "the run and .gitignore: {left:?}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_zip_that_is_no_export_writes_nothing() {
    let (dir, one) = one_run("bad-import");
    let to = dir.join("run.zip");
    zip::write(std::slice::from_ref(&one), &to).unwrap();
    let good = fs::read(&to).unwrap();
    let runs = dir.join("runs");
    let swap = |from: &[u8], to: &[u8]| -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let mut out = good.clone();
        for i in 0..out.len() - from.len() {
            if out[i..].starts_with(from) {
                out[i..i + from.len()].copy_from_slice(to);
            }
        }
        out
    };
    let name = b"2026-12-31T06-40-12Z-login/a/1/shot.jpg";
    let cases: [(&str, Vec<u8>); 7] = [
        ("empty", Vec::new()),
        ("text", b"no zip at all, only some text in a file".to_vec()),
        ("cut", good[..good.len() / 2].to_vec()),
        ("damaged", swap(&[7; 16], &[8; 16])),
        ("out of the folder", swap(name, b"2026-12-31T06-40-12Z-login/../../../x.j")),
        ("whole path", swap(name, b"/026-12-31T06-40-12Z-login/a/1/shot.jpg")),
        ("windows path", swap(name, b"2026-12-31T06-40-12Z-login/..\\..\\xxxxxx")),
    ];
    for (what, bytes) in cases {
        fs::write(&to, bytes).unwrap();
        let e = zip::read(&to, &runs).unwrap_err();
        assert!(e.contains("cannot open") && e.contains("Export"), "{what}: {e}");
        let left = orbit_runlog::list(&runs).len();
        let hidden = fs::read_dir(&runs).map_or(0, |d| d.filter(|f| f.as_ref().unwrap().path().is_dir()).count());
        assert_eq!((left, hidden), (0, 0), "{what}");
    }
    assert!(!dir.join("x.j").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_run_that_goes_on_is_told_as_running() {
    let mut l = log(None);
    l.events.truncate(l.events.len() - 2);
    l.run.jobs[0].result = None;
    l.run.state = State::Running;
    assert_eq!(outcome(&l.run, false), ("Running".into(), Tone::Running));
    assert_eq!(outcome(&l.run, true), ("Interrupted".into(), Tone::Bad));
    let j = read(&l, None);
    assert!(j.running());
    assert_eq!(j.result(), "Running");
    assert_eq!(j.time(), Err("it is still running".into()));
    l.events.retain(|e| !matches!(e.event, RunEvent::PerfSample { .. }));
    assert_eq!(read(&l, None).cpu_peak(), Err("it is still running".into()));
    // One phone can be done while another goes on.
    l.run.jobs[0].result = OK;
    assert!(!read(&l, None).running());
    l.run.jobs[0].result = None;
    l.interrupted = true;
    assert_eq!(read(&l, None).result(), "Did not finish");
}

#[test]
fn a_run_can_be_played_from_start_to_end() {
    let mut o = Open::new("/run".into(), log(None));
    let end = o.job().unwrap().end_ms();
    o.go_to(end);
    o.play(true);
    assert!(o.playing());
    assert_eq!(o.at_ms(), 0, "at the end it starts again");
    o.advance(2100);
    assert_eq!(o.at_ms(), 2100);
    let shot = o.shot();
    o.advance(end);
    assert_eq!(o.at_ms(), end);
    assert!(!o.playing(), "it stops at the end");
    assert_ne!(o.shot(), shot);
    o.advance(10);
    assert_eq!(o.at_ms(), end);
    // From the middle it goes on from there, and a person's own move stops it.
    for stop in [|o: &mut Open| o.go_to(900), |o: &mut Open| o.turn(1), |o: &mut Open| o.pick_device(0)] {
        o.go_to(500);
        o.play(true);
        assert_eq!(o.at_ms(), 500);
        stop(&mut o);
        assert!(!o.playing());
    }
    // Reading the files again does not.
    o.go_to(500);
    o.play(true);
    o.renew(log(None));
    assert!(o.playing());
    assert_eq!(o.at_ms(), 500);
    o.play(false);
    assert!(!o.playing());
}

#[test]
fn a_run_that_goes_on_is_followed_from_its_end_only() {
    let part = |events: usize| {
        let mut l = log(None);
        l.events.truncate(events);
        l.run.jobs[0].result = None;
        l.run.jobs[0].duration_ms = 0;
        l.run.state = State::Running;
        l
    };
    let all = log(None).events.len();
    let mut o = Open::new("/run".into(), part(4));
    assert!(o.goes_on());
    let before = o.at_ms();
    o.renew(part(all - 1));
    assert!(o.at_ms() > before, "the newest is shown");
    o.go_to(100);
    o.renew(log(None));
    assert_eq!(o.at_ms(), 100, "a chosen moment stays");
    assert!(!o.goes_on());
}

#[test]
fn only_what_is_proven_is_worth_a_look() {
    let mut good = read(&log(None), None);
    good.file.result = OK;
    good.name = "Phone b".into();
    let jobs = [read(&log(None), None), good];
    let texts: Vec<_> = findings(&jobs, 0).into_iter().map(|f| (f.at_ms, f.text)).collect();
    assert_eq!(texts[0], (4900, "Step 3 failed: assert visible \"Home\"".into()));
    assert_eq!(texts[1].1, "Failed only on Phone a; passed on the other device");
    assert_eq!(texts[2], (0, "Slowest passed step: 1 launch (2.0 s)".into()));
    assert!(texts.len() <= 5);

    // Not "only here" once another device failed too.
    let mut third = read(&log(None), None);
    third.name = "Phone c".into();
    let more = [read(&log(None), None), jobs[1].clone(), third];
    assert!(findings(&more, 0).iter().all(|f| !f.text.contains("only")));

    let mut quiet = log(None);
    quiet.events.retain(|e| !matches!(e.event, RunEvent::PerfSample { .. }));
    let mut j = read(&quiet, None);
    j.steps.retain(|s| s.path == "2[1].1");
    assert_eq!(findings(&[j], 0), []);
}

fn took(path: &str, ms: u64, status: StepStatus) -> Took {
    Took { path: path.into(), label: format!("step {path}"), status: Some(status), ms }
}

#[test]
fn steps_are_matched_by_place() {
    use StepStatus::{Failed, Passed, Skipped};
    let a = vec![took("1", 100, Passed), took("3", 50, Passed)];
    let b = vec![took("1", 140, Passed), took("2", 10, Passed), took("3", 9, Failed), took("4", 0, Skipped)];
    let lines = compare(&[a, b]);
    assert_eq!(lines.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["1", "2", "3", "4"]);
    assert_eq!((lines[0].behind(0), lines[0].behind(1)), (Some(0), Some(40)));
    assert_eq!(lines[1].on[0], None);
    assert_eq!(lines[2].fastest(), Some(50), "a failed step is not the fastest");
    assert_eq!(lines[2].behind(1), None);
    assert_eq!(lines[3].on, [None, None], "skipped is not run");
}

fn saved(name: &str) -> Saved {
    let r = run(vec![job(1, "a", "L", 1, OK)]);
    Saved { dir: PathBuf::from(name), run: r, bytes: 10, interrupted: false }
}

#[test]
fn a_deleted_run_leaves_the_list_and_undo_brings_it_back() {
    let names = |s: &Shelf| s.runs().map(|r| r.dir.display().to_string()).collect::<Vec<_>>();
    let mut s = Shelf::default();
    s.fill(vec![saved("c"), saved("b"), saved("a")]);
    s.tick(Path::new("a"));
    s.tick(Path::new("c"));
    assert_eq!(s.ticked(), [PathBuf::from("c"), PathBuf::from("a")]);
    assert!(s.leave(&s.ticked()).is_empty());
    assert_eq!(names(&s), ["b"]);
    assert_eq!((s.bytes(), s.leaving()), (10, 2));
    // The folder still holds them: they must not come back by themselves.
    s.fill(vec![saved("c"), saved("b"), saved("a")]);
    assert_eq!(names(&s), ["b"]);
    s.undo();
    assert_eq!(names(&s), ["c", "b", "a"]);
    assert!(s.ticked().is_empty());

    s.leave(&[PathBuf::from("a")]);
    assert_eq!(s.leave(&[PathBuf::from("b")]), [PathBuf::from("a")], "the first is due now");
    assert_eq!(s.gone(), [PathBuf::from("b")]);
}

#[test]
fn a_run_still_going_is_not_deleted() {
    let mut s = Shelf::default();
    let mut r = saved("now");
    r.run.state = State::Running;
    s.fill(vec![r]);
    s.tick(Path::new("now"));
    s.leave(&[PathBuf::from("now")]);
    assert!(s.ticked().is_empty());
    assert_eq!((s.runs().count(), s.leaving()), (1, 0));
}

#[test]
fn the_page_shows_the_run_that_was_just_made_and_leaves_a_reader_alone() {
    let list = |names: &[&str]| {
        let mut s = Shelf::default();
        s.fill(names.iter().map(|n| saved(n)).collect());
        s
    };
    let run = |n: &str| Some(PathBuf::from(n));
    // The page as it is with run "a" on it.
    let on_a = || {
        let mut p = Pick::default();
        p.look(true);
        assert_eq!(p.answer(&list(&["a"])), run("a"));
        p.choose(Path::new("a"));
        p
    };

    // A run ended on another page, and the page is opened before the list was read.
    let mut p = on_a();
    p.look(true);
    p.look(false);
    assert_eq!(p.answer(&list(&["b", "a"])), run("b"));

    // The list is looked at again while the new run is still being read.
    p.choose(Path::new("b"));
    p.look(false);
    assert_eq!(p.answer(&list(&["b", "a"])), run("b"));

    // A run ends while someone reads another one.
    let mut p = on_a();
    p.look(false);
    assert_eq!(p.answer(&list(&["b", "a"])), run("a"));
    // It is gone, or another one is asked for.
    p.look(false);
    assert_eq!(p.answer(&list(&["b"])), run("b"));
    p.ask(run("a"));
    p.look(false);
    assert_eq!(p.answer(&list(&["b", "a"])), run("a"));
    assert_eq!(p.answer(&list(&[])), None);
}

#[test]
fn an_exported_run_opens_with_any_unzip() {
    let dir = std::env::temp_dir().join(format!("orbit-zip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let run = dir.join("2026-12-31T06-40-12Z-prüfung");
    fs::create_dir_all(run.join("a/1/steps")).unwrap();
    fs::write(run.join("run.json"), "{}").unwrap();
    fs::write(run.join("running.lock"), "").unwrap();
    fs::write(run.join("empty.txt"), "").unwrap();
    let picture: Vec<u8> = (0..100_000u32).map(|n| (n * 7 % 251) as u8).collect();
    fs::write(run.join("a/1/steps/1.jpg"), &picture).unwrap();
    let to = dir.join("run.zip");
    let size = zip::write(std::slice::from_ref(&run), &to).unwrap();
    assert_eq!(size, fs::metadata(&to).unwrap().len());

    let out = dir.join("out");
    let ok = std::process::Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None; z.extractall(sys.argv[2])",
        ])
        .args([&to, &out])
        .status()
        .unwrap();
    assert!(ok.success());
    let back = out.join(run.file_name().unwrap());
    assert!(fs::read(back.join("a/1/steps/1.jpg")).unwrap() == picture);
    assert_eq!(fs::read(back.join("empty.txt")).unwrap(), b"");
    assert!(!back.join("running.lock").exists());

    // What was there stays when the export fails, and nothing half-written is left.
    fs::write(dir.join("run.zip.part"), "someone else's").unwrap();
    assert!(zip::write(&[dir.join("none")], &to).unwrap_err().contains("cannot export"));
    assert_eq!(size, fs::metadata(&to).unwrap().len());
    zip::write(std::slice::from_ref(&run), &to).unwrap();
    assert_eq!(fs::read_to_string(dir.join("run.zip.part")).unwrap(), "someone else's");
    let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names.len(), 4, "{names:?}");
    fs::remove_dir_all(&dir).unwrap();
}

/// Login failed on a at step 3 (see `log`), passed on b; a's first attempt is there too.
fn two_devices() -> Log {
    let mut l = log(None);
    let mut events = l.events.clone();
    // The first attempt of a: only its launch.
    let mut first = Tape::new(7);
    first.start(100, "1", "launch");
    first.shot(400, "1", Moment::End, "a/7/steps/1.jpg");
    first.end(500, "1", "launch", StepStatus::Failed, 400);
    let mut b = Tape::new(2);
    b.start(1000, "1", "launch");
    b.shot(1500, "1", Moment::End, "b/2/steps/1.jpg");
    b.end(1510, "1", "launch", StepStatus::Passed, 500);
    b.start(1510, "3", "assert visible \"Home\"");
    b.shot(1700, "3", Moment::End, "b/2/steps/2.jpg");
    b.end(1710, "3", "assert visible \"Home\"", StepStatus::Passed, 200);
    events.extend(first.events.into_iter().chain(b.events));
    let mut second = l.run.jobs.remove(0);
    second.attempt = 2;
    let mut on_b = job(2, "b", "Login", 1, OK);
    on_b.started_ms = 1000;
    on_b.duration_ms = 710;
    let mut r = run(vec![on_b, job(7, "a", "Login", 1, BAD), second]);
    r.title = "Login".into();
    // The device that passed stands first.
    for d in r.devices.iter_mut().filter(|d| d.id.to_string() == "b") {
        d.name = "Nexus b".into();
    }
    Log { run: r, events, interrupted: false }
}

#[test]
fn a_run_opens_on_what_failed() {
    let o = Open::new(PathBuf::from("/run"), two_devices());
    assert_eq!(o.title(), "Login: 1 of 2 devices passed");
    assert_eq!(o.job().unwrap().name, "Phone a", "the device that failed, not the first one");
    assert_eq!(o.at_ms(), 4900, "the picture of the failure");
    assert_eq!(o.step().unwrap().path, "3");
    assert_eq!(o.failure(), Some("not found"));
    assert!(o.tabs().contains(&Tab::Compare));
    assert_eq!(o.lines.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["1", "2[1].1", "3"]);
}

#[test]
fn another_device_shows_the_same_step() {
    let mut o = Open::new(PathBuf::from("/run"), two_devices());
    o.pick_device(0);
    assert_eq!((o.job().unwrap().name.as_str(), o.at_ms()), ("Nexus b", 700));
    assert_eq!(o.failure(), None);
    // Step 2[1].1 did not run on b: its end instead.
    o.pick_device(1);
    o.go_to(2150);
    assert_eq!(o.step().unwrap().path, "2[1].1");
    o.pick_device(0);
    assert_eq!(o.at_ms(), o.job().unwrap().end_ms());
    o.pick_device(9);
    assert_eq!(o.device(), 0, "there is no tenth device");
}

#[test]
fn an_earlier_attempt_opens_and_leaves_the_table_alone() {
    let mut o = Open::new(PathBuf::from("/run"), two_devices());
    assert_eq!(o.attempts(), (2, 2));
    o.pick_attempt(1);
    assert_eq!((o.attempts(), o.job().unwrap().file.job), ((1, 2), 7));
    assert_eq!(o.jobs[1].file.job, 1, "the table and Compare keep the last attempt");
    assert_eq!(o.findings[0].text, "Step 1 failed: launch");
    o.pick_device(0);
    assert_eq!(o.attempts(), (1, 1));
}

#[test]
fn pictures_go_one_by_one_and_stop_at_the_ends() {
    let mut o = Open::new(PathBuf::from("/run"), log(None));
    assert_eq!(o.shot(), Some(2));
    o.turn(1);
    assert_eq!(o.shot(), Some(2));
    o.turn(-1);
    assert_eq!((o.shot(), o.at_ms()), (Some(1), 2100));
    o.turn(-9);
    assert_eq!(o.shot(), Some(0));
    o.go_to(0);
    assert_eq!(o.shot(), None, "no picture yet at the start");
    o.turn(1);
    assert_eq!(o.shot(), Some(0));
    o.go_to(99_999);
    assert_eq!(o.at_ms(), 4950);
}

#[test]
fn two_pictures_at_one_time_are_both_reached() {
    let mut l = log(None);
    let mut twin = Tape::new(1);
    twin.shot(3100, "2[1].1", Moment::End, "a/1/steps/9.jpg");
    let at = l.events.iter().position(|e| matches!(&e.event, RunEvent::Touch { .. })).unwrap();
    l.events.insert(at + 1, twin.events.remove(0));
    let mut o = Open::new(PathBuf::from("/run"), l);
    o.go_to(0);
    let seen: Vec<_> = (0..4)
        .map(|_| {
            o.turn(1);
            o.shot()
        })
        .collect();
    assert_eq!(seen, [Some(0), Some(1), Some(2), Some(3)]);
}

#[test]
fn the_target_changes_the_count_and_keeps_the_place() {
    let mut o = Open::new(PathBuf::from("/run"), log(None));
    o.go_to(2150);
    assert_eq!(o.target(), Some(60), "what the screen shows");
    let at_60 = o.job().unwrap().slow_frames().unwrap();
    o.aim(30);
    assert_eq!((o.target(), o.at_ms()), (Some(30), 2150));
    assert_ne!(o.job().unwrap().slow_frames().unwrap(), at_60);
    assert!(o.curves.iter().any(|c| c.lane == Lane::Frames && c.limit.unwrap() > 33.0));
}

#[test]
fn a_single_device_has_nothing_to_compare() {
    let mut o = Open::new(PathBuf::from("/run"), log(None));
    assert!(!o.tabs().contains(&Tab::Compare));
    o.show(Tab::Compare);
    assert_eq!(o.tab(), Tab::Timeline);
    o.show(Tab::Steps);
    assert_eq!(o.tab(), Tab::Steps);
}

#[test]
fn a_run_without_tests_opens_empty() {
    let mut l = log(None);
    l.run.jobs.clear();
    let mut o = Open::new(PathBuf::from("/run"), l);
    assert_eq!((o.title(), o.job().is_none(), o.at_ms()), ("Login: No test ran".to_string(), true, 0));
    o.turn(1);
    o.go_to(50);
    o.pick_test(3);
    assert_eq!(o.at_ms(), 0);
}

#[test]
fn a_run_read_again_keeps_the_place() {
    let mut o = Open::new(PathBuf::from("/run"), two_devices());
    o.pick_device(0);
    o.show(Tab::Steps);
    o.go_to(600);
    o.aim(30);
    o.renew(two_devices());
    assert_eq!((o.device(), o.tab(), o.at_ms(), o.target()), (0, Tab::Steps, 600, Some(30)));
}

#[test]
fn a_run_read_again_keeps_the_test_and_the_device() {
    let with = |jobs| Log { run: run(jobs), events: Vec::new(), interrupted: false };
    let mut o = Open::new(PathBuf::from("/run"), with(vec![job(1, "2", "Login", 1, OK), job(2, "2", "Pay", 1, None)]));
    let shown = |o: &Open| (o.tests[o.test()].flow.clone(), o.job().unwrap().file.device.to_string());
    o.pick_test(0);
    assert_eq!(shown(&o), ("Login".into(), "2".into()));
    // Pay failed and stands first now, and a device of an earlier name has joined.
    o.renew(with(vec![job(1, "2", "Login", 1, OK), job(2, "2", "Pay", 1, BAD), job(3, "1", "Login", 1, OK)]));
    assert_eq!(shown(&o), ("Login".into(), "2".into()));
}

#[test]
fn cleaning_up_is_not_why_a_test_failed() {
    let mut l = log(None);
    let mut t = Tape::new(1);
    t.start(5960, "teardown.1", "tap Log out");
    t.end(5970, "teardown.1", "tap Log out", StepStatus::Failed, 10);
    l.events.extend(t.events);
    let j = read(&l, None);
    assert_eq!(j.steps[j.failed_step().unwrap()].path, "3");
    assert_eq!(j.result(), "Failed at step 3");
    // Unless nothing else failed.
    l.events.retain(|e| !matches!(&e.event, RunEvent::StepFinished { path, .. } if path == "3"));
    assert_eq!(read(&l, None).result(), "Failed at step teardown.1");
}

#[test]
fn a_step_that_never_ended_has_no_time_to_compare() {
    let mut l = log(None);
    l.events.truncate(l.events.len() - 2);
    let steps = orbit_studio::results::compare::of_job(&read(&l, None));
    assert_eq!(steps.last().map(|t| (t.path.as_str(), t.time())), Some(("3", None)));
    assert_eq!(steps[0].time(), Some(2000));
}

#[test]
fn what_never_started_is_in_the_saved_run_with_its_reason() {
    use orbit_scheduler::{Outcome, Summary};
    let info = |id: &str, name: &str| orbit_core::DeviceInfo {
        name: name.into(),
        ..orbit_core::DeviceInfo::bare(DeviceId::new(id), Platform::Android, orbit_core::DeviceStatus::Online)
    };
    let result = |job, device: &str, flow: &str, status, why: Option<&str>| Outcome {
        item: 0,
        attempts: Vec::new(),
        result: orbit_runner::FlowResult {
            job,
            device: DeviceId::new(device),
            flow: flow.into(),
            path: "a.yaml".into(),
            row: None,
            status,
            message: why.map(Into::into),
            duration: std::time::Duration::ZERO,
            steps: Vec::new(),
            metrics: Default::default(),
            artifacts: Vec::new(),
            perf: None,
            secrets: Default::default(),
        },
    };
    let dir = std::env::temp_dir().join(format!("orbit-not-run-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut r = orbit_runlog::Recorder::begin(&dir, Default::default(), Default::default()).unwrap();
    r.record(&RunEvent::Device { info: info("a", "Phone a") });
    r.record(&RunEvent::JobStarted {
        job: 1,
        device: DeviceId::new("a"),
        flow: "Login".into(),
        row: None,
        attempt: 1,
        app: None,
        app_version: None,
    });
    let (job, device, flow, status) = (1, DeviceId::new("a"), "Login".into(), FlowStatus::Passed);
    r.record(&RunEvent::JobFinished { job, device, flow, status, duration_ms: 900, message: None });
    let summary = Summary {
        outcomes: vec![
            result(1, "a", "Login", FlowStatus::Passed, None),
            result(0, "b", "Login", FlowStatus::Error, Some("did not start within 3 minutes")),
            result(0, "-", "Pay", FlowStatus::Skipped, Some("no connected ios device")),
        ],
        duration: std::time::Duration::from_secs(1),
        devices: vec![info("a", "Phone a"), info("b", "Phone b")],
    };
    let (at, whole) = orbit_studio::runs::finish(r, &summary, &orbit_report::RunMeta::now("0", "orbit run"));
    whole.unwrap();
    let mut o = Open::read(&at).unwrap();
    assert_eq!(outcome(&o.log.run, false), ("1 of 3 passed".into(), Tone::Bad));
    let b = o.job().unwrap();
    assert_eq!(
        (b.name.as_str(), b.result(), b.time()),
        ("Phone b", "Not started".into(), Err("it did not start".into()))
    );
    assert_eq!(o.failure(), Some("did not start within 3 minutes"));
    assert_eq!(b.memory_peak(), Err("it did not start".into()));
    assert_eq!(
        b.lines.iter().map(|l| (l.text.as_str(), l.bad)).collect::<Vec<_>>(),
        [("did not start within 3 minutes", true)]
    );
    o.pick_test(1);
    let pay = o.job().unwrap();
    assert_eq!((pay.name.as_str(), pay.result()), ("no device", "Skipped".into()));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_deleted_or_damaged_run_says_so() {
    let dir = std::env::temp_dir().join(format!("orbit-open-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    assert!(Open::read(&dir.join("gone")).unwrap_err().contains("gone"));
    fs::write(dir.join("run.json"), "{ half").unwrap();
    assert!(Open::read(&dir).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn one_very_slow_step_does_not_flatten_the_others() {
    use StepStatus::Passed;
    let slow = compare(&[vec![took("1", 56_000, Passed), took("2", 8000, Passed), took("3", 400, Passed)]]);
    assert_eq!(compare::scale(&slow), 8000, "step 1 is left out");
    let even = compare(&[vec![took("1", 9000, Passed), took("2", 8000, Passed)]]);
    assert_eq!(compare::scale(&even), 9000);
    let one = compare(&[vec![took("1", 9000, Passed)]]);
    assert_eq!(compare::scale(&one), 9000);
    assert_eq!(compare::scale(&[]), 1);
}

#[test]
fn the_strip_shows_what_fits_and_always_the_shown_picture() {
    // Pictures at 2000, 2100 and 4900 of 4950 ms, 24 px each, on 240 px: the first two overlap.
    let mut o = Open::new(PathBuf::from("/run"), log(None));
    let shown = |o: &Open| o.strip(240., 24.).into_iter().map(|(i, _)| i).collect::<Vec<_>>();
    assert_eq!(shown(&o), [0, 2]);
    o.pick_shot(1);
    assert_eq!(shown(&o), [1, 2]);
    for (_, x) in o.strip(240., 24.) {
        assert!((0. ..=216.).contains(&x), "inside the lane: {x}");
    }
    assert!(o.strip(0., 24.).len() <= 1);
}

#[test]
fn the_line_under_the_title() {
    let mut l = two_devices();
    assert_eq!(Open::new(PathBuf::from("/run"), l.clone()).about(), "on 2 devices");
    for j in &mut l.run.jobs {
        j.app = Some("com.shop".into());
        j.app_version = Some("1.2".into());
    }
    assert_eq!(Open::new(PathBuf::from("/run"), l.clone()).about(), "on 2 devices, app: com.shop 1.2");
    l.run.jobs[0].app_version = Some("1.3".into());
    assert_eq!(Open::new(PathBuf::from("/run"), l).about(), "on 2 devices, app: com.shop");
    let mut one = log(None);
    one.interrupted = true;
    assert_eq!(Open::new(PathBuf::from("/run"), one).about(), "on Phone a. The run did not finish.");
}

// ----- the app's own log, calls and servers -----

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("orbit-results-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The events of the app in the run of `log`; times in the events count from the test's start.
fn app_log_of(file: Option<&str>, missing: Option<&str>) -> Log {
    let mut l = log(None);
    let mut t = Tape { events: Vec::new(), ..Tape::new(1) };
    t.call(1200, "GET", "https://api.example.com/items", Some(200), None);
    t.call(2300, "POST", "https://api.example.com/v1/login", Some(401), None);
    t.call(2400, "GET", "https://api.example.com/me", None, Some("timed out"));
    let device = || DeviceId::new("a");
    t.add(2500, RunEvent::AppStarted { job: 1, device: device(), at_ms: 700, took_ms: 469 });
    let how = "The app crashed: StateError".to_string();
    t.add(2600, RunEvent::AppEnded { job: 1, device: device(), at_ms: 2600, crash: true, how, helper: false });
    let (file, missing) = (file.map(Into::into), missing.map(Into::into));
    t.add(5990, RunEvent::AppLog { job: 1, device: device(), file, missing });
    l.events.extend(t.events);
    let mut reading = 0;
    for e in &mut l.events {
        if let RunEvent::PerfSample { servers, .. } = &mut e.event {
            servers.push("203.0.113.7:443".into());
            if reading == 1 {
                servers.push("[2001:db8::1]:443".into());
            }
            reading += 1;
        }
    }
    l
}

fn text_line(at_ms: u64, text: &str, bad: bool, app: bool) -> LogLine {
    LogLine { at_ms, text: text.into(), bad, app }
}

#[test]
fn calls_and_servers_are_those_of_the_files() {
    let j = Job::read(&app_log_of(None, None), Path::new("/r"), 0, None).unwrap();
    let calls: Vec<_> = j.calls.iter().map(|c| (c.at_ms, c.from_ms(), c.result(), c.failed())).collect();
    assert_eq!(
        calls,
        [(1200, 1020, "200".into(), false), (2300, 2120, "401".into(), true), (2400, 2220, "timed out".into(), true)]
    );
    assert_eq!(j.calls[0].received, Some(2048));
    let took = |ms| Call { ms, ..j.calls[0].clone() }.took();
    assert_eq!([took(Some(35)), took(Some(2440)), took(None)], ["35 ms", "2.4 s", "–"]);
    let server = |address: &str, first_ms, last_ms| Server { address: address.into(), first_ms, last_ms };
    assert_eq!(j.servers, [server("203.0.113.7:443", 1000, 2200), server("[2001:db8::1]:443", 2200, 2200)]);
    let quiet = Call { status: None, error: None, ..j.calls[0].clone() };
    assert_eq!((quiet.result(), quiet.failed()), ("no status given".into(), false));
}

#[test]
fn a_crash_and_failed_calls_are_what_to_look_at_first() {
    let l = app_log_of(None, None);
    let j = [Job::read(&l, Path::new("/r"), 0, None).unwrap()];
    let f: Vec<_> = findings(&j, 0).into_iter().map(|f| (f.at_ms, f.bad, f.text)).collect();
    assert_eq!(f[0], (2600, true, "The app crashed: StateError".into()));
    assert!(f[1].2.starts_with("Step 3 failed"), "{f:?}");
    assert_eq!(f[2], (2300, true, "API call failed: POST …/login (401), and 1 more".into()));
    // Orbit's own log has them too.
    assert!(j[0].lines.contains(&text_line(2600, "The app crashed: StateError", true, false)));
    let drawn = "The app showed its first screen 469 ms after its start";
    assert!(j[0].lines.contains(&text_line(700, drawn, false, false)), "{:#?}", j[0].lines);
}

#[test]
fn an_end_without_a_crash_is_not_a_failure() {
    let mut l = app_log_of(None, None);
    for e in &mut l.events {
        if let RunEvent::AppEnded { crash, how, .. } = &mut e.event {
            (*crash, *how) = (false, "The app quit itself".into());
        }
    }
    let j = [Job::read(&l, Path::new("/r"), 0, None).unwrap()];
    let f = findings(&j, 0);
    assert!(f[0].text.starts_with("Step 3 failed"), "{f:?}");
    assert!(f.iter().any(|f| f.text == "The app quit itself" && !f.bad), "{f:?}");
}

#[test]
fn without_calls_it_is_said_how_to_get_them_or_why_not() {
    let mut l = app_log_of(Some("a/1/app.log"), None);
    l.events.retain(|e| !matches!(e.event, RunEvent::ApiCall { .. }));
    let why = |l: &Log| Job::read(l, Path::new("/r"), 0, None).unwrap().why_no_calls();
    assert!(why(&l).contains("ORBIT_NET {"));
    let mut none = app_log_of(None, Some("app log: a real iPhone gives none"));
    none.events.retain(|e| !matches!(e.event, RunEvent::ApiCall { .. }));
    assert_eq!(why(&none), "API calls are read from the app's log, and there is none: a real iPhone gives none");
}

#[test]
fn a_run_of_an_older_orbit_opens_without_them() {
    let j = Job::read(&log(None), Path::new("/r"), 0, None).unwrap();
    assert!(j.calls.is_empty() && j.servers.is_empty() && j.app_log.file.is_none());
    let older = "this run was made without it";
    assert_eq!(j.app_log.missing.as_deref(), Some(older));
    assert!(j.why_no_calls().ends_with(older) && j.why_no_servers().contains(older), "{}", j.why_no_servers());
}

#[test]
fn no_servers_has_its_reason() {
    let mut l = app_log_of(None, None);
    for e in &mut l.events {
        if let RunEvent::PerfSample { servers, .. } = &mut e.event {
            servers.clear();
        }
    }
    let why = |l: &Log| Job::read(l, Path::new("/r"), 0, None).unwrap().why_no_servers();
    assert_eq!(why(&l), "No connection was seen. One shorter than a second can be missed.");
    l.run.jobs[0].missing = vec!["servers: this Android does not let the shell see connections".into()];
    assert_eq!(why(&l), "Not available: this Android does not let the shell see connections");
    for e in &mut l.events {
        if let RunEvent::PerfSample { rx, tx, .. } = &mut e.event {
            (*rx, *tx) = (None, None);
        }
    }
    l.run.jobs[0].missing = vec!["network: nettop gave no numbers for the app".into()];
    assert_eq!(why(&l), "Not available: nettop gave no numbers for the app");
}

#[test]
fn the_log_of_the_app_is_read_and_joined_with_orbits() {
    let dir = Dir::new("applog");
    let file = dir.0.join("app.log");
    fs::write(
        &file,
        b"0.005 I flutter: start\n1.250 E flutter: \xff no\n2.000 I a: ORBIT_NET {\"method\":\"GET\"}\nLog limit reached\n",
    )
    .unwrap();
    let app = app::read(&file).unwrap();
    let want = [
        text_line(5, "flutter: start", false, true),
        text_line(1250, "flutter: \u{fffd} no", true, true),
        text_line(2000, "a: ORBIT_NET {\"method\":\"GET\"}", false, true),
        text_line(2000, "Log limit reached", false, true),
    ];
    assert_eq!(app, want);
    let orbit = [text_line(5, "saved", false, false), text_line(1300, "failed", true, false)];
    let texts = |show, bad| app::lines(&orbit, &app, show, bad).iter().map(|l| l.at_ms).collect::<Vec<_>>();
    assert_eq!(texts(Show::All, false), [5, 5, 1250, 1300, 2000, 2000]);
    assert_eq!(texts(Show::App, false).len(), 4);
    assert_eq!(texts(Show::Orbit, false), [5, 1300]);
    assert_eq!(texts(Show::All, true), [1250, 1300]);
    assert!(app::read(&dir.0.join("none.log")).unwrap_err().contains("none.log"));
}

#[test]
fn the_logs_tab_asks_for_the_file_of_the_shown_device_once() {
    let mut o = Open::new("/r".into(), app_log_of(Some("a/1/app.log"), Some("app log: it broke off")));
    assert_eq!(o.log_to_read(), None);
    o.show(Tab::Logs);
    let file = PathBuf::from("/r/a/1/app.log");
    assert_eq!(o.log_to_read(), Some(file.clone()));
    let orbits = o.log_lines.len();
    assert!(orbits > 0);
    o.take_log(file.clone(), Ok(vec![text_line(5, "flutter: x", false, true)]));
    assert_eq!((o.log_to_read(), o.log_lines.len()), (None, orbits + 1));
    assert_eq!(o.log_problem().as_deref(), Some("it broke off"));
    o.show_lines(Show::App, false);
    assert_eq!(o.log_lines.len(), 1);
    o.show_lines(Show::App, true);
    assert!(o.log_lines.is_empty());
    o.show_lines(Show::App, false);
    // The run went on: the lines stay until the file was read again.
    let again = o.log.clone();
    o.renew(again);
    assert_eq!((o.log_to_read(), o.log_lines.len()), (Some(file.clone()), 1));
    o.take_log(file, Err("cannot read it".into()));
    assert_eq!(o.log_problem().as_deref(), Some("cannot read it"));
    // An answer for a file that is not shown any more.
    o.take_log("/other".into(), Ok(vec![text_line(5, "x", false, true)]));
    assert!(o.log_lines.is_empty());
}

#[test]
fn an_interrupted_run_shows_the_log_that_was_written() {
    let dir = Dir::new("cutlog");
    let mut l = log(None);
    l.interrupted = true;
    l.run.jobs[0].folder = Some("a/1".into());
    l.run.jobs[0].attempt = 2;
    let read = |l: &Log| Job::read(l, &dir.0, 0, None).unwrap().app_log;
    assert_eq!(read(&l).file, None);
    fs::create_dir_all(dir.0.join("a/1")).unwrap();
    let file = dir.0.join("a/1/attempt2-app.log");
    fs::write(&file, "0.001 I a: b\n").unwrap();
    assert_eq!((read(&l).file, read(&l).missing), (Some(file), None));
    // A path that leads out of the run is not opened.
    assert_eq!(Job::read(&app_log_of(Some("../../x"), None), &dir.0, 0, None).unwrap().app_log.file, None);
}

#[test]
fn calls_close_together_are_one_on_the_timeline() {
    let call = |at_ms, ms, status| app::Call {
        at_ms,
        method: "GET".into(),
        url: "https://h/a".into(),
        status: Some(status),
        ms: Some(ms),
        sent: None,
        received: None,
        error: None,
    };
    // Told of when they ended: the second started first.
    let calls = [call(1000, 100, 200), call(1500, 605, 500), call(2000, 10, 200)];
    let short: Vec<_> =
        app::call_groups(&calls, 10).iter().map(|g| (g.first, g.count, g.failed, g.from_ms, g.to_ms)).collect();
    assert_eq!(short, [(1, 2, 1, 895, 1500), (2, 1, 0, 1990, 2000)]);
    let many: Vec<_> = (0..5000).map(|i| call(i * 2, 1, 200)).collect();
    assert!(app::call_groups(&many, 50).len() <= 200);
}
