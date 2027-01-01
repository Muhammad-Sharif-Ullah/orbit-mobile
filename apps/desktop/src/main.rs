//! `orbit-desktop`: record, inspect and run Orbit flows with a device on screen.
//!
//! ```text
//! orbit-desktop [FLOW.yaml] [--mock APP.yaml]... [--no-android] [--no-ios] [--device ID]... [--selftest]
//! ```
//!
//! `--selftest` opens the real window with a simulated phone, records a login flow through the
//! same code paths as mouse clicks, runs it, prints the saved YAML and the UI-thread timings as
//! JSON, and exits 0 only if everything passed.

// Opened from its icon on Windows, Orbit shows no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod controls;
mod icons;
mod pretend;
mod studio;
mod theme;
mod when;
mod window;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AsyncApp, Bounds, KeyBinding, WeakEntity, actions, prelude::*, px, size};
use orbit_core::{FlowStatus, StepStatus};
use orbit_studio::Gesture;

use crate::studio::{Options, Studio};

actions!(orbit, [Quit]);

fn usage() -> ! {
    eprintln!(
        "usage: orbit-desktop [FLOW.yaml] [--mock APP.yaml]... [--no-android] [--no-ios] [--device ID]... [--selftest [--only NAME,...] | --selftest-android | --selftest-ios --device UDID | --selftest-power --device UDID]"
    );
    std::process::exit(2);
}

fn parse_args() -> Options {
    let mut o = Options {
        support: window::support(),
        sources: orbit_studio::DeviceSources { mocks: Vec::new(), android: true, ios: true, ..Default::default() },
        ..Options::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--mock" => match args.next() {
                Some(p) => o.sources.mocks.push(PathBuf::from(p)),
                None => usage(),
            },
            "--no-android" => o.sources.android = false,
            "--no-ios" => o.sources.ios = false,
            "--device" => match args.next() {
                Some(id) => o.sources.only.push(id),
                None => usage(),
            },
            "--selftest-ios" => {
                o.selftest = true;
                o.selftest_ios = true;
            }
            "--selftest-power" => {
                o.selftest = true;
                o.selftest_ios = true;
                o.selftest_power = true;
            }
            "--selftest" => o.selftest = true,
            // Some of its checks, by name, for a quick look.
            "--only" => match args.next() {
                Some(names) => o.only.extend(names.split(',').map(str::to_string)),
                None => usage(),
            },
            #[cfg(feature = "pictures")]
            "--pictures" => match args.next() {
                Some(dir) => {
                    if let Err(e) = std::fs::create_dir_all(&dir) {
                        eprintln!("cannot make {dir} for the pictures: {e}. Name another folder.");
                        std::process::exit(2);
                    }
                    o.pictures = Some(PathBuf::from(dir));
                }
                None => usage(),
            },
            // The Analytics page with the saved runs of this project, as pictures.
            #[cfg(feature = "pictures")]
            "--pictures-of" => match args.next() {
                Some(dir) => {
                    o.selftest = true;
                    o.pictures_of = Some(PathBuf::from(dir));
                }
                None => usage(),
            },
            "--selftest-android" => {
                o.selftest = true;
                o.selftest_android = true;
            }
            "-h" | "--help" => usage(),
            s if s.starts_with('-') => usage(),
            s => o.flow = Some(PathBuf::from(s)),
        }
    }
    if o.selftest_android {
        let only = std::mem::take(&mut o.sources.only);
        o.sources =
            orbit_studio::DeviceSources { mocks: Vec::new(), android: true, ios: false, only, ..Default::default() };
        o.flow = None;
    } else if o.selftest_ios {
        // Never pick a simulator by accident: it may be someone's own.
        if o.sources.only.is_empty() {
            eprintln!("--selftest-ios and --selftest-power need --device <simulator UDID>");
            std::process::exit(2);
        }
        let only = std::mem::take(&mut o.sources.only);
        o.sources =
            orbit_studio::DeviceSources { mocks: Vec::new(), android: false, ios: true, only, ..Default::default() };
        o.flow = None;
    } else if o.selftest {
        o.sources = orbit_studio::DeviceSources {
            mocks: vec![PathBuf::from("examples/mock/login-app/app.yaml")],
            android: false,
            ios: false,
            only: Vec::new(),
            setup_mock: Some(Arc::default()),
            ..Default::default()
        };
        o.power = Some(Arc::default());
        o.flow = None;
    }
    o
}

/// Opened from its icon, Orbit has no project folder: go to the last one, or to `~/Orbit`.
fn choose_folder(options: &Options) {
    if options.selftest || options.flow.is_some() || !options.sources.mocks.is_empty() {
        return;
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let (Some(home), Ok(cwd), Ok(exe)) = (home, std::env::current_dir(), std::env::current_exe()) else { return };
    let recent = orbit_studio::files::recent_projects();
    let Some(dir) = orbit_studio::files::folder_when_opened(&cwd, &exe, &PathBuf::from(home), &recent) else { return };
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::env::set_current_dir(&dir)) {
        eprintln!("cannot open {}: {e}; start orbit-desktop from your project's folder", dir.display());
    }
}

fn main() {
    let options = parse_args();
    choose_folder(&options);
    // Device work runs here, never on the UI thread.
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .thread_name("orbit-engine")
        .build()
    {
        Ok(rt) => Arc::new(rt),
        Err(e) => {
            eprintln!("error: could not start the engine runtime: {e}");
            std::process::exit(3);
        }
    };
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None), KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        theme::find_mono(cx);
        // Closing the main window ends the app, also when the device is in its own window.
        let main_window = std::rc::Rc::new(std::cell::Cell::new(None));
        let main_id = std::rc::Rc::clone(&main_window);
        cx.on_window_closed(move |cx, closed| {
            if cx.windows().is_empty() || main_id.get() == Some(closed) {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
        let selftest = options.selftest;
        let power_test = options.selftest_power;
        #[cfg(feature = "pictures")]
        let pictures_of = options.pictures_of.clone();
        let device_test = if options.selftest_android {
            Some(DeviceTest::ANDROID)
        } else if options.selftest_ios {
            Some(DeviceTest::IOS)
        } else {
            None
        };
        let window = cx.open_window(window::options(bounds), move |window, cx| {
            window.set_window_title("Orbit");
            cx.new(|cx| Studio::new(rt, options, window, cx))
        });
        cx.activate(true);
        cx.spawn(async move |cx| {
            let Ok(handle) = window.await else {
                eprintln!("error: could not open the window");
                std::process::exit(3);
            };
            main_window.set(Some(handle.window_id()));
            if selftest {
                let entity = handle.update(cx, |_, _, cx| cx.entity().downgrade());
                if let Ok(entity) = entity {
                    #[cfg(feature = "pictures")]
                    if let Some(project) = pictures_of {
                        std::process::exit(pictures_of_runs(&entity, cx, project).await);
                    }
                    let code = match device_test {
                        Some(_) if power_test => run_power_selftest(&entity, cx).await,
                        Some(t) => run_device_selftest(entity.clone(), cx, t).await,
                        None => run_selftest(entity.clone(), cx).await,
                    };
                    // `exit` skips destructors: end the device helpers first.
                    if let Ok(closing) = entity.update(cx, |s, _| s.close_devices()) {
                        let _ = closing.await;
                    }
                    std::process::exit(code);
                }
            }
        })
        .detach();
    });
}

async fn sleep(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
}

/// Wait until the studio is idle (no device call in flight) and has read the screen.
async fn settle(s: &WeakEntity<Studio>, cx: &mut AsyncApp, need_tree: bool) -> bool {
    // 60 s: on iOS the first read includes starting the XCTest helper (15–30 s).
    settle_within(s, cx, need_tree, 60).await
}

async fn settle_within(s: &WeakEntity<Studio>, cx: &mut AsyncApp, need_tree: bool, secs: u32) -> bool {
    for _ in 0..secs * 20 {
        let ok = s.update(cx, |s, _| !s.is_running() && (!need_tree || s.ready())).unwrap_or(false);
        if ok {
            return true;
        }
        sleep(cx, 50).await;
    }
    false
}

/// A device that still needs setup shows its checklist, which ends in the live screen; the
/// device that was ready never had one.
async fn sets_up_a_device(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let listed = s.update(cx, |s, cx| s.select_by_id("mock-setup", cx)).unwrap_or(false);
    let mut shown = false;
    for _ in 0..600 {
        let (setup, ready) = s.update(cx, |s, _| (s.showing_setup(), s.ready())).unwrap_or_default();
        shown |= setup && s.update(cx, |s, _| s.had_checklist("mock-setup")).unwrap_or(false);
        if shown && !setup && ready {
            break;
        }
        sleep(cx, 50).await;
    }
    let done = s.update(cx, |s, _| !s.showing_setup() && s.ready()).unwrap_or(false);
    let other = s.update(cx, |s, _| s.had_checklist("mock-1")).unwrap_or(true);
    let back = s.update(cx, |s, cx| s.select_by_id("mock-1", cx)).unwrap_or(false);
    settle(s, cx, true).await;
    let ok = listed && shown && done && !other && back;
    if !ok {
        eprintln!(
            "selftest: setup checklist: listed {listed}, shown {shown}, done {done}, on the other device {other}"
        );
    }
    ok
}

/// Saves what the newest window shows now as `<name>.png`, when pictures were asked for.
#[cfg(feature = "pictures")]
async fn picture(s: &WeakEntity<Studio>, cx: &mut AsyncApp, name: &str) {
    let Ok(Some(dir)) = s.update(cx, |s, cx| {
        cx.notify();
        s.pictures()
    }) else {
        return;
    };
    sleep(cx, 400).await;
    let shown = cx.update(|cx| cx.windows().into_iter().max_by_key(|w| w.window_id()));
    let Some(window) = shown else { return };
    let saved = window.update(cx, |_, window, cx| {
        // A covered window is not drawn again by itself.
        window.refresh();
        window.draw(cx).clear(cx);
        window
            .render_to_image()
            .map_err(|e| e.to_string())?
            .save(dir.join(format!("{name}.png")))
            .map_err(|e| e.to_string())
    });
    if !matches!(saved, Ok(Ok(()))) {
        eprintln!("selftest: no picture {name}: {saved:?}");
    }
}

#[cfg(not(feature = "pictures"))]
async fn picture(_: &WeakEntity<Studio>, _: &mut AsyncApp, _: &str) {}

/// Waits until `check` holds, for at most five seconds.
async fn until(s: &WeakEntity<Studio>, cx: &mut AsyncApp, check: impl Fn(&Studio) -> bool) -> bool {
    for _ in 0..100 {
        if s.update(cx, |s, _| check(s)).unwrap_or(false) {
            return true;
        }
        sleep(cx, 50).await;
    }
    false
}

/// Runs the open flow again in the same window, then from its middle.
async fn runs_again(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let _ = s.update(cx, |s, cx| s.run_flow(false, cx));
    picture(s, cx, "2-running").await;
    settle(s, cx, false).await;
    picture(s, cx, "3-passed").await;
    let passed = |s: &Studio| s.step_status.iter().all(|x| *x == Some(StepStatus::Passed)) && !s.step_status.is_empty();
    let second = s.update(cx, |s, _| s.run_result == Some(FlowStatus::Passed) && passed(s)).unwrap_or(false);
    // Every step shows its time, and the taps were shown on the picture.
    let shown = s
        .update(cx, |s, _| (0..s.step_status.len()).all(|i| s.times.get(i).is_some()) && s.touches >= 6)
        .unwrap_or(false);
    // The last step only checks the screen that the run before left: without a fresh start it
    // can pass only from there.
    let last = s.update(cx, |s, _| s.step_status.len().saturating_sub(1)).unwrap_or(0);
    let _ = s.update(cx, |s, cx| s.run_from(last, cx));
    sleep(cx, 200).await;
    settle(s, cx, false).await;
    let (from, ran) = s
        .update(cx, |s, _| {
            let ran = s.run.jobs.iter().map(|j| j.steps.len()).sum::<usize>();
            (s.run_result == Some(FlowStatus::Passed) && passed(s), ran)
        })
        .unwrap_or_default();
    let ok = second && shown && from && ran == 1;
    if !ok {
        eprintln!("selftest: second run {second}, times and touches {shown}, from a step {from} ({ran} steps ran)");
    }
    ok
}

/// Typing `- ta` offers `tap`, Enter puts it in, then the screen's elements are offered.
async fn suggests_while_typing(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let none = gpui::Modifiers::default();
    let cmd = gpui::Modifiers { platform: true, ..Default::default() };
    let r = s.update(cx, |s, cx| {
        let before = s.doc.text();
        s.editor_key("down", None, cmd, cx);
        s.editor_key("enter", None, none, cx);
        let typed = if s.doc.text().ends_with("  ") { "- ta" } else { "  - ta" };
        for ch in typed.chars() {
            let t = ch.to_string();
            s.editor_key(if ch == ' ' { "space" } else { &t }, Some(&t), none, cx);
        }
        (before, s.offered())
    });
    let Ok((before, steps)) = r else { return false };
    picture(s, cx, "4-suggestions").await;
    let r = s.update(cx, |s, cx| {
        s.editor_key("enter", None, none, cx);
        let elements = s.offered();
        let line = s.doc.text().lines().last().unwrap_or_default().trim().to_string();
        for _ in 0..30 {
            if s.doc.text() == before {
                break;
            }
            s.editor_key("z", None, cmd, cx);
        }
        (line, elements, s.doc.text() == before)
    });
    let Ok((line, elements, undone)) = r else { return false };
    let ok = steps.first().is_some_and(|s| s == "tap") && line == "- tap:" && !elements.is_empty() && undone;
    if !ok {
        eprintln!("selftest: suggestions {steps:?}, line {line:?}, then {elements:?}, undone {undone}");
    }
    ok
}

