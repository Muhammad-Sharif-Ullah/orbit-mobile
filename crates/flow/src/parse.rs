//! YAML → [`Flow`].
//!
//! The parser walks saphyr's position-annotated tree by hand instead of using serde, for two
//! reasons: every error can point at the exact line and column, and it collects *all* errors in a
//! file in one pass instead of stopping at the first.

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_core::{PercentPoint, Platform, Relation, parse_duration};
use orbit_driver::{Key, PermissionMode};
use saphyr::{LoadableYamlNode, MarkedYamlOwned as Node, ScalarOwned, YamlDataOwned};

use crate::ast::*;
use crate::diag::{Diagnostic, Severity, suggest};
use crate::run_on::RunOn;
use crate::template::Template;

/// Top-level keys a flow may have.
pub const FLOW_KEYS: &[&str] = &[
    "version",
    "name",
    "app",
    "platform",
    "tags",
    "env",
    "data",
    "needs",
    "run_on",
    "timeout",
    "defaults",
    "show_touches",
    "setup",
    "steps",
    "teardown",
];

/// Keys of the long form of `run_on:`.
pub const RUN_ON_KEYS: &[&str] = &["devices", "order", "start", "stop_after"];

/// Keys of a devices file (`orbit run --devices`).
pub const DEVICES_FILE_KEYS: &[&str] = &["version", "devices", "same_test", "order", "start", "stop_after"];

/// Every step key the parser accepts. The JSON Schema must list exactly these (tested).
pub const STEP_KEYS: &[&str] = &[
    "launch",
    "stop",
    "clear_data",
    "tap",
    "long_press",
    "double_tap",
    "type",
    "erase",
    "key",
    "back",
    "home",
    "swipe",
    "scroll_until",
    "hide_keyboard",
    "wait",
    "assert",
    "if",
    "repeat",
    "for_each",
    "run",
    "set",
    "script",
    "screenshot",
    "start_video",
    "stop_video",
    "fail",
    "log",
    "open_link",
    "set_location",
    "appearance",
    "background",
    "install",
    "uninstall",
];

/// Keys any step may carry next to its action key.
pub const OPTION_KEYS: &[&str] = &["timeout", "retries", "optional", "when", "label"];

/// Step keys that may be written as a bare string (`- launch`).
const BARE_STEPS: &[&str] = &[
    "launch",
    "stop",
    "clear_data",
    "back",
    "home",
    "hide_keyboard",
    "screenshot",
    "start_video",
    "stop_video",
    "erase",
    "background",
    "uninstall",
];

const SELECTOR_KEYS: &[&str] = &[
    "id",
    "text",
    "desc",
    "class",
    "label",
    "index",
    "enabled",
    "checked",
    "focused",
    "selected",
    "clickable",
    "below",
    "above",
    "left_of",
    "right_of",
    "inside",
    "contains",
    "point",
];

pub const CONDITION_KEYS: &[&str] =
    &["visible", "not_visible", "platform", "device", "env", "expr", "all", "any", "not"];

/// The result of parsing one file: the flow (if it was readable enough to build) and every
/// diagnostic found on the way.
#[derive(Debug)]
pub struct Parsed {
    pub flow: Option<Flow>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parse flow source text. `path` is used for messages and to resolve relative paths.
pub fn parse_flow(src: &str, path: &Path) -> Parsed {
    let mut p = Parser::new(src, path);
    let docs = match Node::load_from_str(src) {
        Ok(d) => d,
        Err(e) => {
            let m = e.marker();
            p.push(Severity::Error, m.line(), m.col() + 1, format!("invalid YAML: {}", e.info()), None);
            return Parsed { flow: None, diagnostics: p.diags };
        }
    };
    let Some(root) = docs.first() else {
        p.push(Severity::Error, 0, 0, "the file is empty".into(), Some("a flow needs at least `steps:`".into()));
        return Parsed { flow: None, diagnostics: p.diags };
    };
    if docs.len() > 1 {
        p.push(Severity::Error, 0, 0, "a flow file must hold one YAML document (found `---`)".into(), None);
    }
    let flow = p.flow(root);
    Parsed { flow, diagnostics: p.diags }
}

/// Parse the text of a devices file: `version: 1`, `devices:` and how to run on them.
pub fn parse_devices_file(src: &str, path: &Path) -> Result<RunOn, Vec<Diagnostic>> {
    let mut p = Parser::new(src, path);
    let docs = Node::load_from_str(src).map_err(|e| {
        let m = e.marker();
        p.push(Severity::Error, m.line(), m.col() + 1, format!("invalid YAML: {}", e.info()), None);
        std::mem::take(&mut p.diags)
    })?;
    let run_on = match docs.first().and_then(|root| Some((root, entries(root)?))) {
        Some((root, es)) => p.devices_file(root, es),
        None => {
            p.push(
                Severity::Error,
                0,
                0,
                "a devices file must be a mapping".into(),
                Some("start with `version: 1`, then `devices:` with a list of names".into()),
            );
            RunOn::default()
        }
    };
    if p.diags.is_empty() { Ok(run_on) } else { Err(p.diags) }
}

/// Read and parse a flow file.
pub fn parse_file(path: &Path) -> Parsed {
    match std::fs::read_to_string(path) {
        Ok(src) => parse_flow(&src, path),
        Err(e) => Parsed {
            flow: None,
            diagnostics: vec![Diagnostic {
                severity: Severity::Error,
                file: path.to_path_buf(),
                line: 0,
                col: 0,
                message: format!("cannot read file: {e}"),
                hint: None,
                snippet: None,
            }],
        },
    }
}

struct Parser {
    file: PathBuf,
    lines: Vec<String>,
    diags: Vec<Diagnostic>,
}

/// A scalar's text, whatever its YAML type.
fn scalar(n: &Node) -> Option<String> {
    match &n.data {
        YamlDataOwned::Value(ScalarOwned::String(s)) => Some(s.clone()),
        YamlDataOwned::Value(ScalarOwned::Integer(i)) => Some(i.to_string()),
        YamlDataOwned::Value(ScalarOwned::FloatingPoint(f)) => Some(f.to_string()),
        YamlDataOwned::Value(ScalarOwned::Boolean(b)) => Some(b.to_string()),
        YamlDataOwned::Representation(s, _, _) => Some(s.clone()),
        YamlDataOwned::Tagged(_, inner) => scalar(inner),
        _ => None,
    }
}

fn is_null(n: &Node) -> bool {
    matches!(n.data, YamlDataOwned::Value(ScalarOwned::Null))
}

fn entries(n: &Node) -> Option<Vec<(String, &Node, &Node)>> {
    match &n.data {
        YamlDataOwned::Mapping(m) => Some(m.iter().map(|(k, v)| (scalar(k).unwrap_or_default(), k, v)).collect()),
        YamlDataOwned::Tagged(_, inner) => entries(inner),
        _ => None,
    }
}

fn seq(n: &Node) -> Option<&Vec<Node>> {
    match &n.data {
        YamlDataOwned::Sequence(s) => Some(s),
        YamlDataOwned::Tagged(_, inner) => seq(inner),
        _ => None,
    }
}

fn pos(n: &Node) -> Pos {
    Pos { line: n.span.start.line(), col: n.span.start.col() + 1, start: n.span.start.index(), end: n.span.end.index() }
}

impl Parser {
    fn new(src: &str, path: &Path) -> Self {
        Self { file: path.to_path_buf(), lines: src.lines().map(str::to_string).collect(), diags: Vec::new() }
    }

