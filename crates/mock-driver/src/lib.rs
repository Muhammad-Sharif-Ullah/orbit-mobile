//! Fake devices for tests and demos.
//!
//! A [`MockDevice`] runs a tiny scripted app: a set of named screens (element trees, usually
//! loaded from real `uiautomator dump` XML) and transitions between them triggered by taps and
//! keys. It also simulates the things that make real devices hard: delayed screens, animations,
//! constantly changing elements (clocks, spinners), latency, flaky calls, disconnects and crashes.
//!
//! Every engine test above the driver runs against this, so the engine is tested without a phone.

mod spec;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use orbit_core::{Bounds, DeviceId, DeviceInfo, DeviceStatus, Element, Hierarchy, Platform, Point, Size};
use orbit_driver::{Driver, DriverError, Health, Key, LaunchOptions, Result, SystemAlert};
use tokio::time::Instant;

pub use spec::{SpecError, load_spec};

/// A 1×1 transparent PNG, returned when a screen has no screenshot of its own.
pub const BLANK_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// One screen of the scripted app.
#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub hierarchy: Hierarchy,
    pub png: Option<Vec<u8>>,
    /// Indices of elements whose text changes on every read (a clock, a counter).
    pub volatile: Vec<usize>,
}

impl Screen {
    pub fn new(hierarchy: Hierarchy) -> Self {
        Self { hierarchy, png: None, volatile: Vec::new() }
    }

    /// Build a screen from `uiautomator dump` XML.
    pub fn from_uix(xml: &str) -> std::result::Result<Self, orbit_core::uix::UixError> {
        Ok(Self::new(orbit_core::uix::parse(xml, None)?))
    }
}

/// What makes a transition fire.
#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    /// A tap on an element whose id (full or short), text or desc equals this string.
    Tap(String),
    Key(Key),
    /// Typing any text while this screen is shown.
    Type,
}

/// Move from one screen to another.
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    /// Screen name, or `*` for any.
    pub from: String,
    pub on: Trigger,
    /// Target screen. `!crash` and `!anr` show the matching system dialog.
    pub to: String,
    /// The new screen appears only after this long (network call, slow load).
    pub delay: Duration,
    /// Number of hierarchy reads during which the new screen is "animating" (bounds move).
    pub animate_reads: u32,
}

/// The scripted app installed on a mock device.
#[derive(Debug, Clone, Default)]
pub struct MockApp {
    pub package: String,
    pub start: String,
    pub screens: BTreeMap<String, Screen>,
    pub transitions: Vec<Transition>,
}

/// Fault injection knobs. All default to "behave perfectly".
#[derive(Debug, Clone, Default)]
pub struct Faults {
    /// Added to every call.
    pub latency: Duration,
    /// Fail every n-th call with a transient command error (0 = never).
    pub fail_every: u64,
    /// Disconnect permanently after this many calls.
    pub disconnect_after: Option<u64>,
    /// Fail exactly these call numbers (1-based) with a transient error. Deterministic flakiness.
    pub fail_calls: Vec<u64>,
    /// A permission dialog slides up for this long after it was first read. As on Android, it is
    /// read lower than where it ends, and a tap is held back until it has arrived.
    pub dialog_slides_for: Duration,
}

/// One thing a test did to the device, for assertions.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Tap(Point),
    LongPress(Point),
    Swipe(Point, Point),
    Type(String),
    Key(Key),
    Launch(String),
    Stop(String),
    Clear(String),
    Screenshot,
    HideKeyboard,
    Rotate,
    Finger(orbit_driver::FingerPhase, f32, f32),
    OpenLink(String),
    Location(Option<(f64, f64)>),
    Appearance(bool),
    Install(std::path::PathBuf),
    Uninstall(String),
}

#[derive(Debug, Default)]
struct State {
    foreground: Option<String>,
    screen: String,
    history: Vec<String>,
    /// A transition that has fired but whose screen is not visible yet.
    pending: Option<(String, Instant, u32)>,
    animate_left: u32,
    /// When a system dialog on the screen was first read.
    dialog_since: Option<Instant>,
    /// Text typed into fields, keyed by (screen, element index).
    typed: HashMap<(String, usize), String>,
    focused: Option<usize>,
    keyboard: bool,
    tick: u64,
    log: Vec<Action>,
    reads: u64,
    /// The app sent away with Home, still on its screen.
    backgrounded: Option<String>,
}