/// Folds every panel away and back, and checks that the device gets the room.
async fn folds_panels(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use orbit_studio::panels::Split;
    let state = |s: &Studio| (s.sizes.left_open, s.sizes.props_open, s.sizes.bottom_open);
    let before = s.update(cx, |s, _| state(s)).unwrap_or_default();
    let toggle = |s: &mut Studio, cx: &mut gpui::Context<Studio>| {
        for p in [Split::Left, Split::Props, Split::Bottom] {
            s.toggle_panel(p, cx);
        }
    };
    let _ = s.update(cx, toggle);
    sleep(cx, 100).await;
    picture(s, cx, "5-folded").await;
    let folded = s.update(cx, |s, _| state(s)).unwrap_or_default();
    let _ = s.update(cx, toggle);
    sleep(cx, 100).await;
    let after = s.update(cx, |s, _| state(s)).unwrap_or_default();
    let ok = folded == (!before.0, !before.1, !before.2) && after == before;
    if !ok {
        eprintln!("selftest: panels {before:?}, folded {folded:?}, back {after:?}");
    }
    ok
}

/// In Interact, clicks, keys and buttons use the phone and the flow stays as it is.
async fn interacts(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use studio::Mode;
    let shows = |s: &Studio, text: &str| s.visible_texts(50).iter().any(|t| t.contains(text));
    let before = s.update(cx, |s, cx| {
        s.set_mode(Mode::Interact, cx);
        s.doc.text()
    });
    let click = |s: &mut Studio, at: Option<orbit_core::Point>, cx: &mut gpui::Context<Studio>| {
        if let Some(p) = at {
            s.gesture(p, Gesture::Tap(p), cx);
        }
    };
    let out = until(s, cx, |s| s.ready() && s.find_text("Log out").is_some()).await;
    let _ = s.update(cx, |s, cx| click(s, s.find_text("Log out"), cx));
    let reached = out && until(s, cx, |s| s.ready() && s.find("username").is_some()).await;
    // Typed without waiting for the click on the field: it must get there first.
    let _ = s.update(cx, |s, cx| click(s, s.find("username"), cx));
    let _ = s.update(cx, |s, cx| {
        for ch in ["h", "i", "x"] {
            s.live_input(ch, Some(ch.into()), cx);
        }
        s.live_input("backspace", None, cx);
    });
    picture(s, cx, "6b-interact").await;
    let mut typed = false;
    for _ in 0..30 {
        sleep(cx, 100).await;
        let _ = s.update(cx, |s, cx| s.refresh(cx));
        typed = typed || s.update(cx, |s, _| shows(s, "hi") && !shows(s, "hix")).unwrap_or(false);
    }
    let _ = s.update(cx, |s, cx| s.show_shot_menu(gpui::point(gpui::px(980.), gpui::px(430.)), cx));
    picture(s, cx, "6c-screenshot-menu").await;
    let _ = s.update(cx, |s, cx| s.close_menu(cx));
    // The two buttons under the keys. The person's clipboard and project are left as they were.
    let clipboard = cx.update(|cx| cx.read_from_clipboard());
    let temp = std::env::temp_dir().join(format!("orbit-selftest-shots-{}", std::process::id()));
    let root = s.update(cx, |s, cx| {
        let root = std::mem::replace(&mut s.root, temp.clone());
        s.take_screenshot(orbit_studio::shot::Extent::Screen, cx);
        root
    });
    let shot = until(s, cx, |s| s.status.starts_with("screenshot copied and saved")).await
        && temp.join("screenshots").read_dir().is_ok_and(|d| d.count() == 1);
    // The video button: once to start, once to save.
    let _ = s.update(cx, |s, cx| s.toggle_film(cx));
    let filmed = until(s, cx, |s| s.status.starts_with("recording a video")).await;
    #[cfg(feature = "pictures")]
    picture(s, cx, "6d-recording").await;
    #[cfg(feature = "pictures")]
    {
        let _ = s.update(cx, |s, cx| s.show_run_menu(cx));
        picture(s, cx, "6e-run-menu").await;
        let _ = s.update(cx, |s, cx| s.close_menu(cx));
    }
    let _ = s.update(cx, |s, cx| s.toggle_film(cx));
    let filmed = filmed
        && until(s, cx, |s| s.status.starts_with("video saved")).await
        && temp.join("recordings").read_dir().is_ok_and(|d| d.count() == 1);
    sleep(cx, 200).await;
    #[cfg(feature = "pictures")]
    {
        let _ = s.update(cx, |s, _| s.bottom = studio::BottomTab::Output);
        picture(s, cx, "6f-saved").await;
    }
    // The message about it is there once, and opens it; a deleted file is not opened.
    // The Output panel takes the message when the window draws.
    let _ = until(s, cx, |s| s.links_to_last_saved() == 1).await;
    let linked = s
        .update(cx, |s, cx| {
            let once = s.links_to_last_saved() == 1;
            s.open_saved(&temp.join("gone.png"), cx);
            once && s.status.starts_with("cannot open")
        })
        .unwrap_or(false);
    if let Ok(root) = root {
        let _ = s.update(cx, |s, _| s.root = root);
    }
    let _ = std::fs::remove_dir_all(&temp);
    if let Some(b) = clipboard {
        cx.update(|cx| cx.write_to_clipboard(b));
    }
    let _ = s.update(cx, |s, cx| s.rotate(cx));
    let turned = until(s, cx, |s| s.ready()).await
        && s.update(cx, |s, _| s.status.starts_with("turning the screen")).unwrap_or(false);
    let same = before.is_ok_and(|b| s.update(cx, |s, _| s.doc.text() == b).unwrap_or(false));
    let status = s.update(cx, |s, cx| {
        s.set_mode(Mode::Record, cx);
        s.visible_texts(8)
    });
    let ok = reached && typed && same && shot && filmed && linked && turned;
    if !ok {
        eprintln!(
            "selftest: interact: reached {reached}, typed {typed}, flow unchanged {same}, screenshot {shot}, video {filmed}, linked {linked}, turned {turned}, {status:?}"
        );
    }
    ok
}

/// The device moves to its own window, works there, and comes back.
async fn moves_to_its_own_window(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let windows = |cx: &mut AsyncApp| cx.update(|cx| cx.windows().len());
    let one = windows(cx);
    let _ = s.update(cx, |s, cx| s.open_own_window(cx));
    let opened = until(s, cx, Studio::has_own_window).await && windows(cx) == one + 1;
    sleep(cx, 300).await;
    picture(s, cx, "6-own-window").await;
    let pinned = s.update(cx, |s, cx| s.toggle_pin(cx)).is_ok() && until(s, cx, Studio::has_own_window).await;
    sleep(cx, 300).await;
    let still = windows(cx) == one + 1;
    let _ = s.update(cx, |s, cx| s.close_own_window(cx));
    sleep(cx, 300).await;
    let back = windows(cx) == one && s.update(cx, |s, _| !s.has_own_window()).unwrap_or(false);
    let ok = opened && pinned && still && back;
    if !ok {
        eprintln!("selftest: own window: opened {opened}, pinned {pinned}, still one {still}, back {back}");
    }
    ok
}

/// Two flows on two simulated devices: each flow once when split, on both otherwise.
async fn runs_side_by_side(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    let flows: Vec<PathBuf> = ["a.yaml", "b.yaml"].iter().map(|f| dir.join(f)).collect();
    for f in &flows {
        if std::fs::write(f, "version: 1\nsteps:\n  - home\n  - home\n").is_err() {
            return false;
        }
    }
    let _ = s.update(cx, |s, cx| s.show_side_by_side(true, cx));
    let mut jobs = Vec::new();
    for split in [true, false] {
        let _ = s.update(cx, |s, cx| {
            s.choose_side(flows.clone(), split);
            s.run_side(cx);
        });
        sleep(cx, 200).await;
        settle(s, cx, false).await;
        jobs.push(
            s.update(cx, |s, _| (s.run.jobs.len(), s.run_result == Some(FlowStatus::Passed))).unwrap_or_default(),
        );
    }
    picture(s, cx, "7-side-by-side").await;
    let whole =
        whole_in_a_small_window(s, cx, "7-side-by-side-small").await & uses_a_device_beside_others(s, cx, dir).await;
    #[cfg(feature = "pictures")]
    {
        let _ = s.update(cx, |s, cx| {
            s.show_side_by_side(false, cx);
            s.hold_waking(true, cx);
        });
        picture(s, cx, "8-waking").await;
        sleep(cx, 5500).await;
        picture(s, cx, "9-waking-later").await;
        let _ = s.update(cx, |s, cx| {
            s.hold_waking(false, cx);
            s.show_side_by_side(true, cx);
        });
    }
    let shown = s.update(cx, |s, _| s.is_side_by_side()).unwrap_or(false);
    let _ = s.update(cx, |s, cx| s.show_side_by_side(false, cx));
    let ok = whole && shown && jobs == [(2, true), (4, true)];
    if !ok {
        eprintln!("selftest: side by side: shown {shown}, jobs (split, same) {jobs:?}");
        let why = s.update(cx, |s, _| (s.status.clone(), s.run.report(|id| id.to_string()))).unwrap_or_default();
        eprintln!("selftest: {}\n{}", why.0, why.1);
    }
    ok
}

/// Beside the others, a device is chosen by a click on its screen, and then used and inspected
/// there.
async fn uses_a_device_beside_others(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    let open = dir.join("open-app.yaml");
    if std::fs::write(&open, "version: 1\napp: com.example.login\nsteps:\n  - launch\n").is_err() {
        return false;
    }
    let _ = s.update(cx, |s, cx| {
        s.choose_side(vec![open], false);
        s.run_side(cx);
    });
    sleep(cx, 200).await;
    settle(s, cx, false).await;
    sleep(cx, 700).await; // every device's picture is taken a few times a second
    let mut bad: Vec<&str> = Vec::new();
    let chosen = |s: &WeakEntity<Studio>, cx: &mut AsyncApp| s.update(cx, |s, _| s.chosen_device()).ok().flatten();
    let first = chosen(s, cx);
    let other = if first == Some(0) { 1 } else { 0 };
    if !press(s, cx, &format!("tile-use-{other}")).await || chosen(s, cx) != Some(other) {
        bad.push("a click on a screen does not choose its device");
    }
    if !s.update(cx, |s, _| s.has_picture()).unwrap_or(false) {
        bad.push("the chosen screen is blank at first");
    }
    settle(s, cx, true).await;
    let _ = press(s, cx, "mode-interact").await;
    let field = s.update(cx, |s, _| s.find("username")).ok().flatten();
    match field {
        Some(at) => {
            let _ = s.update(cx, |s, cx| s.gesture(at, Gesture::Tap(at), cx));
            for ch in "beside".chars() {
                let _ = s.update(cx, |s, cx| s.live_input(&ch.to_string(), Some(ch.to_string()), cx));
            }
            if !until(s, cx, |s| s.visible_texts(20).iter().any(|t| t.contains("beside"))).await {
                bad.push("typing there did not reach the device");
            }
            if !press(s, cx, "mode-inspect").await || !s.update(cx, |s, _| s.inspector_open()).unwrap_or(false) {
                bad.push("no Inspector");
            }
            let _ = s.update(cx, |s, cx| s.gesture(at, Gesture::Tap(at), cx));
            if !s.update(cx, |s, _| s.picked_element().is_some()).unwrap_or(false) {
                bad.push("nothing is inspected");
            }
        }
        None => bad.push("no field to use on the chosen device"),
    }
    picture(s, cx, "7-side-by-side-inspect").await;
    if !whole_in_a_small_window(s, cx, "7-side-by-side-inspect-small").await {
        bad.push("a small window");
    }
    // Opened again there, the Inspector takes a part of that little room.
    if let Some(before) = resize(cx, size(px(760.), px(480.))).await {
        sleep(cx, 400).await;
        let open = press(s, cx, "mode-inspect").await && s.update(cx, |s, _| s.inspector_open()).unwrap_or(false);
        draw(cx);
        if !open || !nothing_cut_off(s, cx, "the Inspector beside others in a small window") {
            bad.push("the Inspector in a small window");
        }
        picture(s, cx, "7-side-by-side-inspector-small").await;
        let _ = resize(cx, before).await;
        sleep(cx, 400).await;
    }
    let _ = press(s, cx, "mode-interact").await;
    if let Some(first) = first {
        let _ = s.update(cx, |s, cx| s.select_device(first, cx));
        settle(s, cx, true).await;
    }
    if !bad.is_empty() {
        eprintln!("selftest: a device beside others: {bad:?}");
    }
    bad.is_empty()
}