    fn push(&mut self, severity: Severity, line: usize, col: usize, message: String, hint: Option<String>) {
        let snippet = line.checked_sub(1).and_then(|i| self.lines.get(i)).cloned();
        self.diags.push(Diagnostic { severity, file: self.file.clone(), line, col, message, hint, snippet });
    }

    fn err(&mut self, n: &Node, message: impl Into<String>) {
        let p = pos(n);
        self.push(Severity::Error, p.line, p.col, message.into(), None);
    }

    fn err_hint(&mut self, n: &Node, message: impl Into<String>, hint: impl Into<String>) {
        let p = pos(n);
        self.push(Severity::Error, p.line, p.col, message.into(), Some(hint.into()));
    }

    fn warn(&mut self, n: &Node, message: impl Into<String>, hint: impl Into<String>) {
        let p = pos(n);
        self.push(Severity::Warning, p.line, p.col, message.into(), Some(hint.into()));
    }

    fn unknown_key(&mut self, key_node: &Node, key: &str, what: &str, known: &[&str]) {
        let hint =
            suggest(key, known.iter().copied()).unwrap_or_else(|| format!("valid {what} keys: {}", known.join(", ")));
        self.err_hint(key_node, format!("unknown {what} key `{key}`"), hint);
    }

    fn string(&mut self, n: &Node, what: &str) -> Option<String> {
        let s = scalar(n);
        if s.is_none() {
            self.err(n, format!("{what} must be a string"));
        }
        s
    }

    fn template(&mut self, n: &Node, what: &str) -> Option<Template> {
        let s = self.string(n, what)?;
        match Template::parse(&s) {
            Ok(t) => Some(t),
            Err(e) => {
                self.err(n, format!("{what}: {e}"));
                None
            }
        }
    }

    fn boolean(&mut self, n: &Node, what: &str) -> Option<bool> {
        match &n.data {
            YamlDataOwned::Value(ScalarOwned::Boolean(b)) => Some(*b),
            _ => {
                self.err(n, format!("{what} must be true or false"));
                None
            }
        }
    }

    fn uint(&mut self, n: &Node, what: &str) -> Option<u32> {
        match &n.data {
            YamlDataOwned::Value(ScalarOwned::Integer(i)) if *i >= 0 => u32::try_from(*i).ok(),
            _ => {
                self.err(n, format!("{what} must be a non-negative whole number"));
                None
            }
        }
    }

    fn duration(&mut self, n: &Node, what: &str) -> Option<Duration> {
        let s = scalar(n);
        match s.as_deref().map(parse_duration) {
            Some(Ok(d)) => Some(d),
            Some(Err(e)) => {
                self.err(n, format!("{what}: {e}"));
                None
            }
            None => {
                self.err(n, format!("{what} must be a duration like 500ms, 10s or 2m"));
                None
            }
        }
    }

    fn string_list(&mut self, n: &Node, what: &str) -> Vec<String> {
        match seq(n) {
            Some(items) => items.iter().filter_map(|i| self.string(i, what)).collect(),
            None => match scalar(n) {
                Some(s) => vec![s],
                None => {
                    self.err(n, format!("{what} must be a list of strings"));
                    Vec::new()
                }
            },
        }
    }

    fn var_map(&mut self, n: &Node, what: &str) -> Vec<(String, Template)> {
        let Some(es) = entries(n) else {
            self.err(n, format!("{what} must be a mapping of NAME: value"));
            return Vec::new();
        };
        let mut out = Vec::new();
        for (k, kn, v) in es {
            if !crate::template::is_var_path(&k) || k.contains('.') {
                self.err_hint(
                    kn,
                    format!("`{k}` is not a valid variable name"),
                    "use letters, digits and `_`, starting with a letter",
                );
                continue;
            }
            if let Some(t) = self.template(v, &format!("{what}.{k}")) {
                out.push((k, t));
            }
        }
        out
    }

    fn flow(&mut self, root: &Node) -> Option<Flow> {
        let Some(es) = entries(root) else {
            self.err_hint(root, "a flow must be a mapping", "start with `steps:` followed by a list of steps");
            return None;
        };
        let mut flow = Flow {
            path: self.file.clone(),
            version: FORMAT_VERSION,
            name: self.file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            app: AppId::default(),
            platform: None,
            tags: Vec::new(),
            env: Vec::new(),
            data: None,
            needs: Vec::new(),
            run_on: None,
            timeout: Duration::from_secs(600),
            defaults: Defaults::default(),
            show_touches: true,
            setup: Vec::new(),
            steps: Vec::new(),
            teardown: Vec::new(),
        };
        let mut saw_steps = false;
        for (key, kn, v) in es {
            match key.as_str() {
                "version" => match self.uint(v, "version") {
                    Some(FORMAT_VERSION) | None => {}
                    Some(other) => self.err_hint(
                        v,
                        format!("flow format version {other} is not supported"),
                        format!(
                            "this Orbit understands version {FORMAT_VERSION}; upgrade Orbit or run `orbit migrate`"
                        ),
                    ),
                },
                "name" => {
                    if let Some(s) = self.string(v, "name") {
                        flow.name = s;
                    }
                }
                "app" => flow.app = self.app(v),
                "platform" => match scalar(v).as_deref() {
                    Some("android") => flow.platform = Some(Platform::Android),
                    Some("ios") => flow.platform = Some(Platform::Ios),
                    Some("any") => flow.platform = None,
                    _ => self.err_hint(v, "unknown platform", "use android, ios or any"),
                },
                "tags" => flow.tags = self.string_list(v, "tags"),
                "env" => flow.env = self.var_map(v, "env"),
                "data" => flow.data = self.data(v),
                "needs" => flow.needs = self.string_list(v, "needs"),
                "run_on" => flow.run_on = Some(self.run_on(v)),
                "timeout" => {
                    if let Some(d) = self.duration(v, "timeout") {
                        flow.timeout = d;
                    }
                }
                "defaults" => self.defaults(v, &mut flow.defaults),
                "show_touches" => {
                    if let Some(b) = self.boolean(v, "show_touches") {
                        flow.show_touches = b;
                    }
                }
                "setup" => flow.setup = self.steps(v),
                "steps" => {
                    saw_steps = true;
                    flow.steps = self.steps(v);
                }
                "teardown" => flow.teardown = self.steps(v),
                other => self.unknown_key(kn, other, "flow", FLOW_KEYS),
            }
        }
        if !saw_steps {
            self.err_hint(root, "the flow has no `steps:`", "add `steps:` with at least one step, e.g. `- launch`");
        }
        Some(flow)
    }

