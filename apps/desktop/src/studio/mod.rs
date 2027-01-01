//! The main window, laid out like an IDE:
//!
//! ```text
//! ┌ title bar: project › flow file · search · folds · device · Run ───────────────────┐
//! │ pages         │ flow editor (YAML, step times)      │ live preview  │ properties  │
//! │ project files ├─────────────────────────────────────┤ (full height) │ (element)   │
//! │ settings      │ Output · Test Steps · Results       │               │             │
//! └ status line ──────────────────────────────────────────────────────────────────────┘
//! ```
//!
//! State and device logic live here; each panel is drawn by its own module.
//!
//! Threading: the UI thread never talks to a device. Every device call runs on the tokio
//! runtime (`Studio::rt`) and comes back through `cx.spawn`, so a slow `uiautomator dump`
//! (about 2 s) never freezes the window. Render and handler times are measured and shown in
//! the footer (`UiMetrics`).

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, FocusHandle, Image, ImageFormat, KeyDownEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathPromptOptions, Pixels, Point as GPoint, RenderImage, Window, div, prelude::*, px,
};
use orbit_core::{Bounds as DBounds, DeviceStatus, FlowStatus, Hierarchy, Point, StepStatus};
use orbit_driver::{FingerPhase, Key};
use orbit_flow::FlowDoc;
use orbit_scheduler::{DeviceSlot, SchedulerConfig, Strategy, expand, run_all};
use orbit_studio::direct::Direct;
use orbit_studio::lines::Picked;
use orbit_studio::mark::TapMark;
use orbit_studio::panels::{Panels, Split};
use orbit_studio::pointer::Pointer;
use orbit_studio::power::{News, Note, PowerError};
use orbit_studio::session::{Answer, Scans};
use orbit_studio::timing::StepTimes;
use orbit_studio::waiting::{Activity, Input, Next, Waiting};
use orbit_studio::{DeviceSources, Gesture, RunView, Snapshot};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

use crate::theme::{CONTENT, LINE, TEXT, WINDOW, c};

mod about;
mod appearance;
mod beside_view;
mod devices_page;
mod editor;
mod explorer;
mod layout;
pub mod menu;
mod own_window;
mod pages;
mod panel;
mod perf_panel;
mod preview;
mod results_lanes;
mod results_list;
mod results_page;
mod results_screen;
mod results_tabs;
mod screen_tree;
pub mod settings;
mod setup_view;
mod side_by_side;
mod sidebar;
mod toolbar;
mod waking;

/// A `type` step that grows as keys are pressed on the phone.
#[derive(Debug, Clone)]
struct LiveTyping {
    step: usize,
    text: String,
    /// Recorded as `${NAME}` instead of the text.
    secret: Option<&'static str>,
}

#[derive(Debug, Clone)]
enum LiveOp {
    Type(String),
    Erase(u32),
}

/// What fills the window next to the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    /// The open flow and the device.
    Explorer,
    Devices,
    /// The saved runs.
    Results,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    Output,
    Steps,
    Results,
}

/// One line of the Output panel.
#[derive(Debug, Clone)]
struct LogLine {
    /// Time since the window opened.
    at: Duration,
    text: String,
    color: crate::theme::Role,
    /// The saved files it names, and where.
    files: Vec<(std::ops::Range<usize>, PathBuf)>,
}

/// What the box under the device asks for when it is not text to type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Link,
    Location,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Clicks, drags and keys use the device; nothing is recorded.
    Interact,
    /// Hover and click to look at elements.
    Inspect,
    /// Clicks and drags become steps that are saved and run on the device.
    Record,
}

/// How long the UI thread spends per render and per handler.
#[derive(Debug, Default, Clone)]
pub struct UiMetrics {
    pub renders: u64,
    pub render_total: Duration,
    pub render_max: Duration,
    /// From the start of a render until its frame was handed over: layout and painting too.
    pub frames: u64,
    pub frame_total: Duration,
    pub frame_max: Duration,
    pub handler_max: Duration,
    pub handler_max_name: &'static str,
}

impl UiMetrics {
    fn handler(&mut self, name: &'static str, took: Duration) {
        if took > self.handler_max {
            self.handler_max = took;
            self.handler_max_name = name;
        }
    }
}

/// Startup options from the command line.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub flow: Option<PathBuf>,
    pub sources: DeviceSources,
    pub support: orbit_studio::look::Support,
    pub selftest: bool,
    /// The checks of the self-test to run; empty: all.
    pub only: Vec<String>,
    /// Self-test on the first Android device instead of a simulated phone (Settings app only).
    pub selftest_android: bool,
    /// Self-test on a named iOS simulator (Settings app only).
    pub selftest_ios: bool,
    /// Start and turn off the simulator given with `--device`.
    pub selftest_power: bool,
    /// Save pictures of the windows here during the self-test.
    #[cfg(feature = "pictures")]
    pub pictures: Option<PathBuf>,
    /// Show the saved runs of this project for those pictures.
    #[cfg(feature = "pictures")]
    pub pictures_of: Option<PathBuf>,
    /// Devices that can be turned on and off (self-test).
    pub power: Option<Arc<crate::pretend::Pretend>>,
}

/// Where a run runs.
enum Where {
    Selected,
    /// Every device that is ready.
    All {
        split: bool,
    },
    /// The devices the test names, or the ticked ones.
    Named(orbit_studio::power::Choice),
}

/// Which device the editor and the screen follow during a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turns {
    /// The selected one.
    Stay,
    /// The first one that starts: the selected one is not used.
    First,
    /// Each one when its turn comes.
    Each,
}

pub struct Studio {
    pub rt: Arc<Runtime>,
    pub options: Options,
    look: orbit_studio::look::Look,
    /// What the system can show behind the windows.
    support: orbit_studio::look::Support,
    devices: Vec<DeviceSlot>,
    device_problem: Option<String>,
    selected: Option<usize>,
    snapshot: Option<Snapshot>,
    /// The decoded screenshot on screen, and a hash of its PNG bytes.
    image: Option<(Arc<RenderImage>, u64)>,
    /// Bumped per screenshot; a decode that finishes after a newer one started is dropped.
    image_gen: u64,
    /// The picture being decoded, and the newest one that came meanwhile.
    decoding: orbit_studio::latest::Latest<orbit_driver::Frame>,
    /// When each of the recent new frames was shown (for the frame rate in the header).
    shown_frames: std::collections::VecDeque<Instant>,
    /// When the live stream last delivered a picture (kept, unlike `shown_frames`).
    last_frame: Option<Instant>,
    /// The highest frame rate seen (self-test report).
    pub peak_fps: usize,
    /// Hash of the newest frame, and of the frame shown when the tree was last read: the tree
    /// is read again only when the picture changed.
    frame_hash: u64,
    tree_frame_hash: u64,
    frame_changed_at: Instant,
    /// Tells the tree read under way to end soon.
    hurry: Arc<std::sync::atomic::AtomicBool>,
    /// The finger that follows the mouse, and the device it is on.
    finger: Option<(orbit_core::DeviceId, orbit_studio::finger::Finger)>,
    /// The mouse button holds it down.
    finger_down: bool,
    scroller: orbit_studio::finger::Scroller,
    /// The wheel turned within the last moment.
    scrolling: bool,
    /// Clicks, keys and steps the user made that are not handled yet.
    waiting: Waiting,
    scans: Scans,
    /// Steps started by a click, a key or Run Step that have not finished.
    steps_running: u32,
    /// A wheel or trackpad scroll over the phone being gathered into one swipe: where it
    /// started and how far it went (device pixels), and a counter to tell when it stopped.
    wheel: Option<(Point, f32, f32)>,
    wheel_gen: u64,
    snapshot_at: Option<Instant>,
    busy: u32,
    /// Where the screen area is in the window (set while painting).
    screen_area: Rc<Cell<Bounds<Pixels>>>,
    hover: Option<usize>,
    picked: Option<usize>,
    /// The picked element, to find it again in the next read of the screen.
    picked_key: Option<orbit_studio::tree::NodeKey>,
    /// The Inspector's screen tree: what is open and filtered, and its rows now.
    screen_tree: orbit_studio::tree::TreeState,
    tree_rows: Vec<orbit_studio::tree::Row>,
    missing: Vec<orbit_studio::tree::Missing>,
    /// Every element's box, for "Outline all".
    outlines: Vec<(DBounds, orbit_studio::tree::Findable)>,
    outline_all: bool,
    inspector_tab: screen_tree::InspectorTab,
    /// The element under the pointer in the tree or the list.
    tree_hover: Option<usize>,
    tree_scroll: gpui::UniformListScrollHandle,
    tree_focus: FocusHandle,
    tree_filter_focus: FocusHandle,
    /// The element the last recorded action hit, boxed for a moment.
    tap_mark: Option<TapMark>,
    pub mode: Mode,
    page: Page,
    pub sizes: Panels,
    /// The preview's width when it was last drawn.
    preview_w: Cell<f32>,
    /// The device that has no picture yet, and since when.
    waking: Cell<Option<(orbit_core::DeviceId, Instant)>>,
    /// The project's own row in the explorer is open.
    root_open: bool,
    /// The box for typing on the device shows.
    type_open: bool,
    /// The box asks for a link or a location instead of text to type.
    ask: Option<Ask>,
    /// The Performance strip under the device, and what it shows.
    perf_open: bool,
    perf: orbit_studio::perf_view::PerfLive,
    perf_busy: bool,
    perf_since: Instant,
    /// Counts openings, so that an old reading loop stops.
    perf_ticks: u64,
    /// A screenshot is being taken.
    shooting: bool,
    /// The video being recorded with the button.
    filming: Option<Filming>,
    /// A video is starting or being saved.
    film_busy: bool,
    /// Film every run (the Run menu).
    film_runs: bool,
    /// Keep the log of each run of this project.
    save_logs: bool,
    /// The device is shown in a window of its own, which may stay on top.
    own_window: Option<gpui::AnyWindowHandle>,
    own_opening: bool,
    pinned: bool,
    /// All devices next to each other, and what a run there does.
    side: side_by_side::Side,
    last_run: beside_view::LastRun,
    /// The devices of this computer, on or off, and the ones chosen for the next run.
    fleet: devices_page::Fleet,
    results: results_page::Results,
    /// What the open flow says about its devices.
    doc_run_on: orbit_flow::RunOn,
    /// Where a running flow last touched each device, and that device's screen.
    pointers: std::collections::HashMap<orbit_core::DeviceId, (Pointer, Option<orbit_core::Size>)>,
    /// The device whose screen was read last, and its size.
    last_screen: Option<(orbit_core::DeviceId, orbit_core::Size)>,
    /// How many touches runs have shown (self-test).
    pub touches: usize,
    /// How long each step of the open flow took.
    pub times: StepTimes,
    /// What can be typed at the cursor, and which one is picked.
    suggestions: Option<(orbit_studio::complete::Completion, usize)>,
    /// Lines picked in the bottom panel.
    pub picked_rows: Picked,
    panel_focus: FocusHandle,
    panel_scroll: gpui::ScrollHandle,
    /// Output shows its newest line, until the person scrolls up to read.
    follow_output: Cell<bool>,
    /// The person scrolled the panel since it was drawn.
    panel_scrolled: Cell<bool>,
    /// The tab the panel showed when it was last drawn: another one starts at its top.
    panel_shown: Cell<BottomTab>,
    drag: Option<layout::Drag>,
    menu: Option<(menu::Menu, GPoint<Pixels>)>,
    /// The project tree, the folders folded away, and an item being renamed.
    tree: Vec<orbit_studio::files::TreeEntry>,
    collapsed: std::collections::HashSet<PathBuf>,
    renaming: Option<(PathBuf, String)>,
    rename_focus: FocusHandle,
    recent: Vec<PathBuf>,
    /// Open files, in tab order (the untitled flow is not listed).
    tabs: Vec<PathBuf>,
    /// The editor's text, cursor and undo; the flow document follows it.
    buf: orbit_studio::text::TextBuffer,
    editor_focus: FocusHandle,
    editor_scroll: gpui::ScrollHandle,
    editor_area: Rc<Cell<Bounds<Pixels>>>,
    char_w: Cell<f32>,
    /// Where the title bar's last part ends.
    bar_end: std::rc::Rc<Cell<gpui::Pixels>>,
    path_w: std::rc::Rc<Cell<gpui::Pixels>>,
    /// How high the bottom panel is now: less than chosen in a short window.
    bottom_h: Cell<f32>,
    /// How wide the bottom panel was drawn.
    panel_w: std::rc::Rc<Cell<gpui::Pixels>>,
    /// How high the row of screens was last drawn; zero before that.
    tiles_h: std::rc::Rc<Cell<gpui::Pixels>>,
    tabs_scroll: gpui::ScrollHandle,
    /// The open file and the width of the tabs when its tab was last brought into view.
    tab_seen: std::cell::RefCell<(Option<PathBuf>, gpui::Pixels)>,
    /// The window is narrow, and whether the sidebar was folded for that.
    narrow: (bool, bool),
    /// The Inspector does not fit beside the code and the device, and whether it was folded for that.
    tight: (bool, bool),
    /// The pointer is over the project's name, which shows its tools.
    over_project: bool,
    text_x: Cell<f32>,
    selecting: bool,
    edit_gen: u64,
    /// Problems in the flow: 0-based line, message, error (or warning).
    diagnostics: Vec<(usize, String, bool)>,
    env: Option<Vec<orbit_studio::env::EnvCheck>>,
    history: Vec<pages::RunRecord>,
    pub bottom: BottomTab,
    /// The folder shown in the Test Explorer, its flow files, and the last result per file.
    pub root: PathBuf,
    files: Vec<PathBuf>,
    file_status: std::collections::HashMap<PathBuf, FlowStatus>,
    search: String,
    search_focus: FocusHandle,
    log: Vec<LogLine>,
    /// Pictures and videos saved since the window opened: messages about them open them.
    saved: Vec<PathBuf>,
    last_logged: String,
    opened_at: Instant,
    press: Option<(Point, Instant)>,
    pub doc: FlowDoc,
    untitled: bool,
    /// The open files as last written for the next start.
    kept_open: orbit_studio::files::OpenFiles,
    /// Nothing was open in this project before: show its first flow once its files are read.
    open_first: bool,
    /// Flows under an `examples` folder that recording may change: copies made for recording,
    /// and flows that were empty when recording began.
    own_flows: std::collections::HashSet<PathBuf>,
    dirty: bool,
    pub step_status: Vec<Option<StepStatus>>,
    /// Step results of flows not open now: kept when switching files, and filled in for a
    /// sub-flow while the open flow runs it.
    kept: HashMap<PathBuf, (Vec<Option<StepStatus>>, StepTimes)>,
    /// The flow file running now on the followed device, and the files of this run by flow name.
    run_flow: Option<PathBuf>,
    run_names: HashMap<String, PathBuf>,
    /// Waiting / running / passed / failed, beside each file of the run in the tree.
    pub(super) marks: HashMap<PathBuf, orbit_studio::subflow::Mark>,
    selected_step: Option<usize>,
    text: String,
    text_focus: FocusHandle,
    /// Keys typed while the phone has focus go to the device (Record mode).
    screen_focus: FocusHandle,
    /// The window itself: has the keyboard when nothing in it does, so shortcuts always work.
    window_focus: FocusHandle,
    /// The `type` step being typed into live, if any.
    typing: Option<LiveTyping>,
    /// Text and erases waiting to go to the device, sent one request at a time.
    live_queue: std::collections::VecDeque<LiveOp>,
    live_busy: bool,
    /// The last tapped field looks like a password: typing into it records `${PASSWORD}`.
    secret_field: bool,
    /// Values of recorded secrets (`PASSWORD` → what was typed); kept in memory only and given
    /// to runs from this window. Never written to the flow file.
    secrets: BTreeMap<String, String>,
    /// The setup checklists of real devices that are not ready yet.
    setup: orbit_studio::progress::SetupProgress,
    pub run: RunView,
    run_cancel: Option<CancellationToken>,
    pub run_result: Option<FlowStatus>,
    pub status: String,
    pub metrics: UiMetrics,
    settings: settings::Page,
}

