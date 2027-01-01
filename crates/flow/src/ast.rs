//! The parsed form of a flow file.

use std::path::PathBuf;
use std::time::Duration;

use orbit_core::{PercentPoint, Platform, Relation};
use orbit_driver::{Key, PermissionMode};

use crate::run_on::RunOn;
use crate::template::Template;

/// The current (and only) flow format version.
pub const FORMAT_VERSION: u32 = 1;

/// Where something is in a source file. `line` and `col` are 1-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
    /// Character offsets of the node in the source (end exclusive), for in-place editing.
    pub start: usize,
    pub end: usize,
}

/// One flow file.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    pub path: PathBuf,
    pub version: u32,
    pub name: String,
    pub app: AppId,
    pub platform: Option<Platform>,
    pub tags: Vec<String>,
    pub env: Vec<(String, Template)>,
    pub data: Option<DataSource>,
    pub needs: Vec<String>,
    /// Where and how this test runs. Only read for a test that is started itself, not for a
    /// flow another one runs.
    pub run_on: Option<RunOn>,
    pub timeout: Duration,
    pub defaults: Defaults,
    /// Show taps and swipes on the live preview while this flow runs.
    pub show_touches: bool,
    pub setup: Vec<Step>,
    pub steps: Vec<Step>,
    pub teardown: Vec<Step>,
}

/// The app under test, possibly different per platform.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppId {
    pub android: Option<String>,
    pub ios: Option<String>,
}