    fn run_on(&mut self, v: &Node) -> RunOn {
        let mut r = RunOn::default();
        match entries(v) {
            Some(es) => {
                for (k, kn, val) in es {
                    if !self.run_on_key(&mut r, &k, val) {
                        self.unknown_key(kn, &k, "run_on", RUN_ON_KEYS);
                    }
                }
            }
            None if is_null(v) => self.err_hint(
                v,
                "`run_on` is empty",
                "name the devices, e.g. `run_on: [iPhone 18 Pro, Pixel_9a]`, or remove the line",
            ),
            None => r.devices = self.device_names(v),
        }
        // Named in the test itself, the devices all run this test.
        r.same_test = (!r.devices.is_empty()).then_some(true);
        r
    }

    fn devices_file(&mut self, root: &Node, es: Vec<(String, &Node, &Node)>) -> RunOn {
        let mut r = RunOn::default();
        let (mut version, mut devices) = (false, false);
        for (k, kn, v) in es {
            match k.as_str() {
                "version" => {
                    version = true;
                    if let Some(other) = self.uint(v, "version").filter(|n| *n != 1) {
                        self.err_hint(
                            v,
                            format!("devices file version {other} is not supported"),
                            "write `version: 1`, or upgrade Orbit",
                        );
                    }
                }
                "same_test" => r.same_test = self.boolean(v, "same_test"),
                _ => {
                    devices |= k == "devices";
                    if !self.run_on_key(&mut r, &k, v) {
                        self.unknown_key(kn, &k, "devices file", DEVICES_FILE_KEYS);
                    }
                }
            }
        }
        if !version {
            self.err_hint(root, "the devices file has no version", "add `version: 1` as its first line");
        }
        if !devices {
            self.err_hint(root, "the devices file names no devices", "add `devices:` with a list of names");
        }
        r
    }

    /// The keys a test and a devices file share. `false` if `key` is none of them.
    fn run_on_key(&mut self, r: &mut RunOn, key: &str, v: &Node) -> bool {
        match key {
            "devices" => r.devices = self.device_names(v),
            "order" => r.order = self.word(v, "order", "use together or one-by-one"),
            "start" => r.start = self.word(v, "start", "use hidden or window; leave it out to start nothing"),
            "stop_after" => r.stop_after = self.boolean(v, "stop_after"),
            _ => return false,
        }
        true
    }

    fn device_names(&mut self, v: &Node) -> Vec<String> {
        let names = self.string_list(v, "devices");
        if names.iter().any(|n| n.trim().is_empty()) || seq(v).is_some_and(Vec::is_empty) {
            self.err_hint(v, "devices has an empty name or no name", "`orbit devices --all` lists the names");
        }
        names
    }

    fn word<T: std::str::FromStr>(&mut self, v: &Node, what: &str, hint: &str) -> Option<T> {
        let word = scalar(v).and_then(|s| s.parse().ok());
        if word.is_none() {
            self.err_hint(v, format!("unknown {what}"), hint);
        }
        word
    }

    fn app(&mut self, v: &Node) -> AppId {
        if let Some(s) = scalar(v) {
            return AppId { android: Some(s.clone()), ios: Some(s) };
        }
        let mut app = AppId::default();
        match entries(v) {
            Some(es) => {
                for (k, kn, val) in es {
                    match k.as_str() {
                        "android" => app.android = self.string(val, "app.android"),
                        "ios" => app.ios = self.string(val, "app.ios"),
                        other => self.unknown_key(kn, other, "app", &["android", "ios"]),
                    }
                }
            }
            None => self.err_hint(v, "app must be a package/bundle id", "e.g. `app: com.example.app`"),
        }
        app
    }

    fn data(&mut self, v: &Node) -> Option<DataSource> {
        if let Some(s) = scalar(v) {
            let base = self.file.parent().unwrap_or(Path::new("."));
            return Some(DataSource::Csv(base.join(s)));
        }
        let Some(rows) = seq(v) else {
            self.err_hint(v, "data must be a CSV file path or a list of rows", "e.g. `data: users.csv`");
            return None;
        };
        let mut out = Vec::new();
        for row in rows {
            match entries(row) {
                Some(es) => out.push(es.into_iter().filter_map(|(k, _, val)| scalar(val).map(|s| (k, s))).collect()),
                None => self.err(row, "each data row must be a mapping of column: value"),
            }
        }
        Some(DataSource::Inline(out))
    }

    fn defaults(&mut self, v: &Node, d: &mut Defaults) {
        let Some(es) = entries(v) else {
            self.err(v, "defaults must be a mapping");
            return;
        };
        for (k, kn, val) in es {
            match k.as_str() {
                "timeout" => {
                    if let Some(t) = self.duration(val, "defaults.timeout") {
                        d.timeout = t;
                    }
                }
                "retries" => {
                    if let Some(r) = self.uint(val, "defaults.retries") {
                        d.retries = r;
                    }
                }
                other => self.unknown_key(kn, other, "defaults", &["timeout", "retries"]),
            }
        }
    }

    fn steps(&mut self, v: &Node) -> Vec<Step> {
        if is_null(v) {
            return Vec::new();
        }
        let Some(items) = seq(v) else {
            self.err_hint(v, "steps must be a list", "start each step with `- `");
            return Vec::new();
        };
        items.iter().filter_map(|i| self.step(i)).collect()
    }

    fn step(&mut self, n: &Node) -> Option<Step> {
        if let Some(word) = scalar(n) {
            if !BARE_STEPS.contains(&word.as_str()) {
                let hint = if STEP_KEYS.contains(&word.as_str()) {
                    format!("`{word}` needs a value, e.g. `- {word}: ...`")
                } else {
                    suggest(&word, STEP_KEYS.iter().copied())
                        .unwrap_or_else(|| format!("steps are: {}", STEP_KEYS.join(", ")))
                };
                self.err_hint(n, format!("unknown step `{word}`"), hint);
                return None;
            }
            let null = Node::value_from_str("~");
            let kind = self.action(&word, &null, n, None)?;
            return Some(Step { kind, opts: StepOptions::default(), pos: pos(n) });
        }
        let Some(es) = entries(n) else {
            self.err(n, "a step must be a step name or a mapping like `tap: ...`");
            return None;
        };

        let mut opts = StepOptions::default();
        let mut action: Option<(String, &Node, &Node)> = None;
        let mut then_node = None;
        let mut else_node = None;
        for (k, kn, v) in es {
            match k.as_str() {
                "timeout" => opts.timeout = self.duration(v, "timeout"),
                "retries" => opts.retries = self.uint(v, "retries"),
                "optional" => opts.optional = self.boolean(v, "optional").unwrap_or(false),
                "when" => opts.when = self.condition(v),
                "label" => opts.label = self.string(v, "label"),
                "then" => then_node = Some((kn, v)),
                "else" => else_node = Some((kn, v)),
                key if STEP_KEYS.contains(&key) => {
                    if let Some((prev, _, _)) = &action {
                        self.err_hint(
                            kn,
                            format!("one step cannot be both `{prev}` and `{key}`"),
                            "put each action in its own `- ` list item",
                        );
                        return None;
                    }
                    action = Some((k.clone(), kn, v));
                }
                other => {
                    let mut known: Vec<&str> = STEP_KEYS.to_vec();
                    known.extend_from_slice(OPTION_KEYS);
                    self.unknown_key(kn, other, "step", &known);
                    return None;
                }
            }
        }
        let Some((key, _kn, v)) = action else {
            self.err_hint(n, "this step has options but no action", format!("add one of: {}", STEP_KEYS.join(", ")));
            return None;
        };
        if key != "if" {
            for (name, node) in [("then", then_node), ("else", else_node)] {
                if let Some((kn, _)) = node {
                    self.err(kn, format!("`{name}` only belongs to an `if` step"));
                }
            }
        }
        let branches = (then_node.map(|(_, v)| v), else_node.map(|(_, v)| v));
        // `assert` and `wait` also accept `timeout` inside their mapping, which reads naturally:
        // `assert: { visible: Home, timeout: 5s }`.
        if matches!(key.as_str(), "assert" | "wait")
            && let Some((_, _, t)) = entries(v).and_then(|es| es.into_iter().find(|(k, _, _)| k == "timeout"))
        {
            let inner = self.duration(t, "timeout");
            if opts.timeout.is_none() {
                opts.timeout = inner;
            }
        }
        let kind = self.action(&key, v, n, Some(branches))?;
        Some(Step { kind, opts, pos: pos(n) })
    }

