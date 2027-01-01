//! A run written and read back.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::secrets::{Secrets, Vault};
use orbit_core::{
    Bounds, DeviceId, DeviceInfo, DeviceStatus, Element, FlowStatus, Hierarchy, Moment, Platform, RunEvent, Size,
    StepStatus,
};
use orbit_runlog::{About, Recorder, State, drop_unkept, list, open, set_keep};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("orbit-runlog-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        Self(p.join("runs"))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        if let Some(p) = self.0.parent() {
            let _ = fs::remove_dir_all(p);
        }
    }
}

fn about(title: &str) -> About {
    About {
        title: title.into(),
        command: "orbit run".into(),
        version: "0.2.0".into(),
        target_fps: Some(60),
        keep: true,
    }
}

fn dev() -> DeviceId {
    DeviceId::new("mock-1")
}

fn started(job: u64) -> RunEvent {
    RunEvent::JobStarted {
        job,
        device: dev(),
        flow: "Login".into(),
        row: None,
        attempt: 1,
        app: Some("com.example".into()),
        app_version: Some("1.0".into()),
    }
}

fn finished(job: u64) -> RunEvent {
    RunEvent::JobFinished {
        job,
        device: dev(),
        flow: "Login".into(),
        status: FlowStatus::Failed,
        duration_ms: 1200,
        message: Some("no button".into()),
    }
}

fn step(label: &str) -> RunEvent {
    RunEvent::StepFinished {
        job: 1,
        device: dev(),
        path: "1".into(),
        label: label.into(),
        status: StepStatus::Passed,
        duration_ms: 5,
        message: None,
    }
}

fn log(message: &str) -> RunEvent {
    RunEvent::Log { job: 1, device: dev(), message: message.into() }
}

fn everything(dir: &Path) -> String {
    let mut out = String::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out += &everything(&e.path());
        } else {
            out += &String::from_utf8_lossy(&fs::read(e.path()).unwrap());
        }
    }
    out
}

#[test]
fn a_run_is_read_back_as_it_was() {
    let dir = Dir::new("back");
    let mut r = Recorder::begin(&dir.0, about("Login test"), Vault::default()).unwrap();
    let folder = r.dir().to_path_buf();
    assert!(folder.file_name().unwrap().to_str().unwrap().ends_with("-login-test"), "{folder:?}");
    let mut info = DeviceInfo::bare(dev(), Platform::Android, DeviceStatus::Online);
    info.os_version = "15".into();
    let picture = folder.join("mock-1/1-Login/steps/1.png");
    let screen = RunEvent::Screen {
        job: 1,
        device: dev(),
        path: "1".into(),
        moment: Moment::End,
        picture: Some(picture.display().to_string()),
        elements: None,
        screen: Some(Size { width: 1080, height: 2400 }),
        missing: None,
        took_ms: 9,
    };
    for e in [RunEvent::Device { info }, started(1), screen, finished(1)] {
        assert_eq!(r.record(&e), None);
    }
    let run = r.finish().unwrap();

    let log = open(&folder).unwrap();
    assert_eq!(log.run, run);
    assert!(!log.interrupted);
    assert_eq!((run.state, run.keep, run.target_fps, run.title.as_str()), (State::Done, true, Some(60), "Login test"));
    assert_eq!(run.schema, "orbit.run.v1");
    assert_eq!((run.devices[0].os_version.as_str(), run.devices[0].screen.unwrap().width), ("15", 1080));
    let job = &run.jobs[0];
    assert_eq!((job.job, job.flow.as_str(), job.app_version.as_deref()), (1, "Login", Some("1.0")));
    assert_eq!(
        (job.result, job.duration_ms, job.message.as_deref()),
        (Some(FlowStatus::Failed), 1200, Some("no button"))
    );
    // Paths are inside the folder, so that it can be moved or sent to someone.
    assert_eq!(job.folder.as_deref(), Some("mock-1/1-Login"));
    assert_eq!(log.events.len(), 4);
    let RunEvent::Screen { picture, .. } = &log.events[2].event else { panic!() };
    assert_eq!(picture.as_deref(), Some("mock-1/1-Login/steps/1.png"));

    let all = list(&dir.0);
    assert_eq!((all.len(), &all[0].run, &all[0].dir), (1, &run, &folder));
    assert!(all[0].bytes > 100);
    assert_eq!(fs::read_to_string(dir.0.join(".gitignore")).unwrap().trim(), "*");
}

