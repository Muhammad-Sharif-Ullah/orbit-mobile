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
mod studio;
mod theme;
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
        "usage: orbit-desktop [FLOW.yaml] [--mock APP.yaml]... [--no-android] [--no-ios] [--device ID]... [--selftest | --selftest-android | --selftest-ios --device UDID]"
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
            "--selftest" => o.selftest = true,
            #[cfg(feature = "pictures")]
            "--pictures" => match args.next() {
                Some(dir) => o.pictures = Some(PathBuf::from(dir)),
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
            eprintln!("--selftest-ios needs --device <simulator UDID>");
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
                    let code = match device_test {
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
    for _ in 0..1200 {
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
    let ok = shown && jobs == [(2, true), (4, true)];
    if !ok {
        eprintln!("selftest: side by side: shown {shown}, jobs (split, same) {jobs:?}");
        let why = s.update(cx, |s, _| (s.status.clone(), s.run.report(|id| id.to_string()))).unwrap_or_default();
        eprintln!("selftest: {}\n{}", why.0, why.1);
    }
    ok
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
    let _ = s.update(cx, |s, cx| s.toggle_perf(cx));
    if !(read && found) {
        eprintln!("selftest: performance: read {read}, run measured {found}");
    }
    read && found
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
    draw(cx);
    cx.update(|cx| {
        let Some(w) = cx.windows().into_iter().min_by_key(|w| w.window_id()) else { return };
        let _ = w.update(cx, |_, window, cx| {
            // The first row; the button is left of Use and Inspect.
            let right = window.viewport_size().width - px(8. + 1. + 24. + 1. + 16.);
            for y in [200., 215., 230.] {
                for back in (130..250).step_by(10) {
                    click(window, gpui::point(right - px(back as f32), px(y)), cx);
                }
            }
        });
    });
    let text = copied_text(cx, |t| t == "mock-1").await;
    if let Some(b) = before {
        cx.update(|cx| cx.write_to_clipboard(b));
    }
    let _ = s.update(cx, |s, cx| s.go(studio::Page::Explorer, cx));
    if text != "mock-1" {
        eprintln!("selftest: the copy button of the first device gave {text:?}");
    }
    text == "mock-1"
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

/// The title bar fits in the smallest window, with room for the buttons of Windows and Linux.
async fn the_bar_fits_a_narrow_window(s: &WeakEntity<Studio>, cx: &mut AsyncApp) -> bool {
    let resize = |cx: &mut AsyncApp, to: gpui::Size<gpui::Pixels>| {
        cx.update(|cx| {
            let w = cx.windows().into_iter().min_by_key(|w| w.window_id())?;
            w.update(cx, |_, window, _| {
                let before = window.viewport_size();
                window.resize(to);
                before
            })
            .ok()
        })
    };
    let Some(before) = resize(cx, size(px(760.), px(700.))) else { return false };
    sleep(cx, 400).await;
    picture(s, cx, "16-narrow").await;
    let folded = s.update(cx, |s, _| s.sidebar_folded()).unwrap_or(false);
    for open in [false, true] {
        use studio::Page;
        if open {
            let _ = s.update(cx, |s, cx| s.toggle_panel(orbit_studio::panels::Split::Left, cx));
        }
        for (page, name) in [
            (Page::Explorer, "tests"),
            (Page::Devices, "devices"),
            (Page::Overview, "overview"),
            (Page::Settings, "settings"),
        ] {
            let _ = s.update(cx, |s, cx| s.go(page, cx));
            sleep(cx, 80).await;
            // Twice: the first frame measures, the second is laid out with it.
            draw(cx);
            draw(cx);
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
    let _ = resize(cx, before);
    sleep(cx, 400).await;
    // Three buttons and their gaps take 50 px more than the traffic lights.
    let room = px(if cfg!(target_os = "macos") { 12. + 50. } else { 12. + 116. });
    let back = s.update(cx, |s, _| !s.sidebar_folded()).unwrap_or(false);
    if !folded || !back {
        eprintln!("selftest: sidebar folded in a narrow window: {folded}, back after it: {back}");
    }
    let ok = folded && back && width.is_some_and(|w| w < px(800.) && end > px(0.) && end + room <= w);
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

async fn run_selftest(s: WeakEntity<Studio>, cx: &mut AsyncApp) -> i32 {
    let dir = std::env::temp_dir().join(format!("orbit-desktop-selftest-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("recorded.yaml");
    let mut log = Vec::new();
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
    let mut more = Vec::new();
    more.push(("second_run", runs_again(&s, cx).await));
    more.push(("shortcuts", shortcuts_need_no_click(&s, cx).await));
    more.push(("copy_line", copies_a_line(&s, cx).await));
    more.push(("suggestions", suggests_while_typing(&s, cx).await));
    more.push(("folding", folds_panels(&s, cx).await));
    more.push(("interact", interacts(&s, cx).await));
    more.push(("pages", opens_every_page(&s, cx).await));
    more.push(("settings", settings_apply(&s, cx).await));
    more.push(("editor_font", clicks_land_after_a_font_change(&s, cx).await));
    more.push(("list_button", a_list_closes_by_its_button(&s, cx).await));
    more.push(("device_id", copies_a_device_id(&s, cx).await));
    more.push(("inspector", inspects_the_tree(&s, cx).await));
    more.push(("device_actions", uses_device_actions(&s, cx).await));
    more.push(("performance", shows_performance(&s, cx).await));
    more.push(("narrow", the_bar_fits_a_narrow_window(&s, cx).await));
    more.push(("own_window", moves_to_its_own_window(&s, cx).await));
    let setup_ok = sets_up_a_device(&s, cx).await;
    more.push(("side_by_side", runs_side_by_side(&s, cx, &dir).await));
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

async fn run_device_selftest(s: WeakEntity<Studio>, cx: &mut AsyncApp, test: DeviceTest) -> i32 {
    let started = std::time::Instant::now();
    let dir = std::env::temp_dir().join(format!("orbit-desktop-{}-{}", test.platform, std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("settings.yaml");
    if !settle(&s, cx, false).await {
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
    settle(&s, cx, true).await;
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
        settle(&s, cx, true).await;
    }
    let Some(p) = found else {
        let seen = s.update(cx, |s, _| s.visible_texts(12)).unwrap_or_default();
        eprintln!("selftest: {:?} is not on screen; on screen: {seen:?}", test.row);
        return 1;
    };
    let _ = s.update(cx, |s, cx| s.record_gesture(Gesture::Tap(p), cx));
    settle(&s, cx, true).await;
    step("tap_ms", t);

    let t = std::time::Instant::now();
    let _ = s.update(cx, |s, cx| s.add_and_run("back", cx));
    settle(&s, cx, true).await;
    step("back_ms", t);

    let t = std::time::Instant::now();
    let assert = format!("assert: {{ visible: \"{}\" }}", test.row);
    let _ = s.update(cx, |s, cx| s.add_and_run(&assert, cx));
    settle(&s, cx, true).await;
    step("assert_ms", t);
    let _ = s.update(cx, |s, cx| s.add_and_run("stop", cx));
    settle(&s, cx, false).await;

    let t = std::time::Instant::now();
    let _ = s.update(cx, |s, cx| s.run_flow(false, cx));
    sleep(cx, 200).await;
    settle(&s, cx, false).await;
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