    #[allow(clippy::type_complexity)]
    fn action(
        &mut self,
        key: &str,
        v: &Node,
        step: &Node,
        branches: Option<(Option<&Node>, Option<&Node>)>,
    ) -> Option<StepKind> {
        let app_arg = |p: &mut Self, v: &Node, what: &str| if is_null(v) { None } else { p.template(v, what) };
        Some(match key {
            "launch" => self.launch(v)?,
            "stop" => StepKind::Stop(app_arg(self, v, "stop")),
            "clear_data" => StepKind::ClearData(app_arg(self, v, "clear_data")),
            "back" => StepKind::Key(Key::Back),
            "home" => StepKind::Key(Key::Home),
            "hide_keyboard" => StepKind::HideKeyboard,
            "screenshot" => StepKind::Screenshot(app_arg(self, v, "screenshot")),
            "start_video" => StepKind::StartVideo(app_arg(self, v, "start_video")),
            "stop_video" => StepKind::StopVideo,
            "tap" => StepKind::Tap(self.selector(v, true, &[])?.0),
            "double_tap" => StepKind::DoubleTap(self.selector(v, true, &[])?.0),
            "long_press" => {
                let (target, extra) = self.selector(v, true, &["hold"])?;
                let hold = match extra.iter().find(|(k, _)| k == "hold") {
                    Some((_, n)) => self.duration(n, "hold")?,
                    None => Duration::from_millis(1000),
                };
                StepKind::LongPress { target, hold }
            }
            "type" => self.type_step(v)?,
            "erase" => StepKind::Erase(if is_null(v) { 50 } else { self.uint(v, "erase")? }),
            "key" => {
                let s = self.string(v, "key")?;
                match Key::parse(&s) {
                    Some(k) => StepKind::Key(k),
                    None => {
                        let names: Vec<&str> = Key::ALL.iter().map(|(n, _)| *n).collect();
                        let hint =
                            suggest(&s, names.iter().copied()).unwrap_or_else(|| format!("keys: {}", names.join(", ")));
                        self.err_hint(v, format!("unknown key `{s}`"), hint);
                        return None;
                    }
                }
            }
            "swipe" => self.swipe(v)?,
            "scroll_until" => self.scroll_until(v)?,
            "wait" => self.wait(v)?,
            "assert" => self.assert(v)?,
            "if" => {
                let cond = self.condition(v)?;
                let (then_n, else_n) = branches.unwrap_or((None, None));
                let Some(then_n) = then_n else {
                    self.err_hint(step, "`if` needs a `then:` list", "add `then: [ ... ]` next to `if:`");
                    return None;
                };
                StepKind::If {
                    cond,
                    then: self.steps(then_n),
                    otherwise: else_n.map(|e| self.steps(e)).unwrap_or_default(),
                }
            }
            "repeat" => self.repeat(v)?,
            "for_each" => self.for_each(v)?,
            "run" => self.run(v)?,
            "set" => StepKind::Set(self.var_map(v, "set")),
            "script" => StepKind::Script(self.string(v, "script")?),
            "fail" => StepKind::Fail(self.template(v, "fail")?),
            "log" => StepKind::Log(self.template(v, "log")?),
            "open_link" => StepKind::OpenLink(self.template(v, "open_link")?),
            "set_location" => self.set_location(v)?,
            "appearance" => match scalar(v).as_deref() {
                Some("dark") => StepKind::Appearance(true),
                Some("light") => StepKind::Appearance(false),
                _ => {
                    self.err_hint(v, "unknown appearance", "use dark or light");
                    return None;
                }
            },
            "background" => {
                StepKind::Background(if is_null(v) { Duration::from_secs(3) } else { self.duration(v, "background")? })
            }
            "install" => self.install(v)?,
            "uninstall" => StepKind::Uninstall(app_arg(self, v, "uninstall")),
            other => {
                self.err(step, format!("unknown step `{other}`"));
                return None;
            }
        })
    }

    /// `{ lat: 23.81, lon: 90.41 }`, `"23.81, 90.41"` or `off`.
    fn set_location(&mut self, v: &Node) -> Option<StepKind> {
        let hint = "write `set_location: { lat: 23.8103, lon: 90.4125 }`, or `set_location: off` for the real position";
        let in_range = |lat: f64, lon: f64| (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon);
        let number = |n: &Node| scalar(n).and_then(|s| s.trim().parse::<f64>().ok()).filter(|f| f.is_finite());
        let at = if let Some(es) = entries(v) {
            let (mut lat, mut lon) = (None, None);
            for (k, kn, val) in es {
                match k.as_str() {
                    "lat" | "latitude" => lat = number(val),
                    "lon" | "lng" | "longitude" => lon = number(val),
                    other => self.unknown_key(kn, other, "set_location", &["lat", "lon"]),
                }
            }
            lat.zip(lon)
        } else {
            match scalar(v).as_deref().map(str::trim) {
                Some("off") => return Some(StepKind::SetLocation(None)),
                Some(s) => s.split_once(',').and_then(|(a, b)| a.trim().parse().ok().zip(b.trim().parse().ok())),
                None => None,
            }
        };
        match at {
            Some((lat, lon)) if in_range(lat, lon) => Some(StepKind::SetLocation(Some((lat, lon)))),
            Some(_) => {
                self.err_hint(
                    v,
                    "set_location is not on Earth",
                    "latitude goes from -90 to 90, longitude from -180 to 180",
                );
                None
            }
            None => {
                self.err_hint(v, "set_location needs a latitude and a longitude", hint);
                None
            }
        }
    }