/// The open test on two devices: a time per device beside each step, the small screens, the
/// table under them and the way to the full results.
async fn times_beside_the_code(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    let mut bad: Vec<String> = Vec::new();
    let flow = dir.join("beside.yaml");
    let text = "version: 1\nsteps:\n  - home\n  - assert: { visible: Nowhere, timeout: 300ms }\n  - home\n";
    if std::fs::write(&flow, text).is_err() {
        return false;
    }
    let back = s.update(cx, |s, _| s.doc.path().to_path_buf()).unwrap_or_default();
    let _ = s.update(cx, |s, cx| {
        s.choose_side(Vec::new(), false);
        s.show_side_by_side(false, cx);
        s.open_path(flow.clone(), cx);
        s.run_flow(true, cx);
    });
    sleep(cx, 200).await;
    settle(s, cx, false).await;
    let beside = s.update(cx, |s, _| s.beside_texts()).unwrap_or_default();
    let ran = |line: &[String], mark: &str| line.len() == 2 && line.iter().all(|t| t.starts_with(mark));
    let right = beside.len() == 3
        && ran(&beside[0], "✓ ")
        && ran(&beside[1], "✕ ")
        && beside[2].iter().all(|t| t == "– not run");
    if !right {
        bad.push(format!("beside the code: {beside:?}"));
    }
    if !until(s, cx, |s| s.devices_in_table() == 2).await {
        bad.push("the table of devices".into());
    }
    let _ = s.update(cx, |s, cx| s.show_results_tab(cx));
    picture(s, cx, "24-beside").await;
    if !whole_in_a_small_window(s, cx, "24-beside-small").await {
        bad.push("a small window".into());
    }
    // A step written in between moves the times with their steps.
    let _ = s.update(cx, |s, cx| {
        s.write_code(
            "version: 1\nsteps:\n  - home\n  - back\n  - assert: { visible: Nowhere, timeout: 300ms }\n  - home\n",
            cx,
        );
    });
    let moved = s.update(cx, |s, _| s.beside_texts()).unwrap_or_default();
    if moved.len() != 4 || !moved[1].is_empty() || !ran(&moved[2], "✕ ") {
        bad.push(format!("after a new step: {moved:?}"));
    }
    if !press(s, cx, "side-screens").await || s.update(cx, |s, _| s.shows_code_beside()).unwrap_or(true) {
        bad.push("the screens".into());
    }
    if !press(s, cx, "side-code").await || !s.update(cx, |s, _| s.shows_code_beside()).unwrap_or(false) {
        bad.push("back to the code".into());
    }
    if !press(s, cx, "side-results").await
        || !until(s, cx, |s| s.page() == studio::Page::Results && s.open_run_devices() == 2).await
    {
        bad.push("open full results".into());
    }
    let _ = s.update(cx, |s, cx| {
        s.show_side_by_side(false, cx);
        s.open_path(back, cx);
    });
    if !bad.is_empty() {
        eprintln!("selftest: times beside the code: {bad:?}");
    }
    bad.is_empty()
}

/// The clipboard's text once it is the expected one, or what it holds after 2 s: a Wayland
/// desktop hands a copy back only after it has confirmed it.
async fn copied_text(cx: &mut AsyncApp, expected: impl Fn(&str) -> bool) -> String {
    let mut text = String::new();
    for _ in 0..40 {
        text = cx.update(|cx| cx.read_from_clipboard()).and_then(|c| c.text()).unwrap_or_default();
        if expected(&text) {
            break;
        }
        sleep(cx, 50).await;
    }
    text
}

/// The shortcuts work with nothing clicked yet, and after leaving the page that had the keyboard.
async fn shortcuts_need_no_click(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let mut works = Vec::new();
    for page in [studio::Page::Explorer, studio::Page::Devices] {
        let _ = s.update(cx, |s, cx| s.go(page, cx));
        draw(cx);
        let before = s.update(cx, |s, _| s.sizes.left_open).unwrap_or_default();
        for _ in 0..2 {
            cx.update(|cx| {
                let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return };
                let _ = w.update(cx, |_, window, cx| {
                    if let Ok(k) = gpui::Keystroke::parse("ctrl-b") {
                        window.dispatch_keystroke(k, cx);
                    }
                });
            });
            works.push(s.update(cx, |s, _| s.sizes.left_open).unwrap_or_default() != before);
            draw(cx);
        }
        // For the next page: the keyboard is in the editor when it goes away.
        cx.update(|cx| {
            let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return };
            let _ = w.update(cx, |_, window, cx| s.update(cx, |s, cx| s.focus_editor(window, cx)));
        });
    }
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    draw(cx);
    // The same keys with the cursor in the editor: what is not the editor's is the window's.
    let mut modes = Vec::new();
    for key in ["ctrl-5", "ctrl-4", "ctrl-6"] {
        cx.update(|cx| {
            let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return };
            let _ = w.update(cx, |_, window, cx| {
                let _ = s.update(cx, |s, cx| s.focus_editor(window, cx));
                if let Ok(k) = gpui::Keystroke::parse(key) {
                    window.dispatch_keystroke(k, cx);
                }
            });
        });
        draw(cx);
        modes.extend(s.update(cx, |s, _| s.mode).ok());
    }
    use studio::Mode;
    let switched = modes == [Mode::Inspect, Mode::Interact, Mode::Record];
    let ok = works == [true, false, true, false] && switched;
    if !ok {
        eprintln!("selftest: shortcuts without a click: {works:?}, modes {modes:?}");
    }
    ok
}

/// One line of the results can be copied. The person's clipboard is put back.
async fn copies_a_line(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let before = cx.update(|cx| cx.read_from_clipboard());
    let copied = s.update(cx, |s, cx| {
        s.bottom = studio::BottomTab::Steps;
        s.picked_rows.click(0, false);
        let copied = s.copy_picked(cx);
        s.bottom = studio::BottomTab::Output;
        copied
    });
    let copied = copied.unwrap_or(false);
    let text = copied_text(cx, |t| t.contains("launch")).await;
    if let Some(b) = before {
        cx.update(|cx| cx.write_to_clipboard(b));
    }
    let ok = copied && text.starts_with("✓ 1 launch") && text.lines().count() == 1;
    if !ok {
        eprintln!("selftest: copying one line gave {text:?}");
    }
    ok
}

/// The Inspector: a filter finds an element, a pick in the tree and one on the picture agree,
/// every element can be outlined, and the missing labels make a report.
async fn inspects_the_tree(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use studio::Mode;
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    let before = s.update(cx, |s, cx| {
        let mode = s.mode;
        s.set_mode(Mode::Inspect, cx);
        s.sizes.props_open = true;
        mode
    });
    settle(s, cx, true).await;
    let Ok(Some((node, id, center))) = s.update(cx, |s, _| s.tree_target()) else {
        eprintln!("selftest: inspector: no element with an ID on screen");
        return false;
    };
    #[cfg(feature = "pictures")]
    {
        let _ = s.update(cx, |s, cx| s.show_element_menu(node, cx));
        picture(s, cx, "8b-element-menu").await;
        let _ = s.update(cx, |s, cx| s.close_menu(cx));
    }
    let _ = s.update(cx, |s, cx| s.set_tree_filter(&id.to_uppercase(), cx));
    draw(cx);
    let filtered = s.update(cx, |s, _| s.tree_nodes()).unwrap_or_default();
    let found = filtered.iter().any(|(n, m)| *n == node && *m);
    let _ = s.update(cx, |s, cx| {
        s.set_tree_filter("", cx);
        s.pick_in_tree(Some(node), cx);
    });
    draw(cx);
    let from_tree = s.update(cx, |s, _| s.picked_element()).ok().flatten() == Some(node);
    // A click on the picture picks the element there, and its row shows.
    let _ = s.update(cx, |s, cx| {
        s.pick_in_tree(None, cx);
        s.gesture(center, Gesture::Tap(center), cx);
    });
    draw(cx);
    let from_picture = s
        .update(cx, |s, _| s.picked_element().is_some_and(|p| s.tree_nodes().iter().any(|(n, _)| *n == p)))
        .unwrap_or(false);
    let _ = s.update(cx, |s, cx| s.set_outline_all(true, cx));
    draw(cx);
    picture(s, cx, "inspector").await;
    let outlined = s.update(cx, |s, _| s.outline_count()).unwrap_or(0) > 0;
    let report = s.update(cx, |s, _| s.missing_text()).ok().flatten().unwrap_or_default();
    let reported = report.lines().next().is_some_and(|l| l.ends_with("without an ID or label"));
    let _ = s.update(cx, |s, cx| {
        s.set_outline_all(false, cx);
        s.pick_in_tree(None, cx);
        if let Ok(m) = before {
            s.set_mode(m, cx);
        }
    });
    let ok = found && from_tree && from_picture && outlined && reported;
    if !ok {
        eprintln!(
            "selftest: inspector: filter {found}, tree pick {from_tree}, picture pick {from_picture}, outlines {outlined}, report {report:?}"
        );
    }
    ok
}

/// The Performance strip reads the app in front, and a run while it is open is measured.
async fn shows_performance(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let _ = s.update(cx, |s, cx| {
        if !s.perf_open() {
            s.toggle_perf(cx);
        }
    });
    let mut read = false;
    for _ in 0..60 {
        sleep(cx, 100).await;
        if s.update(cx, |s, _| s.perf_samples() >= 3).unwrap_or(false) {
            read = true;
            break;
        }
    }
    picture(s, cx, "6h-performance").await;
    let _ = s.update(cx, |s, cx| s.run_flow(false, cx));
    let mut found = false;
    for _ in 0..150 {
        sleep(cx, 100).await;
        if s.update(cx, |s, _| s.perf_findings().is_some_and(|f| f.contains("performance: memory"))).unwrap_or(false) {
            found = true;
            break;
        }
    }
    picture(s, cx, "6i-performance-run").await;
    let whole = whole_in_a_small_window(s, cx, "6i-performance-small").await;
    let _ = s.update(cx, |s, cx| s.toggle_perf(cx));
    if !(read && found) {
        eprintln!("selftest: performance: read {read}, run measured {found}");
    }
    read && found && whole
}

/// Device actions from the menu beside the picture: steps in Record, done at once in Interact.
async fn uses_device_actions(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use studio::Mode;
    use studio::menu::Control;
    let control = |s: &WeakEntity<Studio>, c: Control, cx: &mut AsyncApp| {
        let s = s.clone();
        cx.update(|cx| {
            let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return };
            let _ = w.update(cx, |_, window, cx| {
                let _ = s.update(cx, |s, cx| s.device_control(c, window, cx));
            });
        });
    };
    let before = s.update(cx, |s, cx| {
        let m = s.mode;
        s.set_mode(Mode::Record, cx);
        s.show_controls_menu(gpui::point(gpui::px(980.), gpui::px(430.)), cx);
        m
    });
    picture(s, cx, "6g-device-actions").await;
    let _ = s.update(cx, |s, cx| s.close_menu(cx));
    control(s, Control::Appearance(true), cx);
    settle(s, cx, true).await;
    control(s, Control::AskLocation, cx);
    let _ = s.update(cx, |s, cx| s.answer_ask("23.8103, 90.4125", cx));
    settle(s, cx, true).await;
    let text = s.update(cx, |s, _| s.doc.text()).unwrap_or_default();
    let recorded = text.contains("appearance: dark") && text.contains("set_location: { lat: 23.8103, lon: 90.4125 }");
    // In Interact the same button only does it.
    let _ = s.update(cx, |s, cx| s.set_mode(Mode::Interact, cx));
    control(s, Control::Appearance(false), cx);
    settle(s, cx, true).await;
    let after = s.update(cx, |s, _| s.doc.text()).unwrap_or_default();
    let not_recorded = after == text;
    if let Ok(m) = before {
        let _ = s.update(cx, |s, cx| s.set_mode(m, cx));
    }
    let ok = recorded && not_recorded;
    if !ok {
        eprintln!("selftest: device actions: recorded {recorded}, interact kept the flow {not_recorded}:\n{after}");
    }
    ok
}

/// The button in a device's row copies its ID.
async fn copies_a_device_id(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let before = cx.update(|cx| cx.read_from_clipboard());
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Devices, cx));
    until(s, cx, |s| s.devices_settled()).await;
    let pressed = press(s, cx, "copy:mock-1").await;
    let text = copied_text(cx, |t| t == "mock-1").await;
    if let Some(b) = before {
        cx.update(|cx| cx.write_to_clipboard(b));
    }
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    if text != "mock-1" {
        eprintln!("selftest: the copy button of the first device gave {text:?}");
    }
    pressed && text == "mock-1"
}

/// Click a control of the Devices page where it was drawn, scrolled into view first.
async fn press(s: &WeakEntity<Studio>, cx: &mut AsyncApp, name: &str) -> bool {
    for _ in 0..12 {
        draw(cx);
        let Some(at) = s.update(cx, |s, _| s.control(name)).ok().flatten() else { break };
        let done = cx.update(|cx| {
            let w = cx.windows().into_iter().min_by_key(|w| w.window_id())?;
            w.update(cx, |_, window, cx| {
                let (y, high) = (at.center().y, window.viewport_size().height);
                // Below the title bar, above the status line.
                if y > px(70.) && y < high - px(60.) {
                    click(window, at.center(), cx);
                    return None;
                }
                Some(y - high / 2.)
            })
            .ok()
        });
        match done {
            Some(None) => return true,
            Some(Some(by)) => drop(s.update(cx, |s, cx| s.scroll_devices(by, cx))),
            None => break,
        }
    }
    eprintln!("selftest: {name} is not on the Devices page");
    false
}