#[test]
fn a_secret_learned_late_is_hidden_everywhere() {
    let dir = Dir::new("late");
    let vault = Vault::default();
    let mut r = Recorder::begin(&dir.0, about("late"), vault.clone()).unwrap();
    let folder = r.dir().to_path_buf();
    r.record(&started(1));
    r.record(&step("type \"hunt\\\"er2\""));
    r.record(&log("typed hunt\"er2"));
    let node = Element { text: "hunt\"er2".into(), bounds: Bounds::new(0, 0, 10, 10), ..Default::default() };
    let steps = folder.join("mock-1/1-Login/steps");
    fs::create_dir_all(&steps).unwrap();
    let tree = Hierarchy::new(vec![node], Size { width: 10, height: 10 });
    fs::write(steps.join("1.elements.json"), serde_json::to_vec(&tree).unwrap()).unwrap();

    let mut s = Secrets::default();
    s.add("PASSWORD", "hunt\"er2");
    vault.extend(&s);
    r.record(&log("again hunt\"er2"));
    // From here on a killed run would not show it either.
    let so_far = fs::read_to_string(folder.join("events.jsonl")).unwrap();
    assert!(!so_far.contains("er2"), "{so_far}");
    r.finish().unwrap();
    let all = everything(&folder);
    assert!(!all.contains("er2"), "{all}");
    let log = open(&folder).unwrap();
    assert_eq!(log.events.len(), 4);
    let RunEvent::Log { message, .. } = &log.events[2].event else { panic!() };
    assert_eq!(message, "typed •••");
    let tree: Hierarchy = serde_json::from_slice(&fs::read(steps.join("1.elements.json")).unwrap()).unwrap();
    assert_eq!(tree.nodes[0].text, "•••");
}

#[test]
fn a_secret_learned_while_a_line_is_written_is_hidden() {
    let dir = Dir::new("race");
    for round in 0..300 {
        let vault = Vault::default();
        let mut r = Recorder::begin(&dir.0, about("race"), vault.clone()).unwrap();
        let folder = r.dir().to_path_buf();
        let learns = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_micros(round * 2));
            let mut s = Secrets::default();
            s.add("PASSWORD", "hunter2");
            vault.extend(&s);
        });
        for _ in 0..40 {
            r.record(&log("typed hunter2"));
        }
        learns.join().unwrap();
        r.finish().unwrap();
        let all = fs::read_to_string(folder.join("events.jsonl")).unwrap();
        assert!(!all.contains("hunter2"), "round {round}");
    }
}

#[test]
fn elements_of_a_killed_run_show_no_secret_learned_later() {
    let dir = Dir::new("killed-elements");
    let vault = Vault::default();
    let mut r = Recorder::begin(&dir.0, about("x"), vault.clone()).unwrap();
    let steps = r.dir().join("mock-1/1-Login/steps");
    fs::create_dir_all(&steps).unwrap();
    let node = Element { text: "hunter2".into(), bounds: Bounds::new(0, 0, 10, 10), ..Default::default() };
    let tree = Hierarchy::new(vec![node], Size { width: 10, height: 10 });
    fs::write(steps.join("1.elements.json"), serde_json::to_vec(&tree).unwrap()).unwrap();
    // Another device is writing this one at the moment.
    fs::write(steps.join("2.elements.json"), "{\"nodes\": [").unwrap();
    let mut s = Secrets::default();
    s.add("PASSWORD", "hunter2");
    vault.extend(&s);
    r.record(&log("next"));
    assert!(!fs::read_to_string(steps.join("1.elements.json")).unwrap().contains("hunter2"));
    assert!(steps.join("2.elements.json").exists());
}

#[test]
fn a_run_without_its_events_is_listed_as_interrupted() {
    let dir = Dir::new("no-events");
    let r = Recorder::begin(&dir.0, about("x"), Vault::default()).unwrap();
    let folder = r.dir().to_path_buf();
    drop(r);
    fs::remove_file(folder.join("events.jsonl")).unwrap();
    let all = list(&dir.0);
    assert_eq!(all.iter().map(|s| (s.run.title.as_str(), s.interrupted)).collect::<Vec<_>>(), [("x", true)]);
}