    /// A file for both platforms, or `{ android: app.apk, ios: App.app }`.
    fn install(&mut self, v: &Node) -> Option<StepKind> {
        if let Some(es) = entries(v) {
            let (mut android, mut ios) = (None, None);
            for (k, kn, val) in es {
                match k.as_str() {
                    "android" => android = self.template(val, "install.android"),
                    "ios" => ios = self.template(val, "install.ios"),
                    other => self.unknown_key(kn, other, "install", &["android", "ios"]),
                }
            }
            if android.is_none() && ios.is_none() {
                self.err_hint(v, "install needs a file", "write `install: { android: app.apk, ios: App.app }`");
                return None;
            }
            return Some(StepKind::Install { android, ios });
        }
        let file = self.template(v, "install")?;
        Some(StepKind::Install { android: Some(file.clone()), ios: Some(file) })
    }

    fn launch(&mut self, v: &Node) -> Option<StepKind> {
        let mut app = None;
        let mut clear = false;
        let mut stop = true;
        let mut permissions = PermissionMode::Keep;
        let mut args = Vec::new();
        if is_null(v) {
        } else if let Some(es) = entries(v) {
            for (k, kn, val) in es {
                match k.as_str() {
                    "app" => app = self.template(val, "launch.app"),
                    "clear" => clear = self.boolean(val, "launch.clear").unwrap_or(false),
                    "stop" => stop = self.boolean(val, "launch.stop").unwrap_or(true),
                    "permissions" => match scalar(val).as_deref() {
                        Some("grant") => permissions = PermissionMode::Grant,
                        Some("deny") => permissions = PermissionMode::Deny,
                        Some("keep") => permissions = PermissionMode::Keep,
                        _ => self.err_hint(val, "unknown permissions mode", "use grant, deny or keep"),
                    },
                    "args" => args = self.var_map(val, "launch.args"),
                    other => self.unknown_key(kn, other, "launch", &["app", "clear", "stop", "permissions", "args"]),
                }
            }
        } else {
            app = self.template(v, "launch")
        }
        Some(StepKind::Launch { app, clear, stop, permissions, args })
    }

    fn type_step(&mut self, v: &Node) -> Option<StepKind> {
        if scalar(v).is_some() {
            return Some(StepKind::Type { text: self.template(v, "type")?, into: None, clear: false });
        }
        let Some(es) = entries(v) else {
            self.err(v, "type must be text or `{ text: ..., into: ..., clear: true }`");
            return None;
        };
        let (mut text, mut into, mut clear) = (None, None, false);
        for (k, kn, val) in es {
            match k.as_str() {
                "text" => text = self.template(val, "type.text"),
                "into" => into = self.selector(val, false, &[]).map(|s| s.0),
                "clear" => clear = self.boolean(val, "type.clear").unwrap_or(false),
                other => self.unknown_key(kn, other, "type", &["text", "into", "clear"]),
            }
        }
        let Some(text) = text else {
            self.err(v, "type needs `text`");
            return None;
        };
        Some(StepKind::Type { text, into, clear })
    }

    fn swipe(&mut self, v: &Node) -> Option<StepKind> {
        let duration = Duration::from_millis(400);
        if let Some(s) = scalar(v) {
            let Some(direction) = Direction::parse(&s) else {
                self.err_hint(
                    v,
                    format!("unknown swipe direction `{s}`"),
                    "use up, down, left or right, or `{ from: ..., to: ... }`",
                );
                return None;
            };
            return Some(StepKind::Swipe { direction: Some(direction), from: None, to: None, on: None, duration });
        }
        let Some(es) = entries(v) else {
            self.err(v, "swipe must be a direction or a mapping");
            return None;
        };
        let (mut direction, mut from, mut to, mut on, mut dur) = (None, None, None, None, duration);
        for (k, kn, val) in es {
            match k.as_str() {
                "direction" => {
                    direction = scalar(val).as_deref().and_then(Direction::parse);
                    if direction.is_none() {
                        self.err_hint(val, "unknown swipe direction", "use up, down, left or right");
                    }
                }
                "from" => from = self.selector(val, true, &[]).map(|s| s.0),
                "to" => to = self.selector(val, true, &[]).map(|s| s.0),
                "on" => on = self.selector(val, false, &[]).map(|s| s.0),
                "duration" => dur = self.duration(val, "swipe.duration").unwrap_or(duration),
                other => self.unknown_key(kn, other, "swipe", &["direction", "from", "to", "on", "duration"]),
            }
        }
        let ok = matches!(
            (&direction, &from, &to),
            (Some(_), None, None) | (None, Some(_), Some(_)) | (Some(_), Some(_), None)
        );
        if !ok {
            self.err_hint(
                v,
                "swipe needs a `direction`, or both `from` and `to`",
                "e.g. `swipe: up` or `swipe: { from: \"50%, 80%\", to: \"50%, 20%\" }`",
            );
            return None;
        }
        Some(StepKind::Swipe { direction, from, to, on, duration: dur })
    }

    fn scroll_until(&mut self, v: &Node) -> Option<StepKind> {
        if scalar(v).is_some() {
            let (target, _) = self.selector(v, false, &[])?;
            return Some(StepKind::ScrollUntil { target, direction: Direction::Down, max: 10 });
        }
        let Some(es) = entries(v) else {
            self.err(v, "scroll_until must be a selector or `{ visible: ..., direction: down, max: 10 }`");
            return None;
        };
        let (mut target, mut direction, mut max) = (None, Direction::Down, 10);
        for (k, kn, val) in es {
            match k.as_str() {
                "visible" => target = self.selector(val, false, &[]).map(|s| s.0),
                "direction" => match scalar(val).as_deref().and_then(Direction::parse) {
                    Some(d) => direction = d,
                    None => self.err_hint(val, "unknown direction", "use up, down, left or right"),
                },
                "max" => max = self.uint(val, "scroll_until.max").unwrap_or(10),
                other => self.unknown_key(kn, other, "scroll_until", &["visible", "direction", "max"]),
            }
        }
        let Some(target) = target else {
            self.err(v, "scroll_until needs `visible: <selector>`");
            return None;
        };
        Some(StepKind::ScrollUntil { target, direction, max })
    }

    fn wait(&mut self, v: &Node) -> Option<StepKind> {
        if let Some(s) = scalar(v) {
            if s == "settle" {
                return Some(StepKind::WaitSettle);
            }
            let d = self.duration(v, "wait")?;
            self.warn(
                v,
                format!("fixed wait of {}", orbit_core::format_duration(d)),
                "fixed sleeps make flows slow and flaky; prefer `wait: { visible: ... }` or `wait: settle`",
            );
            return Some(StepKind::WaitFor(d));
        }
        let es: Vec<_> = entries(v)?.into_iter().filter(|(k, _, _)| k != "timeout").collect();
        if es.len() != 1 {
            self.err_hint(v, "wait takes exactly one of visible, gone, settle", "e.g. `wait: { visible: \"Home\" }`");
            return None;
        }
        let (k, kn, val) = es.into_iter().next()?;
        Some(match k.as_str() {
            "visible" => StepKind::WaitVisible(self.selector(val, false, &[])?.0),
            "gone" => StepKind::WaitGone(self.selector(val, false, &[])?.0),
            "settle" => StepKind::WaitSettle,
            other => {
                self.unknown_key(kn, other, "wait", &["visible", "gone", "settle"]);
                return None;
            }
        })
    }