impl AppId {
    pub fn for_platform(&self, p: Platform) -> Option<&str> {
        match p {
            Platform::Android => self.android.as_deref(),
            Platform::Ios => self.ios.as_deref(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.android.is_none() && self.ios.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DataSource {
    /// A CSV file, resolved relative to the flow file.
    Csv(PathBuf),
    /// Rows written in the flow itself.
    Inline(Vec<Vec<(String, String)>>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Defaults {
    /// Per-step timeout: how long to wait for an element.
    pub timeout: Duration,
    pub retries: u32,
}

impl Default for Defaults {
    fn default() -> Self {
        Self { timeout: Duration::from_secs(10), retries: 0 }
    }
}

/// One step with its options and source position.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub kind: StepKind,
    pub opts: StepOptions,
    pub pos: Pos,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StepOptions {
    pub timeout: Option<Duration>,
    pub retries: Option<u32>,
    /// A failure becomes a warning.
    pub optional: bool,
    /// Skip the step unless this holds.
    pub when: Option<Condition>,
    pub label: Option<String>,
}

/// A selector as written in a flow: strings may contain `${...}` and are resolved at run time.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelectorSpec {
    pub id: Option<TextSpec>,
    pub text: Option<TextSpec>,
    pub desc: Option<TextSpec>,
    pub class: Option<TextSpec>,
    pub label: Option<TextSpec>,
    pub index: Option<usize>,
    pub enabled: Option<bool>,
    pub checked: Option<bool>,
    pub focused: Option<bool>,
    pub selected: Option<bool>,
    pub clickable: Option<bool>,
    pub relations: Vec<(Relation, SelectorSpec)>,
    pub point: Option<PercentPoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMode {
    Exact,
    Contains,
    Regex,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextSpec {
    pub mode: TextMode,
    pub value: Template,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    pub fn parse(s: &str) -> Option<Direction> {
        match s {
            "up" => Some(Direction::Up),
            "down" => Some(Direction::Down),
            "left" => Some(Direction::Left),
            "right" => Some(Direction::Right),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
            Direction::Left => "left",
            Direction::Right => "right",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Visible(SelectorSpec),
    NotVisible(SelectorSpec),
    Platform(Platform),
    /// A phone or tablet (`true`), or an emulator or simulator (`false`).
    RealDevice(bool),
    /// Every listed variable equals the value.
    Env(Vec<(String, Template)>),
    Expr(String),
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepKind {
    Launch {
        app: Option<Template>,
        clear: bool,
        stop: bool,
        permissions: PermissionMode,
        args: Vec<(String, Template)>,
    },
    Stop(Option<Template>),
    ClearData(Option<Template>),
    Tap(SelectorSpec),
    LongPress {
        target: SelectorSpec,
        hold: Duration,
    },
    DoubleTap(SelectorSpec),
    Type {
        text: Template,
        into: Option<SelectorSpec>,
        clear: bool,
    },
    Erase(u32),
    Key(Key),
    Swipe {
        direction: Option<Direction>,
        from: Option<SelectorSpec>,
        to: Option<SelectorSpec>,
        /// Swipe inside this element instead of the whole screen.
        on: Option<SelectorSpec>,
        duration: Duration,
    },
    ScrollUntil {
        target: SelectorSpec,
        direction: Direction,
        max: u32,
    },
    HideKeyboard,
    WaitVisible(SelectorSpec),
    WaitGone(SelectorSpec),
    WaitSettle,
    /// A fixed sleep. Allowed, but `validate` warns.
    WaitFor(Duration),
    Assert {
        check: AssertCheck,
        message: Option<Template>,
    },
    If {
        cond: Condition,
        then: Vec<Step>,
        otherwise: Vec<Step>,
    },
    Repeat {
        times: Option<Template>,
        while_: Option<Condition>,
        until: Option<Condition>,
        max: u32,
        steps: Vec<Step>,
    },
    ForEach {
        items: ForEachItems,
        as_: String,
        steps: Vec<Step>,
    },
    Run {
        file: PathBuf,
        env: Vec<(String, Template)>,
    },
    Set(Vec<(String, Template)>),
    Script(String),
    Screenshot(Option<Template>),
    /// Film from here on, until `stop_video` or the end of the flow.
    StartVideo(Option<Template>),
    StopVideo,
    Fail(Template),
    Log(Template),
    /// Open a web or deep link, as tapping it would.
    OpenLink(Template),
    /// Pretend the device is here (latitude, longitude); `None` gives back its real position.
    SetLocation(Option<(f64, f64)>),
    /// Dark (true) or light appearance for the whole device.
    Appearance(bool),
    /// Send the app away (Home) for this long, then bring it back as it was.
    Background(Duration),
    /// Install an app file; paths relative to the flow file, one per platform.
    Install {
        android: Option<Template>,
        ios: Option<Template>,
    },
    /// Remove an app (the flow's app when not named).
    Uninstall(Option<Template>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssertCheck {
    Visible(SelectorSpec),
    NotVisible(SelectorSpec),
    TextEquals(SelectorSpec, Template),
    TextMatches(SelectorSpec, Template),
    Enabled(SelectorSpec, bool),
    Checked(SelectorSpec, bool),
    Expr(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ForEachItems {
    List(Vec<Template>),
    /// An expression producing an array, or a comma-separated string.
    Expr(String),
}

impl StepKind {
    /// The YAML key of this step, as written in flows.
    pub fn key(&self) -> &'static str {
        match self {
            StepKind::Launch { .. } => "launch",
            StepKind::Stop(_) => "stop",
            StepKind::ClearData(_) => "clear_data",
            StepKind::Tap(_) => "tap",
            StepKind::LongPress { .. } => "long_press",
            StepKind::DoubleTap(_) => "double_tap",
            StepKind::Type { .. } => "type",
            StepKind::Erase(_) => "erase",
            StepKind::Key(_) => "key",
            StepKind::Swipe { .. } => "swipe",
            StepKind::ScrollUntil { .. } => "scroll_until",
            StepKind::HideKeyboard => "hide_keyboard",
            StepKind::WaitVisible(_) | StepKind::WaitGone(_) | StepKind::WaitSettle | StepKind::WaitFor(_) => "wait",
            StepKind::Assert { .. } => "assert",
            StepKind::If { .. } => "if",
            StepKind::Repeat { .. } => "repeat",
            StepKind::ForEach { .. } => "for_each",
            StepKind::Run { .. } => "run",
            StepKind::Set(_) => "set",
            StepKind::Script(_) => "script",
            StepKind::Screenshot(_) => "screenshot",
            StepKind::StartVideo(_) => "start_video",
            StepKind::StopVideo => "stop_video",
            StepKind::Fail(_) => "fail",
            StepKind::Log(_) => "log",
            StepKind::OpenLink(_) => "open_link",
            StepKind::SetLocation(_) => "set_location",
            StepKind::Appearance(_) => "appearance",
            StepKind::Background(_) => "background",
            StepKind::Install { .. } => "install",
            StepKind::Uninstall(_) => "uninstall",
        }
    }

    /// Nested step lists, for walkers.
    pub fn children(&self) -> Vec<&Vec<Step>> {
        match self {
            StepKind::If { then, otherwise, .. } => vec![then, otherwise],
            StepKind::Repeat { steps, .. } | StepKind::ForEach { steps, .. } => vec![steps],
            _ => Vec::new(),
        }
    }

    /// Whether the step only runs other steps, its own or a sub-flow's.
    pub fn holds_steps(&self) -> bool {
        matches!(self, StepKind::If { .. } | StepKind::Repeat { .. } | StepKind::ForEach { .. } | StepKind::Run { .. })
    }

    /// Whether the step itself looks at the screen or changes something on the device.
    pub fn touches_device(&self) -> bool {
        !self.holds_steps()
            && !matches!(
                self,
                StepKind::Set(_)
                    | StepKind::Script(_)
                    | StepKind::Log(_)
                    | StepKind::Fail(_)
                    | StepKind::StartVideo(_)
                    | StepKind::StopVideo
                    | StepKind::Assert { check: AssertCheck::Expr(_), .. }
            )
    }
}