/// A fake device.
pub struct MockDevice {
    id: DeviceId,
    info: DeviceInfo,
    apps: BTreeMap<String, MockApp>,
    faults: Faults,
    state: Mutex<State>,
    calls: AtomicU64,
    unplugged: Arc<AtomicBool>,
}

impl MockDevice {
    pub fn new(id: &str) -> Self {
        let id = DeviceId::new(id);
        let mut info = DeviceInfo::bare(id.clone(), Platform::Android, DeviceStatus::Online);
        info.name = format!("Mock {id}");
        info.model = "mock".into();
        info.os_version = "15".into();
        info.is_emulator = true;
        info.tags = vec!["mock".into()];
        Self {
            id,
            info,
            apps: BTreeMap::new(),
            faults: Faults::default(),
            state: Mutex::new(State::default()),
            calls: AtomicU64::new(0),
            unplugged: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Build a device from a mock spec file (see `examples/mock/README.md`).
    pub fn from_spec(id: &str, path: &Path) -> std::result::Result<Self, SpecError> {
        Ok(Self::new(id).with_app(load_spec(path)?))
    }

    pub fn with_app(mut self, app: MockApp) -> Self {
        self.apps.insert(app.package.clone(), app);
        self
    }

    pub fn with_faults(mut self, faults: Faults) -> Self {
        self.faults = faults;
        self
    }

    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.info.platform = platform;
        self
    }

    pub fn with_tags(mut self, tags: &[&str]) -> Self {
        self.info.tags = tags.iter().map(|t| t.to_string()).collect();
        self
    }

    /// A handle that unplugs the device when set, as if the cable were pulled.
    pub fn unplug_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.unplugged)
    }

    /// Everything done to the device so far.
    pub fn actions(&self) -> Vec<Action> {
        self.lock().log.clone()
    }

    /// The screen currently shown (after any pending transition that is due).
    pub fn current_screen(&self) -> String {
        let mut st = self.lock();
        settle_pending(&mut st);
        st.screen.clone()
    }

    /// How many hierarchy reads happened.
    pub fn hierarchy_reads(&self) -> u64 {
        self.lock().reads
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A poisoned lock only means another test thread panicked mid-update; the state is
        // still usable for a fake device, so recover it instead of propagating the panic.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Common prologue of every call: count it, apply faults and latency.
    async fn call(&self, op: &str) -> Result<()> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if !self.faults.latency.is_zero() {
            tokio::time::sleep(self.faults.latency).await;
        }
        let gone = self.unplugged.load(Ordering::SeqCst) || self.faults.disconnect_after.is_some_and(|limit| n > limit);
        if gone {
            return Err(DriverError::Disconnected { device: self.id.clone(), detail: "mock device unplugged".into() });
        }
        if (self.faults.fail_every > 0 && n.is_multiple_of(self.faults.fail_every))
            || self.faults.fail_calls.contains(&n)
        {
            return Err(DriverError::Command {
                device: self.id.clone(),
                op: op.to_string(),
                detail: "injected transient failure".into(),
            });
        }
        Ok(())
    }

    fn app(&self, package: &str) -> Option<&MockApp> {
        self.apps.get(package)
    }

    fn foreground_app(&self, st: &State) -> Option<&MockApp> {
        st.foreground.as_deref().and_then(|p| self.app(p))
    }

    /// The hierarchy as the device would show it right now.
    fn slide_left(&self, st: &State) -> Duration {
        st.dialog_since.map_or(Duration::ZERO, |t| self.faults.dialog_slides_for.saturating_sub(t.elapsed()))
    }

    fn render(&self, st: &mut State) -> Hierarchy {
        settle_pending(st);
        st.tick += 1;
        let Some(app) = self.foreground_app(st) else {
            return launcher();
        };
        let screen_name = st.screen.clone();
        let mut h = match screen_name.as_str() {
            "!crash" => system_dialog(&app.package, "has stopped", "android:id/aerr_close"),
            "!anr" => system_dialog(&app.package, "isn't responding", "android:id/aerr_wait"),
            name => match app.screens.get(name) {
                Some(s) => {
                    let mut h = s.hierarchy.clone();
                    for &i in &s.volatile {
                        if let Some(e) = h.nodes.get_mut(i) {
                            e.text = format!("10:{:02}:{:02}", (st.tick / 60) % 60, st.tick % 60);
                        }
                    }
                    h
                }
                None => launcher(),
            },
        };
        for ((screen, idx), text) in &st.typed {
            if *screen == screen_name
                && let Some(e) = h.nodes.get_mut(*idx)
            {
                e.text.clone_from(text);
            }
        }
        if let Some(f) = st.focused
            && let Some(e) = h.nodes.get_mut(f)
        {
            e.focused = true;
        }
        if st.animate_left > 0 {
            // Slide everything down a little, by a different amount each read.
            let shift = i32::try_from(st.animate_left).unwrap_or(0) * 7;
            for e in &mut h.nodes {
                e.bounds = Bounds::new(e.bounds.left, e.bounds.top + shift, e.bounds.right, e.bounds.bottom + shift);
            }
            st.animate_left -= 1;
        }
        h
    }

    fn fire(&self, st: &mut State, trigger: impl Fn(&Trigger) -> bool) {
        let Some(app) = self.foreground_app(st) else {
            return;
        };
        let current = st.screen.clone();
        let hit = app.transitions.iter().find(|t| (t.from == "*" || t.from == current) && trigger(&t.on));
        if let Some(t) = hit {
            st.pending = Some((t.to.clone(), Instant::now() + t.delay, t.animate_reads));
            settle_pending(st);
        }
    }
}