    fn assert(&mut self, v: &Node) -> Option<StepKind> {
        if scalar(v).is_some() {
            return Some(StepKind::Assert {
                check: AssertCheck::Visible(self.selector(v, false, &[])?.0),
                message: None,
            });
        }
        let Some(es) = entries(v) else {
            self.err(v, "assert must be a selector or a mapping like `{ visible: ... }`");
            return None;
        };
        let mut message = None;
        let mut check = None;
        const ASSERT_KEYS: &[&str] = &[
            "visible",
            "not_visible",
            "text",
            "enabled",
            "disabled",
            "checked",
            "unchecked",
            "expr",
            "message",
            "timeout",
        ];
        for (k, kn, val) in es {
            let c = match k.as_str() {
                "message" => {
                    message = self.template(val, "assert.message");
                    continue;
                }
                "timeout" => continue,
                "visible" => AssertCheck::Visible(self.selector(val, false, &[])?.0),
                "not_visible" => AssertCheck::NotVisible(self.selector(val, false, &[])?.0),
                "enabled" => AssertCheck::Enabled(self.selector(val, false, &[])?.0, true),
                "disabled" => AssertCheck::Enabled(self.selector(val, false, &[])?.0, false),
                "checked" => AssertCheck::Checked(self.selector(val, false, &[])?.0, true),
                "unchecked" => AssertCheck::Checked(self.selector(val, false, &[])?.0, false),
                "expr" => {
                    let e = self.string(val, "assert.expr")?;
                    self.check_expr(val, &e);
                    AssertCheck::Expr(e)
                }
                "text" => {
                    let (sel, extra) = self.selector(val, false, &["equals", "matches"])?;
                    let mut out = None;
                    for (ek, en) in extra {
                        let t = self.template(en, &format!("assert.text.{ek}"))?;
                        if ek == "matches"
                            && let Some(s) = t.as_static()
                            && let Err(e) = orbit_core::TextMatch::regex(&s)
                        {
                            self.err(en, format!("invalid regex: {e}"));
                        }
                        out = Some(if ek == "equals" {
                            AssertCheck::TextEquals(sel.clone(), t)
                        } else {
                            AssertCheck::TextMatches(sel.clone(), t)
                        });
                    }
                    match out {
                        Some(c) => c,
                        None => {
                            self.err_hint(
                                val,
                                "assert.text needs `equals` or `matches`",
                                "e.g. `text: { id: total, equals: \"$5\" }`",
                            );
                            return None;
                        }
                    }
                }
                other => {
                    self.unknown_key(kn, other, "assert", ASSERT_KEYS);
                    return None;
                }
            };
            if check.is_some() {
                self.err_hint(kn, "one assert checks one thing", "split it into several `assert` steps");
                return None;
            }
            check = Some(c);
        }
        let Some(check) = check else {
            self.err(v, "assert needs something to check, e.g. `visible: ...`");
            return None;
        };
        Some(StepKind::Assert { check, message })
    }

    fn repeat(&mut self, v: &Node) -> Option<StepKind> {
        let Some(es) = entries(v) else {
            self.err_hint(v, "repeat must be a mapping", "e.g. `repeat: { times: 3, steps: [ ... ] }`");
            return None;
        };
        let (mut times, mut while_, mut until, mut max, mut steps, mut saw_steps) =
            (None, None, None, None, Vec::new(), false);
        for (k, kn, val) in es {
            match k.as_str() {
                "times" => times = self.template(val, "repeat.times"),
                "while" => while_ = self.condition(val),
                "until" => until = self.condition(val),
                "max" => max = self.uint(val, "repeat.max"),
                "steps" => {
                    saw_steps = true;
                    steps = self.steps(val);
                }
                other => self.unknown_key(kn, other, "repeat", &["times", "while", "until", "max", "steps"]),
            }
        }
        if !saw_steps {
            self.err(v, "repeat needs `steps:`");
        }
        if times.is_none() && while_.is_none() && until.is_none() {
            self.err_hint(v, "repeat needs `times`, `while` or `until`", "e.g. `times: 3`");
            return None;
        }
        Some(StepKind::Repeat { times, while_, until, max: max.unwrap_or(100), steps })
    }

    fn for_each(&mut self, v: &Node) -> Option<StepKind> {
        let Some(es) = entries(v) else {
            self.err_hint(v, "for_each must be a mapping", "e.g. `for_each: { in: [a, b], as: item, steps: [ ... ] }`");
            return None;
        };
        let (mut items, mut as_, mut steps) = (None, "item".to_string(), Vec::new());
        for (k, kn, val) in es {
            match k.as_str() {
                "in" => {
                    items = match seq(val) {
                        Some(list) => Some(ForEachItems::List(
                            list.iter().filter_map(|i| self.template(i, "for_each.in")).collect(),
                        )),
                        None => self.string(val, "for_each.in").map(ForEachItems::Expr),
                    }
                }
                "as" => {
                    if let Some(s) = self.string(val, "for_each.as") {
                        if crate::template::is_var_path(&s) && !s.contains('.') {
                            as_ = s;
                        } else {
                            self.err(val, format!("`{s}` is not a valid variable name"));
                        }
                    }
                }
                "steps" => steps = self.steps(val),
                other => self.unknown_key(kn, other, "for_each", &["in", "as", "steps"]),
            }
        }
        let Some(items) = items else {
            self.err(v, "for_each needs `in:`");
            return None;
        };
        Some(StepKind::ForEach { items, as_, steps })
    }

    fn run(&mut self, v: &Node) -> Option<StepKind> {
        let base = self.file.parent().unwrap_or(Path::new(".")).to_path_buf();
        if let Some(s) = scalar(v) {
            return Some(StepKind::Run { file: base.join(s), env: Vec::new() });
        }
        let es = entries(v)?;
        let (mut file, mut env) = (None, Vec::new());
        for (k, kn, val) in es {
            match k.as_str() {
                "file" => file = self.string(val, "run.file").map(|s| base.join(s)),
                "env" => env = self.var_map(val, "run.env"),
                other => self.unknown_key(kn, other, "run", &["file", "env"]),
            }
        }
        let Some(file) = file else {
            self.err(v, "run needs `file:`");
            return None;
        };
        Some(StepKind::Run { file, env })
    }