/// Every control of the Devices page, on simulated devices that can be off.
async fn uses_the_devices_page(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use orbit_flow::{Order, Window};
    let Some(fake) = s.update(cx, |s, _| s.options.power.clone()).ok().flatten() else { return false };
    let mut bad: Vec<String> = Vec::new();
    macro_rules! check {
        ($what:expr, $ok:expr) => {
            if !$ok {
                bad.push($what.to_string());
            }
        };
    }
    let chosen = |cx: &mut AsyncApp| s.update(cx, |s, _| s.chosen_devices()).unwrap_or_default();
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Devices, cx));
    check!("the list is read", until(s, cx, |s| s.devices_settled()).await);

    check!("tick Pixel_9a", press(s, cx, "tick:Pixel_9a").await);
    check!("tick Medium_Tablet", press(s, cx, "tick:Medium_Tablet").await);
    check!("both ticked", chosen(cx).devices == ["Pixel_9a", "Medium_Tablet"]);
    check!("ticking twice", press(s, cx, "tick:Medium_Tablet").await && chosen(cx).devices == ["Pixel_9a"]);
    check!("ticking again", press(s, cx, "tick:Medium_Tablet").await && chosen(cx).devices.len() == 2);
    let title = s.update(cx, |s, _| s.plan_title()).unwrap_or_default();
    check!(format!("the plan {title:?}"), title == "The same test on 2 devices");
    picture(s, cx, "20-devices").await;

    check!("start hidden", press(s, cx, "start-hidden:Pixel_9a").await);
    draw(cx);
    picture(s, cx, "21-starting").await;
    check!("the other one waits", !fake.is_on("SIM-17") && press(s, cx, "start-shown:SIM-17").await);
    check!("started", until(s, cx, |s| s.devices_settled() && s.is_on("Pixel_9a")).await);
    check!("one at a time", fake.calls() == ["start Pixel_9a hidden"]);
    check!("no window", until(s, cx, |s| s.is_hidden("Pixel_9a")).await);

    check!("start shown", press(s, cx, "start-shown:SIM-17").await);
    check!("cancel", press(s, cx, "cancel:SIM-17").await);
    check!("cancelled", until(s, cx, |s| s.devices_settled()).await && !fake.is_on("SIM-17"));
    check!("start again", press(s, cx, "start-shown:SIM-17").await);
    check!("started again", until(s, cx, |s| s.devices_settled() && s.is_on("SIM-17")).await);
    draw(cx);
    picture(s, cx, "22-on").await;
    // Whatever its buttons are, every row has its state in the same place.
    let columns: Vec<_> = ["SIM-17", "Pixel_9a", "Medium_Tablet", "mock-1"]
        .iter()
        .map(|id| s.update(cx, |s, _| s.control(&format!("state:{id}"))).ok().flatten().map(|b| b.origin.x))
        .collect();
    check!(
        format!("the columns line up {columns:?}"),
        columns[0].is_some() && columns.iter().all(|x| *x == columns[0])
    );
    check!(
        "show",
        press(s, cx, "show:SIM-17").await && until(s, cx, |_| fake.calls().contains(&"show SIM-17".into())).await
    );
    check!("turn off", press(s, cx, "off:SIM-17").await);
    check!("turned off", until(s, cx, |s| s.devices_settled() && !s.is_on("SIM-17")).await && !fake.is_on("SIM-17"));

    let _ = s.update(cx, |s, cx| s.restart_with_window("Pixel_9a", cx));
    check!("restarted", until(s, cx, |s| s.devices_settled() && s.is_on("Pixel_9a") && !s.is_hidden("Pixel_9a")).await);
    check!("with a window", fake.calls().ends_with(&["stop Pixel_9a".into(), "start Pixel_9a shown".into()]));
    // The start after it can be stopped: then the device is just off.
    let _ = s.update(cx, |s, cx| s.restart_with_window("Pixel_9a", cx));
    check!("restart can be cancelled", press(s, cx, "cancel:Pixel_9a").await);
    check!("off after that", until(s, cx, |s| s.devices_settled()).await && !fake.is_on("Pixel_9a"));
    let said = s.update(cx, |s, _| s.status.clone()).unwrap_or_default();
    check!(format!("said {said:?}"), said.ends_with("is off"));
    check!("not back in the list", until(s, cx, |s| !s.is_on("Pixel_9a")).await);
    let _ = s.update(cx, |s, cx| s.start_shown("Pixel_9a", cx));
    check!("on again", until(s, cx, |s| s.devices_settled() && s.is_on("Pixel_9a")).await);

    check!("one by one", press(s, cx, "one-by-one").await && chosen(cx).order == Some(Order::OneByOne));
    check!("split", press(s, cx, "split").await);
    let r = chosen(cx);
    check!("split is together", r.same_test == Some(false) && r.order == Some(Order::Together));
    check!("same", press(s, cx, "same").await && chosen(cx).same_test == Some(true));
    check!("one by one again", press(s, cx, "one-by-one").await && chosen(cx).order == Some(Order::OneByOne));
    check!("together", press(s, cx, "together").await && chosen(cx).order == Some(Order::Together));
    check!("with window", press(s, cx, "run-shown").await && chosen(cx).start == Some(Window::Shown));
    check!("without window", press(s, cx, "run-hidden").await && chosen(cx).start == Some(Window::Hidden));
    check!("turn off after", press(s, cx, "stop-after").await && chosen(cx).stop_after == Some(true));

    let before = cx.update(|cx| cx.read_from_clipboard());
    for (kind, has) in [("code-test", "run_on:"), ("code-command", "orbit run "), ("code-file", "version: 1")] {
        check!(kind, press(s, cx, kind).await && press(s, cx, "code-copy").await);
        let text = copied_text(cx, |t| t.starts_with(has)).await;
        check!(format!("{kind} copied {text:?}"), text.starts_with(has) && text.contains("Medium_Tablet"));
    }
    if let Some(b) = before {
        cx.update(|cx| cx.write_to_clipboard(b));
    }
    draw(cx);
    picture(s, cx, "23-code").await;
    if !bad.is_empty() {
        eprintln!("selftest: devices page: {bad:?}\n{:?}", fake.calls());
    }
    bad.is_empty()
}

/// Run goes to the ticked devices, one test's own devices win, and the selected one can still be
/// used alone.
async fn runs_on_chosen_devices(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    let Some(fake) = s.update(cx, |s, _| s.options.power.clone()).ok().flatten() else { return false };
    let mut bad: Vec<String> = Vec::new();
    // Which devices ran, in order, and how it ended.
    async fn ran(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> (Vec<String>, bool) {
        sleep(cx, 200).await;
        until(s, cx, |s| !s.is_running()).await;
        s.update(cx, |s, _| {
            let on = s.run.jobs.iter().map(|j| j.device.to_string()).collect();
            (on, s.run_result == Some(FlowStatus::Passed))
        })
        .unwrap_or_default()
    }
    // A file from another folder waits: its project would change under the run.
    let away = dir.join("away.yaml");
    let _ = std::fs::write(&away, "version: 1\nsteps:\n  - home\n");
    let stayed = s.update(cx, |s, cx| {
        let was = s.root.clone();
        s.root = dir.join("project");
        s.run_flow(false, cx);
        s.open_file(away, cx);
        let stayed = s.root == dir.join("project") && s.status.contains("stop it first");
        s.root = was;
        stayed
    });
    if !stayed.unwrap_or(false) {
        bad.push("another project was opened during a run".into());
    }
    let (mut on, passed) = ran(s, cx).await;
    on.sort();
    if !passed || on != ["emulator-5554", "emulator-5556"] {
        bad.push(format!("ticked, together: {on:?} passed {passed}"));
    }
    // Only what this run started is turned off after it.
    if !fake.is_on("Pixel_9a") || fake.is_on("Medium_Tablet") {
        bad.push("turn off after".into());
    }
    if !s.update(cx, |s, _| s.is_side_by_side()).unwrap_or(false) {
        bad.push("several at once are not shown side by side".into());
    }
    let _ = s.update(cx, |s, cx| {
        s.show_side_by_side(false, cx);
        s.go(studio::Page::Devices, cx);
    });
    if !press(s, cx, "one-by-one").await {
        bad.push("one by one".into());
    }
    let _ = s.update(cx, |s, cx| {
        s.go(studio::Page::Explorer, cx);
        s.run_flow(false, cx);
    });
    let (on, passed) = ran(s, cx).await;
    let steps = s.update(cx, |s, _| s.step_status.iter().all(|x| *x == Some(StepStatus::Passed))).unwrap_or(false);
    if !passed || on != ["emulator-5554", "emulator-5556"] || !steps {
        bad.push(format!("one by one: {on:?} passed {passed}, steps shown {steps}"));
    }
    // Both columns are there, also for the device that was turned off after its turn.
    let beside = s.update(cx, |s, _| s.beside_texts()).unwrap_or_default();
    if beside.is_empty() || beside.iter().any(|l| l.len() != 2 || l.iter().any(|t| !t.starts_with("✓ "))) {
        bad.push(format!("one by one, beside the code: {beside:?}"));
    }
    picture(s, cx, "24-one-by-one").await;
    let _ = s.update(cx, |s, cx| s.show_side_by_side(false, cx));
    // A test that names its device runs there, whatever is ticked.
    let own = dir.join("own-device.yaml");
    let text = "version: 1\nrun_on:\n  devices: [mock-1]\nsteps:\n  - home\n";
    let _ = std::fs::write(&own, text);
    let back = s.update(cx, |s, _| s.doc.path().to_path_buf()).unwrap_or_default();
    let _ = s.update(cx, |s, cx| {
        s.select_by_id("emulator-5554", cx);
        s.open_path(own.clone(), cx);
        s.run_flow(false, cx);
    });
    let naming = s.update(cx, |s, _| s.naming_tests()).unwrap_or_default();
    if naming != ["own-device.yaml"] {
        bad.push(format!("the tests that name devices: {naming:?}"));
    }
    let (on, passed) = ran(s, cx).await;
    if !passed || on != ["mock-1"] {
        bad.push(format!("the test names its device: {on:?} passed {passed}"));
    }
    let _ = s.update(cx, |s, cx| {
        s.select_by_id("emulator-5554", cx);
        s.run_selected(cx);
    });
    let (on, passed) = ran(s, cx).await;
    if !passed || on != ["emulator-5554"] {
        bad.push(format!("only the selected one: {on:?} passed {passed}"));
    }
    // A device that is not there is said by name, and nothing runs.
    let _ = std::fs::write(&own, text.replace("mock-1", "Nowhere"));
    let _ = s.update(cx, |s, cx| {
        s.open_path(back.clone(), cx);
        s.open_path(own, cx);
        s.run_flow(false, cx);
    });
    let _ = ran(s, cx).await;
    let said = s.update(cx, |s, _| s.status.clone()).unwrap_or_default();
    if !said.starts_with("could not run: ") || !said.contains("Nowhere") {
        bad.push(format!("a device that is not there: {said:?}"));
    }
    // What cannot work is said before Run is pressed.
    let turns = dir.join("in-turn.yaml");
    let _ = std::fs::write(&turns, "version: 1\nrun_on:\n  order: one-by-one\nsteps:\n  - home\n");
    let problem = s.update(cx, |s, cx| {
        s.open_path(turns.clone(), cx);
        // Opening a file shows the editor.
        s.go(studio::Page::Devices, cx);
        s.run_problem()
    });
    if !matches!(problem, Ok(None)) {
        bad.push(format!("a problem where there is none: {problem:?}"));
    }
    let split = press(s, cx, "split").await;
    let problem = s.update(cx, |s, _| s.run_problem()).ok().flatten();
    if !split || !problem.as_ref().is_some_and(|p| p.contains("splitting")) || !press(s, cx, "same").await {
        bad.push(format!("one by one and split: {problem:?}"));
    }
    // A file from another folder does not take the devices of this project along.
    let elsewhere = dir.join("elsewhere");
    let other = elsewhere.join("other.yaml");
    let _ = std::fs::create_dir_all(&elsewhere);
    let _ = std::fs::write(&other, "version: 1\nsteps:\n  - home\n");
    let kept = s.update(cx, |s, cx| {
        let was = (s.root.clone(), s.chosen_devices());
        s.root = dir.join("project");
        s.open_file(other, cx);
        let kept = (s.root == elsewhere, s.chosen_devices().devices);
        s.root = was.0;
        s.restore_choice(was.1);
        kept
    });
    if !matches!(&kept, Ok((true, d)) if d.is_empty()) {
        bad.push(format!("another project keeps the devices: {kept:?}"));
    }
    // As it was: nothing ticked, everything off.
    let _ = s.update(cx, |s, cx| {
        s.open_path(back, cx);
        s.go(studio::Page::Devices, cx);
    });
    until(s, cx, |s| s.devices_settled()).await;
    for name in ["together", "tick:Pixel_9a", "tick:Medium_Tablet", "off:Pixel_9a"] {
        if !press(s, cx, name).await {
            bad.push(name.into());
        }
    }
    until(s, cx, |s| s.devices_settled() && !s.is_on("Pixel_9a")).await;
    let _ = s.update(cx, |s, cx| {
        s.select_by_id("mock-1", cx);
        s.go(studio::Page::Explorer, cx);
    });
    settle(s, cx, true).await;
    if !fake.slots().is_empty() {
        bad.push("devices are left on".into());
    }
    if !bad.is_empty() {
        eprintln!("selftest: chosen devices: {bad:?}\n{:?}\n{said}", fake.calls());
    }
    bad.is_empty()
}

/// Two actions recorded into an example must both land in one copy; the example is untouched.
async fn records_into_a_copy(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    let examples = dir.join("examples");
    let example = examples.join("keep.yaml");
    let text = "version: 1\nname: keep\nsteps:\n  - home\n";
    if std::fs::create_dir_all(&examples).and_then(|()| std::fs::write(&example, text)).is_err() {
        eprintln!("selftest: could not write {}", example.display());
        return false;
    }
    let _ = s.update(cx, |s, cx| s.open_path(example.clone(), cx));
    for _ in 0..2 {
        let _ = s.update(cx, |s, cx| s.add_and_run("home", cx));
        settle(s, cx, true).await;
    }
    let now = s.update(cx, |s, _| (s.doc.path().to_path_buf(), s.doc.step_count().unwrap_or(0))).ok();
    let files = std::fs::read_dir(&examples).map_or(0, |d| d.count());
    let ok = std::fs::read_to_string(&example).is_ok_and(|t| t == text)
        && now == Some((examples.join("keep copy.yaml"), 3))
        && files == 2;
    if !ok {
        eprintln!("selftest: recording into an example did not go to one copy: {now:?}, {files} files");
    }
    ok
}

/// Every page opens while the sidebar is folded, and each shows its picture.
async fn opens_every_page(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use orbit_studio::panels::Split;
    use studio::Page;
    let _ = s.update(cx, |s, cx| s.toggle_panel(Split::Left, cx));
    let mut ok = true;
    for (page, id, name) in [
        (Page::Overview, "go-overview", "10-overview"),
        (Page::Devices, "go-devices", "11-devices"),
        (Page::Results, "go-results", "11-results"),
        (Page::Settings, "go-settings", "12-settings"),
        (Page::Explorer, "go-tests", "13-tests-folded"),
    ] {
        draw(cx);
        // The strip's rows, from the top; Settings is at the bottom.
        let clicked = cx.update(|cx| {
            let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return false };
            w.update(cx, |_, window, cx| {
                let h = window.viewport_size().height;
                let y = match id {
                    "go-overview" => px(63.),
                    "go-tests" => px(94.),
                    "go-devices" => px(125.),
                    "go-results" => px(156.),
                    // Settings, above the row that folds the side bar.
                    _ => h - px(26. + 4. + 15. + 29.),
                };
                click(window, gpui::point(px(26.), y), cx);
            })
            .is_ok()
        });
        sleep(cx, 80).await;
        picture(s, cx, name).await;
        let here = s.update(cx, |s, _| s.page() == page).unwrap_or(false);
        if !clicked || !here {
            eprintln!("selftest: {id} in the folded sidebar did not open its page");
            ok = false;
        }
    }
    let _ = s.update(cx, |s, cx| s.toggle_panel(Split::Left, cx));
    ok
}