#[test]
fn hiding_a_word_leaves_the_file_readable() {
    let dir = Dir::new("words");
    let vault = Vault::default();
    let mut s = Secrets::default();
    // Words the format itself uses.
    for w in ["log", "failed", "mock-1", "event", "running"] {
        s.add("PASSWORD", w);
    }
    vault.extend(&s);
    let mut r = Recorder::begin(&dir.0, about("x"), vault).unwrap();
    let folder = r.dir().to_path_buf();
    for e in [started(1), log("the log failed"), finished(1)] {
        r.record(&e);
    }
    let run = r.finish().unwrap();
    let back = open(&folder).unwrap();
    assert_eq!((back.events.len(), back.run), (3, run));
}

#[test]
fn a_cut_last_line_and_unknown_events_are_skipped() {
    let dir = Dir::new("cut");
    let mut r = Recorder::begin(&dir.0, about("cut"), Vault::default()).unwrap();
    let folder = r.dir().to_path_buf();
    r.record(&started(1));
    r.record(&log("one"));
    r.finish().unwrap();
    let file = folder.join("events.jsonl");
    let mut bytes = fs::read(&file).unwrap();
    bytes.extend_from_slice(b"{\"at_ms\":5,\"event\":{\"event\":\"teleported\",\"job\":1}}\n");
    bytes.extend_from_slice(&serde_json::to_vec(&serde_json::json!({"at_ms": 6, "event": log("two")})).unwrap());
    bytes.extend_from_slice(b"\n{\"at_ms\":7,\"event\":{\"event\":\"log\",\"mess\xe2\x80");
    fs::write(&file, bytes).unwrap();
    let events = open(&folder).unwrap().events;
    assert_eq!(events.len(), 3);
    assert_eq!((events[2].at_ms, &events[2].event), (6, &log("two")));
}

#[test]
fn two_runs_in_one_second() {
    let dir = Dir::new("same");
    let runs: Vec<Recorder> =
        (0..3).map(|_| Recorder::begin(&dir.0, about("Same"), Vault::default()).unwrap()).collect();
    let mut dirs: Vec<_> = runs.iter().map(|r| r.dir().to_path_buf()).collect();
    dirs.dedup();
    assert_eq!(dirs.len(), 3);
}

#[test]
fn a_run_whose_orbit_is_gone_is_interrupted() {
    let dir = Dir::new("gone");
    let mut r = Recorder::begin(&dir.0, about("gone"), Vault::default()).unwrap();
    let folder = r.dir().to_path_buf();
    r.record(&started(1));
    r.record(&finished(1));
    r.record(&started(2));
    // Still being written.
    let live = open(&folder).unwrap();
    assert!(!live.interrupted && !list(&dir.0)[0].interrupted);
    assert_eq!(live.run.jobs.len(), 2);

    // What the system does with the files of a killed process.
    drop(r);
    let log = open(&folder).unwrap();
    assert!(log.interrupted);
    let saved = &list(&dir.0)[0];
    assert!(saved.interrupted);
    let results: Vec<_> = saved.run.jobs.iter().map(|j| j.result).collect();
    assert_eq!(results, [Some(FlowStatus::Failed), None]);
    assert_eq!(log.run, saved.run);
}

#[test]
fn only_finished_runs_not_kept_are_dropped() {
    let dir = Dir::new("drop");
    let begin = |title: &str, keep| Recorder::begin(&dir.0, About { keep, ..about(title) }, Vault::default()).unwrap();
    begin("kept", true).finish().unwrap();
    let rescued = begin("rescued", false);
    // "Keep" while the run is still going.
    set_keep(rescued.dir(), true).unwrap();
    assert!(rescued.finish().unwrap().keep);
    begin("old", false).finish().unwrap();
    drop(begin("broken off", false));
    let _running = begin("going", false);
    fs::create_dir_all(dir.0.join("my notes")).unwrap();
    fs::write(dir.0.join("my notes/run.json"), "{\"keep\": false}").unwrap();

    assert!(drop_unkept(&dir.0).is_empty());
    let mut left: Vec<String> = list(&dir.0).into_iter().map(|s| s.run.title).collect();
    left.sort();
    assert_eq!(left, ["going", "kept", "rescued"]);
    assert!(dir.0.join("my notes/run.json").is_file());

    let kept = list(&dir.0).into_iter().find(|s| s.run.title == "kept").unwrap();
    set_keep(&kept.dir, false).unwrap();
    assert!(drop_unkept(&dir.0).is_empty());
    assert!(!kept.dir.exists());
}