fn settle_pending(st: &mut State) {
    if let Some((to, at, anim)) = st.pending.clone()
        && Instant::now() >= at
    {
        let from = std::mem::replace(&mut st.screen, to);
        st.history.push(from);
        st.animate_left = anim;
        st.focused = None;
        st.keyboard = false;
        st.pending = None;
    }
}

fn launcher() -> Hierarchy {
    let root = Element {
        class: "android.widget.FrameLayout".into(),
        package: "com.android.launcher3".into(),
        bounds: Bounds::new(0, 0, 1080, 2400),
        enabled: true,
        ..Default::default()
    };
    Hierarchy::new(vec![root], Size::new(1080, 2400))
}

fn system_dialog(package: &str, what: &str, button_id: &str) -> Hierarchy {
    let mk = |id: &str, text: String, b: Bounds, parent| Element {
        id: id.into(),
        text,
        class: "android.widget.TextView".into(),
        package: "android".into(),
        bounds: b,
        enabled: true,
        clickable: !id.is_empty(),
        parent,
        ..Default::default()
    };
    Hierarchy::new(
        vec![
            mk("", String::new(), Bounds::new(0, 0, 1080, 2400), None),
            mk("android:id/alertTitle", format!("{package} {what}"), Bounds::new(100, 1000, 980, 1100), Some(0)),
            mk(button_id, "Close app".into(), Bounds::new(100, 1200, 980, 1300), Some(0)),
        ],
        Size::new(1080, 2400),
    )
}

/// The deepest element containing `p`, preferring later (on-top) siblings.
fn element_at(h: &Hierarchy, p: Point) -> Option<usize> {
    h.nodes.iter().enumerate().filter(|(_, e)| e.bounds.contains(p)).max_by_key(|(i, e)| (e.depth, *i)).map(|(i, _)| i)
}

fn element_names(e: &Element) -> [&str; 4] {
    [e.id.as_str(), e.short_id(), e.text.as_str(), e.desc.as_str()]
}

#[async_trait]
impl Driver for MockDevice {
    fn id(&self) -> &DeviceId {
        &self.id
    }

    fn platform(&self) -> Platform {
        self.info.platform
    }

    async fn device_info(&self) -> Result<DeviceInfo> {
        self.call("device_info").await?;
        Ok(self.info.clone())
    }