/// Lay the main window out now: macOS draws nothing while other windows cover it.
fn draw(cx: &mut AsyncApp) {
    cx.update(|cx| {
        if let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) {
            let _ = w.update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
    });
}

fn click(window: &mut gpui::Window, at: gpui::Point<gpui::Pixels>, cx: &mut App) {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
    let button = MouseButton::Left;
    let down = MouseDownEvent { button, position: at, click_count: 1, ..Default::default() };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    let up = MouseUpEvent { button, position: at, click_count: 1, ..Default::default() };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}

/// Every choice in Settings takes effect, and nothing is written to the user's settings.
async fn settings_apply(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use orbit_studio::look::{EditorTheme, Look, Material, ThemeChoice};
    use studio::Page;
    use studio::settings::{Pick, Section};
    let before = s.update(cx, |s, _| s.look().clone()).unwrap_or_default();
    let mut ok = true;
    let _ = s.update(cx, |s, cx| s.go(Page::Settings, cx));
    for (pick, n) in [
        (Pick::Material, Material::ALL.len()),
        (Pick::Theme, ThemeChoice::ALL.len()),
        (Pick::EditorTheme, EditorTheme::ALL.len()),
    ] {
        for i in 0..n {
            let _ = s.update(cx, |s, cx| {
                s.show_section(if pick == Pick::EditorTheme { Section::Editor } else { Section::Appearance }, cx);
                s.choose(pick, i, cx);
            });
            sleep(cx, 60).await;
            let shown = s
                .update(cx, |s, _| match pick {
                    // What this desktop cannot show must stay off.
                    Pick::Material => {
                        let want = Look { material: Some(Material::ALL[i]), ..Look::default() };
                        let can = want.shown(s.support()) == Material::ALL[i];
                        (s.look().material == Some(Material::ALL[i])) == can
                    }
                    Pick::Theme => s.look().theme == ThemeChoice::ALL[i],
                    Pick::EditorTheme => s.look().editor_theme == EditorTheme::ALL[i],
                })
                .unwrap_or(false);
            if !shown {
                eprintln!("selftest: choice {i} of {pick:?} did not apply");
                ok = false;
            }
        }
    }
    picture(s, cx, "14-settings-editor").await;
    let _ = s.update(cx, |s, cx| s.show_section(Section::Keyboard, cx));
    picture(s, cx, "14b-shortcuts").await;
    let _ = s.update(cx, |s, cx| s.show_section(Section::CommandLine, cx));
    let _ = until(s, cx, |s| s.cli_checked()).await;
    picture(s, cx, "14c-command-line").await;
    let _ = s.update(cx, |s, cx| s.show_section(Section::About, cx));
    // The photo is downloaded, and the first drawing only starts reading the images.
    #[cfg(feature = "pictures")]
    {
        sleep(cx, 3000).await;
        picture(s, cx, "14e-about").await;
        sleep(cx, 1000).await;
    }
    picture(s, cx, "14e-about").await;
    // Installing changes the person's home: only in a throwaway one (ORBIT_SELFTEST_INSTALL=1).
    #[cfg(feature = "pictures")]
    if std::env::var_os("ORBIT_SELFTEST_INSTALL").is_some() {
        let _ = s.update(cx, |s, cx| s.install_cli_now(cx));
        let done = until(s, cx, |s| s.cli_checked() && !s.cli_busy()).await;
        sleep(cx, 1500).await;
        let _ = until(s, cx, |s| s.cli_checked()).await;
        picture(s, cx, "14d-command-line-installed").await;
        eprintln!("selftest: cli install done {done}: {}", s.update(cx, |s, _| s.status.clone()).unwrap_or_default());
    }
    for (theme, name) in [(1, "dark"), (2, "light")] {
        for (page, what) in [
            (Page::Settings, "settings"),
            (Page::Explorer, "tests"),
            (Page::Overview, "overview"),
            (Page::Devices, "devices"),
            (Page::Results, "results"),
        ] {
            let _ = s.update(cx, |s, cx| {
                s.set_look(Look::default(), cx);
                s.choose(Pick::Theme, theme, cx);
                s.show_section(Section::Appearance, cx);
                s.go(page, cx);
            });
            sleep(cx, 60).await;
            picture(s, cx, &format!("20-{name}-{what}")).await;
        }
    }
    let _ = s.update(cx, |s, cx| {
        s.set_look(before, cx);
        s.go(Page::Explorer, cx);
    });
    sleep(cx, 60).await;
    ok
}

/// A second click on an open list's button closes it.
async fn a_list_closes_by_its_button(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use studio::settings::{Pick, Section};
    let _ = s.update(cx, |s, cx| {
        s.go(studio::Page::Settings, cx);
        s.show_section(Section::Appearance, cx);
        s.open_list(Pick::Material, cx);
    });
    sleep(cx, 80).await;
    draw(cx);
    let button = s.update(cx, |s, _| s.list_button()).ok().flatten();
    cx.update(|cx| {
        let (Some(w), Some(at)) = (cx.windows().into_iter().min_by_key(|w| w.window_id()), button) else { return };
        let _ = w.update(cx, |_, window, cx| click(window, at, cx));
    });
    sleep(cx, 80).await;
    let closed = button.is_some() && s.update(cx, |s, _| s.list_button().is_none()).unwrap_or(false);
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    if !closed {
        eprintln!("selftest: a click on the button of an open list did not close it");
    }
    closed
}

/// What stands in the place of the picture of an unplugged device fits beside its buttons, in
/// the smallest window and in a usual one.
async fn a_lost_device_says_so_in_any_width(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let _ = s.update(cx, |s, cx| s.refresh(cx));
    // The screen being read would take the place of the message when it arrives.
    let mut held = false;
    for _ in 0..100 {
        held = s
            .update(cx, |s, cx| {
                let free = s.ready();
                if free {
                    s.hold_gone(true, cx);
                }
                free
            })
            .unwrap_or(false);
        if held {
            break;
        }
        sleep(cx, 100).await;
    }
    if !held {
        eprintln!("selftest: the screen was still being read after 10 s");
        return false;
    }
    let (mut before, mut fits) = (None, true);
    for wide in [760., 1200.] {
        let was = resize(cx, size(px(wide), px(700.))).await;
        before = before.or(was);
        // A slow Mac is still giving the window its size after half a second.
        let (mut ok, mut seen) = (false, None);
        for _ in 0..20 {
            sleep(cx, 400).await;
            draw(cx);
            draw(cx);
            seen = s.update(cx, |s, _| (s.screen_bounds(), s.control("screen-says"))).ok();
            ok = seen.is_some_and(|(room, says)| {
                says.is_some_and(|b| b.left() >= room.left() && b.right() <= room.right() && b.size.width > px(0.))
            });
            if ok {
                break;
            }
        }
        picture(s, cx, &format!("18-lost-{wide}")).await;
        if !ok {
            eprintln!("selftest: at {wide} wide the message of a lost device does not fit: {seen:?}");
        }
        fits &= ok;
    }
    let _ = s.update(cx, |s, cx| s.hold_gone(false, cx));
    if let Some(before) = before {
        let _ = resize(cx, before).await;
    }
    settle(s, cx, false).await && fits && before.is_some()
}

/// Buttons and words that must stay in reach are inside their bars.
fn nothing_cut_off(s: &WeakEntity<Studio>, cx: &mut AsyncApp, place: &str) -> bool {
    let _ = s.update(cx, |s, _| s.look_again());
    draw(cx);
    let cut = s.update(cx, |s, _| s.cut_off()).unwrap_or_default();
    for one in &cut {
        eprintln!("selftest: cut off on {place}: {one}");
    }
    cut.is_empty()
}

/// Gives the main window another size and waits until it has it (a slow Mac takes over half a
/// second; on a screen too small for it, it never does); the one before.
async fn resize(cx: &mut AsyncApp, to: gpui::Size<gpui::Pixels>) -> Option<gpui::Size<gpui::Pixels>> {
    let size_now = |cx: &mut AsyncApp, to: Option<gpui::Size<gpui::Pixels>>| {
        cx.update(|cx| {
            let w = cx.windows().into_iter().min_by_key(|w| w.window_id())?;
            w.update(cx, |_, window, _| {
                let now = window.viewport_size();
                if let Some(to) = to {
                    window.resize(to);
                }
                now
            })
            .ok()
        })
    };
    let before = size_now(cx, Some(to))?;
    for _ in 0..50 {
        sleep(cx, 100).await;
        if size_now(cx, None).is_some_and(|now| (now.width - to.width).abs() <= px(1.)) {
            break;
        }
    }
    Some(before)
}

/// Nothing of what is shown now is cut off in a small window; the window gets its size back.
async fn whole_in_a_small_window(s: &WeakEntity<Studio>, cx: &mut AsyncApp, name: &str) -> bool {
    let Some(before) = resize(cx, size(px(760.), px(480.))).await else { return false };
    sleep(cx, 400).await;
    draw(cx);
    let mut whole = nothing_cut_off(s, cx, name);
    // Three lines of the test stay in sight.
    let lines = s.update(cx, |s, _| s.code_lines_in_sight()).unwrap_or(0.);
    if lines < 3. {
        eprintln!("selftest: only {lines:.1} lines of code in sight on {name}");
        whole = false;
    }
    picture(s, cx, name).await;
    let _ = resize(cx, before).await;
    sleep(cx, 400).await;
    whole
}

/// The title bar fits in the smallest window, with room for the buttons of Windows and Linux.
async fn the_bar_fits_a_narrow_window(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let props = orbit_studio::panels::Split::Props;
    let mut whole = true;
    let inspector = |cx: &mut AsyncApp| s.update(cx, |s, _| (s.inspector_open(), s.code_gives_way())).ok();
    // A small screen made the window small from the start.
    let roomy = size(px(1360.), px(700.));
    let Some(before) = resize(cx, roomy).await else { return false };
    sleep(cx, 400).await;
    let had = s.update(cx, |s, _| s.inspector_open()).unwrap_or(false);
    if !had {
        let _ = s.update(cx, |s, cx| s.toggle_panel(props, cx));
    }
    let _ = resize(cx, size(px(760.), px(700.))).await;
    sleep(cx, 400).await;
    picture(s, cx, "16-narrow").await;
    // The Inspector gives way; opened again, the code does.
    let small = inspector(cx);
    let _ = s.update(cx, |s, cx| s.toggle_panel(props, cx));
    whole &= nothing_cut_off(s, cx, "the Inspector at 760");
    picture(s, cx, "16-narrow-inspector").await;
    let opened = inspector(cx);
    let _ = s.update(cx, |s, cx| s.toggle_panel(props, cx));
    // Folded by hand it stays so; have the window fold it once more.
    let _ = resize(cx, roomy).await;
    sleep(cx, 400).await;
    let by_hand = inspector(cx);
    let _ = s.update(cx, |s, cx| s.toggle_panel(props, cx));
    let _ = resize(cx, size(px(760.), px(700.))).await;
    sleep(cx, 400).await;
    let folded = s.update(cx, |s, _| s.sidebar_folded()).unwrap_or(false);
    for open in [false, true] {
        use studio::Page;
        if open {
            let _ = s.update(cx, |s, cx| s.toggle_panel(orbit_studio::panels::Split::Left, cx));
        }
        for (page, name) in [
            (Page::Explorer, "tests"),
            (Page::Devices, "devices"),
            (Page::Results, "results"),
            (Page::Overview, "overview"),
            (Page::Settings, "settings"),
        ] {
            let _ = s.update(cx, |s, cx| s.go(page, cx));
            sleep(cx, 80).await;
            // Twice: the first frame measures, the second is laid out with it.
            draw(cx);
            whole &= nothing_cut_off(s, cx, &format!("{name} at 760, sidebar open: {open}"));
            picture(s, cx, &format!("17-narrow-{name}{}", if open { "-open" } else { "" })).await;
        }
    }
    // As it was: folded by the window, so that it comes back with the room.
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    let width = cx.update(|cx| {
        let w = cx.windows().into_iter().min_by_key(|w| w.window_id())?;
        w.update(cx, |_, window, _| window.viewport_size().width).ok()
    });
    draw(cx);
    let end = s.update(cx, |s, _| s.bar_end()).unwrap_or_default();
    let _ = resize(cx, roomy).await;
    sleep(cx, 400).await;
    // Three buttons and their gaps take 50 px more than the traffic lights.
    let room = px(if cfg!(target_os = "macos") { 12. + 50. } else { 12. + 116. });
    let back = s.update(cx, |s, _| !s.sidebar_folded()).unwrap_or(false);
    let wide = inspector(cx);
    let told = [small, opened, by_hand, wide];
    let gives_way = told == [(false, false), (true, true), (false, false), (true, false)].map(Some);
    if !gives_way {
        eprintln!("selftest: the Inspector (open, instead of the code) narrow, opened, by hand, wide: {told:?}");
    }
    if !folded || !back {
        eprintln!("selftest: sidebar folded in a narrow window: {folded}, back after it: {back}");
    }
    for wide in [960., 1200., 1440.] {
        let _ = resize(cx, size(px(wide), px(700.))).await;
        sleep(cx, 400).await;
        draw(cx);
        whole &= nothing_cut_off(s, cx, &format!("the tests page with the Inspector at {wide}"));
        picture(s, cx, &format!("16-inspector-{wide}")).await;
    }
    let _ = resize(cx, before).await;
    sleep(cx, 400).await;
    if !had {
        let _ = s.update(cx, |s, cx| s.toggle_panel(props, cx));
    }
    let ok =
        whole && gives_way && folded && back && width.is_some_and(|w| w < px(800.) && end > px(0.) && end + room <= w);
    if !ok {
        eprintln!("selftest: the title bar ends at {end:?} in a window {width:?} wide");
    }
    ok
}

