//! Mock app specs: a YAML file naming screens (saved UI dumps) and transitions, so a whole fake
//! app can live in `examples/` and drive `orbit run --mock` with no device.
//!
//! ```yaml
//! package: com.example.app
//! start: login
//! screens:
//!   login: login.xml                       # a uiautomator dump, relative to this file
//!   home: { dump: home.xml, png: home.png, volatile: [clock], log: ["home is shown"] }
//! transitions:
//!   - { from: login, tap: login, to: home, delay: 800ms, animate: 2 }
//!   - { from: "*", key: back, to: login }
//! log: ["the app starts"]                  # what the app writes to its log
//! servers: ["203.0.113.7:443"]             # whom it is connected to
//! crash: "StateError: no user"             # what is thrown on a transition to `!crash`
//! start_time: 420ms                        # how long it says its start took
//! ```

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_driver::Key;
use saphyr::{LoadableYamlNode, MarkedYamlOwned, ScalarOwned, YamlDataOwned};

use crate::{MockApp, Screen, Transition, Trigger, element_names};

#[derive(Debug, thiserror::Error)]
pub enum SpecError {
    #[error("cannot read {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
}

fn s(node: &MarkedYamlOwned) -> Option<String> {
    match &node.data {
        YamlDataOwned::Value(ScalarOwned::String(v)) => Some(v.clone()),
        YamlDataOwned::Value(ScalarOwned::Integer(i)) => Some(i.to_string()),
        YamlDataOwned::Value(ScalarOwned::Boolean(b)) => Some(b.to_string()),
        _ => None,
    }
}

fn get<'a>(node: &'a MarkedYamlOwned, key: &str) -> Option<&'a MarkedYamlOwned> {
    match &node.data {
        YamlDataOwned::Mapping(m) => m.iter().find(|(k, _)| s(k).as_deref() == Some(key)).map(|(_, v)| v),
        _ => None,
    }
}

/// The list of texts under `key`; none when there is no list.
fn texts(node: &MarkedYamlOwned, key: &str) -> Vec<String> {
    match get(node, key).map(|n| &n.data) {
        Some(YamlDataOwned::Sequence(items)) => items.iter().filter_map(s).collect(),
        _ => Vec::new(),
    }
}

/// Load a spec file and every dump it names.
pub fn load_spec(path: &Path) -> Result<MockApp, SpecError> {
    let invalid = |message: String| SpecError::Invalid { path: path.to_path_buf(), message };
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|source| SpecError::Io { path: p.to_path_buf(), source });
    let src = read(path)?;
    let docs = MarkedYamlOwned::load_from_str(&src).map_err(|e| invalid(e.to_string()))?;
    let root = docs.first().ok_or_else(|| invalid("empty file".into()))?;
    let dir = path.parent().unwrap_or(Path::new("."));

    let package = get(root, "package").and_then(s).ok_or_else(|| invalid("missing `package`".into()))?;
    let start = get(root, "start").and_then(s).ok_or_else(|| invalid("missing `start`".into()))?;

    let mut app = MockApp { package, start, ..Default::default() };
    app.log = texts(root, "log");
    app.crash = get(root, "crash").and_then(s).unwrap_or_default();
    for a in texts(root, "servers") {
        let server =
            a.parse().map_err(|_| invalid(format!("servers: {a:?} is not an address like 203.0.113.7:443")))?;
        app.servers.push(server);
    }
    if let Some(t) = get(root, "start_time").and_then(s) {
        app.start_time = Some(orbit_core::parse_duration(&t).map_err(|e| invalid(format!("start_time: {e}")))?);
    }
    let Some(YamlDataOwned::Mapping(screens)) = get(root, "screens").map(|n| &n.data) else {
        return Err(invalid("`screens` must be a mapping of name: dump.xml".into()));
    };
    for (k, v) in screens.iter() {
        let name = s(k).ok_or_else(|| invalid("screen names must be strings".into()))?;
        let (dump, png, volatile, log) = match s(v) {
            Some(file) => (file, None, Vec::new(), Vec::new()),
            None => {
                let dump =
                    get(v, "dump").and_then(s).ok_or_else(|| invalid(format!("screen {name}: missing `dump`")))?;
                let png = get(v, "png").and_then(s);
                (dump, png, texts(v, "volatile"), texts(v, "log"))
            }
        };
        let xml = read(&dir.join(&dump))?;
        let mut screen = Screen::from_uix(&xml).map_err(|e| invalid(format!("screen {name} ({dump}): {e}")))?;
        if let Some(png) = png {
            let p = dir.join(&png);
            screen.png = Some(std::fs::read(&p).map_err(|source| SpecError::Io { path: p, source })?);
        }
        screen.log = log;
        for v in volatile {
            let idx = screen
                .hierarchy
                .nodes
                .iter()
                .position(|e| element_names(e).contains(&v.as_str()))
                .ok_or_else(|| invalid(format!("screen {name}: volatile element {v:?} not found")))?;
            screen.volatile.push(idx);
        }
        app.screens.insert(name, screen);
    }

    if let Some(YamlDataOwned::Sequence(items)) = get(root, "transitions").map(|n| &n.data) {
        for (i, t) in items.iter().enumerate() {
            let at = |m: &str| invalid(format!("transition {}: {m}", i + 1));
            let from = get(t, "from").and_then(s).unwrap_or_else(|| "*".into());
            let to = get(t, "to").and_then(s).ok_or_else(|| at("missing `to`"))?;
            let on = if let Some(tap) = get(t, "tap").and_then(s) {
                Trigger::Tap(tap)
            } else if let Some(key) = get(t, "key").and_then(s) {
                Trigger::Key(Key::parse(&key).ok_or_else(|| at(&format!("unknown key {key:?}")))?)
            } else if get(t, "type").is_some() {
                Trigger::Type
            } else {
                return Err(at("needs one of `tap`, `key` or `type`"));
            };
            let delay = match get(t, "delay").and_then(s) {
                Some(d) => orbit_core::parse_duration(&d).map_err(|e| at(&e.to_string()))?,
                None => Duration::ZERO,
            };
            let animate_reads = get(t, "animate").and_then(s).and_then(|v| v.parse().ok()).unwrap_or(0);
            app.transitions.push(Transition { from, on, to, delay, animate_reads });
        }
    }

    for name in app.transitions.iter().flat_map(|t| [&t.from, &t.to]) {
        if name != "*" && !name.starts_with('!') && !app.screens.contains_key(name) {
            return Err(invalid(format!("transition names unknown screen {name:?}")));
        }
    }
    if !app.screens.contains_key(&app.start) {
        return Err(invalid(format!("start screen {:?} is not defined", app.start)));
    }
    Ok(app)
}