    async fn health(&self) -> Result<Health> {
        self.call("health").await?;
        Ok(Health {
            responsive: true,
            battery_percent: Some(90),
            screen_on: Some(true),
            locked: Some(false),
            warnings: vec![],
        })
    }

    async fn hierarchy(&self) -> Result<Hierarchy> {
        self.call("hierarchy").await?;
        let mut st = self.lock();
        st.reads += 1;
        let mut h = self.render(&mut st);
        st.dialog_since = match orbit_driver::detect_android_alert(&h) {
            Some(_) => st.dialog_since.or_else(|| Some(Instant::now())),
            None => None,
        };
        if !self.slide_left(&st).is_zero() {
            for e in &mut h.nodes {
                let b = e.bounds;
                e.bounds = Bounds::new(b.left, b.top + 270, b.right, b.bottom + 270);
            }
        }
        Ok(h)
    }

    async fn tap(&self, at: Point) -> Result<()> {
        self.call("tap").await?;
        self.finish_window_animations().await?;
        let mut st = self.lock();
        st.log.push(Action::Tap(at));
        let h = self.render(&mut st);
        let Some(idx) = element_at(&h, at) else {
            return Ok(());
        };
        // Taps hit the element and bubble to its ancestors, like a real click listener would.
        let mut chain = vec![idx];
        let mut cur = h.nodes.get(idx).and_then(|e| e.parent);
        while let Some(p) = cur {
            chain.push(p);
            cur = h.nodes.get(p).and_then(|e| e.parent);
        }
        if h.nodes.get(idx).is_some_and(|e| e.class.ends_with("EditText")) {
            st.focused = Some(idx);
            st.keyboard = true;
        }
        let names: Vec<String> = chain
            .iter()
            .filter_map(|&i| h.nodes.get(i))
            .flat_map(|e| element_names(e).map(str::to_string))
            .filter(|s| !s.is_empty())
            .collect();
        self.fire(&mut st, |t| matches!(t, Trigger::Tap(n) if names.iter().any(|x| x == n)));
        Ok(())
    }

    async fn long_press(&self, at: Point, _hold: Duration) -> Result<()> {
        self.call("long_press").await?;
        self.lock().log.push(Action::LongPress(at));
        Ok(())
    }

    async fn swipe(&self, from: Point, to: Point, _duration: Duration) -> Result<()> {
        self.call("swipe").await?;
        self.lock().log.push(Action::Swipe(from, to));
        Ok(())
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        self.call("type_text").await?;
        let mut st = self.lock();
        st.log.push(Action::Type(text.to_string()));
        if let Some(f) = st.focused {
            let key = (st.screen.clone(), f);
            st.typed.entry(key).or_default().push_str(text);
        }
        self.fire(&mut st, |t| matches!(t, Trigger::Type));
        Ok(())
    }

    async fn key(&self, key: Key) -> Result<()> {
        self.call("key").await?;
        let mut st = self.lock();
        st.log.push(Action::Key(key));
        let before = st.screen.clone();
        self.fire(&mut st, |t| *t == Trigger::Key(key));
        if key == Key::Delete
            && let Some(f) = st.focused
        {
            let k = (st.screen.clone(), f);
            if let Some(s) = st.typed.get_mut(&k) {
                s.pop();
            }
        }
        if key == Key::Back && st.screen == before && st.pending.is_none() {
            if st.keyboard {
                st.keyboard = false;
            } else if let Some(prev) = st.history.pop() {
                st.screen = prev;
            } else {
                st.foreground = None;
            }
        }
        if key == Key::Home {
            st.backgrounded = st.foreground.take();
        }
        Ok(())
    }

    async fn keyboard_visible(&self) -> Result<bool> {
        self.call("keyboard_visible").await?;
        Ok(self.lock().keyboard)
    }

    async fn hide_keyboard(&self) -> Result<()> {
        self.call("hide_keyboard").await?;
        let mut st = self.lock();
        st.keyboard = false;
        st.log.push(Action::HideKeyboard);
        Ok(())
    }

    async fn finger(&self, phase: orbit_driver::FingerPhase, x: f32, y: f32) -> Result<()> {
        self.call("finger").await?;
        self.lock().log.push(Action::Finger(phase, x, y));
        Ok(())
    }