/// After the editor's font grew, a click still puts the cursor on the character under it.
async fn clicks_land_after_a_font_change(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    use orbit_studio::look::Look;
    let before = s.update(cx, |s, _| s.look().clone()).unwrap_or_default();
    let _ = s.update(cx, |s, cx| {
        s.set_look(Look { editor_font: 18, ..before.clone() }, cx);
    });
    sleep(cx, 150).await;
    draw(cx);
    let origin = s.update(cx, |s, _| s.text_origin()).ok();
    cx.update(|cx| {
        let (Some(w), Some(origin)) = (cx.windows().into_iter().min_by_key(|w| w.window_id()), origin) else { return };
        let _ = w.update(cx, |_, window, cx| {
            let ts = window.text_system();
            let id = ts.resolve_font(&gpui::font(theme::mono()));
            let w = ts.advance(id, px(18.), 'm').map_or(0., |s| f32::from(s.width));
            // Line 5, column 4 (from 1 and 0): lines are 28 px high at 18 px.
            click(window, origin + gpui::point(px(4. * w + 1.), px(4. * 28. + 14.)), cx);
        });
    });
    sleep(cx, 60).await;
    picture(s, cx, "15-large-font").await;
    let at = s.update(cx, |s, _| s.cursor()).unwrap_or_default();
    let _ = s.update(cx, |s, cx| s.set_look(before, cx));
    sleep(cx, 60).await;
    if at != (4, 4) {
        eprintln!("selftest: a click at line 5, column 4 went to {at:?} after the font grew");
    }
    at == (4, 4)
}

/// Runs are kept while the switch is on. When it is off, only the last one is there.
async fn saves_runs(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    let project = dir.join("saved-project");
    let flow = project.join("sign-in.yaml");
    let text = "version: 1\nname: Sign in\napp: com.example.login\nenv:\n  PASSWORD: hunter-two\nsteps:\n  - launch\n  - tap: { id: password }\n  - type: ${PASSWORD}\n";
    if std::fs::create_dir_all(&project).and_then(|()| std::fs::write(&flow, text)).is_err() {
        return false;
    }
    let runs = orbit_studio::runs::folder(&project);
    let back = s.update(cx, |s, cx| {
        let back = (s.root.clone(), s.doc.path().to_path_buf());
        s.root = project.clone();
        s.open_file(flow, cx);
        s.film_every_run(true);
        back
    });
    let Ok(back) = back else { return false };
    let mut seen = Vec::new();
    let mut bad: Vec<String> = Vec::new();
    for keep in [true, false, false] {
        let _ = s.update(cx, |s, cx| {
            s.set_save_logs(keep, cx);
            s.run_selected(cx);
        });
        sleep(cx, 200).await;
        settle(s, cx, false).await;
        let passed = s.update(cx, |s, _| s.run_result == Some(FlowStatus::Passed)).unwrap_or(false);
        let kept: Vec<bool> = orbit_runlog::list(&runs).iter().map(|r| r.run.keep).collect();
        let films = project.join("recordings").read_dir().map_or(0, Iterator::count);
        seen.push((passed, kept, films));
    }
    let expected = [(true, vec![true], 0), (true, vec![false, true], 1), (true, vec![false, true], 2)];
    if seen != expected {
        bad.push(format!("(passed, kept, videos in recordings): {seen:?}"));
    }
    let list = orbit_runlog::list(&runs);
    let Some(first) = list.last() else {
        eprintln!("selftest: saved runs: none in {}", runs.display());
        return false;
    };
    match orbit_runlog::open(&first.dir) {
        Ok(log) => {
            use orbit_core::RunEvent as E;
            let whole =
                first.run.title == "Sign in" && first.run.state == orbit_runlog::State::Done && !log.interrupted;
            let pictures = log.events.iter().filter_map(|e| match &e.event {
                E::Screen { picture: Some(p), .. } => Some(first.dir.join(p).exists()),
                _ => None,
            });
            let pictures: Vec<bool> = pictures.collect();
            let film = log.events.iter().any(
                |e| matches!(&e.event, E::Artifact { kind, path, .. } if kind == "video" && first.dir.join(path).exists()),
            );
            if !whole || pictures.len() < 3 || pictures.contains(&false) || !film {
                bad.push(format!("the saved run: whole {whole}, pictures {pictures:?}, video {film}"));
            }
        }
        Err(e) => bad.push(e.to_string()),
    }
    for file in ["run.json", "events.jsonl", "report.json", "junit.xml", "report.html"] {
        match std::fs::read_to_string(first.dir.join(file)) {
            Ok(t) if t.contains("hunter-two") => bad.push(format!("the password is in {file}")),
            Ok(_) => {}
            Err(e) => bad.push(format!("{file}: {e}")),
        }
    }
    if !uses_the_results_page(s, cx, dir).await {
        bad.push("the Analytics page".into());
    }
    #[cfg(feature = "pictures")]
    {
        let _ = s.update(cx, |s, cx| {
            s.go(studio::Page::Settings, cx);
            s.show_section(studio::settings::Section::Runs, cx);
        });
        picture(s, cx, "20-settings-runs").await;
        let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    }
    let _ = s.update(cx, |s, cx| {
        s.film_every_run(false);
        s.set_save_logs(true, cx);
        s.open_path(back.1, cx);
        s.root = back.0;
    });
    if !bad.is_empty() {
        let said = s.update(cx, |s, _| s.status.clone()).unwrap_or_default();
        eprintln!("selftest: saved runs: {bad:?}\n{said}");
    }
    bad.is_empty()
}

/// The mouse goes down at `from`, moves to `to` and is let go there.
fn drag(cx: &mut AsyncApp, from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>) {
    use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    cx.update(|cx| {
        let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return };
        let _ = w.update(cx, |_, window, cx| {
            let left = MouseButton::Left;
            let down = MouseDownEvent { button: left, position: from, click_count: 1, ..Default::default() };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            let moved = MouseMoveEvent { position: to, pressed_button: Some(left), ..Default::default() };
            window.dispatch_event(PlatformInput::MouseMove(moved), cx);
            let up = MouseUpEvent { button: left, position: to, click_count: 1, ..Default::default() };
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        });
    });
}

