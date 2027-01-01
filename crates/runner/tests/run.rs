#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Runner tests against mock devices. Time is paused, so delays cost nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use orbit_core::{FlowStatus, Moment, RunEvent, StepStatus, TouchKind};
use orbit_driver::{Driver, LaunchOptions};
use orbit_mock::build::login_app;
use orbit_mock::{Action, Faults, MockDevice};
use orbit_runner::{EventSink, FlowResult, Job, RunConfig, run_job};
use tokio_util::sync::CancellationToken;

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("orbit-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("subflows")).unwrap();
        Self(p)
    }
    fn write(&self, rel: &str, s: &str) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::write(&p, s).unwrap();
        p
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(dir: &Path) -> RunConfig {
    RunConfig { artifacts_dir: dir.join("artifacts"), ..Default::default() }
}

async fn run_with(
    device: MockDevice,
    dir: &Dir,
    flow_src: &str,
    row: Option<orbit_flow::data::Row>,
) -> (FlowResult, Vec<RunEvent>, Arc<MockDevice>) {
    run_cfg(device, dir, flow_src, row, &config(&dir.0)).await
}

async fn run_cfg(
    device: MockDevice,
    dir: &Dir,
    flow_src: &str,
    row: Option<orbit_flow::data::Row>,
    cfg: &RunConfig,
) -> (FlowResult, Vec<RunEvent>, Arc<MockDevice>) {
    let path = dir.write("flow.yaml", flow_src);
    let set = orbit_flow::load(std::slice::from_ref(&path));
    assert!(!set.has_errors(), "{:#?}", set.diagnostics);
    let flow = Arc::new(set.get(&path).unwrap().clone());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let device = Arc::new(device);
    let job = Job { id: 1, flow, flows: Arc::new(set), row, attempt: 1 };
    let r = run_job(device.clone(), job, cfg, EventSink::new(tx), CancellationToken::new()).await;
    let mut events = Vec::new();
    while let Ok(e) = rx.try_recv() {
        events.push(e);
    }
    (r, events, device)
}

fn device() -> MockDevice {
    MockDevice::new("mock-1").with_app(login_app())
}

const LOGIN: &str = r#"
app: com.example
env: { USER: demo }
steps:
  - launch
  - tap: { id: username }
  - type: "${USER}"
  - tap: "Sign in"
  - assert: { visible: "Home", timeout: 5s }
"#;