    async fn rotate(&self) -> Result<()> {
        self.call("rotate").await?;
        self.lock().log.push(Action::Rotate);
        Ok(())
    }

    async fn open_link(&self, url: &str) -> Result<()> {
        self.call("open_link").await?;
        self.lock().log.push(Action::OpenLink(url.to_string()));
        Ok(())
    }

    async fn set_location(&self, at: Option<(f64, f64)>) -> Result<()> {
        self.call("set_location").await?;
        self.lock().log.push(Action::Location(at));
        Ok(())
    }

    async fn set_appearance(&self, dark: bool) -> Result<()> {
        self.call("appearance").await?;
        self.lock().log.push(Action::Appearance(dark));
        Ok(())
    }

    async fn install_app(&self, file: &std::path::Path) -> Result<()> {
        self.call("install").await?;
        self.lock().log.push(Action::Install(file.to_path_buf()));
        Ok(())
    }

    async fn uninstall_app(&self, app: &str) -> Result<()> {
        self.call("uninstall").await?;
        self.lock().log.push(Action::Uninstall(app.to_string()));
        Ok(())
    }

    /// Made-up but steady numbers: memory grows 1 MB with every tap (a leak to find), CPU and
    /// network grow with every call.
    async fn app_stats(&self, app: &str) -> Result<orbit_driver::AppStats> {
        let n = self.calls.load(Ordering::SeqCst);
        self.call("app_stats").await?;
        let st = self.lock();
        if st.foreground.as_deref() != Some(app) {
            return Err(DriverError::Command {
                device: self.id.clone(),
                op: "performance".into(),
                detail: format!("{app} is not running. Start it (a `launch` step) to measure it"),
            });
        }
        let taps = st.log.iter().filter(|a| matches!(a, Action::Tap(_))).count() as u64;
        Ok(orbit_driver::AppStats {
            cpu_time: Duration::from_millis(n * 10),
            memory: (50 + taps) * 1024 * 1024,
            rx: Some(n * 1000),
            tx: Some(n * 100),
            frames: None,
            missing: vec!["frames: a simulated phone draws no frames".into()],
        })
    }

    async fn screenshot(&self) -> Result<Vec<u8>> {
        self.call("screenshot").await?;
        let mut st = self.lock();
        st.log.push(Action::Screenshot);
        let png = self.foreground_app(&st).and_then(|a| a.screens.get(&st.screen)).and_then(|s| s.png.clone());
        Ok(png.unwrap_or_else(|| BLANK_PNG.to_vec()))
    }

    async fn film(&self) -> Result<Box<dyn orbit_driver::Film>> {
        self.call("film").await?;
        Ok(Box::new(MockFilm))
    }

    async fn launch_app(&self, app: &str, options: &LaunchOptions) -> Result<()> {
        self.call("launch_app").await?;
        let Some(start) = self.app(app).map(|a| a.start.clone()) else {
            return Err(DriverError::AppNotInstalled { device: self.id.clone(), app: app.to_string() });
        };
        let mut st = self.lock();
        st.log.push(Action::Launch(app.to_string()));
        if options.clear_state {
            st.typed.clear();
        }
        let resumes = st.foreground.as_deref() == Some(app) || st.backgrounded.as_deref() == Some(app);
        st.backgrounded = None;
        if options.stop_first || !resumes {
            st.screen = start;
            st.typed.clear(); // a fresh start has empty fields
            st.history.clear();
            st.pending = None;
            st.focused = None;
            st.keyboard = false;
        }
        st.foreground = Some(app.to_string());
        Ok(())
    }

    async fn stop_app(&self, app: &str) -> Result<()> {
        self.call("stop_app").await?;
        let mut st = self.lock();
        st.log.push(Action::Stop(app.to_string()));
        if st.foreground.as_deref() == Some(app) {
            st.foreground = None;
        }
        Ok(())
    }

    async fn clear_data(&self, app: &str) -> Result<()> {
        self.call("clear_data").await?;
        let mut st = self.lock();
        st.log.push(Action::Clear(app.to_string()));
        st.typed.clear();
        if st.foreground.as_deref() == Some(app) {
            st.foreground = None;
        }
        Ok(())
    }