/// The two saved runs on the Analytics page: every tab, the target, the timeline, the elements,
/// keep, export, delete with Undo, and reading it all again from the disk.
async fn uses_the_results_page(s: &WeakEntity<Studio>, cx: &mut AsyncApp, dir: &std::path::Path) -> bool {
    use orbit_studio::results::Tab;
    let mut bad: Vec<String> = Vec::new();
    let mut check = |ok: bool, what: &str| {
        if !ok {
            bad.push(what.to_string());
        }
    };
    let runs = |s: &Studio| s.shelf().runs().map(|r| r.dir.clone()).collect::<Vec<_>>();
    let _ = s.update(cx, |s, cx| {
        s.go(studio::Page::Results, cx);
        s.look_at_runs(cx);
    });
    // The list may still hold the run that the last one replaced: wait for what is on the disk.
    let on_disk: Vec<PathBuf> = orbit_runlog::list(&orbit_studio::runs::folder(&dir.join("saved-project")))
        .into_iter()
        .map(|r| r.dir)
        .collect();
    check(on_disk.len() == 2 && until(s, cx, |s| runs(s) == on_disk).await, "two runs in the list");
    // A run that was open before stays on the page until the new one was read.
    let newest = |s: &Studio| s.open_run().is_some_and(|o| s.shelf().runs().next().is_some_and(|r| r.dir == o.dir));
    check(until(s, cx, newest).await, "the newest run is shown");
    let all = s.update(cx, |s, _| runs(s)).unwrap_or_default();
    for tab in [Tab::Steps, Tab::Readings, Tab::Logs, Tab::Network, Tab::Timeline] {
        let went = press(s, cx, &format!("tab-{}", tab.label())).await;
        let here = s.update(cx, |s, _| s.open_run().is_some_and(|o| o.tab() == tab)).unwrap_or(false);
        check(went && here, tab.label());
        picture(s, cx, &format!("21-results-{}", tab.label().to_lowercase())).await;
    }
    // The app's own log beside Orbit's lines, and its calls.
    let _ = press(s, cx, "tab-Logs").await;
    let whose = |s: &Studio| {
        let lines = s.open_run().map_or(&[][..], |o| &o.log_lines[..]);
        (lines.iter().filter(|l| l.app).count(), lines.iter().filter(|l| !l.app).count())
    };
    check(until(s, cx, |s| whose(s).0 > 0 && whose(s).1 > 0).await, "the app's lines are in the Logs tab");
    let (app, orbit) = s.update(cx, |s, _| whose(s)).unwrap_or_default();
    for (show, want) in [("App", (app, 0)), ("Orbit", (0, orbit)), ("All", (app, orbit))] {
        let went = press(s, cx, &format!("show-{show}")).await;
        let got = s.update(cx, |s, _| whose(s)).unwrap_or_default();
        check(went && got == want, &format!("the lines of {show}: {got:?}, not {want:?}"));
    }
    let _ = press(s, cx, "only-problems").await;
    let (a, b) = s.update(cx, |s, _| whose(s)).unwrap_or_default();
    check(a + b < app + orbit, "only problems");
    let _ = press(s, cx, "only-problems").await;
    let _ = press(s, cx, "tab-Network").await;
    draw(cx);
    for name in ["net-call-1", "net-server-0"] {
        check(s.update(cx, |s, _| s.control(name).is_some()).unwrap_or(false), name);
    }
    let _ = press(s, cx, "tab-Timeline").await;
    let went = press(s, cx, "run-call-0").await;
    let fits = |s: &Studio| s.open_run().is_some_and(|o| o.job().is_some_and(|j| o.at_ms() == j.calls[0].at_ms));
    check(went && s.update(cx, |s, _| fits(s)).unwrap_or(false), "a click on an API call moves the time");
    check(s.update(cx, |s, _| s.control("run-crash").is_none()).unwrap_or(false), "no crash where there was none");
    let went = press(s, cx, "fps-30").await;
    check(
        went && s.update(cx, |s, _| s.open_run().and_then(|o| o.target()).is_none()).unwrap_or(false),
        "no target without frame times",
    );
    // Through the timeline with the mouse.
    let _ = press(s, cx, "tab-Timeline").await;
    draw(cx);
    let moment = |s: &Studio| s.open_run().and_then(|o| Some((o.at_ms(), o.job()?.end_ms())));
    match s.update(cx, |s, _| s.control("lanes")).ok().flatten() {
        Some(b) => {
            let y = b.origin.y + px(8.);
            let at = |part: f32| gpui::point(b.origin.x + b.size.width * part, y);
            drag(cx, at(0.1), at(0.5));
            let (now, end) = s.update(cx, |s, _| moment(s)).ok().flatten().unwrap_or_default();
            check(end > 0 && now.abs_diff(end / 2) <= end / 50 + 1, &format!("dragged to {now} of {end}"));
            draw(cx);
            // Let go: the mouse alone changes nothing.
            drag(cx, gpui::point(px(5.), px(5.)), at(0.9));
            check(s.update(cx, |s, _| moment(s)).ok().flatten() == Some((now, end)), "the mouse let go");
        }
        None => check(false, "the timeline is drawn"),
    }
    let _ = press(s, cx, "run-step-1").await;
    let on = |s: &Studio| s.open_run().and_then(|o| o.step().map(|s| s.path.clone()));
    let step = s.update(cx, |s, _| on(s)).ok().flatten();
    check(step.as_deref() == Some("2"), &format!("a click on step 2 showed {step:?}"));
    let shot = |s: &Studio| s.open_run().and_then(|o| o.shot());
    let before = s.update(cx, |s, _| shot(s)).ok().flatten();
    let _ = press(s, cx, "shot-back").await;
    let after = s.update(cx, |s, _| shot(s)).ok().flatten();
    check(before.is_some_and(|b| after == b.checked_sub(1)), &format!("a picture back: {before:?}, {after:?}"));
    let _ = press(s, cx, "shot-next").await;
    let _ = press(s, cx, "run-inspect").await;
    // They are read when the page is drawn, and a covered window is not drawn by itself.
    draw(cx);
    check(until(s, cx, |s| s.run_elements_shown() > 0).await, "the elements of the picture");
    let _ = press(s, cx, "run-screen").await;
    check(s.update(cx, |s, _| s.run_element().is_some()).unwrap_or(false), "a click on the picture finds an element");
    picture(s, cx, "21-results-elements").await;
    let _ = press(s, cx, "run-inspect").await;
    // The newest run was made with the switch off.
    let kept = |dir: &std::path::Path| orbit_runlog::open(dir).is_ok_and(|l| l.run.keep);
    let _ = press(s, cx, "run-keep").await;
    check(all.first().is_some_and(|d| kept(d)), "Keep");
    // One file with both runs; and a place that cannot be written says so.
    let zip = dir.join("both.zip");
    for (to, fine) in [(zip.clone(), true), (dir.join("no-such-folder").join("x.zip"), false)] {
        let _ = s.update(cx, |s, cx| s.export_runs(all.clone(), to.clone(), false, cx));
        let done = until(s, cx, |s| !s.exporting()).await;
        let said = s.update(cx, |s, _| s.status.clone()).unwrap_or_default();
        check(done && to.exists() == fine && said.starts_with("exported") == fine, &format!("export: {said}"));
    }
    // That file opens again: both runs are there already, so nothing is added.
    let _ = s.update(cx, |s, cx| s.import_runs(zip.clone(), cx));
    let done = until(s, cx, |s| !s.exporting()).await;
    let _ = until(s, cx, |s| s.open_run().is_some()).await;
    check(done && s.update(cx, |s, _| runs(s) == all).unwrap_or(false), "an export opens again");
    // Play it, hold it, and by hand it stops.
    let _ = press(s, cx, "tab-Timeline").await;
    let _ = s.update(cx, |s, cx| s.on_open(cx, |o| o.go_to(0)));
    let _ = press(s, cx, "run-play").await;
    let playing = |s: &Studio| s.open_run().is_some_and(|o| o.playing());
    let at = |s: &Studio| s.open_run().map_or(0, |o| o.at_ms());
    // The run is short: it is held at once, and the picture is taken after that.
    check(until(s, cx, |s| at(s) >= 40).await && s.update(cx, |s, _| playing(s)).unwrap_or(false), "it plays");
    let _ = press(s, cx, "run-play").await;
    let held = s.update(cx, |s, _| at(s)).unwrap_or_default();
    sleep(cx, 200).await;
    check(s.update(cx, |s, _| !playing(s) && at(s) == held).unwrap_or(false), "it is held");
    picture(s, cx, "21-results-playing").await;
    let _ = press(s, cx, "shot-play").await;
    check(until(s, cx, |s| !playing(s) && moment(s).is_some_and(|(at, end)| at == end)).await, "it stops at the end");
    // From the overview to the report.
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Overview, cx));
    draw(cx);
    picture(s, cx, "21-results-overview").await;
    let went = press(s, cx, "recent-run-0").await;
    check(
        went && s.update(cx, |s, _| s.page() == studio::Page::Results).unwrap_or(false),
        "a recent run opens its report",
    );
    // The older one goes and comes back; then for good.
    for undo in [true, false] {
        let _ = press(s, cx, "run-tick-1").await;
        let _ = press(s, cx, "runs-delete").await;
        let left = s.update(cx, |s, _| runs(s)).unwrap_or_default();
        check(left == all[..1.min(all.len())], "the deleted run left the list");
        check(all.iter().all(|d| d.exists()), "nothing is moved before the time for Undo is over");
        picture(s, cx, "21-results-undo").await;
        if undo {
            let _ = press(s, cx, "runs-undo").await;
            check(s.update(cx, |s, _| runs(s) == all).unwrap_or(false), "Undo");
        }
    }
    sleep(cx, 10_500).await;
    check(all.iter().map(|d| d.exists()).eq([true, false]), "the run is gone after the time for Undo");
    // As after a new start of the app.
    let _ = s.update(cx, |s, cx| {
        s.forget_results();
        s.look_at_runs(cx);
    });
    let again = until(s, cx, |s| s.shelf().runs().count() == 1 && s.open_run().is_some()).await;
    check(again, "the kept run is there after a new start");
    // The same run, had the app crashed.
    if let Some(one) = all.first() {
        let of = |s: &Studio| s.open_run().and_then(|o| o.log.run.jobs.first().map(|j| (j.job, j.device.to_string())));
        let (job, device) = s.update(cx, |s, _| of(s)).ok().flatten().unwrap_or_default();
        let events = one.join("events.jsonl");
        let line = format!(
            r#"{{"at_ms":700,"event":{{"event":"app_ended","job":{job},"device":"{device}","at_ms":200,"crash":true,"how":"The app crashed: StateError"}}}}"#
        );
        let before = std::fs::read_to_string(&events).unwrap_or_default();
        let _ = std::fs::write(&events, format!("{before}{line}\n"));
        let _ = s.update(cx, |s, cx| s.look_at_runs(cx));
        let told = |s: &Studio| s.open_run().is_some_and(|o| o.findings.iter().any(|f| f.text.contains("crashed")));
        check(until(s, cx, told).await, "a crash is what to look at");
        let _ = press(s, cx, "tab-Timeline").await;
        draw(cx);
        check(s.update(cx, |s, _| s.control("run-crash").is_some()).unwrap_or(false), "a crash is on the timeline");
        picture(s, cx, "21-results-crash").await;
        let _ = std::fs::write(&events, before);
    }
    // The same run, as while it goes on.
    if let Some(one) = all.first() {
        let file = one.join("run.json");
        let before = std::fs::read_to_string(&file).unwrap_or_default();
        let lock = std::fs::File::create(one.join(orbit_runlog::LOCK));
        let locked = lock.as_ref().is_ok_and(|l| l.try_lock().is_ok());
        let _ = std::fs::write(&file, as_running(&before));
        let _ = s.update(cx, |s, cx| s.look_at_runs(cx));
        let on = until(s, cx, |s| s.open_run().is_some_and(|o| o.goes_on())).await;
        check(locked && on, "a run that goes on is told as running");
        picture(s, cx, "21-results-running").await;
        // It ends, and the page sees that by itself.
        let _ = std::fs::write(&file, before);
        drop(lock);
        let _ = std::fs::remove_file(one.join(orbit_runlog::LOCK));
        check(until(s, cx, |s| s.open_run().is_some_and(|o| !o.goes_on())).await, "the end is seen without a click");
    }
    // Someone removes the folder while it is shown.
    if let Some(one) = all.first() {
        let _ = std::fs::rename(one, dir.join("taken"));
        let _ = s.update(cx, |s, cx| s.look_at_runs(cx));
        check(until(s, cx, |s| s.shelf().runs().count() == 0 && s.open_run().is_none()).await, "a run that is gone");
        picture(s, cx, "21-results-none").await;
        let _ = std::fs::rename(dir.join("taken"), one);
    }
    let _ = s.update(cx, |s, cx| {
        s.forget_results();
        s.go(studio::Page::Explorer, cx);
    });
    if !bad.is_empty() {
        eprintln!("selftest: the Analytics page: {bad:?}");
    }
    bad.is_empty()
}

/// This `run.json`, had the run not ended yet.
fn as_running(run: &str) -> String {
    let Ok(mut run) = serde_json::from_str::<serde_json::Value>(run) else { return run.to_string() };
    run["state"] = "running".into();
    if let Some(jobs) = run["jobs"].as_array_mut() {
        jobs.iter_mut().for_each(|j| j["result"] = serde_json::Value::Null);
    }
    run.to_string()
}

/// Pictures of the saved runs of a real project, in three window sizes.
#[cfg(feature = "pictures")]
async fn pictures_of_runs(s: &WeakEntity<Studio>, cx: &mut AsyncApp, project: PathBuf) -> i32 {
    let _ = s.update(cx, |s, cx| {
        s.root = project;
        s.go(studio::Page::Results, cx);
        s.look_at_runs(cx);
    });
    if !until(s, cx, |s| s.open_run().is_some()).await {
        eprintln!("no saved runs there");
        return 1;
    }
    let runs = s.update(cx, |s, _| s.shelf().runs().map(|r| r.dir.clone()).collect::<Vec<_>>()).unwrap_or_default();
    for (i, dir) in runs.into_iter().enumerate() {
        let _ = s.update(cx, |s, cx| s.open_results(dir.clone(), cx));
        let _ = until(s, cx, |s| s.open_run().is_some_and(|o| o.dir == dir)).await;
        let tabs = s.update(cx, |s, _| s.open_run().map(|o| o.tabs())).ok().flatten().unwrap_or_default();
        // The simulated phone draws no frames, so only a real run can show that a target counts anew.
        let frames = |s: &Studio| s.open_run().and_then(|o| o.job()?.slow_frames().ok());
        if let Some(own) = s.update(cx, |s, _| frames(s)).ok().flatten() {
            let went = press(s, cx, "fps-30").await;
            let at_30 = s.update(cx, |s, _| (s.open_run().and_then(|o| o.target()), frames(s))).ok();
            println!("run {i}: slow frames {own}; at 30 FPS {at_30:?}");
            if !went || at_30.is_none_or(|(t, _)| t != Some(30)) {
                eprintln!("run {i}: 30 FPS could not be chosen");
                return 1;
            }
            let _ = press(s, cx, "fps-60").await;
        }
        for wide in [1440., 1000., 700.] {
            cx.update(|cx| {
                if let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) {
                    let _ = w.update(cx, |_, window, _| window.resize(size(px(wide), px(900.))));
                }
            });
            sleep(cx, 500).await;
            for tab in &tabs {
                let _ = s.update(cx, |s, cx| s.show_run_tab(*tab, cx));
                draw(cx);
                sleep(cx, 300).await;
                picture(s, cx, &format!("run{i}-{wide}-{}", tab.label().to_lowercase())).await;
            }
        }
    }
    0
}