    fn condition(&mut self, v: &Node) -> Option<Condition> {
        if scalar(v).is_some() {
            return Some(Condition::Visible(self.selector(v, false, &[])?.0));
        }
        let Some(es) = entries(v) else {
            self.err(v, "a condition must be a selector or a mapping like `{ visible: ... }`");
            return None;
        };
        let mut all = Vec::new();
        for (k, kn, val) in es {
            let c = match k.as_str() {
                "visible" => Condition::Visible(self.selector(val, false, &[])?.0),
                "not_visible" => Condition::NotVisible(self.selector(val, false, &[])?.0),
                "platform" => match scalar(val).as_deref() {
                    Some("android") => Condition::Platform(Platform::Android),
                    Some("ios") => Condition::Platform(Platform::Ios),
                    _ => {
                        self.err_hint(val, "unknown platform", "use android or ios");
                        return None;
                    }
                },
                "device" => match scalar(val).as_deref() {
                    Some("real") => Condition::RealDevice(true),
                    Some("virtual") => Condition::RealDevice(false),
                    _ => {
                        self.err_hint(
                            val,
                            "unknown kind of device",
                            "use real (a phone or tablet) or virtual (an emulator or simulator)",
                        );
                        return None;
                    }
                },
                "env" => Condition::Env(self.var_map(val, "env")),
                "expr" => {
                    let e = self.string(val, "expr")?;
                    self.check_expr(val, &e);
                    Condition::Expr(e)
                }
                "all" | "any" => {
                    let Some(items) = seq(val) else {
                        self.err(val, format!("`{k}` must be a list of conditions"));
                        return None;
                    };
                    let cs: Vec<Condition> = items.iter().filter_map(|i| self.condition(i)).collect();
                    if k == "all" { Condition::All(cs) } else { Condition::Any(cs) }
                }
                "not" => Condition::Not(Box::new(self.condition(val)?)),
                other => {
                    self.unknown_key(kn, other, "condition", CONDITION_KEYS);
                    return None;
                }
            };
            all.push(c);
        }
        match all.len() {
            0 => {
                self.err(v, "empty condition");
                None
            }
            1 => all.pop(),
            _ => Some(Condition::All(all)),
        }
    }

    /// Syntax-check an expression now, so typos fail in `validate` rather than mid-run.
    fn check_expr(&mut self, n: &Node, expr: &str) {
        if let Err(e) = crate::eval::check_syntax(expr) {
            self.err(n, format!("invalid expression: {e}"));
        }
    }

    fn text_spec(&mut self, n: &Node, what: &str) -> Option<TextSpec> {
        if scalar(n).is_some() {
            return Some(TextSpec { mode: TextMode::Exact, value: self.template(n, what)? });
        }
        let es = entries(n);
        let Some(es) = es.filter(|e| e.len() == 1) else {
            self.err_hint(
                n,
                format!("{what} must be text or one of `{{ regex: ... }}`, `{{ contains: ... }}`"),
                "e.g. `text: { regex: \"^Sign ?in$\" }`",
            );
            return None;
        };
        let (k, kn, val) = es.into_iter().next()?;
        let mode = match k.as_str() {
            "regex" => TextMode::Regex,
            "contains" => TextMode::Contains,
            "equals" => TextMode::Exact,
            other => {
                self.unknown_key(kn, other, "text match", &["regex", "contains", "equals"]);
                return None;
            }
        };
        let value = self.template(val, what)?;
        if mode == TextMode::Regex
            && let Some(s) = value.as_static()
            && let Err(e) = orbit_core::TextMatch::regex(&s)
        {
            self.err(val, format!("invalid regex: {e}"));
            return None;
        }
        Some(TextSpec { mode, value })
    }