    fn detect_alert(&self, hierarchy: &Hierarchy) -> Option<SystemAlert> {
        orbit_driver::detect_android_alert(hierarchy)
    }

    async fn finish_window_animations(&self) -> Result<bool> {
        let left = self.slide_left(&self.lock());
        tokio::time::sleep(left).await;
        Ok(true)
    }
}

/// Small builders for tests.
pub mod build {
    use super::*;

    /// An element with sensible defaults (enabled, visible bounds).
    pub fn el(id: &str, text: &str, class: &str, bounds: Bounds) -> Element {
        Element {
            id: if id.is_empty() || id.contains(":id/") { id.to_string() } else { format!("com.example:id/{id}") },
            text: text.into(),
            class: format!("android.widget.{class}"),
            package: "com.example".into(),
            bounds,
            enabled: true,
            clickable: class == "Button" || class == "EditText",
            parent: Some(0),
            depth: 1,
            ..Default::default()
        }
    }

    /// A screen whose first node is a full-screen root and the rest are its children.
    pub fn screen(children: Vec<Element>) -> Screen {
        let root = Element {
            class: "android.widget.FrameLayout".into(),
            package: "com.example".into(),
            bounds: Bounds::new(0, 0, 1080, 2400),
            enabled: true,
            ..Default::default()
        };
        let mut nodes = vec![root];
        nodes.extend(children);
        Screen::new(Hierarchy::new(nodes, Size::new(1080, 2400)))
    }

    pub fn tap(from: &str, target: &str, to: &str) -> Transition {
        Transition {
            from: from.into(),
            on: Trigger::Tap(target.into()),
            to: to.into(),
            delay: Duration::ZERO,
            animate_reads: 0,
        }
    }

    /// A small login app: `login` → (tap login) → `home`, with a clock on `home`.
    pub fn login_app() -> MockApp {
        let login = screen(vec![
            el("title", "Welcome back", "TextView", Bounds::new(0, 100, 1080, 200)),
            el("", "Username", "TextView", Bounds::new(40, 400, 1040, 450)),
            el("username", "", "EditText", Bounds::new(40, 460, 1040, 560)),
            el("", "Password", "TextView", Bounds::new(40, 600, 1040, 650)),
            el("password", "", "EditText", Bounds::new(40, 660, 1040, 760)),
            el("login", "Sign in", "Button", Bounds::new(40, 900, 1040, 1020)),
        ]);
        let mut home = screen(vec![
            el("", "Home", "TextView", Bounds::new(0, 100, 1080, 200)),
            el("clock", "10:00:00", "TextView", Bounds::new(800, 0, 1080, 60)),
            el("logout", "Log out", "Button", Bounds::new(40, 2000, 1040, 2100)),
        ]);
        home.volatile = vec![2];
        MockApp {
            package: "com.example".into(),
            start: "login".into(),
            screens: [("login".to_string(), login), ("home".to_string(), home)].into_iter().collect(),
            transitions: vec![
                Transition { delay: Duration::from_millis(800), animate_reads: 2, ..tap("login", "login", "home") },
                tap("home", "logout", "login"),
            ],
        }
    }
}

/// Stands in for a recording; the file is not a real video.
struct MockFilm;