fn to_step_status(s: FlowStatus) -> StepStatus {
    match s {
        FlowStatus::Passed | FlowStatus::Flaky => StepStatus::Passed,
        FlowStatus::Failed => StepStatus::Failed,
        FlowStatus::Error => StepStatus::Error,
        FlowStatus::Skipped => StepStatus::Skipped,
        FlowStatus::Cancelled => StepStatus::Cancelled,
    }
}

impl Studio {
    pub fn new(rt: Arc<Runtime>, options: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (doc, untitled, status) = match &options.flow {
            Some(p) if p.exists() => match std::fs::read_to_string(p) {
                Ok(t) => (FlowDoc::new(t, p.clone()), false, format!("opened {}", p.display())),
                Err(e) => (
                    FlowDoc::new(FlowDoc::template("Recorded", None), p.clone()),
                    true,
                    format!("could not read {}: {e}", p.display()),
                ),
            },
            Some(p) => (
                FlowDoc::new(FlowDoc::template("Recorded", None), p.clone()),
                true,
                format!("new flow {}", p.display()),
            ),
            None => {
                (FlowDoc::new(FlowDoc::template("Recorded", None), "recorded.yaml"), true, "new flow (unsaved)".into())
            }
        };
        let steps = doc.step_count().unwrap_or(0);
        let text_focus = cx.focus_handle();
        // The explorer shows the opened flow's folder, or the folder Orbit was started in.
        let root = options
            .flow
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        Self::follow_system(window, cx);
        let look = if options.selftest { Default::default() } else { appearance::load() };
        let panels = if options.selftest { Panels::default() } else { layout::load() };
        let fleet = devices_page::Fleet::new(&options, &root);
        let mut s = Self {
            rt,
            look,
            support: options.support,
            options,
            devices: Vec::new(),
            device_problem: None,
            selected: None,
            snapshot: None,
            image: None,
            image_gen: 0,
            decoding: Default::default(),
            shown_frames: std::collections::VecDeque::new(),
            last_frame: None,
            peak_fps: 0,
            frame_hash: 0,
            tree_frame_hash: 0,
            frame_changed_at: Instant::now(),
            hurry: Arc::default(),
            finger: None,
            finger_down: false,
            scroller: Default::default(),
            scrolling: false,
            waiting: Waiting::default(),
            scans: Scans::default(),
            steps_running: 0,
            wheel: None,
            wheel_gen: 0,
            snapshot_at: None,
            busy: 0,
            screen_area: Rc::new(Cell::new(Bounds::default())),
            hover: None,
            picked: None,
            picked_key: None,
            screen_tree: Default::default(),
            tree_rows: Vec::new(),
            missing: Vec::new(),
            outlines: Vec::new(),
            outline_all: false,
            inspector_tab: Default::default(),
            tree_hover: None,
            tree_scroll: gpui::UniformListScrollHandle::new(),
            tree_focus: cx.focus_handle(),
            tree_filter_focus: cx.focus_handle(),
            tap_mark: None,
            mode: Mode::Record,
            page: Page::Explorer,
            sizes: panels,
            preview_w: Cell::new(0.),
            waking: Cell::new(None),
            root_open: true,
            type_open: false,
            ask: None,
            perf_open: false,
            perf: Default::default(),
            perf_busy: false,
            perf_since: Instant::now(),
            perf_ticks: 0,
            shooting: false,
            filming: None,
            film_busy: false,
            film_runs: false,
            save_logs: true,
            own_window: None,
            own_opening: false,
            pinned: false,
            side: side_by_side::Side::default(),
            last_run: Default::default(),
            fleet,
            results: results_page::Results::default(),
            doc_run_on: Default::default(),
            pointers: std::collections::HashMap::new(),
            last_screen: None,
            touches: 0,
            times: StepTimes::default(),
            kept: HashMap::new(),
            run_flow: None,
            run_names: HashMap::new(),
            marks: HashMap::new(),
            suggestions: None,
            picked_rows: Picked::default(),
            panel_focus: cx.focus_handle(),
            panel_scroll: gpui::ScrollHandle::new(),
            follow_output: Cell::new(true),
            panel_scrolled: Cell::new(false),
            panel_shown: Cell::new(BottomTab::Output),
            drag: None,
            menu: None,
            tree: Vec::new(),
            collapsed: std::collections::HashSet::new(),
            renaming: None,
            rename_focus: cx.focus_handle(),
            recent: orbit_studio::files::recent_projects(),
            tabs: Vec::new(),
            buf: orbit_studio::text::TextBuffer::default(),
            editor_focus: cx.focus_handle(),
            editor_scroll: gpui::ScrollHandle::new(),
            editor_area: Rc::new(Cell::new(Bounds::default())),
            char_w: Cell::new(0.),
            bar_end: std::rc::Rc::default(),
            path_w: std::rc::Rc::default(),
            bottom_h: Cell::new(panels.bottom),
            panel_w: std::rc::Rc::default(),
            tiles_h: std::rc::Rc::default(),
            tabs_scroll: gpui::ScrollHandle::new(),
            tab_seen: Default::default(),
            narrow: (false, false),
            tight: (false, false),
            over_project: false,
            text_x: Cell::new(0.),
            selecting: false,
            edit_gen: 0,
            diagnostics: Vec::new(),
            env: None,
            history: Vec::new(),
            bottom: BottomTab::Output,
            root,
            files: Vec::new(),
            file_status: std::collections::HashMap::new(),
            search: String::new(),
            search_focus: cx.focus_handle(),
            saved: Vec::new(),
            log: Vec::new(),
            last_logged: String::new(),
            opened_at: Instant::now(),
            press: None,
            doc,
            untitled,
            kept_open: Default::default(),
            open_first: false,
            own_flows: std::collections::HashSet::new(),
            dirty: false,
            step_status: vec![None; steps],
            selected_step: None,
            text: String::new(),
            text_focus,
            screen_focus: cx.focus_handle(),
            window_focus: cx.focus_handle(),
            typing: None,
            live_queue: std::collections::VecDeque::new(),
            live_busy: false,
            secret_field: false,
            secrets: BTreeMap::new(),
            setup: orbit_studio::progress::SetupProgress::default(),
            run: RunView::default(),
            run_cancel: None,
            run_result: None,
            status,
            metrics: UiMetrics::default(),
            settings: settings::Page::new(cx.focus_handle()),
        };
        s.buf.reset(&s.doc.text().replace("\r\n", "\n"));
        s.check_doc();
        if !s.untitled {
            s.tabs.push(s.doc.path().to_path_buf());
        }
        if s.options.flow.is_none() {
            s.reopen_files(cx);
        }
        // Not only when it is drawn: a covered window is not, and the next message would replace
        // this one unseen.
        cx.observe_self(|s, _| {
            s.log_status();
            s.keep_open_files();
        })
        .detach();
        s.show_look(cx);
        s.rescan(cx);
        s.save_logs = !s.keeps_files() || orbit_studio::runs::saves(&s.root);
        s.side.split = s.fleet.splits();
        if !s.fleet.choice.devices.is_empty() {
            s.look_at_devices(cx);
        }
        s.scan_files(cx);
        s.load_env(cx);
        s.start_live_loop(cx);
        s.start_warm_loop(cx);
        s.start_setup_loop(cx);
        // For the badge on Settings: is the orbit command missing or old?
        s.check_cli(cx);
        // GPUI gives quit handlers 200 ms: enough to ask each helper to finish (one local HTTP
        // request); anything slower is still killed with the process (kill_on_drop).
        cx.on_app_quit(|s, _| {
            s.empty_the_bin();
            let closing = s.close_devices();
            async move {
                let _ = closing.await;
            }
        })
        .detach();
        s
    }