async fn run_selftest(s: WeakEntity<Studio>, cx: &mut AsyncApp) -> i32 {
    let dir = std::env::temp_dir().join(format!("orbit-desktop-selftest-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("recorded.yaml");
    let mut log = Vec::new();
    // Its runs are saved there, not where Orbit was started.
    let _ = s.update(cx, |s, _| s.root = dir.clone());
    if !settle(&s, cx, true).await {
        eprintln!("selftest: the device screen was never read");
        return 1;
    }
    // Record exactly what a person would click. The first click into an empty flow must
    // become `launch` (and restart the app) rather than a step aimed at an arbitrary screen.
    let first = s.update(cx, |s, _| s.find("username")).ok().flatten();
    let Some(first) = first else {
        eprintln!("selftest: the login screen is not showing");
        return 1;
    };
    let _ = s.update(cx, |s, cx| s.record_gesture(Gesture::Tap(first), cx));
    settle(&s, cx, true).await;
    let began = s.update(cx, |s, _| (s.doc.step_count().unwrap_or(0), s.doc.step_text(0).unwrap_or_default())).ok();
    if began != Some((1, "launch".to_string())) {
        eprintln!("selftest: the first recorded action did not become `launch`: {began:?}");
        return 1;
    }
    let _ = s.update(cx, |s, _| s.set_untitled_path(path.clone()));
    if !s.update(cx, |s, _| s.has_tab(&path)).unwrap_or(false) {
        eprintln!("selftest: the saved recording has no tab");
        return 1;
    }
    // Everything at once, without waiting for the phone: no click may be lost and no letter may
    // arrive before the click on its field.
    for (what, id, text) in
        [("tap username", "username", "demo"), ("tap password", "password", "secret"), ("tap sign in", "login", "")]
    {
        let p = s.update(cx, |s, _| s.find(id)).ok().flatten();
        let Some(p) = p else {
            eprintln!("selftest: element {id} is not on screen");
            return 1;
        };
        let _ = s.update(cx, |s, cx| s.record_gesture(Gesture::Tap(p), cx));
        log.push(what.to_string());
        for ch in text.chars() {
            let _ = s.update(cx, |s, cx| s.live_input(&ch.to_string(), Some(ch.to_string()), cx));
        }
        if !text.is_empty() {
            log.push(format!("type {text}"));
        }
    }
    settle(&s, cx, true).await;
    let recorded = s
        .update(cx, |s, _| (0..s.doc.step_count().unwrap_or(0)).filter_map(|i| s.doc.step_text(i).ok()).collect())
        .unwrap_or_else(|_| Vec::<String>::new());
    let kinds: Vec<&str> = recorded.iter().map(|t| t.split(':').next().unwrap_or_default()).collect();
    if kinds != ["launch", "tap", "type", "tap", "type", "tap"] || recorded.iter().any(|t| t.contains("secret")) {
        eprintln!("selftest: fast clicks and typing were not recorded in order: {recorded:?}");
        return 1;
    }
    let _ = s.update(cx, |s, cx| s.add_and_run("assert: { visible: Home, timeout: 5s }", cx));
    settle(&s, cx, true).await;
    picture(&s, cx, "1-recorded").await;
    // Edit the file in the editor with keys: a comment line, then a word that is undone.
    let cmd = gpui::Modifiers { platform: true, ..Default::default() };
    let none = gpui::Modifiers::default();
    let _ = s.update(cx, |s, cx| {
        s.editor_key("down", None, cmd, cx);
        for ch in "# typed in the editor".chars() {
            let t = ch.to_string();
            s.editor_key(if ch == ' ' { "space" } else { &t }, Some(&t), none, cx);
        }
        s.editor_key("enter", None, none, cx);
        s.editor_key("z", Some("z"), none, cx);
        s.editor_key("z", Some("z"), none, cx);
        s.editor_key("z", None, cmd, cx);
    });
    sleep(cx, 1200).await; // autosave after a pause in typing
    let on_disk = s.update(cx, |s, _| std::fs::read_to_string(s.doc.path()).unwrap_or_default()).unwrap_or_default();
    let typed_ok = on_disk.contains("# typed in the editor") && !on_disk.contains("zz");
    if !typed_ok {
        eprintln!("selftest: editor typing or undo did not reach the file:\n{on_disk}");
    }
    let _ = s.update(cx, |s, cx| s.save(cx));
    // Run the saved file the way `orbit run` would.
    let _ = s.update(cx, |s, cx| s.run_flow(false, cx));
    sleep(cx, 200).await;
    settle(&s, cx, false).await;
    let result = s.update(cx, |s, _| {
        let saved = std::fs::read_to_string(s.doc.path()).unwrap_or_default();
        (saved, s.step_status.clone(), s.run_result, s.metrics.clone())
    });
    let Ok((saved, steps, run, m)) = result else { return 1 };
    let cli_check = orbit_flow::parse_flow(&saved, &path);
    let valid = cli_check.diagnostics.iter().all(|d| !d.is_error());
    let all_passed = steps.iter().all(|s| *s == Some(StepStatus::Passed));
    // The password field's text must be recorded as a variable, never as text.
    let secret_kept_out = saved.contains("${PASSWORD}") && !saved.contains("secret") && saved.contains("type: demo");
    if !secret_kept_out {
        eprintln!("selftest: live typing was not recorded as expected (`type: demo`, `${{PASSWORD}}`)");
    }
    let only = s.update(cx, |s, _| s.only()).unwrap_or_default();
    let wanted = |name: &str| only.is_empty() || only.iter().any(|n| n == name);
    let mut more = Vec::new();
    macro_rules! check {
        ($name:literal, $of:expr) => {
            if wanted($name) {
                more.push(($name, $of.await));
            }
        };
    }
    check!("second_run", runs_again(&s, cx));
    check!("shortcuts", shortcuts_need_no_click(&s, cx));
    check!("copy_line", copies_a_line(&s, cx));
    check!("suggestions", suggests_while_typing(&s, cx));
    check!("folding", folds_panels(&s, cx));
    check!("interact", interacts(&s, cx));
    check!("pages", opens_every_page(&s, cx));
    check!("settings", settings_apply(&s, cx));
    check!("editor_font", clicks_land_after_a_font_change(&s, cx));
    check!("list_button", a_list_closes_by_its_button(&s, cx));
    check!("device_id", copies_a_device_id(&s, cx));
    check!("inspector", inspects_the_tree(&s, cx));
    check!("device_actions", uses_device_actions(&s, cx));
    check!("performance", shows_performance(&s, cx));
    check!("narrow", the_bar_fits_a_narrow_window(&s, cx));
    check!("lost_device", a_lost_device_says_so_in_any_width(&s, cx));
    check!("own_window", moves_to_its_own_window(&s, cx));
    check!("devices_page", uses_the_devices_page(&s, cx));
    check!("chosen_devices", runs_on_chosen_devices(&s, cx, &dir));
    check!("saved_runs", saves_runs(&s, cx, &dir));
    let setup_ok = sets_up_a_device(&s, cx).await; // the checks after it use its device
    check!("side_by_side", runs_side_by_side(&s, cx, &dir));
    check!("beside", times_beside_the_code(&s, cx, &dir));
    // A misspelt name must not pass as a check that went well.
    if let Some(unknown) = only.iter().find(|n| more.iter().all(|(name, _)| name != n)) {
        eprintln!("selftest: there is no check named {unknown}; its JSON line names them all");
        return 1;
    }
    let more_ok = more.iter().all(|(_, ok)| *ok);
    let more_json: String = more.iter().map(|(name, ok)| format!("\"{name}\":{ok},")).collect();
    let example_kept = records_into_a_copy(&s, cx, &dir).await;
    let avg = if m.renders > 0 { m.render_total.as_secs_f64() * 1000.0 / m.renders as f64 } else { 0.0 };
    let frame_avg = if m.frames > 0 { m.frame_total.as_secs_f64() * 1000.0 / m.frames as f64 } else { 0.0 };
    println!("{saved}");
    println!(
        "{{\"run\":\"{}\",\"steps\":{},\"steps_passed\":{},\"valid_yaml\":{},\"editor_typing\":{typed_ok},\"example_kept\":{example_kept},\"setup\":{setup_ok},{more_json}\"renders\":{},\"render_avg_ms\":{:.3},\"render_max_ms\":{:.3},\"frame_avg_ms\":{frame_avg:.3},\"frame_max_ms\":{:.3},\"handler_max_ms\":{:.3},\"handler_max\":\"{}\"}}",
        run.map_or("none", |r| r.label()),
        steps.len(),
        all_passed,
        valid,
        m.renders,
        avg,
        m.render_max.as_secs_f64() * 1000.0,
        m.frame_max.as_secs_f64() * 1000.0,
        m.handler_max.as_secs_f64() * 1000.0,
        m.handler_max_name
    );
    let _ = std::fs::remove_dir_all(&dir);
    if run == Some(FlowStatus::Passed)
        && all_passed
        && valid
        && secret_kept_out
        && typed_ok
        && example_kept
        && setup_ok
        && more_ok
    {
        0
    } else {
        1
    }
}

/// What the device self-test opens: the system Settings app and one of its rows.
#[derive(Clone, Copy)]
struct DeviceTest {
    platform: &'static str,
    app: &'static str,
    row: &'static str,
}

impl DeviceTest {
    const ANDROID: Self = Self { platform: "Android", app: "com.android.settings", row: "Network & internet" };
    const IOS: Self = Self { platform: "iOS", app: "com.apple.Preferences", row: "General" };
}

/// Starts a simulator that is off from the Devices page, uses it, and turns it off: it must stay
/// off although it is the selected device.
async fn run_power_selftest(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> i32 {
    async fn wait(s: &WeakEntity<Studio>, cx: &mut AsyncApp, secs: u64, check: impl Fn(&Studio) -> bool) -> bool {
        let end = std::time::Instant::now() + Duration::from_secs(secs);
        while std::time::Instant::now() < end {
            if s.update(cx, |s, _| check(s)).unwrap_or(false) {
                return true;
            }
            sleep(cx, 200).await;
        }
        false
    }
    let id = s.update(cx, |s, _| s.options.sources.only[0].clone()).unwrap_or_default();
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Devices, cx));
    if !wait(s, cx, 60, |s| s.devices_settled()).await || s.update(cx, |s, _| s.is_on(&id)).unwrap_or(true) {
        eprintln!("selftest: {id} must be a simulator that is off");
        return 1;
    }
    let began = std::time::Instant::now();
    let pressed = press(s, cx, &format!("start-hidden:{id}")).await;
    let started = pressed && wait(s, cx, 200, |s| s.devices_settled() && s.is_on(&id)).await;
    let start = began.elapsed().as_secs_f64();
    let used =
        started && press(s, cx, &format!("use:{id}")).await && wait(s, cx, 90, |s| !s.tree_nodes().is_empty()).await;
    let off = started && press(s, cx, &format!("off:{id}")).await;
    let off = off && wait(s, cx, 60, |s| s.devices_settled() && !s.is_on(&id)).await;
    // Whatever still wanted the device has had time to ask for it.
    sleep(cx, 15_000).await;
    let _ = s.update(cx, |s, cx| {
        s.rescan(cx);
        s.look_at_devices(cx);
    });
    sleep(cx, 5_000).await;
    let stays_off = off && !s.update(cx, |s, _| s.is_on(&id)).unwrap_or(true);
    let status = s.update(cx, |s, _| s.status.clone()).unwrap_or_default();
    println!(
        "{{\"started\":{started},\"start_s\":{start:.1},\"used\":{used},\"off\":{off},\"stays_off\":{stays_off},\"status\":{status:?}}}"
    );
    i32::from(!(started && used && off && stays_off))
}

/// The same, on a real device, using only the system Settings app (read-only: it opens a page
/// and goes back). Prints the recorded YAML and timings.
/// Scroll the page by hand, up and down, and count the pictures shown in each second.
async fn scrolls_live(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> Vec<usize> {
    // The flow closed the app.
    let _ = s.update(cx, |s, cx| s.run_step(0, cx));
    settle(s, cx, true).await;
    let _ = s.update(cx, |s, cx| s.set_mode(studio::Mode::Interact, cx));
    sleep(cx, 500).await;
    let mut shown = Vec::new();
    for direction in [-1f32, 1., -1., 1.] {
        for _ in 0..60 {
            let _ = s.update(cx, |s, cx| s.scroll_live((0.5, 0.5), 0., direction * 0.012, cx));
            sleep(cx, 15).await;
        }
        shown.push(s.update(cx, |s, _| s.fps()).unwrap_or_default());
        sleep(cx, 800).await;
    }
    shown
}

/// How long the device self-test waits for one step: a Mac of a build service needs up to three
/// minutes for the first launch on a new simulator.
const SLOW_SECS: u32 = 240;

async fn run_device_selftest(s: WeakEntity<Studio>, cx: &mut AsyncApp, test: DeviceTest) -> i32 {
    let started = std::time::Instant::now();
    let dir = std::env::temp_dir().join(format!("orbit-desktop-{}-{}", test.platform, std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("settings.yaml");
    if !settle_within(&s, cx, false, SLOW_SECS).await {
        eprintln!("selftest: no {} device answered", test.platform);
        return 1;
    }
    let _ = s.update(cx, |s, _| {
        s.new_flow(test.app);
        s.set_untitled_path(path.clone());
    });
    let mut timings = Vec::new();
    let mut step =
        |name: &'static str, t: std::time::Instant| timings.push(format!("\"{name}\":{}", t.elapsed().as_millis()));

    let t = std::time::Instant::now();
    let _ = s.update(cx, |s, cx| s.add_and_run("launch", cx));
    let mut done = settle_within(&s, cx, true, SLOW_SECS).await;
    let launched = |s: &WeakEntity<Studio>, cx: &mut AsyncApp| {
        s.update(cx, |s, _| (s.step_status.first() == Some(&Some(StepStatus::Passed)), s.status.clone()))
            .unwrap_or_default()
    };
    if let (false, why) = launched(&s, cx) {
        eprintln!("selftest: the app did not start (finished: {done}): {why}; trying once more");
        let _ = s.update(cx, |s, cx| s.run_step(0, cx));
        done = settle_within(&s, cx, true, SLOW_SECS).await;
        if let (false, why) = launched(&s, cx) {
            eprintln!("selftest: the app did not start (finished: {done}): {why}");
            return 1;
        }
    }
    step("launch_ms", t);

    let t = std::time::Instant::now();
    // Right after a launch the screen can still be empty (the app is drawing its first
    // frame): read it again until the row shows, as a flow's next step would wait.
    let mut found = None;
    for _ in 0..20 {
        found = s.update(cx, |s, _| s.find_text(test.row)).ok().flatten();
        if found.is_some() {
            break;
        }
        sleep(cx, 500).await;
        let _ = s.update(cx, |s, cx| s.refresh(cx));
        settle_within(&s, cx, true, SLOW_SECS).await;
    }
    let Some(p) = found else {
        let seen = s.update(cx, |s, _| s.visible_texts(12)).unwrap_or_default();
        eprintln!("selftest: {:?} is not on screen; on screen: {seen:?}", test.row);
        return 1;
    };
    let _ = s.update(cx, |s, cx| s.record_gesture(Gesture::Tap(p), cx));
    settle_within(&s, cx, true, SLOW_SECS).await;
    step("tap_ms", t);

    let t = std::time::Instant::now();
    let _ = s.update(cx, |s, cx| s.add_and_run("back", cx));
    settle_within(&s, cx, true, SLOW_SECS).await;
    step("back_ms", t);

    let t = std::time::Instant::now();
    let assert = format!("assert: {{ visible: \"{}\" }}", test.row);
    let _ = s.update(cx, |s, cx| s.add_and_run(&assert, cx));
    settle_within(&s, cx, true, SLOW_SECS).await;
    step("assert_ms", t);
    let _ = s.update(cx, |s, cx| s.add_and_run("stop", cx));
    settle_within(&s, cx, false, SLOW_SECS).await;

    let t = std::time::Instant::now();
    let _ = s.update(cx, |s, cx| s.run_flow(false, cx));
    sleep(cx, 200).await;
    settle_within(&s, cx, false, SLOW_SECS).await;
    step("full_run_ms", t);

    let scroll_fps = scrolls_live(&s, cx).await;
    let Ok((saved, steps, run, m, peak_fps)) = s.update(cx, |s, _| {
        (
            std::fs::read_to_string(s.doc.path()).unwrap_or_default(),
            s.step_status.clone(),
            s.run_result,
            s.metrics.clone(),
            s.peak_fps,
        )
    }) else {
        return 1;
    };
    let all_passed = steps.iter().all(|s| *s == Some(StepStatus::Passed));
    if !all_passed || run != Some(FlowStatus::Passed) {
        let status = s.update(cx, |s, _| s.status.clone()).unwrap_or_default();
        eprintln!("selftest: last status: {status}");
        let jobs = s
            .update(cx, |s, _| s.run.jobs.iter().filter_map(|j| j.message.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        for m in jobs {
            eprintln!("selftest: run: {m}");
        }
    }
    println!("{saved}");
    println!(
        "{{\"run\":\"{}\",\"step_status\":\"{:?}\",\"steps_passed\":{all_passed},{},\"peak_fps\":{},\"scroll_fps\":{scroll_fps:?},\"total_ms\":{},\"render_max_ms\":{:.3},\"handler_max_ms\":{:.3}}}",
        run.map_or("none", |r| r.label()),
        steps,
        timings.join(","),
        peak_fps,
        started.elapsed().as_millis(),
        m.render_max.as_secs_f64() * 1000.0,
        m.handler_max.as_secs_f64() * 1000.0
    );
    let _ = std::fs::remove_dir_all(&dir);
    if run == Some(FlowStatus::Passed) && all_passed { 0 } else { 1 }
}