#[tokio::test(start_paused = true)]
async fn login_passes_despite_delay_animation_and_clock() {
    let dir = Dir::new("login");
    let (r, events, dev) = run_with(device(), &dir, LOGIN, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{:#?}", r);
    assert_eq!(r.steps.len(), 5);
    assert!(r.steps.iter().all(|s| s.status == StepStatus::Passed));
    assert!(dev.actions().contains(&Action::Type("demo".into())));
    // Smart waiting polled more than once while the home screen loaded and animated.
    assert!(r.metrics.hierarchy_reads >= 4, "{:?}", r.metrics);
    assert!(matches!(events.first(), Some(RunEvent::JobStarted { .. })));
    assert!(matches!(events.last(), Some(RunEvent::JobFinished { status: FlowStatus::Passed, .. })));
}

/// A phone drops a Back pressed while the page is still changing: wait for the page first.
#[tokio::test(start_paused = true)]
async fn back_waits_for_the_page_to_stop_changing() {
    let mut app = login_app();
    app.transitions[0].delay = Duration::from_millis(200);
    let dir = Dir::new("back");
    let flow = "app: com.example\nsteps:\n  - launch\n  - tap: \"Sign in\"\n  - back\n  - assert: { visible: \"Sign in\", timeout: 2s }\n";
    let (r, _, _) = run_with(MockDevice::new("mock-1").with_app(app), &dir, flow, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
}

/// A permission dialog slides up: a tap where it was read in between lands beside its button.
#[tokio::test(start_paused = true)]
async fn a_permission_dialog_is_tapped_where_it_ends() {
    use orbit_core::Bounds;
    use orbit_mock::build::{el, screen, tap};
    let mut app = login_app();
    let id = "com.android.permissioncontroller:id/permission_allow_button";
    app.screens.insert("ask".into(), screen(vec![el(id, "Allow", "Button", Bounds::new(40, 900, 1040, 1020))]));
    app.start = "ask".into();
    app.transitions.push(tap("ask", "Allow", "login"));
    let dev = MockDevice::new("mock-1")
        .with_app(app)
        .with_faults(Faults { dialog_slides_for: Duration::from_millis(450), ..Default::default() });
    let dir = Dir::new("dialog");
    let flow = "app: com.example\nsteps:\n  - launch\n  - tap: { id: permission_allow_button }\n  - assert: { visible: \"Sign in\", timeout: 2s }\n";
    let (r, _, _) = run_with(dev, &dir, flow, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
}

/// A person fixes the step that failed and goes on from there: the app is not started again.
#[tokio::test(start_paused = true)]
async fn a_run_can_go_on_from_a_step() {
    let dir = Dir::new("from");
    let src = "app: com.example\nsetup:\n  - launch\nsteps:\n  - launch\n  - set: { who: demo }\n  - tap: { id: username }\n  - type: \"${who}\"\n  - tap: \"Sign in\"\n  - assert: { visible: Home, timeout: 5s }\n";
    let path = dir.write("flow.yaml", src);
    let set = Arc::new(orbit_flow::load(std::slice::from_ref(&path)));
    let flow = Arc::new(set.get(&path).unwrap().clone());
    let dev = Arc::new(device());
    dev.launch_app("com.example", &LaunchOptions::default()).await.unwrap();
    let before = dev.actions().len();
    let cfg = RunConfig { start_at: 2, ..config(&dir.0) };
    let job = Job { id: 1, flow, flows: set, row: None, attempt: 1 };
    let r = run_job(dev.clone(), job, &cfg, EventSink::none(), CancellationToken::new()).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    // Steps keep their own numbers, so the editor marks the right lines.
    assert_eq!(r.steps.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), ["2", "3", "4", "5", "6"]);
    let after = &dev.actions()[before..];
    assert!(!after.iter().any(|a| matches!(a, Action::Launch(_))), "{after:?}");
    assert!(after.contains(&Action::Type("demo".into())));
}

/// Where the finger goes is reported before it goes there, unless the flow turns that off.
#[tokio::test(start_paused = true)]
async fn touches_are_reported_unless_the_flow_turns_them_off() {
    let dir = Dir::new("touch");
    let steps = "app: com.example\nsteps:\n  - launch\n  - tap: { id: username }\n  - swipe: { direction: up, duration: 300ms }\n";
    let (r, events, dev) = run_with(device(), &dir, steps, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let touches: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Touch { kind, at, to, duration_ms, .. } => Some((*kind, *at, *to, *duration_ms)),
            _ => None,
        })
        .collect();
    let actions = dev.actions();
    let tapped = actions.iter().find_map(|a| if let Action::Tap(p) = a { Some(*p) } else { None }).unwrap();
    let swiped = actions.iter().find_map(|a| if let Action::Swipe(a, b) = a { Some((*a, *b)) } else { None }).unwrap();
    assert_eq!(touches, [(TouchKind::Tap, tapped, None, 0), (TouchKind::Swipe, swiped.0, Some(swiped.1), 300)]);

    let (r, events, _) = run_with(device(), &dir, &format!("show_touches: false\n{steps}"), None).await;
    assert_eq!(r.status, FlowStatus::Passed);
    assert!(!events.iter().any(|e| matches!(e, RunEvent::Touch { .. })));
}

#[tokio::test(start_paused = true)]
async fn missing_element_fails_with_hint_and_screenshot() {
    let dir = Dir::new("missing");
    let (r, _, _) =
        run_with(device(), &dir, "app: com.example\nsteps:\n  - launch\n  - tap: \"Sing in\"\n    timeout: 2s\n", None)
            .await;
    assert_eq!(r.status, FlowStatus::Failed);
    let msg = r.message.unwrap();
    assert!(msg.contains("not found after 2.0s"), "{msg}");
    assert!(msg.contains("Sign in"), "near miss suggested: {msg}");
    let shot = r.steps[1].screenshot.clone().expect("failure screenshot");
    assert!(shot.exists());
}

#[tokio::test(start_paused = true)]
async fn disconnect_is_an_infra_error() {
    let dir = Dir::new("unplug");
    let dev = device();
    let unplug = dev.unplug_handle();
    unplug.store(true, Ordering::SeqCst);
    let (r, _, _) = run_with(dev, &dir, LOGIN, None).await;
    assert_eq!(r.status, FlowStatus::Error, "{r:#?}");
    assert!(r.message.unwrap().contains("disconnected"));
}

#[tokio::test(start_paused = true)]
async fn crash_dialog_fails_the_flow() {
    let dir = Dir::new("crash");
    let mut app = login_app();
    app.transitions[0].to = "!crash".into();
    let dev = MockDevice::new("m").with_app(app);
    let (r, _, _) = run_with(dev, &dir, LOGIN, None).await;
    assert_eq!(r.status, FlowStatus::Failed);
    assert!(r.message.unwrap().contains("crashed"));
}

#[tokio::test(start_paused = true)]
async fn control_flow_variables_and_subflows() {
    let dir = Dir::new("control");
    dir.write("subflows/logout.yaml", "steps:\n  - tap: \"Log out\"\n  - assert: \"Welcome back\"\n");
    let src = r#"
app: com.example
steps:
  - launch
  - set: { n: "${1 + 1}" }
  - repeat: { times: "${n}", steps: [ { log: "tick" } ] }
  - for_each: { in: [a, b, c], as: letter, steps: [ { set: { last: "${letter}" } } ] }
  - assert: { expr: "last == \"c\" && n == 2" }
  - if: { visible: "Home" }
    then: [ { fail: "should not be home yet" } ]
    else: [ { tap: { id: login } } ]
  - wait: { visible: Home }
  - run: subflows/logout.yaml
  - tap: "nothing here"
    optional: true
    timeout: 1s
  - log: "done"
    when: { platform: ios }
"#;
    let (r, events, _) = run_with(device(), &dir, src, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let logs = events.iter().filter(|e| matches!(e, RunEvent::Log { message, .. } if message == "tick")).count();
    assert_eq!(logs, 2);
    let optional = r.steps.iter().find(|s| s.label.contains("nothing here")).unwrap();
    assert_eq!(optional.status, StepStatus::Warned);
    assert_eq!(r.steps.last().unwrap().status, StepStatus::Skipped);
    assert!(r.steps.iter().any(|s| s.path == "6.else.1"));
    assert!(r.steps.iter().any(|s| s.path == "8.run.1"));
}

#[tokio::test(start_paused = true)]
async fn a_step_can_be_for_real_phones_or_for_virtual_ones_only() {
    let src = r#"
app: com.example
steps:
  - log: "phone"
    when: { device: real }
  - log: "emulator"
    when: { device: virtual }
  - log: "android phone"
    when: { platform: android, device: real }
  - log: "iphone"
    when: { platform: ios, device: real }
  - if: { not: { device: real } }
    then: [ { log: "not a phone" } ]
"#;
    let dir = Dir::new("device-kind");
    for (device, want) in
        [(device().real(), vec!["phone", "android phone"]), (device(), vec!["emulator", "not a phone"])]
    {
        let (r, events, _) = run_with(device, &dir, src, None).await;
        assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
        let said: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Log { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .filter(|m| m.contains("phone") || m.contains("emulator"))
            .collect();
        assert_eq!(said, want);
    }
}

#[tokio::test(start_paused = true)]
async fn data_row_values_are_visible() {
    let dir = Dir::new("row");
    let row = orbit_flow::data::Row {
        label: "alice".into(),
        values: [("username".to_string(), "alice@x".to_string())].into_iter().collect(),
    };
    let src = "app: com.example\nsteps:\n  - launch\n  - type: { into: { id: username }, text: \"${row.username}\" }\n  - assert: { text: { id: username, equals: \"alice@x\" } }\n";
    let (r, _, _) = run_with(device(), &dir, src, Some(row)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    assert_eq!(r.row.as_deref(), Some("alice"));
}

#[tokio::test(start_paused = true)]
async fn cancellation_stops_and_still_runs_teardown() {
    let dir = Dir::new("cancel");
    let path = dir.write("flow.yaml", "app: com.example\nsteps:\n  - launch\n  - wait: { visible: \"never\" }\n    timeout: 60s\nteardown:\n  - stop\n");
    let set = orbit_flow::load(std::slice::from_ref(&path));
    let flow = Arc::new(set.get(&path).unwrap().clone());
    let dev = Arc::new(device());
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        c2.cancel();
    });
    let job = Job { id: 7, flow, flows: Arc::new(set), row: None, attempt: 1 };
    let started = tokio::time::Instant::now();
    let r = run_job(dev.clone(), job, &config(&dir.0), EventSink::none(), cancel).await;
    assert_eq!(r.status, FlowStatus::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(10), "cancel was prompt");
    assert!(dev.actions().contains(&Action::Stop("com.example".into())), "teardown ran");
}

#[tokio::test(start_paused = true)]
async fn flow_timeout_fails() {
    let dir = Dir::new("timeout");
    let src = "app: com.example\ntimeout: 3s\nsteps:\n  - launch\n  - wait: { visible: never }\n    timeout: 60s\n";
    let (r, _, _) = run_with(device(), &dir, src, None).await;
    assert_eq!(r.status, FlowStatus::Failed);
    assert!(r.message.unwrap().contains("exceeded its timeout"));
}

#[tokio::test(start_paused = true)]
async fn slow_device_still_passes() {
    let dir = Dir::new("slow");
    let dev = device().with_faults(Faults { latency: Duration::from_millis(400), ..Default::default() });
    let (r, _, _) = run_with(dev, &dir, LOGIN, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
}

/// A read slower than the step's whole timeout (the first XCTest read on iOS takes 5–15 s): the
/// element that read found is used, instead of failing because no second read fit.
#[tokio::test(start_paused = true)]
async fn read_slower_than_timeout_still_finds_element() {
    let dir = Dir::new("slowread");
    let dev = device().with_faults(Faults { latency: Duration::from_secs(3), ..Default::default() });
    let flow = "app: com.example\ndefaults: { timeout: 2s }\nsteps:\n  - launch\n  - tap: { id: username }\n";
    let (r, _, _) = run_with(dev, &dir, flow, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
}

fn videos(r: &orbit_runner::FlowResult) -> Vec<String> {
    let name = |p: &std::path::PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
    r.artifacts.iter().filter(|p| p.extension().is_some_and(|e| e == "mp4") && p.exists()).map(name).collect()
}

#[tokio::test]
async fn a_flow_films_parts_into_their_own_files() {
    let dir = Dir::new("film-parts");
    let steps = "app: com.example\nsteps:\n  - launch\n  - start_video: sign in\n  - stop_video\n  - start_video\n";
    let (r, _, _) = run_with(device(), &dir, steps, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{:?}", r.message);
    // The second one is still running at the end of the flow.
    assert_eq!(videos(&r), ["01-sign_in.mp4", "02-step-4.mp4"]);

    let (r, _, _) = run_with(device(), &dir, "app: com.example\nsteps:\n  - launch\n  - stop_video\n", None).await;
    assert!(r.message.unwrap().contains("add `start_video`"));
}

#[tokio::test]
async fn whole_flows_are_filmed_when_asked() {
    use orbit_runner::Video;
    let dir = Dir::new("film-whole");
    let (good, bad) =
        ("app: com.example\nsteps:\n  - launch\n", "app: com.example\nsteps:\n  - launch\n  - fail: no\n");
    for (video, flow, want) in [
        (Video::Off, good, 0),
        (Video::All, good, 1),
        (Video::Failed, good, 0),
        (Video::Failed, bad, 1),
        (Video::Failed, "app: com.example\nsteps:\n  - launch\n  - start_video\n  - stop_video\n", 1),
    ] {
        let cfg = RunConfig { video, ..config(&dir.0) };
        let (r, _, _) = run_cfg(device(), &dir, flow, None, &cfg).await;
        assert_eq!(videos(&r).len(), want, "{video:?} {flow}");
    }
}

#[tokio::test(start_paused = true)]
async fn device_controls_reach_the_device_and_background_keeps_the_screen() {
    let dir = Dir::new("controls");
    let flow = r#"
app: com.example
steps:
  - launch
  - tap: { id: username }
  - type: demo
  - tap: "Sign in"
  - assert: { visible: "Home", timeout: 5s }
  - open_link: "myapp://orders/42"
  - set_location: { lat: 23.8103, lon: 90.4125 }
  - set_location: off
  - appearance: dark
  - background: 2s
  - assert: { visible: "Home", timeout: 5s }
  - install: { android: builds/app.apk }
  - uninstall: com.example.other
"#;
    let (r, _, dev) = run_with(device(), &dir, flow, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{:?}", r.message);
    let acts = dev.actions();
    assert!(acts.contains(&Action::OpenLink("myapp://orders/42".into())));
    assert!(acts.contains(&Action::Location(Some((23.8103, 90.4125)))));
    assert!(acts.contains(&Action::Location(None)));
    assert!(acts.contains(&Action::Appearance(true)));
    assert!(acts.contains(&Action::Install(dir.0.join("builds/app.apk"))));
    assert!(acts.contains(&Action::Uninstall("com.example.other".into())));
    // Sent away with Home and brought back without a restart: still on Home.
    let home = acts.iter().position(|a| *a == Action::Key(orbit_driver::Key::Home));
    assert!(home.is_some_and(|i| matches!(&acts[i + 1], Action::Launch(_))), "{acts:?}");
}

#[tokio::test(start_paused = true)]
async fn install_without_a_file_for_this_platform_says_which_key_to_add() {
    let dir = Dir::new("install-ios-only");
    let flow = "app: com.example\nsteps:\n  - launch\n  - install: { ios: App.app }\n";
    let (r, _, _) = run_with(device(), &dir, flow, None).await;
    assert_eq!(r.status, FlowStatus::Failed);
    assert!(r.message.unwrap_or_default().contains("add `android: <file>`"));
}

#[tokio::test(start_paused = true)]
async fn performance_is_sampled_and_a_growing_loop_is_a_leak() {
    let dir = Dir::new("perf");
    // The simulated phone uses 1 MB more for each tap: two taps a pass grow it 2 MB a pass.
    // The wait comes first: a pass is measured by the first reading after it, taken once a second,
    // and that one must not fall between the next pass's two taps.
    let flow = r#"
app: com.example
steps:
  - launch
  - repeat:
      times: 5
      steps:
        - wait: 2s
        - tap: { id: username }
        - tap: { id: username }
"#;
    let cfg = RunConfig { perf: true, ..config(&dir.0) };
    let (r, events, _) = run_cfg(device(), &dir, flow, None, &cfg).await;
    assert_eq!(r.status, FlowStatus::Passed, "{:?}", r.message);
    let p = r.perf.expect("measured");
    assert!(p.samples.len() >= 8, "{:?}", p.samples);
    assert!(events.iter().any(|e| matches!(e, RunEvent::PerfSample { .. })));
    assert!(p.memory_end > p.memory_start && p.bytes_in > Some(0));
    assert_eq!(p.leaks.len(), 1, "{:?}", p.leaks);
    assert_eq!(p.leaks[0].path, "2");
    assert!(p.missing.iter().any(|m| m.contains("frames")), "{:?}", p.missing);
    // Without asking, nothing is measured.
    let (r, _, _) = run_with(device(), &dir, flow, None).await;
    assert!(r.perf.is_none());
}

async fn reads_of(name: &str, steps: &str) -> u32 {
    let dir = Dir::new(name);
    let flow = format!("app: com.example\nsteps:\n  - launch\n{steps}");
    let (r, _, _) = run_with(device(), &dir, &flow, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    r.metrics.hierarchy_reads
}

/// On an iPad one read takes 0.2-0.4 s: a screen a step has just confirmed still is not read
/// again by the next one.
#[tokio::test(start_paused = true)]
async fn a_screen_just_confirmed_still_is_not_read_again() {
    let tap = reads_of("reuse-tap", "  - tap: \"Sign in\"\n").await;
    let waited = reads_of(
        "reuse-wait",
        "  - wait: { visible: \"Sign in\" }\n  - tap: \"Nothing\"\n    when: { visible: \"Nothing\" }\n  - tap: \"Sign in\"\n",
    )
    .await;
    assert_eq!(waited, tap, "the wait's own reads are enough for the condition and the tap");
}

/// Asking again must look again: rounds of a loop, and a wait that is there to see changes.
#[tokio::test(start_paused = true)]
async fn loops_and_waits_read_the_screen_anew() {
    let once = reads_of("anew-once", "  - wait: { visible: \"Sign in\" }\n").await;
    let rounds = "  - wait: { visible: \"Sign in\" }\n  - repeat: { times: 3, steps: [ { assert: { visible: \"Sign in\" } } ] }\n";
    assert_eq!(reads_of("anew-loop", rounds).await, once + 3);
    let settle = "  - wait: { visible: \"Sign in\" }\n  - wait: { settle: true }\n";
    assert!(reads_of("anew-settle", settle).await > once);
    let pause = "  - wait: { visible: \"Sign in\" }\n  - wait: 20ms\n  - assert: { visible: \"Sign in\" }\n";
    assert!(reads_of("anew-pause", pause).await > once);
}

// ----- recording: a picture and the elements of every step -----

/// A picture whose bytes tell the screens apart.
fn picture_of(name: &str) -> Vec<u8> {
    [orbit_mock::BLANK_PNG, name.as_bytes()].concat()
}

fn app_with_pictures() -> orbit_mock::MockApp {
    let mut app = login_app();
    for (name, screen) in &mut app.screens {
        screen.png = Some(picture_of(name));
    }
    app
}

fn recording(dir: &Dir) -> RunConfig {
    RunConfig { record: true, ..config(&dir.0) }
}

/// Path, moment, picture, elements and why there is no picture.
type Shown = (String, Moment, Option<PathBuf>, Option<PathBuf>, Option<String>);

fn screens(events: &[RunEvent]) -> Vec<Shown> {
    let shown = events.iter().filter_map(|e| match e {
        RunEvent::Screen { path, moment, picture, elements, missing, .. } => Some((
            path.clone(),
            *moment,
            picture.as_ref().map(PathBuf::from),
            elements.as_ref().map(PathBuf::from),
            missing.clone(),
        )),
        _ => None,
    });
    shown.collect()
}

#[tokio::test(start_paused = true)]
async fn a_tap_is_shown_on_the_screen_before_it() {
    let dir = Dir::new("rec-tap");
    let mock = MockDevice::new("mock-1").with_app(app_with_pictures());
    let (r, events, _) = run_cfg(mock, &dir, LOGIN, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");

    let all = screens(&events);
    let of: Vec<(&str, Moment)> = all.iter().map(|s| (s.0.as_str(), s.1)).collect();
    use Moment::{End, Touch};
    assert_eq!(of, [("1", End), ("2", Touch), ("3", End), ("4", Touch), ("5", End)]);
    let before_sign_in = all[3].2.as_ref().unwrap();
    assert!(std::fs::read(before_sign_in).unwrap() == picture_of("login"));
    assert!(std::fs::read(all[4].2.as_ref().unwrap()).unwrap() == picture_of("home"));
    let elements = std::fs::read_to_string(all[3].3.as_ref().unwrap()).unwrap();
    let elements: orbit_core::Hierarchy = serde_json::from_str(&elements).unwrap();
    assert!(elements.nodes.iter().any(|e| e.text == "Sign in"));

    // The picture first, then the finger on it.
    let sign_in = |e: &RunEvent| matches!(e, RunEvent::Screen { path, .. } if path == "4");
    let at = events.iter().position(sign_in).unwrap();
    assert!(matches!(events[at + 1], RunEvent::Touch { .. }), "{:?}", events[at + 1]);
}

#[tokio::test(start_paused = true)]
async fn a_failure_is_shown_as_it_was() {
    let dir = Dir::new("rec-fail");
    let flow = "app: com.example\nsteps:\n  - launch\n  - tap: Nowhere\n    timeout: 1s\n";
    let mock = MockDevice::new("mock-1").with_app(app_with_pictures());
    let (r, events, _) = run_cfg(mock, &dir, flow, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Failed);
    let all = screens(&events);
    assert_eq!(all.len(), 2, "{all:?}");
    let last = &all[1];
    assert_eq!((last.0.as_str(), last.1), ("2", Moment::Failure));
    assert!(last.2.as_ref().unwrap().is_file() && last.3.as_ref().unwrap().is_file());
}

#[tokio::test(start_paused = true)]
async fn steps_that_do_not_touch_the_device_have_no_picture() {
    let dir = Dir::new("rec-quiet");
    let flow = r#"
app: com.example
steps:
  - launch
  - set: { A: "1" }
  - log: "hello"
  - tap: "Sign in"
    when: { env: { NOPE: "1" } }
  - repeat: { times: 2, steps: [ { log: "again" }, { assert: { visible: "Sign in" } } ] }
"#;
    let (r, events, _) = run_cfg(device(), &dir, flow, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let paths: Vec<String> = screens(&events).into_iter().map(|s| s.0).collect();
    assert_eq!(paths, ["1", "5[1].2", "5[2].2"]);
}

#[tokio::test(start_paused = true)]
async fn elements_hold_no_password() {
    let dir = Dir::new("rec-secret");
    let flow = r#"
app: com.example
steps:
  - launch
  - set: { MY_PASSWORD: "hunter-22" }
  - type: { text: "${MY_PASSWORD}", into: { id: username } }
  - assert: { visible: { id: username } }
"#;
    let cfg = recording(&dir);
    let (r, events, _) = run_cfg(device(), &dir, flow, None, &cfg).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let last = screens(&events).pop().unwrap();
    let text = std::fs::read_to_string(last.3.unwrap()).unwrap();
    assert!(text.contains(orbit_core::secrets::MASK) && !text.contains("hunter-22"), "{text}");
    assert_eq!(cfg.vault.hide("it is hunter-22"), "it is \u{2022}\u{2022}\u{2022}");
}

#[tokio::test(start_paused = true)]
async fn a_retry_keeps_the_first_pictures() {
    let dir = Dir::new("rec-retry");
    let path = dir.write("flow.yaml", "app: com.example\nsteps:\n  - launch\n");
    let set = Arc::new(orbit_flow::load(std::slice::from_ref(&path)));
    let flow = Arc::new(set.get(&path).unwrap().clone());
    let mock = Arc::new(device());
    let mut names = Vec::new();
    for attempt in [1, 2] {
        let job = Job { id: 1, flow: flow.clone(), flows: set.clone(), row: None, attempt };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        run_job(mock.clone(), job, &recording(&dir), EventSink::new(tx), CancellationToken::new()).await;
        let mut events = Vec::new();
        while let Ok(e) = rx.try_recv() {
            events.push(e);
        }
        names.extend(screens(&events).into_iter().filter_map(|s| s.2));
    }
    assert!(names[0].ends_with("steps/1.png") && names[1].ends_with("steps/attempt2-1.png"), "{names:?}");
    assert!(names.iter().all(|n| n.is_file()));
}

#[tokio::test(start_paused = true)]
async fn a_slow_picture_does_not_fail_the_step() {
    let dir = Dir::new("rec-slow");
    let faults = Faults { picture_takes: Duration::from_secs(3), ..Default::default() };
    let mock = device().with_faults(faults);
    let (r, events, _) = run_cfg(mock, &dir, LOGIN, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    for s in screens(&events) {
        assert!(s.2.is_none() && s.4.as_ref().is_some_and(|m| m.contains("not taken")), "{s:?}");
    }
    let tap = r.steps.iter().find(|s| s.path == "2").unwrap();
    assert!(tap.duration < Duration::from_secs(1), "waiting for the picture counts as the step: {:?}", tap.duration);
}

#[tokio::test(start_paused = true)]
async fn the_time_of_a_test_ends_with_its_last_step() {
    let dir = Dir::new("rec-end");
    let faults = Faults { reading_takes: Duration::from_millis(700), ..Default::default() };
    let cfg = RunConfig { perf: true, ..config(&dir.0) };
    let (r, _, _) = run_cfg(device().with_faults(faults), &dir, LOGIN, None, &cfg).await;
    let steps: Duration = r.steps.iter().map(|s| s.duration).sum();
    assert!(r.duration - steps < Duration::from_millis(100), "{:?} for steps of {steps:?}", r.duration);
    assert!(r.perf.is_some_and(|p| !p.samples.is_empty()), "the last reading is still taken");
}

/// The copy of the app that is open from before is not what the test tests.
#[tokio::test(start_paused = true)]
async fn a_copy_open_from_before_is_not_measured() {
    let cfg = |dir: &Dir| RunConfig { perf: true, ..config(&dir.0) };
    let wait = "app: com.example\nsteps:\n  - wait: 5s\n";
    let open = async || {
        let phone = device();
        phone.launch_app("com.example", &Default::default()).await.unwrap();
        phone
    };
    let samples = |r: FlowResult| r.perf.map_or(0, |p| p.samples.len());

    // A test that goes on with the open app measures it.
    let dir = Dir::new("perf-open");
    let (r, _, _) = run_cfg(open().await, &dir, wait, None, &cfg(&dir)).await;
    assert!(samples(r) >= 4);
    // A `launch` that is slow: nothing of the seconds before the new copy is there.
    let dir = Dir::new("perf-old");
    let phone = open().await.with_faults(Faults { launch_takes: Duration::from_secs(4), ..Default::default() });
    let (r, _, _) = run_cfg(phone, &dir, "app: com.example\nsteps:\n  - launch\n", None, &cfg(&dir)).await;
    let step = r.steps[0].duration.as_millis() as u64;
    let early: Vec<u64> = r.perf.iter().flat_map(|p| &p.samples).map(|s| s.at_ms).filter(|at| *at < step).collect();
    assert!(early.is_empty(), "readings of the old copy at {early:?} ms, launch took {step} ms");
    // A `launch` that is skipped leaves the open copy as the one under test.
    let dir = Dir::new("perf-skip");
    let skipped = "app: com.example\nsteps:\n  - launch\n    when: { visible: \"Nothing\" }\n  - wait: 5s\n";
    let skipped = skipped.replace("- launch\n    when", "- launch: {}\n    when");
    let (r, _, _) = run_cfg(open().await, &dir, &skipped, None, &cfg(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{:?}", r.message);
    assert!(samples(r) >= 4, "the open copy is the one under test");
}

#[tokio::test(start_paused = true)]
async fn the_first_picture_of_a_device_is_not_part_of_the_test() {
    let dir = Dir::new("rec-warm");
    let faults = Faults { picture_takes: Duration::from_millis(600), ..Default::default() };
    let flow = "app: com.example\nsteps:\n  - launch\n";
    let (r, _, _) = run_cfg(device().with_faults(faults), &dir, flow, None, &recording(&dir)).await;
    let waited = r.duration - r.steps[0].duration;
    assert!(waited < Duration::from_millis(700), "waited {waited:?} for one picture of 0.6 s");
}

#[tokio::test(start_paused = true)]
async fn waiting_for_pictures_does_not_use_up_the_time_of_the_flow() {
    let dir = Dir::new("rec-deadline");
    let faults = Faults { picture_takes: Duration::from_millis(900), ..Default::default() };
    let flow = "app: com.example\ntimeout: 3s\nsteps:\n  - launch\n  - repeat: { times: 8, steps: [ { assert: { visible: \"Sign in\" } } ] }\n";
    let (r, _, _) = run_cfg(device().with_faults(faults), &dir, flow, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{:?}", r.message);
}

#[tokio::test(start_paused = true)]
async fn a_recorded_job_says_which_app_it_tested() {
    let dir = Dir::new("rec-app");
    let started = |events: &[RunEvent]| match events.first() {
        Some(RunEvent::JobStarted { app, app_version, .. }) => (app.clone(), app_version.clone()),
        other => panic!("{other:?}"),
    };
    let (_, events, _) = run_cfg(device(), &dir, LOGIN, None, &recording(&dir)).await;
    assert_eq!(started(&events), (Some("com.example".into()), Some("1.0".into())));
    let (_, events, _) = run_cfg(device(), &dir, LOGIN, None, &config(&dir.0)).await;
    assert_eq!(started(&events), (None, None));
}

#[tokio::test(start_paused = true)]
async fn without_recording_nothing_is_written() {
    let dir = Dir::new("rec-off");
    let (r, events, dev) = run_with(device(), &dir, LOGIN, None).await;
    assert_eq!(r.status, FlowStatus::Passed);
    assert!(screens(&events).is_empty());
    assert!(!dir.0.join("artifacts").exists());
    assert!(!dev.actions().contains(&Action::Screenshot));
}

// ----- recording: the app's own log -----

fn app_that_writes() -> orbit_mock::MockApp {
    let mut app = login_app();
    app.log = vec!["the app starts".into()];
    app.start_time = Some(Duration::from_millis(420));
    app.servers = vec!["203.0.113.7:443".parse().unwrap()];
    let call = r#"ORBIT_NET {"method":"POST","url":"https://api.example.com/login?u=demo","status":401,"ms":182}"#;
    app.screens.get_mut("home").unwrap().log = vec![call.into(), "home is shown".into()];
    app
}

fn writing() -> MockDevice {
    MockDevice::new("mock-1").with_app(app_that_writes())
}

/// The file and the reason of the one `AppLog` event.
fn app_log(events: &[RunEvent]) -> (Option<PathBuf>, Option<String>) {
    let all: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::AppLog { file, missing, .. } => Some((file.as_ref().map(PathBuf::from), missing.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(all.len(), 1, "{events:#?}");
    all[0].clone()
}

fn log_text(events: &[RunEvent]) -> String {
    let (file, missing) = app_log(events);
    std::fs::read_to_string(file.unwrap_or_else(|| panic!("{missing:?}"))).unwrap()
}

#[tokio::test(start_paused = true)]
async fn the_log_of_the_app_and_its_calls_are_kept() {
    let dir = Dir::new("log");
    let (r, events, _) = run_cfg(writing(), &dir, LOGIN, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let (file, missing) = app_log(&events);
    assert!(file.unwrap().ends_with("mock-1/1-flow/app.log"));
    assert_eq!(missing, None);
    let text = log_text(&events);
    let lines: Vec<&str> = text.lines().map(|l| l.split_once(' ').unwrap().1).collect();
    let call = r#"I app: ORBIT_NET {"method":"POST","url":"https://api.example.com/login","status":401,"ms":182}"#;
    assert_eq!(lines, ["I app: the app starts", call, "I app: home is shown"]);
    let (sec, ms) = text.split(' ').next().unwrap().split_once('.').unwrap();
    assert!(sec.parse::<u64>().is_ok() && ms.len() == 3 && ms.parse::<u64>().is_ok(), "{text}");

    let calls: Vec<_> = events.iter().filter(|e| matches!(e, RunEvent::ApiCall { .. })).collect();
    let [RunEvent::ApiCall { method, url, status, ms, at_ms, .. }] = calls[..] else { panic!("{calls:#?}") };
    assert_eq!((method.as_str(), url.as_str()), ("POST", "https://api.example.com/login"));
    assert_eq!((*status, *ms), (Some(401), Some(182)));
    assert!(*at_ms > 0 && u128::from(*at_ms) <= r.duration.as_millis(), "{at_ms}");
    assert!(events.iter().any(|e| matches!(e, RunEvent::AppStarted { took_ms: 420, .. })));
    assert!(!events.iter().any(|e| matches!(e, RunEvent::AppEnded { .. })));
    assert!(matches!(events.last(), Some(RunEvent::JobFinished { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_crash_is_told_with_its_moment() {
    let mut app = app_that_writes();
    app.crash = "StateError: no user".into();
    app.transitions[0].to = "!crash".into();
    let dir = Dir::new("log-crash");
    let (r, events, _) = run_cfg(MockDevice::new("mock-1").with_app(app), &dir, LOGIN, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Failed);
    let ends: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::AppEnded { crash, how, at_ms, .. } => Some((*crash, how.as_str(), *at_ms > 0)),
            _ => None,
        })
        .collect();
    assert_eq!(ends, [(true, "The app crashed: StateError: no user", true)]);
    assert!(log_text(&events).contains(" E app: StateError: no user\n"));
}

#[tokio::test(start_paused = true)]
async fn servers_come_with_the_readings() {
    let dir = Dir::new("log-servers");
    let cfg = RunConfig { perf: true, ..recording(&dir) };
    let flow = LOGIN.replace("  - tap: \"Sign in\"", "  - wait: 3s\n  - tap: \"Sign in\"");
    let (r, events, _) = run_cfg(writing(), &dir, &flow, None, &cfg).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let with =
        events.iter().filter(|e| matches!(e, RunEvent::PerfSample { servers, .. } if *servers == ["203.0.113.7:443"]));
    assert!(with.count() >= 2, "{events:#?}");
}

#[tokio::test(start_paused = true)]
async fn an_app_installed_by_the_test_has_a_log() {
    let dir = Dir::new("log-install");
    let dev = writing().with_faults(Faults { not_installed: true, ..Default::default() });
    let flow = LOGIN.replace("  - launch\n", "  - install: { android: app.apk }\n  - launch\n");
    let (r, events, _) = run_cfg(dev, &dir, &flow, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    assert!(log_text(&events).contains("the app starts"));
    assert_eq!(app_log(&events).1, None);
}

#[tokio::test(start_paused = true)]
async fn an_app_installed_again_has_one_log_of_both() {
    let dir = Dir::new("log-again");
    let flow = LOGIN.replace(
        "  - tap: { id: username }\n",
        "  - uninstall\n  - install: { android: app.apk }\n  - launch\n  - tap: { id: username }\n",
    );
    let (r, events, _) = run_cfg(writing(), &dir, &flow, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let text = log_text(&events);
    assert_eq!(text.matches("the app starts").count(), 2, "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_device_without_a_log_says_why() {
    let dir = Dir::new("log-none");
    let dev = writing().with_faults(Faults { no_app_log: true, ..Default::default() });
    let (r, events, _) = run_cfg(dev, &dir, LOGIN, None, &recording(&dir)).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    let (file, missing) = app_log(&events);
    assert_eq!(file, None);
    assert!(missing.unwrap().contains("a simulated phone was told to have none"));
}

#[tokio::test(start_paused = true)]
async fn without_recording_the_log_is_not_asked_for() {
    let dir = Dir::new("log-off");
    let (_, events, _) = run_with(writing(), &dir, LOGIN, None).await;
    assert!(!events.iter().any(|e| matches!(e, RunEvent::AppLog { .. } | RunEvent::ApiCall { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_secret_is_not_in_the_log() {
    let dir = Dir::new("log-secret");
    let mut app = app_that_writes();
    app.log = vec!["password is hunter2".into()];
    let mut cfg = recording(&dir);
    cfg.env.insert("PASSWORD".into(), "hunter2".into());
    let (_, events, _) = run_cfg(MockDevice::new("mock-1").with_app(app), &dir, LOGIN, None, &cfg).await;
    let text = log_text(&events);
    assert!(text.contains("password is •••"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_retry_keeps_the_log_of_the_first_attempt() {
    let dir = Dir::new("log-retry");
    let path = dir.write("flow.yaml", LOGIN);
    let set = Arc::new(orbit_flow::load(std::slice::from_ref(&path)));
    let flow = Arc::new(set.get(&path).unwrap().clone());
    let dev = Arc::new(writing());
    for attempt in [1, 2] {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let job = Job { id: 1, flow: flow.clone(), flows: set.clone(), row: None, attempt };
        run_job(dev.clone(), job, &recording(&dir), EventSink::new(tx), CancellationToken::new()).await;
    }
    let folder = dir.0.join("artifacts/mock-1/1-flow");
    for name in ["app.log", "attempt2-app.log"] {
        let text = std::fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(text.matches("the app starts").count(), 1, "{name}: {text}");
    }
}

/// The login page with a loading screen in front of it, that goes away after a while.
fn app_behind_loading(goes_after: Option<Duration>) -> orbit_mock::MockApp {
    use orbit_core::Bounds;
    use orbit_mock::build::el;
    use orbit_mock::{Transition, Trigger};
    let mut app = login_app();
    let mut covered = app.screens["login"].clone();
    covered.hierarchy.nodes.push(el("", "Loading", "TextView", Bounds::new(390, 950, 690, 1450)));
    app.screens.insert("covered".into(), covered);
    app.screens.insert("empty".into(), orbit_mock::build::screen(vec![]));
    app.start = "empty".into();
    // Home opens the page behind its loading screen; what is tapped there is lost.
    let go = |from: &str, to: &str, delay| Transition {
        from: from.into(),
        on: Trigger::Key(orbit_driver::Key::Enter),
        to: to.into(),
        delay,
        animate_reads: 0,
    };
    app.transitions.push(go("empty", "covered", Duration::ZERO));
    if let Some(after) = goes_after {
        app.transitions.push(go("covered", "login", after));
    }
    app
}

/// An iPhone lists the page behind a loading screen, and a tap there is lost.
#[tokio::test(start_paused = true)]
async fn a_touch_waits_for_the_loading_screen_in_front_to_go() {
    for step in ["tap: \"Sign in\"", "type: { text: demo, into: { id: username } }"] {
        let dev = MockDevice::new("mock-1").with_app(app_behind_loading(Some(Duration::from_secs(3))));
        let dir = Dir::new("loading");
        let flow = format!(
            "app: com.example\nsteps:\n  - launch\n  - key: enter\n  - assert: {{ visible: Loading }}\n  - key: enter\n  - {step}\n"
        );
        let (r, _, dev) = run_with(dev, &dir, &flow, None).await;
        assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
        assert!(r.steps[4].duration >= Duration::from_millis(2500), "{step}: {:?}", r.steps[4].duration);
        assert_eq!(dev.actions().iter().filter(|a| matches!(a, Action::Tap(_))).count(), 1);
    }
}

/// A sign that never goes does not stop a test that worked without this, and is waited for once.
#[tokio::test(start_paused = true)]
async fn a_loading_sign_that_stays_is_waited_for_once() {
    let dir = Dir::new("loading-stays");
    let flow = "app: com.example\ndefaults: { timeout: 4s }\nsteps:\n  - launch\n  - key: enter\n  - tap: { id: username }\n  - tap: { id: password }\n";
    let (r, events, _) = run_with(MockDevice::new("mock-1").with_app(app_behind_loading(None)), &dir, flow, None).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    assert!(r.steps[2].duration >= Duration::from_secs(4), "{:?}", r.steps[2].duration);
    assert!(r.steps[3].duration < Duration::from_secs(1), "{:?}", r.steps[3].duration);
    let said = events.iter().any(|e| matches!(e, RunEvent::Log { message, .. } if message.contains("still in front")));
    assert!(said, "{events:#?}");
}

/// Nothing is deleted under the hands of another Orbit that runs a test on this phone.
#[tokio::test(start_paused = true)]
async fn data_is_not_cleared_while_another_orbit_tests_on_the_phone() {
    use orbit_driver::in_use::{Using, hold_as};
    let dir = Dir::new("in-use");
    let noted = dir.0.join("in-use");
    let phone = orbit_core::DeviceId::new("mock-1");
    let theirs = std::process::id() + 1;
    for step in ["launch: { clear: true }", "clear_data"] {
        let flow = format!("app: com.example\nsteps:\n  - {step}\n");
        let dev = || device().with_in_use_folder(&noted);

        let held = hold_as(&noted, &phone, Using::Testing, theirs);
        let (r, _, d) = run_with(dev(), &dir, &flow, None).await;
        assert_eq!(r.status, FlowStatus::Failed, "{r:#?}");
        let why = r.steps[0].message.clone().unwrap_or_default();
        assert!(why.contains("another Orbit") && why.contains(&theirs.to_string()), "{why}");
        assert!(!d.actions().iter().any(|a| matches!(a, Action::Clear(_) | Action::Launch(_))), "{:?}", d.actions());
        drop(held);

        let (r, _, _) = run_with(dev(), &dir, &flow, None).await;
        assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    }
}

/// Android has room for one Orbit: the test would fail right after the data is gone. An iPhone's
/// helper is shared, so there it is only said.
#[tokio::test(start_paused = true)]
async fn an_orbit_that_only_shows_the_phone_stops_clearing_on_android_alone() {
    use orbit_core::Platform;
    use orbit_driver::in_use::{Using, hold_as};
    let dir = Dir::new("in-use-open");
    let noted = dir.0.join("in-use");
    let _held = hold_as(&noted, &orbit_core::DeviceId::new("mock-1"), Using::Open, std::process::id() + 1);
    let run = async |platform, flow: &str| {
        run_with(device().with_platform(platform).with_in_use_folder(&noted), &dir, flow, None).await
    };
    let clear = "app: com.example\nsteps:\n  - launch: { clear: true }\n";
    let (r, _, _) = run(Platform::Android, clear).await;
    assert_eq!(r.status, FlowStatus::Failed, "{r:#?}");
    let (r, events, _) = run(Platform::Ios, clear).await;
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    assert!(events.iter().any(|e| matches!(e, RunEvent::Log { message, .. } if message.contains("another Orbit"))));
    let (r, _, _) = run(Platform::Android, "app: com.example\nsteps:\n  - launch\n").await;
    assert_eq!(r.status, FlowStatus::Passed, "without clearing nothing is asked: {r:#?}");
}

/// A test that runs is seen by others, and no longer when it is over.
#[tokio::test]
async fn a_running_test_is_noted() {
    use orbit_driver::in_use::folder;
    let dir = Dir::new("in-use-noted");
    let noted = dir.0.join("in-use");
    let flow = "app: com.example\nsteps:\n  - launch\n  - wait: 400ms\n";
    let run = run_with(device().with_in_use_folder(&noted), &dir, flow, None);
    let look = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::read_dir(&noted).map(|d| d.count()).unwrap_or(0)
    };
    let ((r, _, _), during) = tokio::join!(run, look);
    assert_eq!(r.status, FlowStatus::Passed, "{r:#?}");
    assert_eq!(during, 1);
    assert_eq!(std::fs::read_dir(&noted).unwrap().count(), 0);
    assert!(folder().ends_with("orbit-in-use"));
}