#[async_trait]
impl orbit_driver::Film for MockFilm {
    async fn save(self: Box<Self>, to: &std::path::Path) -> Result<Vec<std::path::PathBuf>> {
        std::fs::write(to, b"mock video")
            .map_err(|e| DriverError::InvalidInput(format!("cannot write {}: {e}", to.display())))?;
        Ok(vec![to.to_path_buf()])
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    fn device() -> MockDevice {
        MockDevice::new("mock-1").with_app(login_app())
    }

    #[tokio::test(start_paused = true)]
    async fn launch_tap_type_and_navigate() {
        let d = device();
        d.launch_app("com.example", &LaunchOptions::default()).await.unwrap();
        let h = d.hierarchy().await.unwrap();
        let user = orbit_core::Selector::id("username").find(&h).unwrap();
        d.tap(h.nodes[user].bounds.center()).await.unwrap();
        assert!(d.keyboard_visible().await.unwrap());
        d.type_text("demo").await.unwrap();
        let h = d.hierarchy().await.unwrap();
        assert_eq!(h.nodes[user].text, "demo");

        let login = orbit_core::Selector::id("login").find(&h).unwrap();
        d.tap(h.nodes[login].bounds.center()).await.unwrap();
        assert_eq!(d.current_screen(), "login", "home appears only after the delay");
        tokio::time::sleep(Duration::from_millis(801)).await;
        assert_eq!(d.current_screen(), "home");
    }

    #[tokio::test(start_paused = true)]
    async fn clock_changes_every_read_and_animation_moves_bounds() {
        let d = device();
        d.launch_app("com.example", &LaunchOptions::default()).await.unwrap();
        d.tap(Point::new(500, 950)).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let a = d.hierarchy().await.unwrap();
        let b = d.hierarchy().await.unwrap();
        let c = d.hierarchy().await.unwrap();
        let d2 = d.hierarchy().await.unwrap();
        assert_ne!(a.nodes[1].bounds, b.nodes[1].bounds, "animating");
        assert_eq!(c.nodes[1].bounds, d2.nodes[1].bounds, "settled");
        assert_ne!(c.nodes[2].text, d2.nodes[2].text, "clock ticks");
    }

    #[tokio::test]
    async fn a_restarted_app_has_empty_fields() {
        let d = device();
        d.launch_app("com.example", &LaunchOptions::default()).await.unwrap();
        d.tap(Point::new(500, 500)).await.unwrap();
        d.type_text("demo").await.unwrap();
        d.launch_app("com.example", &LaunchOptions { stop_first: true, ..Default::default() }).await.unwrap();
        let h = d.hierarchy().await.unwrap();
        let user = orbit_core::Selector::id("username").find(&h).unwrap();
        assert_eq!(h.nodes[user].text, "");
    }

    #[tokio::test]
    async fn missing_app_is_a_clear_error() {
        let d = device();
        let e = d.launch_app("com.nope", &LaunchOptions::default()).await.unwrap_err();
        assert!(matches!(e, DriverError::AppNotInstalled { .. }));
        assert!(!e.is_infra());
    }

    #[tokio::test]
    async fn unplug_and_disconnect_after() {
        let d = device();
        d.unplug_handle().store(true, Ordering::SeqCst);
        assert!(d.hierarchy().await.unwrap_err().is_infra());

        let d = MockDevice::new("m").with_faults(Faults { disconnect_after: Some(2), ..Default::default() });
        assert!(d.hierarchy().await.is_ok());
        assert!(d.hierarchy().await.is_ok());
        assert!(matches!(d.hierarchy().await, Err(DriverError::Disconnected { .. })));
    }

    #[tokio::test]
    async fn crash_screen_is_detected() {
        let mut app = login_app();
        app.transitions.push(tap("login", "login", "!crash"));
        app.transitions.remove(0);
        let d = MockDevice::new("m").with_app(app);
        d.launch_app("com.example", &LaunchOptions::default()).await.unwrap();
        d.tap(Point::new(500, 950)).await.unwrap();
        let h = d.hierarchy().await.unwrap();
        let alert = d.detect_alert(&h).unwrap();
        assert_eq!(alert.kind, orbit_driver::AlertKind::Crash);
        assert!(alert.text.contains("has stopped"));
    }

    #[tokio::test]
    async fn back_pops_history_then_leaves_app() {
        let mut app = login_app();
        app.transitions[0].delay = Duration::ZERO;
        app.transitions[0].animate_reads = 0;
        let d = MockDevice::new("m").with_app(app);
        d.launch_app("com.example", &LaunchOptions::default()).await.unwrap();
        d.tap(Point::new(500, 950)).await.unwrap();
        assert_eq!(d.current_screen(), "home");
        d.key(Key::Back).await.unwrap();
        assert_eq!(d.current_screen(), "login");
        d.key(Key::Back).await.unwrap();
        let h = d.hierarchy().await.unwrap();
        assert_eq!(h.foreground_package(), Some("com.android.launcher3"));
    }
}