    // ---------------------------------------------------------------- devices and screen

    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        let round = self.scans.begin();
        let sources = self.options.sources.clone();
        let pretend = self.options.power.clone();
        let task = self.rt.spawn(async move {
            let (mut devices, problem) = orbit_studio::session::list(&sources).await;
            devices.extend(pretend.iter().flat_map(|p| p.slots()));
            (devices, problem)
        });
        self.busy += 1;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = s.busy.saturating_sub(1);
                let answer = s.scans.answer(round);
                match result {
                    // Something came on or was turned off since: this list would undo that.
                    _ if answer == Answer::Again => {
                        s.rescan(cx);
                        return;
                    }
                    _ if answer == Answer::Drop => {}
                    Ok((mut devices, problem)) => {
                        s.scans.without_leaving(&mut devices);
                        // Keep the connection to a device that is still there: a fresh one
                        // would start a second helper next to the first (a real iPad then
                        // has two fighting over it, and neither shows the screen).
                        // One that was not ready before gets the fresh connection.
                        orbit_studio::session::keep_selected(&mut devices, s.device());
                        for d in &mut devices {
                            if !d.info.status.is_online() {
                                s.setup.went_offline(&d.info.id);
                            } else if let Some(old) =
                                s.devices.iter().find(|o| o.info.id == d.info.id && o.info.status.is_online())
                            {
                                d.driver = Arc::clone(&old.driver);
                            }
                        }
                        let before = s.device().map(|d| d.info.id.clone());
                        s.devices = devices;
                        s.watch_side(cx);
                        s.device_problem = problem;
                        // The same device, wherever it is in the new list; else a ready one, else
                        // one that is plugged in, else any (its checklist says what is missing).
                        let rank = |d: &DeviceSlot| match d.info.status {
                            DeviceStatus::Online => 0,
                            DeviceStatus::Offline => 2,
                            _ => 1,
                        };
                        s.selected = before
                            .as_ref()
                            .and_then(|id| s.devices.iter().position(|d| d.info.id == *id))
                            .or_else(|| (0..s.devices.len()).min_by_key(|i| rank(&s.devices[*i])));
                        let now = s.device().map(|d| d.info.id.clone());
                        if now != before || s.device().is_some_and(|d| !d.info.status.is_online()) {
                            s.snapshot = None;
                            s.drop_image(cx);
                        }
                        s.refresh(cx);
                    }
                    Err(e) => s.status = format!("device scan failed: {e}"),
                }
                if s.page == Page::Devices {
                    s.look_at_devices(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn device(&self) -> Option<&DeviceSlot> {
        self.selected.and_then(|i| self.devices.get(i))
    }

    pub fn select_device(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.selected != Some(i) {
            // A finger still down is lifted from the device it is on.
            if std::mem::take(&mut self.finger_down) {
                self.touch([(FingerPhase::Up, 0.5, 0.5)]);
            }
            self.press = None;
            // Beside each other, every device keeps the picture it has.
            let old = self.device().map(|d| d.info.id.clone());
            let kept = if self.side.open { self.image.take() } else { None };
            self.selected = Some(i);
            self.waiting.clear();
            self.snapshot = None;
            self.drop_image(cx);
            self.image = self.device().map(|d| d.info.id.clone()).and_then(|id| self.side.pictures.remove(&id));
            if let (Some(id), Some(picture)) = (old, kept)
                && let Some((older, _)) = self.side.pictures.insert(id, picture)
            {
                cx.drop_image(older, None);
            }
            self.hover = None;
            self.picked = None;
            self.picked_key = None;
            self.rebuild_tree();
            self.refresh(cx);
        }
    }

    fn drop_image(&mut self, cx: &mut Context<Self>) {
        self.tap_mark = None;
        // Screenshots are cached by the window's asset store; drop each one we replace, or a
        // long session would keep every frame in memory.
        self.image_gen += 1; // a picture being decoded is of the old screen
        self.decoding.clear();
        if let Some((old, _)) = self.image.take() {
            cx.drop_image(old, None);
        }
    }

    /// Fetch a new screenshot and element tree, unless one is already being fetched.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(driver) = self.device().map(|d| Arc::clone(&d.driver)) else { return };
        if self.busy > 0 || !self.can_read_screen() {
            return;
        }
        self.busy += 1;
        self.tree_frame_hash = self.frame_hash;
        let asked = self.device().map(|d| d.info.id.clone());
        // During setup the helper may start for minutes (giving up here does not end that):
        // look again often instead of waiting.
        let limit = Duration::from_secs(if self.showing_setup() { 5 } else { 30 });
        self.hurry = Arc::default();
        let task = self.rt.spawn(orbit_studio::session::tree(driver, limit, Arc::clone(&self.hurry)));
        cx.spawn(async move |this, cx| {
            let snap = task.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = s.busy.saturating_sub(1);
                // Another device may have been selected meanwhile: this is not its screen.
                if let (Ok(snap), Some(id)) = (snap, &asked)
                    && s.device().is_some_and(|d| d.info.id == *id)
                {
                    s.setup.screen_read(id, snap.hierarchy.as_ref().err().map(String::as_str));
                    s.set_snapshot(snap, cx);
                }
                s.next_input(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_snapshot(&mut self, snap: Snapshot, cx: &mut Context<Self>) {
        if let Some(png) = snap.png.clone().filter(|p| p.len() > 100) {
            let hash = hash_bytes(&png);
            let frame = orbit_driver::Frame { bytes: png, format: orbit_driver::FrameFormat::Png };
            self.show_frame(frame, hash, cx);
        }
        if let Err(e) = &snap.hierarchy {
            self.status = format!("screen picture only: {e}");
        }
        if let (Ok(h), Some(d)) = (&snap.hierarchy, self.device())
            && h.screen.width > 0
        {
            self.last_screen = Some((d.info.id.clone(), h.screen));
        }
        self.snapshot = Some(snap);
        self.waking.set(None);
        self.snapshot_at = Some(Instant::now());
        self.hover = None;
        self.keep_pick();
    }

    /// Show a new picture without a blank frame: the old one stays until the new one is
    /// decoded (off the UI thread); an unchanged picture is not decoded again.
    fn show_frame(&mut self, frame: orbit_driver::Frame, hash: u64, cx: &mut Context<Self>) {
        if self.image.as_ref().is_some_and(|(_, old)| *old == hash) {
            return;
        }
        if let Some(frame) = self.decoding.offer(hash, frame) {
            self.decode(frame, hash, cx);
        }
    }

    fn decode(&mut self, frame: orbit_driver::Frame, hash: u64, cx: &mut Context<Self>) {
        let generation = self.image_gen;
        let svg = cx.svg_renderer();
        let decode = cx.background_executor().spawn(async move { picture_of(frame, svg) });
        cx.spawn(async move |this, cx| {
            let decoded = decode.await;
            let _ = this.update(cx, |s, cx| {
                if s.image_gen != generation {
                    if let Some(decoded) = decoded {
                        cx.drop_image(decoded, None);
                    }
                    return;
                }
                if let Some((hash, frame)) = s.decoding.done() {
                    s.decode(frame, hash, cx);
                }
                let Some(decoded) = decoded else { return };
                if let Some(mark) = &mut s.tap_mark {
                    mark.screen_changed();
                }
                if let Some((old, _)) = s.image.replace((decoded, hash)) {
                    cx.drop_image(old, None);
                }
                let now = Instant::now();
                s.shown_frames.push_back(now);
                s.last_frame = Some(now);
                while s.shown_frames.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(1)) {
                    s.shown_frames.pop_front();
                }
                let recent =
                    s.shown_frames.iter().filter(|t| now.duration_since(**t) <= Duration::from_millis(300)).count();
                s.peak_fps = s.peak_fps.max(recent * 10 / 3);
                cx.notify();
            });
        })
        .detach();
    }

    /// A new live-preview frame arrived: show it; read the tree again when the picture changed.
    fn take_frame(&mut self, frame: orbit_driver::Frame, hash: u64, cx: &mut Context<Self>) {
        if frame.bytes.len() <= 100 {
            return; // simulated phones draw a wireframe instead
        }
        if hash != self.frame_hash {
            self.frame_hash = hash;
            self.frame_changed_at = Instant::now();
        }
        self.show_frame(frame, hash, cx);
        // Outlines follow a screen that keeps moving, too. Using the device needs none, and
        // reading the tree makes the app on the device stutter: there it waits for a still screen.
        let tree_age = self.snapshot_at.map_or(Duration::MAX, |t| t.elapsed());
        if self.mode != Mode::Interact && tree_age > Duration::from_millis(600) {
            self.read_changed_screen(cx);
        }
    }

    /// Read the tree again if the screen changed since.
    fn read_changed_screen(&mut self, cx: &mut Context<Self>) {
        if self.frame_hash != self.tree_frame_hash && self.run_cancel.is_none() && !self.touching() {
            self.refresh(cx);
        }
    }

    /// Frames per second actually shown over the last second.
    pub fn fps(&self) -> usize {
        let now = Instant::now();
        self.shown_frames.iter().filter(|t| now.duration_since(**t) <= Duration::from_secs(1)).count()
    }

    fn hierarchy(&self) -> Option<&Hierarchy> {
        self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().ok())
    }

    /// Keep the helpers of the other running simulators ready, so that switching to one or
    /// running on it does not wait for its start.
    fn start_warm_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                // Not in the way of a run, nor before the selected device shows its screen.
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let job = this.update(cx, |s, _| {
                    if s.snapshot.is_none() || s.run_cancel.is_some() {
                        return None;
                    }
                    let devices = orbit_studio::session::to_warm(&s.devices, s.device());
                    (!devices.is_empty()).then(|| s.rt.spawn(orbit_studio::session::warm_up(devices)))
                });
                match job {
                    Err(_) => break,
                    Ok(None) => continue,
                    Ok(Some(job)) => {
                        let _ = job.await;
                    }
                }
                cx.background_executor().timer(orbit_studio::session::WARM_EVERY).await;
            }
        })
        .detach();
    }

    /// Pictures as fast as the device gives them: one request at a time, back to back (an iOS
    /// simulator's request waits for the next picture, up to 60 a second; others answer at once, so those
    /// are spaced, see `session::picture_gap`). The
    /// tree is read every 5 s even when the picture did not change.
    fn start_live_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let started = Instant::now();
                let job = this.update(cx, |s, _| {
                    let driver = s.device().filter(|_| s.can_read_screen()).map(|d| Arc::clone(&d.driver))?;
                    let running = s.run_cancel.is_some();
                    Some((
                        s.rt.spawn(async move {
                            let (frame, _) = orbit_studio::session::frame(driver, Duration::from_secs(10)).await?;
                            Ok::<_, String>((hash_bytes(&frame.bytes), frame))
                        }),
                        s.device().map(|d| d.info.id.clone()),
                        running,
                    ))
                });
                let Ok(job) = job else { break };
                let Some((task, device, running)) = job else {
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    continue;
                };
                let result = task.await;
                let shown = this.update(cx, |s, cx| {
                    let failed = Duration::from_millis(500);
                    let Some(id) = device.filter(|id| s.device().is_some_and(|d| d.info.id == *id)) else {
                        return failed;
                    };
                    match result {
                        Ok(Ok((hash, frame))) => {
                            let streamed = matches!(frame.format, orbit_driver::FrameFormat::Bgra { .. });
                            s.setup.screen_read(&id, None);
                            s.take_frame(frame, hash, cx);
                            orbit_studio::session::picture_gap(orbit_studio::session::PictureUse {
                                streamed,
                                running,
                                apart: s.device().is_some_and(|d| d.driver.pictures_apart()),
                                touching: s.touching(),
                                since_change: s.frame_changed_at.elapsed(),
                            })
                        }
                        Ok(Err(e)) => {
                            s.setup.screen_read(&id, Some(&e));
                            failed
                        }
                        Err(_) => failed,
                    }
                });
                let Ok(gap) = shown else { break };
                if let Some(rest) = gap.checked_sub(started.elapsed()) {
                    cx.background_executor().timer(rest).await;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let alive = this.update(cx, |s, cx| {
                    let stale = s.snapshot_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5));
                    if s.run_cancel.is_none() && stale && !s.touching() {
                        s.refresh(cx);
                    } else if s.frame_changed_at.elapsed() > Duration::from_millis(250) {
                        s.read_changed_screen(cx);
                    }
                    if let Some(e) = s.finger.as_ref().and_then(|(_, f)| f.problem()) {
                        s.status = format!("the touch did not reach the device: {e}");
                        cx.notify();
                    }
                    s.next_input(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------- geometry

    /// The device's screen size. It comes from the element tree; when that could not be read (a
    /// slow device), the picture still shows, at its own proportions.
    fn screen_size(&self) -> Option<(f32, f32)> {
        let size = self.hierarchy().map(|h| h.screen).filter(|s| s.width > 0).or_else(|| {
            let (img, _) = self.image.as_ref()?;
            let sz = img.size(0);
            let (w, h) = (i32::from(sz.width), i32::from(sz.height));
            (w > 0 && h > 0).then(|| orbit_core::Size::new(w, h))
        })?;
        Some((size.width as f32, size.height as f32))
    }

    /// Where the device picture goes inside the screen area: (origin, scale).
    fn fit(&self) -> Option<(GPoint<Pixels>, f32, f32, f32)> {
        let (dw, dh) = self.screen_size()?;
        let area = self.screen_area.get();
        let (aw, ah) = (f32::from(area.size.width) - 24.0, f32::from(area.size.height) - 24.0);
        if aw <= 0.0 || ah <= 0.0 {
            return None;
        }
        let scale = (aw / dw).min(ah / dh);
        let (w, hgt) = (dw * scale, dh * scale);
        let origin = gpui::point(px((aw - w) / 2.0 + 12.0), px((ah - hgt) / 2.0 + 12.0));
        Some((origin, scale, w, hgt))
    }

    /// The size of the screen in the units touches are sent in: from the element tree, or from
    /// the last one this device gave.
    fn touch_size(&self) -> Option<orbit_core::Size> {
        let known = || {
            let (id, size) = self.last_screen.as_ref()?;
            (self.device()?.info.id == *id).then_some(*size)
        };
        self.hierarchy().map(|h| h.screen).filter(|s| s.width > 0).or_else(known)
    }

    /// Window position → device pixel, if it is on the picture.
    fn device_point(&self, pos: GPoint<Pixels>) -> Option<Point> {
        let (origin, scale, w, h) = self.fit()?;
        let area = self.screen_area.get().origin;
        let x = f32::from(pos.x) - f32::from(area.x) - f32::from(origin.x);
        let y = f32::from(pos.y) - f32::from(area.y) - f32::from(origin.y);
        if x < 0.0 || y < 0.0 || x > w || y > h {
            return None;
        }
        if self.hierarchy().is_none() {
            // Without the element tree the picture is in image pixels. Using the device by hand
            // only needs the screen's size, which an earlier read gave.
            let known = self.touch_size().filter(|_| self.mode == Mode::Interact)?;
            let (iw, ih) = self.screen_size()?;
            return orbit_studio::direct::on_screen(x / w, y / h, orbit_core::Size::new(iw as i32, ih as i32), known);
        }
        Some(Point::new((x / scale).round() as i32, (y / scale).round() as i32))
    }

    // ---------------------------------------------------------------- mouse

    fn on_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A click that only brings the window to the front must not tap the phone. During a
        // self-test, real mouse input is ignored so it cannot change what is recorded.
        if ev.first_mouse || self.options.selftest {
            self.press = None;
            return;
        }
        // Keys now go to the phone (see `on_screen_key`).
        self.screen_focus.focus(window, cx);
        if let Some((x, y)) = self.screen_part(ev.position, false)
            && self.can_touch_live()
        {
            self.finger_down = true;
            self.touch([(FingerPhase::Down, x, y)]);
            return;
        }
        self.press = self.device_point(ev.position).map(|p| (p, Instant::now()));
    }

    fn on_move(&mut self, ev: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let t = Instant::now();
        if self.finger_down {
            if ev.pressed_button == Some(gpui::MouseButton::Left) {
                let at = self.screen_part(ev.position, true);
                self.touch(at.map(|(x, y)| (FingerPhase::Move, x, y)));
            } else {
                self.lift_finger(ev.position);
            }
            return;
        }
        let hover = match (self.device_point(ev.position), self.hierarchy()) {
            // Using the device: no outlines in the way.
            _ if self.mode == Mode::Interact => None,
            (Some(p), Some(h)) => orbit_studio::element_at(h, p),
            _ => None,
        };
        if hover != self.hover {
            self.hover = hover;
            cx.notify();
        }
        self.metrics.handler("hover", t.elapsed());
    }

    fn on_up(&mut self, ev: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let t = Instant::now();
        self.lift_finger(ev.position);
        let Some((start, at)) = self.press.take() else { return };
        let end = self.device_point(ev.position).unwrap_or(start);
        let held = at.elapsed();
        let moved = (end.x - start.x).abs() + (end.y - start.y).abs() > 0;
        let gesture = if moved {
            Gesture::Swipe {
                from: start,
                to: end,
                duration: held.clamp(Duration::from_millis(100), Duration::from_secs(2)),
            }
        } else if held > orbit_studio::record::LONG_PRESS {
            Gesture::LongPress(start, held)
        } else {
            Gesture::Tap(start)
        };
        let gesture = self.touch_size().map_or(gesture, |s| gesture.steadied(s));
        self.gesture(start, gesture, cx);
        self.metrics.handler("record", t.elapsed());
    }

    /// A click, long press or drag on the phone, begun at `start`.
    pub fn gesture(&mut self, start: Point, gesture: Gesture, cx: &mut Context<Self>) {
        match self.mode {
            Mode::Inspect => {
                let idx = self.hierarchy().and_then(|h| orbit_studio::element_at(h, start));
                self.pick_element(idx, cx);
            }
            Mode::Record => self.record_gesture(gesture, cx),
            Mode::Interact => self.take_input(Input::Direct(Direct::Gesture(gesture)), cx),
        }
    }

    /// Where on the device's screen this is, in parts of it. `near`: outside, the closest edge.
    fn screen_part(&self, pos: GPoint<Pixels>, near: bool) -> Option<(f32, f32)> {
        let (origin, _, w, h) = self.fit()?;
        let area = self.screen_area.get().origin;
        let x = f32::from(pos.x - area.x - origin.x) / w;
        let y = f32::from(pos.y - area.y - origin.y) / h;
        let inside = (0. ..1.).contains(&x) && (0. ..1.).contains(&y);
        (near || inside).then(|| (x.clamp(0., 1.), y.clamp(0., 1.)))
    }

    /// Using the device by hand, with nothing else going on there, and it takes live touches.
    fn can_touch_live(&self) -> bool {
        self.mode == Mode::Interact
            && self.run_cancel.is_none()
            && self.steps_running == 0
            && self.waiting.is_empty()
            && !self.live_busy
            && self.live_queue.is_empty()
            && self.device().is_some_and(|d| d.driver.has_finger())
    }

    /// A finger is on the device right now.
    fn touching(&self) -> bool {
        self.finger_down || self.scrolling
    }

    fn touch(&mut self, events: impl IntoIterator<Item = orbit_studio::finger::Event>) {
        let Some((driver, id)) = self.device().map(|d| (Arc::clone(&d.driver), d.info.id.clone())) else { return };
        if self.finger.as_ref().is_none_or(|(on, _)| *on != id) {
            self.finger = Some((id, orbit_studio::finger::Finger::start(self.rt.handle(), driver)));
        }
        self.hurry.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some((_, f)) = &self.finger {
            f.send(events);
        }
    }

    fn lift_finger(&mut self, pos: GPoint<Pixels>) {
        if std::mem::take(&mut self.finger_down) {
            let at = self.screen_part(pos, true).unwrap_or((0.5, 0.5));
            self.touch([(FingerPhase::Up, at.0, at.1)]);
        }
    }

    /// Drag the page by (`dx`, `dy`), in parts of the screen; a moment without more ends it.
    pub fn scroll_live(&mut self, over: (f32, f32), dx: f32, dy: f32, cx: &mut Context<Self>) {
        let events = self.scroller.wheel(over, dx, dy);
        self.touch(events);
        self.scrolling = true;
        self.wheel_gen += 1;
        let generation = self.wheel_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(90)).await;
            let _ = this.update(cx, |s, _| {
                if s.wheel_gen == generation {
                    s.scrolling = false;
                    let up = s.scroller.end();
                    s.touch(up);
                }
            });
        })
        .detach();
    }

    /// Scrolling over the phone scrolls the device, live where it can. Otherwise the deltas of one scroll are gathered
    /// and sent as one swipe once the wheel or trackpad stops (and recorded in Record mode).
    fn on_wheel(&mut self, ev: &gpui::ScrollEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.options.selftest {
            return;
        }
        let Some(at) = self.device_point(ev.position) else { return };
        let Some((_, scale, _, _)) = self.fit() else { return };
        let d = ev.delta.pixel_delta(px(24.));
        cx.stop_propagation();
        if self.scrolling || self.can_touch_live() {
            let (Some(over), Some((_, _, w, h))) = (self.screen_part(ev.position, true), self.fit()) else { return };
            return self.scroll_live(over, f32::from(d.x) / w, f32::from(d.y) / h, cx);
        }
        let (dx, dy) = (f32::from(d.x) / scale, f32::from(d.y) / scale);
        let (start, sx, sy) = self.wheel.unwrap_or((at, 0., 0.));
        self.wheel = Some((start, sx + dx, sy + dy));
        self.wheel_gen += 1;
        let generation = self.wheel_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(160)).await;
            let _ = this.update(cx, |s, cx| {
                if s.wheel_gen == generation {
                    s.flush_wheel(cx);
                }
            });
        })
        .detach();
    }

    fn flush_wheel(&mut self, cx: &mut Context<Self>) {
        let Some((from, dx, dy)) = self.wheel.take() else { return };
        let Some(size) = self.touch_size() else { return };
        let Some((from, to)) = orbit_studio::record::wheel_swipe(from, dx, dy, size) else { return };
        let duration = Duration::from_millis(250);
        match self.mode {
            Mode::Record => self.record_gesture(Gesture::Swipe { from, to, duration }, cx),
            Mode::Interact | Mode::Inspect => {
                self.take_input(Input::Direct(Direct::Gesture(Gesture::Swipe { from, to, duration })), cx);
            }
        }
    }

    // ---------------------------------------------------------------- recording and steps

    pub fn record_gesture(&mut self, g: Gesture, cx: &mut Context<Self>) {
        self.take_input(Input::Gesture(g), cx);
    }

    /// Handle an input after everything the user did before it.
    fn take_input(&mut self, input: Input, cx: &mut Context<Self>) {
        let by_hand = matches!(input, Input::Direct(_));
        self.waiting.push(input);
        self.next_input(cx);
        if !by_hand && !self.waiting.is_empty() {
            self.status = format!("waiting for the phone: {} more to do, in order", self.waiting.len());
        }
        cx.notify();
    }

    /// Go on with what the user did, as far as the device is ready for it.
    fn next_input(&mut self, cx: &mut Context<Self>) {
        loop {
            let now = Activity {
                step: self.steps_running > 0,
                reading: self.busy > 0,
                typing: self.live_busy || !self.live_queue.is_empty(),
                // The picture streams faster than the tree is read: when the screen changed
                // since, read it again first, so the selector names what the user clicked.
                stale: self.image.is_some() && self.frame_hash != self.tree_frame_hash,
            };
            match self.waiting.next(now) {
                Next::Wait => return,
                Next::ReadScreen => self.refresh(cx),
                Next::Do(Input::Gesture(g)) => self.record_now(g, cx),
                Next::Do(Input::Key(name, text)) => self.key_now(&name, text, cx),
                Next::Do(Input::Direct(d)) => self.do_now(d, cx),
                Next::Do(Input::Step(snippet)) => self.add_and_run_now(&snippet, cx),
            }
        }
    }

    /// Do something by hand on the device. Nothing is added to the flow.
    fn do_now(&mut self, what: Direct, cx: &mut Context<Self>) {
        let Some((driver, id)) = self.device().map(|d| (Arc::clone(&d.driver), d.info.id.clone())) else { return };
        match what {
            Direct::Type(text) => {
                self.live_queue.push_back(LiveOp::Type(text));
                return self.pump_live(cx);
            }
            Direct::Erase(n) => {
                self.live_queue.push_back(LiveOp::Erase(n));
                return self.pump_live(cx);
            }
            Direct::Gesture(g) => {
                use orbit_core::TouchKind as T;
                let (kind, at, to, took) = match g {
                    Gesture::Tap(p) => (T::Tap, p, None, Duration::ZERO),
                    Gesture::LongPress(p, hold) => (T::LongPress, p, None, hold),
                    Gesture::Swipe { from, to, duration } => (T::Swipe, from, Some(to), duration),
                };
                let size = self.touch_size();
                self.pointers.insert(id, (Pointer::new(kind, at, to, took, Instant::now()), size));
            }
            _ => {}
        }
        self.steps_running += 1;
        // Installing a large app takes minutes; everything else is quick.
        let limit = Duration::from_secs(if matches!(what, Direct::Install(_)) { 600 } else { 20 });
        let task = self.rt.spawn(orbit_studio::direct::perform(driver, what, limit));
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.steps_running = s.steps_running.saturating_sub(1);
                match r {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => s.status = e,
                    Err(e) => s.status = format!("the action stopped: {e}; try it again"),
                }
                s.next_input(cx);
                s.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Use the device, and add the step for it when recording.
    fn step_or_direct(&mut self, snippet: &str, direct: Direct, cx: &mut Context<Self>) {
        if self.mode == Mode::Record {
            self.add_and_run(snippet, cx);
        } else {
            self.take_input(Input::Direct(direct), cx);
        }
    }

    /// The app in front of the device, from the last read of its screen.
    pub(super) fn front_app(&self) -> Option<String> {
        self.hierarchy()
            .and_then(|h| h.foreground_package())
            .filter(|p| {
                !matches!(
                    *p,
                    "com.apple.springboard" | "com.android.launcher3" | "com.google.android.apps.nexuslauncher"
                )
            })
            .map(str::to_string)
    }

    /// A device action from the Controls menu: a step in Record, done at once otherwise.
    pub fn device_control(&mut self, c: menu::Control, window: &mut Window, cx: &mut Context<Self>) {
        use menu::Control;
        use orbit_flow::edit::yaml_scalar;
        match c {
            Control::AskLink | Control::AskLocation => {
                self.ask = Some(if c == Control::AskLink { Ask::Link } else { Ask::Location });
                self.text.clear();
                self.type_open = true;
                self.page = Page::Explorer;
                self.text_focus.focus(window, cx);
            }
            Control::RealLocation => self.step_or_direct("set_location: off", Direct::Location(None), cx),
            Control::Appearance(dark) => {
                let snippet = format!("appearance: {}", if dark { "dark" } else { "light" });
                self.step_or_direct(&snippet, Direct::Appearance(dark), cx);
            }
            Control::Background => {
                if let Some(app) = self.front_app() {
                    let away = Duration::from_secs(5);
                    self.step_or_direct("background: 5s", Direct::Background { app, away }, cx);
                }
            }
            Control::Uninstall => {
                if let Some(app) = self.front_app() {
                    self.step_or_direct(&format!("uninstall: {}", yaml_scalar(&app)), Direct::Uninstall(app), cx);
                }
            }
            Control::Install => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    // An iOS simulator app is a folder (`.app`).
                    directories: true,
                    multiple: false,
                    prompt: Some("Install".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await
                        && let Some(path) = paths.into_iter().next()
                    {
                        let _ = this.update(cx, |s, cx| {
                            // In the flow, a path next to it is written relative to it.
                            let shown = s
                                .doc
                                .path()
                                .parent()
                                .and_then(|dir| path.strip_prefix(dir).ok())
                                .unwrap_or(&path)
                                .to_string_lossy()
                                .into_owned();
                            s.step_or_direct(&format!("install: {}", yaml_scalar(&shown)), Direct::Install(path), cx);
                        });
                    }
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Answer the box that asks for a link or a location, as typing and Enter would (self-test).
    pub fn answer_ask(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text = text.to_string();
        self.submit_ask(cx);
    }

    /// Enter in the box that asked for a link or a location.
    fn submit_ask(&mut self, cx: &mut Context<Self>) {
        use orbit_flow::edit::yaml_scalar;
        let Some(ask) = self.ask else { return };
        let text = self.text.trim().to_string();
        match ask {
            Ask::Link => {
                if !text.contains(':') {
                    self.status = "a link needs its scheme: https://example.com or myapp://home".into();
                    return;
                }
                self.step_or_direct(&format!("open_link: {}", yaml_scalar(&text)), Direct::OpenLink(text), cx);
            }
            Ask::Location => {
                let at = text
                    .split_once(',')
                    .and_then(|(a, b)| a.trim().parse::<f64>().ok().zip(b.trim().parse::<f64>().ok()))
                    .filter(|(lat, lon)| (-90.0..=90.0).contains(lat) && (-180.0..=180.0).contains(lon));
                let Some((lat, lon)) = at else {
                    self.status = "write the location as latitude, longitude: 23.8103, 90.4125".into();
                    return;
                };
                let snippet = format!("set_location: {{ lat: {lat}, lon: {lon} }}");
                self.step_or_direct(&snippet, Direct::Location(Some((lat, lon))), cx);
            }
        }
        self.ask = None;
        self.text.clear();
        self.type_open = false;
        cx.notify();
    }

    fn hide_keyboard(&mut self, cx: &mut Context<Self>) {
        self.step_or_direct("hide_keyboard", Direct::HideKeyboard, cx);
    }

    /// Turn the device's screen. Flows have no step for it, so a recording says so.
    pub fn rotate(&mut self, cx: &mut Context<Self>) {
        self.status = if self.mode == Mode::Record {
            "turning the screen (not recorded: a flow cannot turn it)".into()
        } else {
            "turning the screen; an app made for one direction keeps it".into()
        };
        self.take_input(Input::Direct(Direct::Rotate), cx);
    }

    /// Save a full-quality picture in the project and copy it. When recording, the flow gets a
    /// `screenshot` step too.
    pub fn take_screenshot(&mut self, extent: orbit_studio::shot::Extent, cx: &mut Context<Self>) {
        let Some((driver, name)) = self.device().map(|d| (Arc::clone(&d.driver), d.info.name.clone())) else { return };
        if self.shooting {
            return;
        }
        use orbit_studio::shot::Extent;
        self.shooting = true;
        self.status = match extent {
            Extent::Screen => "taking a screenshot".into(),
            Extent::Page => "taking a picture of the whole page: the device scrolls down by itself".into(),
        };
        // What is done by hand meanwhile waits: it would end up in the picture.
        self.steps_running += 1;
        let root = self.root.clone();
        let task = self.rt.spawn(async move {
            orbit_studio::shot::take(driver, extent, &root, &name, Duration::from_secs(20)).await
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.shooting = false;
                s.steps_running = s.steps_running.saturating_sub(1);
                s.status = match r {
                    Ok(Ok(shot)) => {
                        let picture = gpui::Image::from_bytes(gpui::ImageFormat::Png, shot.png);
                        cx.write_to_clipboard(gpui::ClipboardItem::new_image(&picture));
                        let note = shot.note.map(|n| format!(" ({n})")).unwrap_or_default();
                        let text = format!("screenshot copied and saved: {}{note}", shot.file.display());
                        s.saved.push(shot.file);
                        text
                    }
                    Ok(Err(e)) => e,
                    Err(e) => format!("the screenshot stopped: {e}; try it again"),
                };
                if s.mode == Mode::Record {
                    s.add_and_run("screenshot", cx);
                }
                s.next_input(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Start a video of the selected device, or stop and save the one being recorded. When
    /// recording a flow, it gets `start_video` and `stop_video` steps too.
    pub fn toggle_film(&mut self, cx: &mut Context<Self>) {
        if self.film_busy {
            return;
        }
        if let Some(f) = self.filming.take() {
            self.film_busy = true;
            self.status = "saving the video".into();
            let root = self.root.clone();
            let task = self.rt.spawn(async move { orbit_studio::clip::save(f.film, &root, &f.device).await });
            self.note_film_step("stop_video", cx);
            cx.spawn(async move |this, cx| {
                let r = task.await;
                let _ = this.update(cx, |s, cx| {
                    s.film_busy = false;
                    s.status = match r {
                        Ok(Ok(files)) => s.video_saved(files),
                        Ok(Err(e)) => e,
                        Err(e) => format!("the video was not saved: {e}; record it again"),
                    };
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let Some((driver, device)) = self.device().map(|d| (Arc::clone(&d.driver), d.info.name.clone())) else {
            return;
        };
        self.film_busy = true;
        self.status = "starting the video".into();
        let task = self.rt.spawn(async move { driver.film().await });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let started = this.update(cx, |s, cx| {
                s.film_busy = false;
                cx.notify();
                match r {
                    Ok(Ok(film)) => {
                        s.filming = Some(Filming { film, device, since: Instant::now() });
                        s.status = "recording a video: press the button again to save it".into();
                        s.note_film_step("start_video", cx);
                        true
                    }
                    Ok(Err(e)) => {
                        s.status = format!("no video: {e}");
                        false
                    }
                    Err(e) => {
                        s.status = format!("the video did not start: {e}; try again");
                        false
                    }
                }
            });
            // The time under the button.
            let mut go_on = started.unwrap_or(false);
            while go_on {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                go_on = this
                    .update(cx, |s, cx| {
                        cx.notify();
                        s.filming.is_some()
                    })
                    .unwrap_or(false);
            }
        })
        .detach();
        cx.notify();
    }

    /// Not run now: the button has done it.
    fn note_film_step(&mut self, step: &str, cx: &mut Context<Self>) {
        if self.mode == Mode::Record
            && self.doc.step_count().unwrap_or(0) > 0
            && self.insert_step(step, cx).is_some()
            && !self.untitled
        {
            self.save(cx);
        }
    }

    /// Box the element an action hit, and draw again when the box is due to go.
    fn mark_tap(&mut self, target: Option<DBounds>, cx: &mut Context<Self>) {
        self.tap_mark = target.map(|b| TapMark::new(b, Instant::now()));
        if self.tap_mark.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            for wait in [TapMark::AT_LEAST, TapMark::AT_MOST.saturating_sub(TapMark::AT_LEAST)] {
                cx.background_executor().timer(wait).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn record_now(&mut self, g: Gesture, cx: &mut Context<Self>) {
        let Some(h) = self.hierarchy() else {
            self.status = "cannot record yet: the screen has not been read (wait for it, or press Refresh)".into();
            cx.notify();
            return;
        };
        let rec = orbit_studio::record(h, g);
        self.secret_field = match g {
            Gesture::Tap(p) => orbit_studio::element_at(h, p).and_then(|i| h.nodes.get(i)).is_some_and(looks_secret),
            _ => false,
        };
        self.typing = None;
        self.mark_tap(rec.target, cx);
        if let Some(w) = &rec.warning {
            self.status = format!("warning: {w}");
        }
        self.add_and_run_now(&rec.snippet, cx);
    }

    /// If the flow is still an empty untitled template, give it the app on screen.
    fn adopt_app(&mut self) {
        if self.untitled
            && self.doc.step_count().unwrap_or(1) == 0
            && let Some(pkg) = self.hierarchy().and_then(|h| h.foreground_package().map(str::to_string))
            && !self.doc.text().contains("\napp:")
        {
            self.doc = FlowDoc::new(FlowDoc::template("Recorded", Some(&pkg)), self.doc.path().to_path_buf());
        }
    }

    /// The first action recorded into an example goes to a copy of it, so the example stays as
    /// it is. Returns false when the copy could not be made (then nothing may be recorded).
    fn leave_example(&mut self, cx: &mut Context<Self>) -> bool {
        if self.untitled || !orbit_studio::files::is_example(self.doc.path()) {
            return true;
        }
        // A flow started empty here has nothing to protect, then or later.
        if self.own_flows.contains(self.doc.path()) || self.doc.step_count().is_ok_and(|n| n == 0) {
            self.own_flows.insert(self.doc.path().to_path_buf());
            return true;
        }
        let text = self.doc.text();
        match orbit_studio::files::copy_for_recording(self.doc.path(), &text) {
            Ok(copy) => {
                let note = format!("recording into {}: the example stays as it is", copy.display());
                self.push_log(note, crate::theme::MUTED);
                self.doc = FlowDoc::new(text, copy.clone());
                self.own_flows.insert(copy.clone());
                self.tabs.push(copy);
                self.dirty = false;
                self.scan_files(cx);
                true
            }
            Err(e) => {
                self.status = e;
                cx.notify();
                false
            }
        }
    }

    pub fn add_and_run(&mut self, snippet: &str, cx: &mut Context<Self>) {
        self.take_input(Input::Step(snippet.to_string()), cx);
    }

    fn add_and_run_now(&mut self, snippet: &str, cx: &mut Context<Self>) {
        if !self.leave_example(cx) {
            return;
        }
        self.adopt_app();
        // A recording must replay from a known screen. If the first step is not `launch`, start
        // the app fresh first and drop this gesture: it was aimed at a screen that a replay
        // would never see.
        if self.doc.step_count().unwrap_or(1) == 0 && !snippet.trim_start().starts_with("launch") {
            match self.doc.insert(0, "launch") {
                Ok(_) => {
                    // What was done after it was aimed at the old screen, too.
                    self.waiting.clear();
                    self.step_status = vec![None];
                    self.times.reset(1);
                    self.selected_step = Some(0);
                    self.dirty = true;
                    if !self.untitled {
                        self.save(cx);
                    }
                    self.run_step(0, cx);
                    self.status = "Added step 1 `launch` and restarted the app, so the recording replays from a \
                                   known screen. Repeat that action on the fresh screen."
                        .into();
                }
                Err(e) => self.status = format!("could not add `launch`: {e}"),
            }
            cx.notify();
            return;
        }
        let at = self.selected_step.map_or_else(|| self.doc.step_count().unwrap_or(0), |i| i + 1);
        match self.doc.insert(at, snippet) {
            Ok(i) => {
                self.step_status.insert(i.min(self.step_status.len()), None);
                self.times.insert(i);
                self.selected_step = Some(i);
                self.dirty = true;
                self.status = format!("added step {}: {}", i + 1, snippet.lines().next().unwrap_or(""));
                if !self.untitled {
                    self.save(cx);
                }
                self.run_step(i, cx);
            }
            Err(e) => self.status = format!("not added: {e}"),
        }
        cx.notify();
    }

    pub fn run_step(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(driver) = self.device().map(|d| Arc::clone(&d.driver)) else {
            self.status = "no device selected".into();
            return;
        };
        let Ok(snippet) = self.doc.step_text(i) else { return };
        let text = self.doc.text();
        let path = self.doc.path().to_path_buf();
        let cancel = CancellationToken::new();
        self.busy += 1;
        self.steps_running += 1;
        let began = Instant::now();
        self.times.start(i, began);
        self.count_up(cx);
        let secrets = self.secrets.clone();
        let task =
            self.rt.spawn(async move { orbit_studio::run_step(driver, &text, &path, &snippet, secrets, cancel).await });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = s.busy.saturating_sub(1);
                s.steps_running = s.steps_running.saturating_sub(1);
                let status = match r {
                    Ok(Ok(res)) => {
                        let status = to_step_status(res.status);
                        if let Some(m) = &res.message {
                            let failed = matches!(status, StepStatus::Failed | StepStatus::Error);
                            s.status = format!("step {}{}: {m}", i + 1, if failed { " failed" } else { "" });
                        }
                        Some(status)
                    }
                    Ok(Err(e)) => {
                        s.status = e.to_string();
                        Some(StepStatus::Error)
                    }
                    Err(e) => {
                        s.status = format!("step task failed: {e}");
                        Some(StepStatus::Error)
                    }
                };
                if let Some(slot) = s.step_status.get_mut(i) {
                    *slot = status;
                }
                s.times.finish(i, began.elapsed());
                s.snapshot_at = None;
                s.last_frame = None;
                s.refresh(cx);
                s.next_input(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_step(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.selected_step else { return };
        match self.doc.remove(i) {
            Ok(()) => {
                if i < self.step_status.len() {
                    self.step_status.remove(i);
                }
                self.times.remove(i);
                let n = self.doc.step_count().unwrap_or(0);
                self.selected_step = if n == 0 { None } else { Some(i.min(n - 1)) };
                self.after_edit(cx);
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    fn move_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(i) = self.selected_step else { return };
        let n = self.doc.step_count().unwrap_or(0);
        let j = i.checked_add_signed(delta).filter(|j| *j < n);
        let Some(j) = j else { return };
        match self.doc.move_step(i, j) {
            Ok(()) => {
                if i < self.step_status.len() && j < self.step_status.len() {
                    let s = self.step_status.remove(i);
                    self.step_status.insert(j, s);
                }
                self.times.swap(i, j);
                self.selected_step = Some(j);
                self.after_edit(cx);
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    fn after_edit(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        if !self.untitled {
            self.save(cx);
        }
        cx.notify();
    }

    fn add_key(&mut self, key: Key, cx: &mut Context<Self>) {
        let snippet = match key {
            Key::Back => "back".to_string(),
            Key::Home => "home".to_string(),
            k => format!("key: {}", k.name()),
        };
        self.step_or_direct(&snippet, Direct::Key(key), cx);
    }

    fn add_typed_text(&mut self, cx: &mut Context<Self>) {
        if self.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        let rec = orbit_studio::record_text(&text);
        self.step_or_direct(&rec.snippet, Direct::Type(text), cx);
    }

    /// Keys pressed while the phone has focus: sent to the device right away and recorded as
    /// one `type` step per field.
    fn on_screen_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if self.mode == Mode::Interact && k.modifiers.platform && k.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()).filter(|t| !t.is_empty()) {
                self.take_input(Input::Direct(Direct::Type(text)), cx);
            }
            return;
        }
        if k.modifiers.platform || k.modifiers.control {
            return;
        }
        // In Inspect keys do not reach the phone; Escape lets go of the picked element.
        if self.mode == Mode::Inspect && k.key == "escape" {
            return self.pick_element(None, cx);
        }
        self.live_input(&k.key, k.key_char.clone(), cx);
    }

    /// One key typed on the phone: `key` is the key's name (`enter`, `backspace`, `a`),
    /// `key_char` the character it produces.
    pub fn live_input(&mut self, key: &str, key_char: Option<String>, cx: &mut Context<Self>) {
        if self.device().is_none() {
            return;
        }
        match self.mode {
            Mode::Record => {}
            Mode::Inspect => return,
            Mode::Interact => {
                if let Some(d) = Direct::from_key(key, key_char.as_deref()) {
                    self.take_input(Input::Direct(d), cx);
                }
                return;
            }
        }
        self.take_input(Input::Key(key.to_string(), key_char), cx);
    }

    fn key_now(&mut self, key: &str, key_char: Option<String>, cx: &mut Context<Self>) {
        match key {
            "enter" => {
                self.typing = None;
                self.add_and_run_now(&format!("key: {}", Key::Enter.name()), cx);
            }
            "backspace" => {
                let erased_typed = match &mut self.typing {
                    Some(t) => t.text.pop().is_some(),
                    None => false,
                };
                self.live_queue.push_back(LiveOp::Erase(1));
                if erased_typed {
                    self.update_typing_step();
                } else {
                    // Deleting text that was there before: record it as its own step.
                    self.typing = None;
                    self.insert_step("erase: 1", cx);
                }
                self.pump_live(cx);
            }
            "tab" | "escape" | "up" | "down" | "left" | "right" => {}
            _ => {
                let Some(ch) = key_char.filter(|c| !c.chars().any(char::is_control)) else { return };
                if self.typing.is_none() {
                    let secret = self.secret_field.then_some("PASSWORD");
                    let snippet = match secret {
                        Some(name) => format!("type: \"${{{name}}}\""),
                        None => format!("type: {}", orbit_flow::edit::yaml_scalar(&ch)),
                    };
                    let Some(step) = self.insert_step(&snippet, cx) else {
                        cx.notify();
                        return;
                    };
                    self.typing = Some(LiveTyping { step, text: String::new(), secret });
                }
                if let Some(t) = &mut self.typing {
                    t.text.push_str(&ch);
                }
                self.update_typing_step();
                self.live_queue.push_back(LiveOp::Type(ch));
                self.pump_live(cx);
            }
        }
        cx.notify();
    }

    /// Insert a step after the selected one without running it (live typing already did).
    /// Put a step after the selected one (or at the end) without running it.
    pub(super) fn add_step_only(&mut self, snippet: &str, cx: &mut Context<Self>) {
        if !self.leave_example(cx) {
            return;
        }
        self.adopt_app();
        let at = self.selected_step.map_or_else(|| self.doc.step_count().unwrap_or(0), |i| i + 1);
        match self.doc.insert(at, snippet) {
            Ok(i) => {
                self.step_status.insert(i.min(self.step_status.len()), None);
                self.times.insert(i);
                self.selected_step = Some(i);
                self.dirty = true;
                self.status = format!("added step {}: {snippet}", i + 1);
            }
            Err(e) => self.status = format!("could not add the step: {e}"),
        }
        cx.notify();
    }

    fn insert_step(&mut self, snippet: &str, cx: &mut Context<Self>) -> Option<usize> {
        if !self.leave_example(cx) {
            return None;
        }
        self.adopt_app();
        if self.doc.step_count().unwrap_or(0) == 0 {
            self.status = "Start the recording with a tap (it adds `launch`), then type into a field.".into();
            return None;
        }
        let at = self.selected_step.map_or_else(|| self.doc.step_count().unwrap_or(0), |i| i + 1);
        match self.doc.insert(at, snippet) {
            Ok(i) => {
                self.step_status.insert(i.min(self.step_status.len()), Some(StepStatus::Passed));
                self.times.insert(i);
                self.selected_step = Some(i);
                self.dirty = true;
                Some(i)
            }
            Err(e) => {
                self.status = format!("could not add the step: {e}");
                None
            }
        }
    }

    /// Rewrite the live `type` step with everything typed so far (or keep `${NAME}`).
    fn update_typing_step(&mut self) {
        let Some(t) = &self.typing else { return };
        let snippet = match t.secret {
            Some(name) => {
                self.secrets.insert(name.to_string(), t.text.clone());
                self.status = format!(
                    "recorded the password as ${{{name}}}: it is not saved in the file. For `orbit run`, set ORBIT_{name}=… or --env {name}=…"
                );
                format!("type: \"${{{name}}}\"")
            }
            None => format!("type: {}", orbit_flow::edit::yaml_scalar(&t.text)),
        };
        if t.text.is_empty() && t.secret.is_none() {
            // Everything typed was deleted again: drop the step.
            let step = t.step;
            if self.doc.remove(step).is_ok() && step < self.step_status.len() {
                self.step_status.remove(step);
                self.times.remove(step);
                self.selected_step = step.checked_sub(1);
            }
            self.typing = None;
            return;
        }
        let _ = self.doc.replace(t.step, &snippet);
        self.dirty = true;
        if !self.untitled {
            let _ = std::fs::write(self.doc.path(), self.doc.text());
            self.dirty = false;
        }
    }

    /// Send queued text to the device, one request at a time (keys typed meanwhile are
    /// batched into the next request).
    fn pump_live(&mut self, cx: &mut Context<Self>) {
        if self.live_busy {
            return;
        }
        let Some(first) = self.live_queue.pop_front() else { return };
        let op = match first {
            LiveOp::Type(mut text) => {
                while let Some(LiveOp::Type(more)) = self.live_queue.front() {
                    text.push_str(more);
                    self.live_queue.pop_front();
                }
                LiveOp::Type(text)
            }
            LiveOp::Erase(mut n) => {
                while let Some(LiveOp::Erase(more)) = self.live_queue.front() {
                    n += more;
                    self.live_queue.pop_front();
                }
                LiveOp::Erase(n)
            }
        };
        let Some(driver) = self.device().map(|d| Arc::clone(&d.driver)) else {
            self.live_queue.clear();
            return;
        };
        self.live_busy = true;
        let task = self.rt.spawn(async move {
            match op {
                LiveOp::Type(t) => driver.type_text(&t).await,
                LiveOp::Erase(n) => driver.erase(n).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.live_busy = false;
                match r {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => s.status = format!("typing on the device failed: {e}"),
                    Err(e) => s.status = format!("typing task failed: {e}"),
                }
                s.pump_live(cx);
                s.next_input(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            "backspace" => {
                self.text.pop();
            }
            "escape" if self.ask.is_some() => {
                self.ask = None;
                self.text.clear();
                self.type_open = false;
            }
            "enter" if self.ask.is_some() => self.submit_ask(cx),
            "enter" => self.add_typed_text(cx),
            _ if k.modifiers.platform || k.modifiers.control => return,
            _ => {
                if let Some(ch) = &k.key_char {
                    self.text.push_str(ch);
                }
            }
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- files

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.untitled {
            self.save_as(cx);
            return;
        }
        let path = self.doc.path().to_path_buf();
        match orbit_studio::files::save(&path, &self.doc.text()) {
            Ok(()) => {
                self.dirty = false;
                self.status = format!("saved {}", path.display());
            }
            Err(e) => self.status = format!("could not save {}: {e}", path.display()),
        }
        cx.notify();
    }

    fn save_as(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_new_path(&self.root, Some("recorded.yaml"));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let _ = this.update(cx, |s, cx| {
                    s.set_untitled_path(path);
                    s.save(cx);
                    s.scan_files(cx);
                });
            }
        })
        .detach();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open flow".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |s, cx| s.open_file(path, cx));
            }
        })
        .detach();
    }

    /// Open a file from anywhere. Outside the project, its folder becomes the project.
    pub fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(dir) = path.parent().filter(|d| !d.starts_with(&self.root)) {
            // The run belongs to this project: its files, devices and saved log.
            if self.run_cancel.is_some() {
                self.status = "a run is going on: stop it first".into();
                cx.notify();
                return;
            }
            self.set_root(dir.to_path_buf());
            self.scan_files(cx);
        }
        self.open_path(path, cx);
    }

    /// Work in another folder, with the devices chosen for it.
    fn set_root(&mut self, dir: PathBuf) {
        self.root = dir;
        self.fleet.choice =
            if self.keeps_files() { orbit_studio::files::run_choice(&self.root) } else { Default::default() };
        self.leave_results();
        self.last_run = Default::default();
        self.save_logs = !self.keeps_files() || orbit_studio::runs::saves(&self.root);
        self.side.split = self.fleet.splits();
        self.side.chosen.retain(|p| p.starts_with(&self.root));
        self.read_side();
        self.remember_root();
    }

    /// Show `path` in the editor (unsaved changes to the current flow are saved first).
    pub fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.page = Page::Explorer;
        if path == self.doc.path() && !self.untitled {
            return;
        }
        if self.dirty && !self.untitled {
            self.save(cx);
        }
        if !self.untitled {
            let mine = (self.step_status.clone(), self.times.clone());
            self.kept.insert(self.doc.path().to_path_buf(), mine);
        }
        match std::fs::read_to_string(&path) {
            Ok(t) => {
                self.waiting.clear();
                self.doc = FlowDoc::new(t, path.clone());
                self.buf.reset(&self.doc.text().replace("\r\n", "\n"));
                self.check_doc();
                if !self.tabs.contains(&path) {
                    self.tabs.push(path.clone());
                }
                self.untitled = false;
                self.dirty = false;
                self.typing = None;
                self.step_status = vec![None; self.doc.step_count().unwrap_or(0)];
                self.times.reset(self.step_status.len());
                // Its results from before, if it still has the same steps.
                if let Some((status, times)) = self.kept.get(&path).filter(|(s, _)| s.len() == self.step_status.len()) {
                    self.step_status = status.clone();
                    self.times = times.clone();
                }
                self.suggestions = None;
                self.selected_step = None;
                self.status = format!("opened {}", path.display());
            }
            Err(e) => self.status = format!("could not open {}: {e}", path.display()),
        }
        cx.notify();
    }

    /// Start a new, unsaved flow (the recorder fills in the app).
    pub(super) fn new_untitled(&mut self, cx: &mut Context<Self>) {
        if self.run_cancel.is_some() {
            return;
        }
        if self.dirty && !self.untitled {
            self.save(cx);
        }
        self.waiting.clear();
        self.doc = FlowDoc::new(FlowDoc::template("Recorded", None), self.root.join("recorded.yaml"));
        self.buf.reset(&self.doc.text());
        self.check_doc();
        self.untitled = true;
        self.dirty = false;
        self.typing = None;
        self.step_status.clear();
        self.times.reset(0);
        self.suggestions = None;
        self.selected_step = None;
        self.status = "new flow: switch to Record and click on the phone".into();
        cx.notify();
    }

    /// Read the flow files under the explorer's folder (off the UI thread).
    pub(super) fn scan_files(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let task = self.rt.spawn(async move {
            (orbit_studio::files::flow_files(&root, 6, 2000), orbit_studio::files::project_tree(&root, 6, 3000))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((files, tree)) = task.await {
                let _ = this.update(cx, |s, cx| {
                    s.files = files;
                    // A project opens with its folders folded, except those around the open flow.
                    if s.tree.is_empty() {
                        let open = s.doc.path().to_path_buf();
                        let dirs = tree.iter().filter(|e| e.is_dir && !open.starts_with(&e.path));
                        s.collapsed = dirs.map(|e| e.path.clone()).collect();
                    }
                    s.tree = tree;
                    if std::mem::take(&mut s.open_first)
                        && s.untitled
                        && !s.dirty
                        && let Some(first) = orbit_studio::files::first_flow(&s.files).cloned()
                    {
                        let page = s.page;
                        s.open_path(first, cx);
                        s.page = page;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Show another project folder in the explorer.
    pub(super) fn open_project(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.run_cancel.is_some() {
            return;
        }
        if self.dirty && !self.untitled {
            self.save(cx);
        }
        self.status = format!("project {}", dir.display());
        self.set_root(dir);
        self.collapsed.clear();
        self.tree.clear();
        self.tabs.retain(|p| p.starts_with(&self.root));
        self.page = Page::Explorer;
        if self.untitled || !self.doc.path().starts_with(&self.root) {
            self.reopen_files(cx);
        }
        self.scan_files(cx);
        cx.notify();
    }

    /// The project to start in next time.
    fn remember_root(&mut self) {
        if self.options.selftest {
            return;
        }
        if let Err(e) = orbit_studio::files::remember_project(&self.root) {
            self.status = format!("could not remember the project: {e}");
        }
        self.recent = orbit_studio::files::recent_projects();
    }

    /// Keep the log of each run of this project, or only that of the last one.
    pub fn set_save_logs(&mut self, on: bool, cx: &mut Context<Self>) {
        self.save_logs = on;
        if self.keeps_files()
            && let Err(e) = orbit_studio::runs::remember_saves(&self.root, on)
        {
            self.status = format!("could not remember the choice: {e}");
        }
        cx.notify();
    }

    pub fn saves_logs(&self) -> bool {
        self.save_logs
    }

    pub fn film_every_run(&mut self, on: bool) {
        self.film_runs = on;
    }

    /// Whether this window works on someone's own project, not on a test's simulated phone.
    fn keeps_files(&self) -> bool {
        !self.options.selftest && self.options.sources.mocks.is_empty()
    }

    /// Open what was open in this project last time.
    fn reopen_files(&mut self, cx: &mut Context<Self>) {
        // An unsaved recording stays on screen.
        if !self.keeps_files() || (self.untitled && self.dirty) {
            return;
        }
        let open = orbit_studio::files::OpenFiles::load(&self.root);
        self.kept_open = open.clone();
        self.tabs = open.tabs;
        match open.active {
            Some(path) => self.open_path(path, cx),
            None => {
                if !self.untitled {
                    self.new_untitled(cx);
                }
                self.open_first = true;
            }
        }
    }

    /// Write down the open files when they changed.
    fn keep_open_files(&mut self) {
        if !self.keeps_files() {
            return;
        }
        let active = (!self.untitled).then(|| self.doc.path());
        if self.kept_open.tabs == self.tabs && self.kept_open.active.as_deref() == active {
            return;
        }
        self.kept_open =
            orbit_studio::files::OpenFiles { tabs: self.tabs.clone(), active: active.map(Path::to_path_buf) };
        if let Err(e) = self.kept_open.save(&self.root) {
            self.status = format!("could not remember the open files: {e}");
        }
    }

    /// Pick a project folder.
    pub(super) fn choose_project(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                let _ = this.update(cx, |s, cx| s.open_project(dir, cx));
            }
        })
        .detach();
    }

    /// A file or folder went away (moved to the Trash): close what was open from it.
    pub(super) fn forget_path(&mut self, gone: &Path, cx: &mut Context<Self>) {
        self.tabs.retain(|p| !p.starts_with(gone));
        if !self.untitled && self.doc.path().starts_with(gone) {
            self.dirty = false;
            match self.tabs.last().cloned() {
                Some(next) => self.open_path(next, cx),
                None => self.new_untitled(cx),
            }
        }
    }

    /// A file or folder was renamed: follow it in the tabs and the editor.
    pub(super) fn moved_path(&mut self, from: &Path, to: &Path) {
        let fix = |p: &Path| orbit_studio::files::moved(p, from, to);
        for t in &mut self.tabs {
            if let Some(n) = fix(t) {
                *t = n;
            }
        }
        if let Some(n) = fix(self.doc.path()) {
            self.doc = FlowDoc::new(self.doc.text(), n);
        }
        if let Some(st) = self.file_status.remove(from) {
            self.file_status.insert(to.to_path_buf(), st);
        }
    }

    /// Close a tab (None: the untitled flow); its changes are saved first.
    pub(super) fn close_tab(&mut self, tab: Option<PathBuf>, cx: &mut Context<Self>) {
        let current = (!self.untitled).then(|| self.doc.path().to_path_buf());
        if tab == current && self.dirty && !self.untitled {
            self.save(cx);
        }
        let pos = tab.as_ref().and_then(|t| self.tabs.iter().position(|p| p == t));
        if let Some(i) = pos {
            self.tabs.remove(i);
        }
        if tab == current {
            let next = pos.and_then(|i| self.tabs.get(i.saturating_sub(1)).or(self.tabs.first())).cloned();
            self.dirty = false;
            match next {
                Some(p) => {
                    // open_path returns early for the open file: point the doc elsewhere first.
                    self.untitled = true;
                    self.open_path(p, cx);
                }
                None => self.new_untitled(cx),
            }
        }
        cx.notify();
    }

    /// Check the tools on this computer (for the overview), off the UI thread.
    pub(super) fn load_env(&mut self, cx: &mut Context<Self>) {
        let task = self.rt.spawn(orbit_studio::env::environment());
        cx.spawn(async move |this, cx| {
            if let Ok(checks) = task.await {
                let _ = this.update(cx, |s, cx| {
                    s.env = Some(checks);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------- runs

    /// Run the saved flow where it says, else on the ticked devices, else on the selected one.
    /// `all`: on every online device instead.
    pub fn run_flow(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.side.open {
            self.run_side_on(all, cx);
            return;
        }
        let path = self.doc.path().to_path_buf();
        if all && self.devices.iter().filter(|d| d.info.status.is_online()).count() > 1 {
            self.side.split = false;
            self.side.chosen.clear();
            self.show_side_of_run(true, cx);
        }
        let on = if all {
            Ok(Where::All { split: false })
        } else {
            self.run_where(std::slice::from_ref(&path), Where::Selected)
        };
        self.start_run_on(vec![path], on, cx);
    }

    /// Run the open flow on the selected device, whatever the flow or the ticks say.
    pub fn run_selected(&mut self, cx: &mut Context<Self>) {
        self.start_run(vec![self.doc.path().to_path_buf()], Where::Selected, 0, cx);
    }

    fn start_run_on(&mut self, paths: Vec<PathBuf>, on: Result<Where, PowerError>, cx: &mut Context<Self>) {
        match on {
            Ok(on) => self.start_run(paths, on, 0, cx),
            Err(e) => {
                self.status = format!("could not run: {}", orbit_studio::power::problem(&e));
                cx.notify();
            }
        }
    }

    /// Run the open flow from step `i` on, on the screen as it is: after a fix, without
    /// starting over.
    pub fn run_from(&mut self, i: usize, cx: &mut Context<Self>) {
        let path = self.doc.path().to_path_buf();
        self.start_run(vec![path], Where::Selected, i, cx);
    }

    fn start_run(&mut self, paths: Vec<PathBuf>, on: Where, start_at: usize, cx: &mut Context<Self>) {
        if self.run_cancel.is_some() || paths.is_empty() {
            return;
        }
        if paths.iter().any(|p| orbit_studio::files::is_env_file(p)) {
            self.status = "an env file holds values, it is not a flow: open a flow to run it".into();
            cx.notify();
            return;
        }
        let uses_open = paths.iter().any(|p| p == self.doc.path());
        if self.untitled && uses_open {
            self.status = "save the flow first".into();
            self.save_as(cx);
            return;
        }
        if self.dirty && uses_open {
            self.save(cx);
            if self.dirty {
                // The status says why. Running now would run the old file.
                return;
            }
        }
        if let (Where::Named(_), Some(name)) = (&on, self.fleet.busy_with()) {
            self.status = format!("could not run: {name} is being started or turned off; run again when it is done");
            cx.notify();
            return;
        }
        let online = self.devices.iter().filter(|d| d.info.status.is_online()).cloned();
        let slots: Vec<DeviceSlot> = if !matches!(on, Where::Selected) {
            online.collect()
        } else {
            if let Some(d) = self.device().filter(|d| !d.info.status.is_online()) {
                self.status = format!("{} is not ready: finish the steps shown in place of its screen", d.info.name);
                cx.notify();
                return;
            }
            self.device().cloned().into_iter().collect()
        };
        if slots.is_empty() && !matches!(on, Where::Named(_)) {
            self.status = "no device to run on".into();
            cx.notify();
            return;
        }
        // The editor follows a run of the open flow only.
        let follow = uses_open && paths.len() == 1;
        self.begin_last_run(follow && start_at == 0);
        let mut turns = Turns::Stay;
        if let Where::Named(choice) = &on {
            if choice.order == orbit_flow::Order::OneByOne {
                turns = Turns::Each;
            } else if !self.selected_is_in(&choice.devices) {
                turns = Turns::First;
            }
            if choice.devices.len() > 1 && !self.side.open {
                self.show_side_of_run(follow, cx);
            }
        }
        // Screens of devices that are off now were of the run before.
        self.watch_side(cx);
        let cancel = CancellationToken::new();
        self.run_cancel = Some(cancel.clone());
        self.run = RunView::default();
        self.run_result = None;
        self.suggestions = None;
        self.picked_rows.clear();
        self.pointers.clear();
        // Steps before the start keep what they showed.
        let steps = self.doc.step_count().unwrap_or(0);
        if follow {
            if start_at == 0 {
                self.times.reset(steps);
                self.step_status = vec![None; steps];
            }
            for i in start_at..steps {
                self.times.clear(i);
                if let Some(slot) = self.step_status.get_mut(i) {
                    *slot = None;
                }
            }
            if start_at > 0 {
                self.status = format!("running from step {}", start_at + 1);
            }
        }
        self.count_up(cx);
        // Marks in the tree: every flow of the run and the sub-flows they call wait first.
        use orbit_studio::subflow::{Mark, run_targets};
        self.marks.clear();
        self.run_names.clear();
        self.run_flow = None;
        for p in &paths {
            let text = std::fs::read_to_string(p).unwrap_or_default();
            if let Some(f) = orbit_flow::parse_flow(&text, p).flow {
                self.run_names.insert(f.name, p.clone());
            }
            self.marks.insert(p.clone(), Mark::Waiting);
            for sub in run_targets(&text, p) {
                self.marks.entry(sub).or_insert(Mark::Waiting);
            }
        }
        let (tx, mut happens) = tokio::sync::mpsc::unbounded_channel();
        let (show, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let secrets = self.secrets.clone();
        let files = paths.clone();
        let (root, film, perf, keep) = (self.root.clone(), self.film_runs, self.perf_open, self.save_logs);
        let named = matches!(on, Where::Named(_));
        let power = self.power();
        let (note_tx, notes) = tokio::sync::mpsc::unbounded_channel::<Note>();
        let (news_tx, news) = tokio::sync::mpsc::unbounded_channel::<News>();
        if named {
            self.follow_devices(notes, news, cx);
        }
        let task = self.rt.spawn(async move {
            let set = orbit_flow::load(&files);
            if set.has_errors() {
                let first = set.diagnostics.iter().find(|d| d.is_error()).map(ToString::to_string).unwrap_or_default();
                return Err(format!("flow has errors: {first}"));
            }
            let items = expand(&set, &set.roots).map_err(|e| format!("flow has errors: {e}"))?;
            let mut cfg = SchedulerConfig::default();
            cfg.run.env = secrets;
            cfg.run.start_at = start_at;
            cfg.run.artifacts_dir = root.join("orbit-artifacts");
            let mut notes: Vec<String> = Vec::new();
            let (runs, version) = (orbit_studio::runs::folder(&root), env!("CARGO_PKG_VERSION"));
            // Runs that were not to be kept made room for this one.
            notes.extend(orbit_runlog::drop_unkept(&runs).iter().map(ToString::to_string));
            let meta = orbit_report::RunMeta::now(version, "Orbit app");
            cfg.run.vault.extend(&orbit_studio::runs::known_secrets(&set, &cfg.run.env));
            let about = orbit_runlog::About {
                title: orbit_studio::runs::title(&items),
                command: meta.command.clone(),
                version: version.into(),
                target_fps: None,
                keep,
            };
            let mut recorder = match orbit_runlog::Recorder::begin(&runs, about, cfg.run.vault.clone()) {
                Ok(r) => Some(r),
                Err(e) => {
                    notes.push(format!("the run is not saved: {e}"));
                    None
                }
            };
            let recorded = recorder.is_some();
            if let Some(r) = &recorder {
                cfg.run.artifacts_dir = r.dir().to_path_buf();
                cfg.run.record = true;
            }
            let writer = tokio::spawn(async move {
                let mut stopped = None;
                while let Some(ev) = happens.recv().await {
                    if let Some(why) = recorder.as_mut().and_then(|r| r.record(&ev)) {
                        stopped = Some(format!("saving stopped, the run went on: {why}"));
                    }
                    let _ = show.send(ev);
                }
                (recorder, stopped)
            });
            if film {
                cfg.run.video = orbit_runner::Video::All;
            }
            cfg.run.perf = perf || recorded;
            let (set, events) = (Arc::new(set), orbit_runner::EventSink::new(tx));
            let ran = match on {
                Where::Named(choice) => {
                    let power = orbit_studio::power::Reusing::new(power, slots, news_tx);
                    let note = move |n: Note| drop(note_tx.send(n));
                    orbit_studio::power::run_on(&power, &choice, items, set, cfg, events, note, cancel)
                        .await
                        .map_err(|e| format!("could not run: {}", orbit_studio::power::problem(&e)))
                }
                Where::Selected | Where::All { .. } => {
                    let split = matches!(on, Where::All { split: true });
                    cfg.strategy = if split { Strategy::Shard } else { Strategy::Replicate };
                    Ok(run_all(slots, items, set, cfg, events, cancel).await)
                }
            };
            let (recorder, stopped) = writer.await.map_err(|e| format!("the run could not be saved: {e}"))?;
            notes.extend(stopped);
            let summary = match ran {
                Ok(s) => s,
                Err(e) => {
                    // No test ran: there is nothing to look at later.
                    if let Some(r) = recorder {
                        let _ = r.discard();
                    }
                    return Err(e);
                }
            };
            let mut dir = None;
            if let Some(r) = recorder {
                let (at, whole) = orbit_studio::runs::finish(r, &summary, &meta);
                if let Err(why) = whole {
                    notes.push(format!("the saved run is not whole: {why}"));
                }
                dir = Some(at);
            }
            let used: Vec<String> = summary
                .devices
                .iter()
                .map(|d| if d.name.is_empty() { d.id.to_string() } else { d.name.clone() })
                .collect();
            let results: Vec<(PathBuf, FlowStatus)> =
                summary.outcomes.iter().map(|o| (o.result.path.clone(), o.result.status)).collect();
            // A video that would go with the next run gets its own place.
            let mut videos = Vec::new();
            // The result is the last attempt again; a test that never ran has no attempts, and no video.
            for r in summary.outcomes.iter().flat_map(|o| &o.attempts) {
                let device = summary.devices.iter().find(|d| d.id == r.device).map_or(r.device.as_str(), |d| &d.name);
                let files: Vec<PathBuf> = r.artifacts.iter().filter(|f| f.exists()).cloned().collect();
                videos.push(if keep && dir.is_some() {
                    Ok(files.into_iter().filter(|f| f.extension().is_some_and(|e| e == "mp4")).collect())
                } else {
                    orbit_studio::clip::keep(&files, &root, &format!("{}-{device}", r.flow), recorded)
                });
            }
            // What the runs found, for the Performance strip.
            let findings: Vec<String> = summary
                .outcomes
                .iter()
                .filter_map(|o| o.result.perf.as_ref().map(|p| format!("{}: {}", o.result.flow, p.text())))
                .collect();
            Ok((summary.exit_code(), results, videos, findings, used, dir, notes))
        });
        let shown = self.device().map(|d| d.info.id.clone());
        let mut selected = shown.clone().filter(|_| follow);
        let started = Instant::now();
        let flow_name = match &paths[..] {
            [one] => one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            many => format!("{} flows", many.len()),
        };
        cx.spawn(async move |this, cx| {
            // The device the editor followed last.
            let mut at = None;
            while let Some(ev) = rx.recv().await {
                let alive = this.update(cx, |s, cx| {
                    s.run.apply(&ev);
                    s.note_last_run(&ev);
                    s.log_event(&ev);
                    if let orbit_core::RunEvent::JobStarted { device, .. } = &ev
                        && turns != Turns::Stay
                        && at.as_ref() != Some(device)
                    {
                        at = Some(device.clone());
                        if turns == Turns::First {
                            turns = Turns::Stay;
                        }
                        if follow {
                            // The same test again, somewhere else.
                            s.times.reset(steps);
                            s.step_status = vec![None; steps];
                            selected = at.clone();
                        }
                        if !s.select_by_id(device.as_str(), cx) {
                            s.fleet.awaited = Some(device.clone());
                        }
                    }
                    s.follow_event(&ev, selected.as_ref());
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.run_cancel = None;
                s.fleet.awaited = None;
                s.times.stop();
                // What never ran (stopped, or after a failure) shows no mark.
                use orbit_studio::subflow::Mark;
                s.marks.retain(|_, m| matches!(m, Mark::Passed | Mark::Failed));
                for (p, m) in &s.marks {
                    let st = if *m == Mark::Failed { FlowStatus::Failed } else { FlowStatus::Passed };
                    s.file_status.insert(p.clone(), st);
                }
                match result {
                    Ok(Ok((code, results, videos, findings, used, dir, notes))) => {
                        s.end_last_run(dir.clone(), cx);
                        if !findings.is_empty() {
                            for line in findings.iter().flat_map(|f| f.lines()) {
                                s.push_log(line.to_string(), crate::theme::MUTED);
                            }
                            s.perf.findings = Some(findings.join(""));
                        }
                        let worst = s.run.jobs.iter().filter_map(|j| j.status).max();
                        s.run_result = worst;
                        for p in &paths {
                            let of_file = results.iter().filter(|(r, _)| r == p).map(|(_, st)| *st).max();
                            if let Some(w) = of_file {
                                s.file_status.insert(p.clone(), w);
                            }
                        }
                        if let Some(w) = worst {
                            s.history.push(pages::RunRecord {
                                flow: flow_name.clone(),
                                device: used.join(", "),
                                status: w,
                                took: started.elapsed(),
                                at: Instant::now(),
                                dir: dir.clone(),
                            });
                        }
                        s.status =
                            if code == 0 { "run passed".into() } else { format!("run failed (exit code {code})") };
                        for v in videos {
                            let line = match v {
                                Ok(files) if files.is_empty() => continue,
                                Ok(files) => s.video_saved(files),
                                Err(e) => e,
                            };
                            s.status = format!("{} · {line}", s.status);
                        }
                        if let Some(dir) = dir.filter(|_| keep) {
                            let line = format!("run saved: {}", dir.display());
                            s.saved.push(dir);
                            s.push_log(line, crate::theme::FAINT);
                        }
                        s.look_at_runs(cx);
                        for note in notes {
                            s.push_log(note.clone(), crate::theme::WARN);
                            s.status = format!("{} · {note}", s.status);
                        }
                        // Ready to be fixed and run from here.
                        let failed = s
                            .step_status
                            .iter()
                            .position(|s| matches!(s, Some(StepStatus::Failed | StepStatus::Error)));
                        // A run that went from device to device ends on the one shown before,
                        // unless the last one shows a failure.
                        if let Some(id) = shown.filter(|_| turns == Turns::Each)
                            && (failed.is_none() || s.device().is_none())
                        {
                            s.select_by_id(id.as_str(), cx);
                        }
                        if let Some(i) = failed.filter(|_| follow && !s.dirty) {
                            s.go_to_step(i, cx);
                        }
                    }
                    Ok(Err(e)) => s.status = e,
                    Err(e) => s.status = format!("run task failed: {e}"),
                }
                if named {
                    s.scans.settled();
                    s.rescan(cx);
                }
                s.snapshot_at = None;
                s.last_frame = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// Say what happens to the devices of a run, and use or let go of them as they come and go.
    fn follow_devices(
        &mut self,
        mut notes: tokio::sync::mpsc::UnboundedReceiver<Note>,
        mut news: tokio::sync::mpsc::UnboundedReceiver<News>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Some(note) = notes.recv().await {
                let told = this.update(cx, |s, cx| {
                    let (text, role) = devices_page::say(&note);
                    // The result of the run is not covered by what comes after it.
                    if s.run_cancel.is_some() {
                        s.status = text.clone();
                        s.last_logged = text.clone();
                    }
                    s.push_log(text, role);
                    if s.page == Page::Devices {
                        s.look_at_devices(cx);
                    }
                    cx.notify();
                });
                if told.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(n) = news.recv().await {
                let told = this.update(cx, |s, cx| match n {
                    News::On(slot) => s.adopt(slot, cx),
                    News::Leaving { id, done } => {
                        s.forget_device(&id, cx);
                        let _ = done.send(());
                    }
                });
                if told.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Show what a run does: step results and times next to the open flow when it runs on
    /// `selected`, and touches on every device's picture.
    fn follow_event(&mut self, ev: &orbit_core::RunEvent, selected: Option<&orbit_core::DeviceId>) {
        use orbit_core::RunEvent as E;
        use orbit_studio::subflow::{Mark, sub_step};
        let step = |path: &str| path.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        // Marks follow every device's jobs; step times follow the selected device.
        match ev {
            E::JobStarted { flow, .. } => {
                if let Some(p) = self.run_names.get(flow).cloned() {
                    self.marks.insert(p.clone(), Mark::Running);
                    self.run_flow = Some(p);
                }
            }
            E::JobFinished { flow, status, .. } => {
                if let Some(p) = self.run_names.get(flow).cloned() {
                    match status {
                        FlowStatus::Failed | FlowStatus::Error => {
                            self.marks.insert(p, Mark::Failed);
                        }
                        FlowStatus::Passed | FlowStatus::Flaky => {
                            self.marks.insert(p, Mark::Passed);
                        }
                        FlowStatus::Skipped | FlowStatus::Cancelled => {
                            self.marks.remove(&p);
                        }
                    }
                }
            }
            _ => {}
        }
        match ev {
            E::JobStarted { device, .. } if Some(device) == selected => self.kept.clear(),
            E::StepStarted { device, path, .. } | E::StepFinished { device, path, .. }
                if Some(device) == selected || selected.is_none() =>
            {
                let finished = match ev {
                    E::StepFinished { status, duration_ms, .. } => Some((*status, *duration_ms)),
                    _ => None,
                };
                let Some(flow) = self.run_flow.clone() else { return };
                // A step of a sub-flow, or the `run:` step itself: mark that file.
                let (main, own) = match sub_step(path) {
                    Some((m, o)) => (m, Some(o)),
                    None => match step(path) {
                        Some(m) => (m, None),
                        None => return,
                    },
                };
                let sub = std::fs::read_to_string(&flow).ok().and_then(|t| {
                    FlowDoc::new(t, flow.clone())
                        .step_text(main)
                        .ok()
                        .and_then(|s| orbit_studio::subflow::run_target(&s, &flow))
                });
                if let Some(sub) = &sub {
                    let mark = match finished {
                        Some((st, _)) if own.is_none() => Mark::of(st),
                        _ => Mark::Running,
                    };
                    self.marks.insert(sub.clone(), mark);
                }
                if selected.is_none() {
                    return;
                }
                // Step times and marks in the editor: in the open file, or kept for later.
                let (file, i) = match (own, sub) {
                    (Some(o), Some(sub)) => (sub, o),
                    (Some(_), None) => return,
                    (None, _) => match step(path) {
                        Some(i) => (flow, i),
                        None => return,
                    },
                };
                if file == self.doc.path() {
                    match finished {
                        Some((st, ms)) => {
                            self.times.finish(i, Duration::from_millis(ms));
                            if let Some(slot) = self.step_status.get_mut(i) {
                                *slot = Some(st);
                            }
                        }
                        None if own.is_none() => self.times.start(i, Instant::now()),
                        None => {}
                    }
                    return;
                }
                let entry = self.kept.entry(file.clone()).or_insert_with(|| {
                    let n = std::fs::read_to_string(&file)
                        .ok()
                        .and_then(|t| FlowDoc::new(t, file.clone()).step_count().ok())
                        .unwrap_or(0);
                    let mut times = StepTimes::default();
                    times.reset(n);
                    (vec![None; n], times)
                });
                match finished {
                    Some((st, ms)) => {
                        entry.1.finish(i, Duration::from_millis(ms));
                        if let Some(slot) = entry.0.get_mut(i) {
                            *slot = Some(st);
                        }
                    }
                    None if own.is_none() => entry.1.start(i, Instant::now()),
                    None => {}
                }
            }
            E::Touch { device, kind, at, to, screen, duration_ms, .. } => {
                let p = Pointer::new(*kind, *at, *to, Duration::from_millis(*duration_ms), Instant::now());
                self.pointers.insert(device.clone(), (p, *screen));
                self.touches += 1;
            }
            _ => {}
        }
    }

    /// Draw again ten times a second while something runs, so that its time counts up.
    fn count_up(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let going = this.update(cx, |s, cx| {
                    let going = s.run_cancel.is_some() || s.times.running().is_some();
                    if going {
                        cx.notify();
                    }
                    going
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Run progress for the Output panel.
    fn log_event(&mut self, ev: &orbit_core::RunEvent) {
        use orbit_core::RunEvent as E;
        let (text, color) = match ev {
            E::JobStarted { device, flow, .. } => (format!("▶ {flow} on {device}"), crate::theme::ACCENT),
            E::StepFinished { device, path, label, status, duration_ms, message, .. } => {
                let (mark, color) = crate::theme::step_mark(Some(*status));
                let msg = message.as_deref().map(|m| format!(" — {m}")).unwrap_or_default();
                (format!("  {mark} {device} · step {path} {label} ({duration_ms} ms){msg}"), color)
            }
            E::JobFinished { device, flow, status, duration_ms, message, .. } => {
                let msg = message.as_deref().map(|m| format!(" — {m}")).unwrap_or_default();
                (
                    format!("■ {flow} on {device}: {} in {:.1} s{msg}", status.label(), *duration_ms as f64 / 1000.0),
                    crate::theme::flow_color(Some(*status)),
                )
            }
            E::Log { device, message, .. } => (format!("  {device}: {message}"), crate::theme::MUTED),
            E::Artifact { kind, path, .. } => (format!("  saved {kind}: {path}"), crate::theme::FAINT),
            _ => return,
        };
        self.push_log(text, color);
    }

    fn video_saved(&mut self, files: Vec<PathBuf>) -> String {
        let text = format!("video saved: {}", names(&files));
        self.saved.extend(files);
        text
    }

    /// Every status message also goes to the Output panel, once.
    fn log_status(&mut self) {
        if self.status != self.last_logged {
            self.last_logged = self.status.clone();
            let problem = orbit_studio::status::is_problem(&self.status);
            if problem {
                self.bottom = BottomTab::Output;
                self.sizes.bottom_open = true;
            }
            let color = if problem { crate::theme::FAIL } else { crate::theme::MUTED };
            self.push_log(self.status.clone(), color);
        }
    }

    /// How often the newest saved file is in the Output panel, as a link (self-test).
    pub fn links_to_last_saved(&self) -> usize {
        let Some(last) = self.saved.last() else { return 0 };
        self.log.iter().filter(|l| l.files.iter().any(|(_, f)| f == last)).count()
    }

    /// Open a saved picture or video in the app the computer uses for it.
    pub fn open_saved(&mut self, file: &Path, cx: &mut Context<Self>) {
        if file.starts_with(orbit_studio::runs::folder(&self.root)) && file.join("run.json").exists() {
            self.open_results(file.to_path_buf(), cx);
        } else if file.exists() {
            cx.open_with_system(file);
        } else {
            self.status = format!("cannot open {}: it was moved or deleted; look in the Trash", file.display());
        }
        cx.notify();
    }

    fn push_log(&mut self, text: String, color: crate::theme::Role) {
        const KEEP: usize = 2000;
        let files = orbit_studio::files::named_in(&text, &self.saved);
        self.log.push(LogLine { at: self.opened_at.elapsed(), text, color, files });
        if self.log.len() > KEEP {
            self.log.drain(..self.log.len() - KEEP);
        }
    }

    fn stop(&mut self) {
        if let Some(c) = &self.run_cancel {
            c.cancel();
            self.status = "stopping: teardown steps still run".into();
        }
    }

    /// Keys sent to something that is not on this page would reach nothing: the window takes them.
    fn keep_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let on_tests = [&self.editor_focus, &self.panel_focus, &self.screen_focus, &self.text_focus];
        let gone = window.focused(cx).is_none()
            || (self.page != Page::Explorer && on_tests.iter().any(|f| f.is_focused(window)))
            || (self.page != Page::Settings && self.settings.focus.is_focused(window));
        if gone {
            self.window_focus.focus(window, cx);
        }
    }

    /// Keys that work wherever the focus is.
    fn on_window_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (k, m) = (ev.keystroke.key.as_str(), ev.keystroke.modifiers);
        if !(m.platform || m.control) {
            return;
        }
        if let Some(s) = orbit_studio::shortcuts::find(k, m.shift, m.alt) {
            self.command(s, window, cx);
            cx.stop_propagation();
        }
    }

    /// Do what a shortcut stands for.
    pub fn command(&mut self, s: orbit_studio::shortcuts::Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        use orbit_studio::shortcuts::{Command, Group};
        use orbit_studio::shot::Extent;
        let for_device = s.group == Group::Device && s.command != Command::FindDevices;
        if for_device && self.device().is_none() {
            self.status = format!("no device selected for \"{}\": connect one and choose it at the top", s.what);
            cx.notify();
            return;
        }
        match s.command {
            Command::Overview => self.go(Page::Overview, cx),
            Command::Tests => self.go(Page::Explorer, cx),
            Command::Devices => self.go(Page::Devices, cx),
            Command::Results => self.go(Page::Results, cx),
            Command::Settings => self.go(Page::Settings, cx),
            Command::Search => {
                self.page = Page::Explorer;
                self.sizes.left_open = true;
                self.search_focus.focus(window, cx);
            }
            Command::Sidebar => self.toggle_panel(Split::Left, cx),
            Command::BottomPanel => self.toggle_panel(Split::Bottom, cx),
            Command::Properties => self.toggle_panel(Split::Props, cx),
            Command::SideBySide => {
                self.page = Page::Explorer;
                self.show_side_by_side(!self.side.open, cx);
            }
            Command::OwnWindow if self.own_window.is_some() => self.close_own_window(cx),
            Command::OwnWindow => self.open_own_window(cx),
            Command::NewFlow => {
                self.page = Page::Explorer;
                self.new_untitled(cx);
            }
            Command::OpenFlow => self.open(cx),
            Command::Save => self.save(cx),
            Command::RunTest => self.run_flow(false, cx),
            Command::RunAll => self.run_flow(true, cx),
            Command::RunStep | Command::RunFromStep => match self.selected_step {
                None => self.status = "no step selected: click one in the flow first".into(),
                Some(_) if self.run_cancel.is_some() => self.status = "a run is going on: stop it first".into(),
                Some(i) if s.command == Command::RunStep => self.run_step(i, cx),
                Some(i) => self.run_from(i, cx),
            },
            Command::Stop => self.stop(),
            Command::Interact => self.set_mode(Mode::Interact, cx),
            Command::Inspect => self.set_mode(Mode::Inspect, cx),
            Command::Record => self.set_mode(Mode::Record, cx),
            Command::Back => self.add_key(Key::Back, cx),
            Command::Home => self.add_key(Key::Home, cx),
            Command::Enter => self.add_key(Key::Enter, cx),
            Command::TypeText => {
                self.page = Page::Explorer;
                self.type_open = !self.type_open;
                if self.type_open {
                    self.text_focus.focus(window, cx);
                }
            }
            Command::HideKeyboard => self.hide_keyboard(cx),
            Command::ReadScreen => {
                self.snapshot_at = None;
                self.last_frame = None;
                self.refresh(cx);
            }
            Command::Rotate => self.rotate(cx),
            Command::Screenshot => self.take_screenshot(Extent::Screen, cx),
            Command::PageScreenshot => self.take_screenshot(Extent::Page, cx),
            Command::Video => self.toggle_film(cx),
            Command::FindDevices => self.rescan(cx),
        }
        cx.notify();
    }

    pub fn set_mode(&mut self, m: Mode, cx: &mut Context<Self>) {
        self.mode = m;
        self.typing = None;
        self.waiting.clear();
        self.hover = None;
        cx.notify();
    }

    pub fn only(&self) -> Vec<String> {
        self.options.only.clone()
    }

    pub fn chosen_device(&self) -> Option<usize> {
        self.selected
    }

    pub fn has_picture(&self) -> bool {
        self.image.is_some()
    }

    #[cfg(feature = "pictures")]
    pub fn pictures(&self) -> Option<PathBuf> {
        self.options.pictures.clone()
    }

    /// Hold the preview as if the device had just been started, or let it go on.
    #[cfg(feature = "pictures")]
    pub fn hold_waking(&mut self, hold: bool, cx: &mut Context<Self>) {
        if hold {
            self.busy += 1;
            self.snapshot = None;
            self.snapshot_at = None;
            self.last_frame = None;
            self.drop_image(cx);
        } else {
            self.busy = self.busy.saturating_sub(1);
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Show the selected device as if it had been unplugged, or read it again (self-test).
    pub fn hold_gone(&mut self, hold: bool, cx: &mut Context<Self>) {
        if hold {
            self.busy += 1;
            let left = orbit_driver::DriverError::Disconnected {
                device: orbit_core::DeviceId::new("a-long-serial-number-0a022"),
                detail: "adb no longer lists it".into(),
            };
            self.snapshot = Some(Snapshot {
                png: None,
                hierarchy: Err(left.to_string()),
                screenshot_time: Duration::ZERO,
                hierarchy_time: Duration::ZERO,
            });
            self.snapshot_at = Some(Instant::now());
        } else {
            self.busy = self.busy.saturating_sub(1);
            self.snapshot_at = None;
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Where the device's picture goes.
    pub fn screen_bounds(&self) -> Bounds<Pixels> {
        self.screen_area.get()
    }

    /// The device and its tree, for the self-test.
    pub fn ready(&self) -> bool {
        self.busy == 0 && self.hierarchy().is_some()
    }

    /// Up to `n` visible texts, for self-test failure messages.
    pub fn visible_texts(&self, n: usize) -> Vec<String> {
        let Some(h) = self.hierarchy() else { return vec![format!("(no element tree; status: {})", self.status)] };
        h.nodes
            .iter()
            .enumerate()
            .filter(|(i, e)| h.is_visible(*i) && !e.text.is_empty())
            .map(|(_, e)| e.text.clone())
            .take(n)
            .collect()
    }

    pub fn find_text(&self, text: &str) -> Option<Point> {
        let h = self.hierarchy()?;
        h.nodes.iter().enumerate().find(|(i, e)| h.is_visible(*i) && e.text == text).map(|(_, e)| e.bounds.center())
    }

    /// Start a new untitled flow for `app` (self-test).
    pub fn new_flow(&mut self, app: &str) {
        self.doc = FlowDoc::new(FlowDoc::template("Recorded", Some(app)), self.doc.path().to_path_buf());
        self.step_status.clear();
        self.selected_step = None;
    }

    pub fn find(&self, id: &str) -> Option<Point> {
        let h = self.hierarchy()?;
        h.nodes.iter().enumerate().find(|(i, e)| h.is_visible(*i) && e.short_id() == id).map(|(_, e)| e.bounds.center())
    }

    /// Select a device by id (self-test). False when it is not listed.
    pub fn select_by_id(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let at = self.devices.iter().position(|d| d.info.id.as_str() == id);
        if let Some(i) = at {
            self.select_device(i, cx);
        }
        at.is_some()
    }

    pub fn has_tab(&self, path: &Path) -> bool {
        self.tabs.iter().any(|t| t == path)
    }

    /// The untitled flow is this file from now on, with a tab of its own.
    pub fn set_untitled_path(&mut self, path: PathBuf) {
        if !self.tabs.contains(&path) {
            self.tabs.push(path.clone());
        }
        self.doc = FlowDoc::new(self.doc.text(), path);
        self.untitled = false;
    }

    /// End every device connection cleanly (iOS helpers, Android agents), all at once. For
    /// quitting: the helper is told to finish instead of being left to its idle timeout.
    pub fn close_devices(&mut self) -> tokio::task::JoinHandle<()> {
        // Without devices the live loops cannot start a helper again while closing.
        self.selected = None;
        let drivers: Vec<_> = std::mem::take(&mut self.devices).into_iter().map(|d| d.driver).collect();
        self.rt.spawn(async move {
            let mut set = tokio::task::JoinSet::new();
            for d in drivers {
                set.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(10), d.close()).await;
                });
            }
            while set.join_next().await.is_some() {}
        })
    }

    pub fn is_running(&self) -> bool {
        self.run_cancel.is_some()
            || self.busy > 0
            || self.live_busy
            || !self.live_queue.is_empty()
            || !self.waiting.is_empty()
    }
}

/// A video the button records.
struct Filming {
    film: Box<dyn orbit_driver::Film>,
    device: String,
    since: Instant,
}

/// Where files are, for the status line.
fn names(files: &[PathBuf]) -> String {
    files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ")
}

/// A field whose text should not be saved: Android marks password fields; Flutter and iOS
/// apps often only name them.
fn looks_secret(e: &orbit_core::Element) -> bool {
    if e.password {
        return true;
    }
    let words = format!("{} {} {} {}", e.id, e.desc, e.hint, e.text).to_lowercase();
    ["password", "passcode", "passwort", "contraseña", "mot de passe", "পাসওয়ার্ড"].iter().any(|w| words.contains(w))
}

fn hash_bytes(b: &[u8]) -> u64 {
    // Plain pictures are megabytes, 60 times a second: eight bytes at a time.
    const K: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut h = b.len() as u64;
    let (words, rest) = b.as_chunks::<8>();
    for w in words {
        h = (h ^ u64::from_le_bytes(*w)).wrapping_mul(K).rotate_left(29);
    }
    for x in rest {
        h = (h ^ u64::from(*x)).wrapping_mul(K).rotate_left(29);
    }
    h
}

/// Decode a picture, if there is anything to decode.
pub(super) fn picture_of(frame: orbit_driver::Frame, svg: gpui::SvgRenderer) -> Option<Arc<gpui::RenderImage>> {
    let format = match frame.format {
        orbit_driver::FrameFormat::Png => ImageFormat::Png,
        orbit_driver::FrameFormat::Jpeg => ImageFormat::Jpeg,
        orbit_driver::FrameFormat::Bgra { width, height } => {
            // GPUI keeps its pictures in this order of colours, whatever the type says.
            let pixels = image::RgbaImage::from_raw(width, height, frame.bytes)?;
            return Some(Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)])));
        }
    };
    Image::from_bytes(format, frame.bytes).to_image_data(svg).ok()
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Instant::now();
        self.fit_sidebar(window);
        self.fit_inspector(window);
        self.keep_keyboard(window, cx);
        self.log_status();
        self.sync_buffer();
        let main = match self.page {
            Page::Overview => self.overview(window, cx).into_any_element(),
            Page::Devices => self.device_manager(window, cx).into_any_element(),
            Page::Results => self.results_page(window, cx).into_any_element(),
            Page::Settings => self.settings(window, cx).into_any_element(),
            Page::Explorer => {
                let wide = self.side.open;
                let preview = !wide && self.own_window.is_none();
                let props = self.sizes.props_open && (!wide || self.side_inspects());
                let room = self.page_room(window)
                    - 2. * layout::PAD
                    - if preview { self.preview_width(window) + layout::SPLIT_W } else { 0. }
                    - if props { self.sizes.props + layout::SPLIT_W } else { 0. };
                let middle = if wide {
                    self.side_by_side(window, cx).into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .when(self.own_window.is_some(), |d| d.child(self.own_window_bar(cx)))
                        .child(self.editor(None, window, cx))
                        .into_any_element()
                };
                let code = !self.code_gives_way();
                let height = f32::from(window.viewport_size().height)
                    - crate::window::BAR_H
                    - layout::STATUS_H
                    - 2. * layout::PAD
                    - layout::SPLIT_W;
                self.bottom_h.set(self.sizes.bottom_in(height, wide));
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .p(px(layout::PAD))
                    .justify_center()
                    .when(code, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .child(middle)
                                .when(self.sizes.bottom_open, |d| d.child(self.splitter(Split::Bottom, cx)))
                                .child(self.bottom_panel(room, cx)),
                        )
                    })
                    .when(preview && code, |d| d.child(self.splitter(Split::Preview, cx)))
                    .when(preview, |d| d.child(self.preview(window, cx)))
                    .when(props, |d| d.child(self.splitter(Split::Props, cx)).child(self.inspector(window, cx)))
                    .into_any_element()
            }
        };
        let menus = self.menu_layer(cx);
        let root = div()
            .id("root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(WINDOW))
            .text_color(c(TEXT))
            .text_sm()
            .track_focus(&self.window_focus)
            .on_key_down(cx.listener(Self::on_window_key))
            .on_mouse_move(cx.listener(Self::on_drag_move))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|s, _, _, cx| s.end_drag(cx)))
            .when(self.drag.is_some(), |d| {
                if self.drag.is_some_and(|d| d.is_vertical()) { d.cursor_col_resize() } else { d.cursor_row_resize() }
            })
            .child(self.toolbar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .pr(px(layout::EDGE))
                    .child(self.sidebar(window, cx))
                    .map(|d| if self.sizes.left_open { d.child(self.splitter(Split::Left, cx)) } else { d })
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(c(LINE))
                            .bg(c(CONTENT))
                            .child(main),
                    ),
            )
            .child(self.status_line(cx))
            .children(menus)
            .children(crate::window::edges(window));
        let took = t.elapsed();
        self.metrics.renders += 1;
        self.metrics.render_total += took;
        self.metrics.render_max = self.metrics.render_max.max(took);
        // Deferred work runs once this frame has been laid out and painted.
        let this = cx.weak_entity();
        window.defer(cx, move |_, cx| {
            let frame = t.elapsed();
            let _ = this.update(cx, |s, _| {
                s.metrics.frames += 1;
                s.metrics.frame_total += frame;
                s.metrics.frame_max = s.metrics.frame_max.max(frame);
            });
        });
        root
    }
}