    /// Parse a selector. `allow_point` lets a bare `"50%, 80%"` string mean a screen point.
    /// `extra` names additional keys the caller wants back (e.g. `hold`, `equals`).
    fn selector<'n>(
        &mut self,
        n: &'n Node,
        allow_point: bool,
        extra: &[&str],
    ) -> Option<(SelectorSpec, Vec<(String, &'n Node)>)> {
        if let Some(s) = scalar(n) {
            if allow_point && let Some(p) = PercentPoint::parse(&s) {
                return Some((SelectorSpec { point: Some(p), ..Default::default() }, Vec::new()));
            }
            if s.is_empty() {
                self.err(n, "empty selector");
                return None;
            }
            return Some((
                SelectorSpec { label: Some(self.text_spec(n, "selector")?), ..Default::default() },
                Vec::new(),
            ));
        }
        let Some(es) = entries(n) else {
            self.err_hint(n, "a selector must be text or a mapping", "e.g. `{ id: login }` or `\"Sign in\"`");
            return None;
        };
        let mut sel = SelectorSpec::default();
        let mut extras = Vec::new();
        let mut ok = true;
        for (k, kn, val) in es {
            match k.as_str() {
                "id" => sel.id = self.text_spec(val, "id"),
                "text" => sel.text = self.text_spec(val, "text"),
                "desc" => sel.desc = self.text_spec(val, "desc"),
                "class" => sel.class = self.text_spec(val, "class"),
                "label" => sel.label = self.text_spec(val, "label"),
                "index" => sel.index = self.uint(val, "index").map(|i| i as usize),
                "enabled" => sel.enabled = self.boolean(val, "enabled"),
                "checked" => sel.checked = self.boolean(val, "checked"),
                "focused" => sel.focused = self.boolean(val, "focused"),
                "selected" => sel.selected = self.boolean(val, "selected"),
                "clickable" => sel.clickable = self.boolean(val, "clickable"),
                "point" => match scalar(val).as_deref().and_then(PercentPoint::parse) {
                    Some(p) => {
                        sel.point = Some(p);
                        self.warn(
                            val,
                            "coordinate selector",
                            "points break on other screen sizes and layouts; prefer id, text or desc",
                        );
                    }
                    None => {
                        self.err_hint(val, "invalid point", "write percentages, e.g. `point: \"50%, 82%\"`");
                        ok = false;
                    }
                },
                rel if Relation::ALL.iter().any(|(r, _)| *r == rel) => {
                    let relation = Relation::ALL.iter().find(|(r, _)| *r == rel).map(|(_, r)| *r)?;
                    match self.selector(val, false, &[]) {
                        Some((anchor, _)) => sel.relations.push((relation, anchor)),
                        None => ok = false,
                    }
                }
                other if extra.contains(&other) => extras.push((k.clone(), val)),
                other => {
                    let mut known: Vec<&str> = SELECTOR_KEYS.to_vec();
                    known.extend_from_slice(extra);
                    self.unknown_key(kn, other, "selector", &known);
                    ok = false;
                }
            }
        }
        if !ok {
            return None;
        }
        if sel == SelectorSpec::default() {
            self.err_hint(n, "empty selector", "give at least one of id, text, desc, class");
            return None;
        }
        if sel.point.is_some() && sel != (SelectorSpec { point: sel.point, ..Default::default() }) {
            self.err(n, "`point` cannot be combined with other selector fields");
            return None;
        }
        Some((sel, extras))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(src: &str) -> Flow {
        let p = parse_flow(src, Path::new("t.yaml"));
        let errs: Vec<_> = p.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert!(errs.is_empty(), "unexpected errors: {errs:#?}");
        p.flow.unwrap()
    }

    fn errors(src: &str) -> Vec<Diagnostic> {
        parse_flow(src, Path::new("t.yaml")).diagnostics.into_iter().filter(|d| d.is_error()).collect()
    }

    #[test]
    fn a_wrong_kind_of_device_is_told_what_to_write() {
        let e = errors("app: a.b\nsteps:\n  - home:\n    when: { device: emulator }\n");
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(e[0].message, "unknown kind of device");
        assert!(e[0].hint.as_deref().is_some_and(|h| h.contains("virtual (an emulator")), "{e:?}");
    }

    #[test]
    fn the_brief_example_parses() {
        let f = ok(r#"
app: com.example.app
platform: android
tags: [smoke]
env: { USER: demo }
data: users.csv
needs: [account:admin]
steps:
  - launch
  - tap: { text: "Username" }
  - type: "${row.username}"
  - if: { visible: "Welcome" }
    then: [{ tap: { id: "continue" } }]
    else: [{ fail: "login screen missing" }]
  - repeat: { times: 3, steps: [{ swipe: up }] }
  - assert: { visible: "Home" }
  - run: flows/logout.yaml
"#);
        assert_eq!(f.app.android.as_deref(), Some("com.example.app"));
        assert_eq!(f.platform, Some(Platform::Android));
        assert_eq!(f.needs, vec!["account:admin"]);
        assert_eq!(f.steps.len(), 7);
        assert!(matches!(f.data, Some(DataSource::Csv(ref p)) if p.ends_with("users.csv")));
        let StepKind::If { then, otherwise, .. } = &f.steps[3].kind else { panic!("if") };
        assert_eq!((then.len(), otherwise.len()), (1, 1));
        let StepKind::Run { file, .. } = &f.steps[6].kind else { panic!("run") };
        assert_eq!(file, Path::new("flows/logout.yaml"));
        assert_eq!(f.steps[1].pos.line, 10);
    }

    #[test]
    fn options_and_shorthands() {
        let f = ok(r#"
steps:
  - tap: "Sign in"
    timeout: 3s
    retries: 2
    optional: true
    label: press sign in
    when: { platform: android }
  - long_press: { id: item, hold: 2s }
  - wait: { gone: { class: ProgressBar } }
  - wait: settle
  - assert: { text: { id: total, equals: "$5" }, message: "bad total", timeout: 7s }
  - swipe: { from: "50%, 80%", to: "50%, 20%" }
  - key: volume_up
  - back
  - scroll_until: { visible: Settings, max: 5 }
  - for_each: { in: [a, b], as: letter, steps: [{ type: "${letter}" }] }
  - set: { count: "${count + 1}" }
"#);
        let s = &f.steps[0];
        assert_eq!(s.opts.timeout, Some(Duration::from_secs(3)));
        assert_eq!(s.opts.retries, Some(2));
        assert!(s.opts.optional);
        assert!(matches!(s.opts.when, Some(Condition::Platform(Platform::Android))));
        assert!(matches!(f.steps[1].kind, StepKind::LongPress { hold, .. } if hold == Duration::from_secs(2)));
        assert!(matches!(f.steps[4].kind, StepKind::Assert { check: AssertCheck::TextEquals(..), message: Some(_) }));
        assert_eq!(f.steps[4].opts.timeout, Some(Duration::from_secs(7)));
        let StepKind::Swipe { from: Some(from), .. } = &f.steps[5].kind else { panic!("swipe") };
        assert!(from.point.is_some());
        assert!(matches!(f.steps[7].kind, StepKind::Key(Key::Back)));
    }

    #[test]
    fn misspelled_step_suggests_fix_with_position() {
        let e = errors("steps:\n  - tapp: \"OK\"\n");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].line, e[0].col), (2, 5));
        assert!(e[0].message.contains("unknown step key `tapp`"), "{}", e[0].message);
        assert_eq!(e[0].hint.as_deref(), Some("did you mean `tap`?"));
    }

    #[test]
    fn device_controls_parse_and_bad_values_say_how() {
        let f = ok(r#"
steps:
  - open_link: "myapp://home"
  - set_location: { lat: 23.81, lon: 90.41 }
  - set_location: "51.5, -0.12"
  - set_location: off
  - appearance: light
  - background
  - background: 10s
  - install: app.apk
  - install: { android: a.apk, ios: A.app }
  - uninstall
"#);
        let kinds: Vec<&StepKind> = f.steps.iter().map(|s| &s.kind).collect();
        assert_eq!(kinds[1], &StepKind::SetLocation(Some((23.81, 90.41))));
        assert_eq!(kinds[2], &StepKind::SetLocation(Some((51.5, -0.12))));
        assert_eq!(kinds[3], &StepKind::SetLocation(None));
        assert_eq!(kinds[4], &StepKind::Appearance(false));
        assert_eq!(kinds[5], &StepKind::Background(Duration::from_secs(3)));
        assert_eq!(kinds[9], &StepKind::Uninstall(None));
        let e = errors("steps:\n  - set_location: { lat: 123, lon: 0 }\n  - appearance: dim\n  - set_location: here\n");
        assert_eq!(e.len(), 3, "{e:#?}");
        assert!(e[0].hint.as_deref().is_some_and(|h| h.contains("-90 to 90")));
        assert_eq!(e[1].hint.as_deref(), Some("use dark or light"));
        assert!(e[2].hint.as_deref().is_some_and(|h| h.contains("set_location: off")));
    }

    #[test]
    fn collects_multiple_errors() {
        let e = errors("steps:\n  - tap: {}\n  - key: warp\n  - swipe: sideways\n  - wait: 10 parsecs\n");
        assert_eq!(e.len(), 4, "{e:#?}");
    }

    #[test]
    fn fixed_wait_and_points_warn() {
        let p = parse_flow("steps:\n  - wait: 2s\n  - tap: { point: \"10%, 10%\" }\n", Path::new("t.yaml"));
        let warns: Vec<_> = p.diagnostics.iter().filter(|d| !d.is_error()).collect();
        assert_eq!(warns.len(), 2);
    }

    #[test]
    fn structural_errors() {
        assert!(!errors("steps:\n  - if: \"A\"\n").is_empty(), "if without then");
        assert!(!errors("steps:\n  - tap: A\n    type: b\n").is_empty(), "two actions");
        assert!(!errors("steps:\n  - tap: A\n    then: []\n").is_empty(), "then outside if");
        assert!(!errors("version: 2\nsteps: []\n").is_empty(), "future version");
        assert!(!errors("name: x\n").is_empty(), "no steps");
        assert!(!errors("steps:\n  - tap: { text: { regex: \"(\" } }\n").is_empty(), "bad regex");
        assert!(!errors("steps: [ {tap: a} \n").is_empty(), "bad yaml");
        assert!(!errors("steps:\n  - tap\n").is_empty(), "tap needs a value");
        assert!(errors("steps:\n  - erase\n").is_empty(), "bare erase clears 50 characters");
        assert!(!errors("a: 1\na: 2\nsteps: []\n").is_empty(), "duplicate key");
    }

    #[test]
    fn per_platform_app_ids() {
        let f = ok("app: { android: com.a, ios: com.A }\nsteps: [launch]\n");
        assert_eq!(f.app.for_platform(Platform::Ios), Some("com.A"));
    }
}
