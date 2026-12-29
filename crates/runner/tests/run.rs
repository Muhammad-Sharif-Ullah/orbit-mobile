#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Runner tests against mock devices. Time is paused, so delays cost nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use orbit_core::{FlowStatus, RunEvent, StepStatus, TouchKind};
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
    assert!(p.memory_end > p.memory_start && p.bytes_in > 0);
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