#[test]
fn a_folder_that_cannot_be_made_says_what_to_do() {
    let dir = Dir::new("no");
    fs::create_dir_all(dir.0.parent().unwrap()).unwrap();
    fs::write(&dir.0, "a file in the way").unwrap();
    let e = Recorder::begin(&dir.0, about("x"), Vault::default()).unwrap_err().to_string();
    assert!(e.contains("runs") && e.contains("check"), "{e}");
    assert!(list(&dir.0).is_empty() && drop_unkept(&dir.0).is_empty());
    assert!(open(&dir.0).is_err());
}

#[test]
fn totals_are_those_of_the_report() {
    let dir = Dir::new("totals");
    let sample = |at_ms, cpu, memory, rx, frames, janky| orbit_runner::perf::Sample {
        at_ms,
        cpu,
        memory,
        rx,
        tx: None,
        frames,
        janky,
        gaps: None,
        refresh_us: Some(8333),
        servers: Vec::new(),
    };
    let samples = vec![
        sample(1000, Some(20.0), Some(500), Some(7), Some(10), Some(1)),
        sample(2000, Some(90.0), Some(900), None, Some(5), Some(2)),
        sample(3000, None, Some(700), Some(3), None, None),
    ];
    let mut r = Recorder::begin(&dir.0, about("totals"), Vault::default()).unwrap();
    r.record(&RunEvent::Device { info: DeviceInfo::bare(dev(), Platform::Android, DeviceStatus::Online) });
    r.record(&started(1));
    for s in samples.clone() {
        r.record(&RunEvent::PerfSample {
            job: 1,
            device: dev(),
            at_ms: s.at_ms,
            cpu: s.cpu,
            memory: s.memory,
            rx: s.rx,
            tx: s.tx,
            frames: s.frames,
            janky: s.janky,
            gaps: s.gaps,
            refresh_us: s.refresh_us,
            servers: s.servers,
        });
    }
    r.record(&RunEvent::NotMeasured { job: 1, device: dev(), missing: vec!["sent: not counted".into()] });
    let run = r.finish().unwrap();
    let p = orbit_runner::perf::PerfSummary::new(samples, &[], Vec::new());
    let t = &run.jobs[0].totals;
    assert_eq!(
        (t.memory_peak, t.cpu_peak, t.bytes_in, t.bytes_out, t.frames, t.slow),
        (p.memory_peak, p.cpu_peak, p.bytes_in, p.bytes_out, p.frames, p.janky)
    );
    assert_eq!((t.bytes_in, t.bytes_out, t.slow), (Some(10), None, Some(3)));
    assert_eq!(run.jobs[0].missing, ["sent: not counted"]);
    assert_eq!(run.devices[0].refresh_us, Some(8333));
}

#[test]
fn a_secret_learned_after_the_log_of_an_app_was_written_is_hidden_in_it() {
    let dir = Dir::new("app-log");
    let vault = Vault::default();
    let mut r = Recorder::begin(&dir.0, about("log"), vault.clone()).unwrap();
    r.record(&started(1));
    let file = r.dir().join("d/1-a/app.log");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"0.1 I app: hunter2 \xff\n0.2 I app: fine\n").unwrap();
    let whole = file.display().to_string();
    r.record(&RunEvent::AppLog { job: 1, device: dev(), file: Some(whole), missing: None });
    let mut s = Secrets::default();
    s.add("PASSWORD", "hunter2");
    vault.extend(&s);
    let url = "https://h/hunter2".to_string();
    r.record(&RunEvent::ApiCall {
        job: 1,
        device: dev(),
        at_ms: 5,
        method: "GET".into(),
        url,
        status: None,
        ms: None,
        sent: None,
        received: None,
        error: Some("hunter2".into()),
    });
    r.record(&RunEvent::AppEnded {
        job: 1,
        device: dev(),
        at_ms: 6,
        crash: true,
        how: "hunter2".into(),
        helper: false,
    });
    let path = r.dir().to_path_buf();
    let run = r.finish().unwrap();
    assert_eq!(run.jobs[0].folder.as_deref(), Some("d/1-a"));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("•••") && !text.contains("hunter2") && text.contains("0.2 I app: fine"), "{text}");
    assert!(!std::fs::read_to_string(path.join("events.jsonl")).unwrap().contains("hunter2"));
    let log = open(&path).unwrap();
    assert!(
        log.events.iter().any(|e| matches!(&e.event, RunEvent::AppLog { file: Some(f), .. } if f == "d/1-a/app.log"))
    );
}
