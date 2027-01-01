//! Suggestions while typing a flow: step names, options, element names on the device's screen,
//! variables and flow files. Everything offered comes from the flow format, the open flow, the
//! project or the screen; nothing is guessed and nothing leaves this computer.

use orbit_core::Hierarchy;
use orbit_driver::Key;
use orbit_flow::parse::{FLOW_KEYS, OPTION_KEYS, STEP_KEYS};

use crate::text::Pos;

/// One thing that can be put in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// What the list shows.
    pub label: String,
    /// What it is, in a few words.
    pub detail: String,
    /// The text to put in.
    pub insert: String,
}

/// What can be typed at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// The text from this column up to the cursor is replaced.
    pub from: usize,
    pub items: Vec<Suggestion>,
}

/// What is known besides the open flow.
#[derive(Debug, Clone, Copy, Default)]
pub struct Known<'a> {
    pub screen: Option<&'a Hierarchy>,
    /// Flow files a `run` step can name, relative to the open flow.
    pub flows: &'a [String],
    /// Variables given from outside the flow.
    pub vars: &'a [String],
}

/// The list is never longer than this.
const MOST: usize = 40;

/// Keys whose value names an element.
const ELEMENT_KEYS: &[&str] = &[
    "tap",
    "double_tap",
    "long_press",
    "assert",
    "scroll_until",
    "visible",
    "not_visible",
    "gone",
    "enabled",
    "disabled",
    "checked",
    "unchecked",
    "into",
    "from",
    "to",
    "on",
    "below",
    "above",
    "left_of",
    "right_of",
    "inside",
    "contains",
];

const DIRECTIONS: &[&str] = &["up", "down", "left", "right"];

/// What a step does, in a few words.
fn step_detail(key: &str) -> &'static str {
    match key {
        "launch" => "start the app",
        "stop" => "close the app",
        "clear_data" => "forget the app's data",
        "tap" => "tap an element",
        "long_press" => "press and hold",
        "double_tap" => "tap twice",
        "type" => "type text",
        "erase" => "delete characters",
        "key" => "press a key",
        "back" => "go back",
        "home" => "go to the home screen",
        "swipe" => "swipe the screen",
        "scroll_until" => "scroll to an element",
        "hide_keyboard" => "close the keyboard",
        "wait" => "wait for something",
        "assert" => "check the screen",
        "if" => "only when something is true",
        "repeat" => "do steps again",
        "for_each" => "do steps for each item",
        "run" => "run another flow",
        "set" => "set a variable",
        "script" => "run a script",
        "screenshot" => "save a picture",
        "start_video" => "film from here on",
        "stop_video" => "save the video",
        "fail" => "stop with an error",
        "log" => "write to the output",
        "open_link" => "open a web or deep link",
        "set_location" => "pretend a GPS position",
        "appearance" => "dark or light mode",
        "background" => "leave the app, then come back",
        "install" => "install an app file",
        "uninstall" => "remove an app",
        _ => "step",
    }
}

fn option_detail(key: &str) -> &'static str {
    match key {
        "timeout" => "how long to wait",
        "retries" => "try again this often",
        "optional" => "go on when it fails",
        "when" => "only when something is true",
        _ => "name shown in the results",
    }
}

/// A ready value for steps whose shape is hard to remember: the device controls.
fn template(key: &str) -> Option<&'static str> {
    Some(match key {
        "open_link" => "\"https://example.com\"",
        "set_location" => "{ lat: 23.8103, lon: 90.4125 }",
        "appearance" => "dark",
        "background" => "5s",
        "install" => "{ android: app.apk, ios: App.app }",
        _ => return None,
    })
}

/// `launch` and the like stand alone; the others need a value.
fn stands_alone(key: &str) -> bool {
    matches!(
        key,
        "launch"
            | "stop"
            | "clear_data"
            | "back"
            | "home"
            | "hide_keyboard"
            | "screenshot"
            | "start_video"
            | "stop_video"
    )
}

fn suggestion(label: &str, detail: &str, insert: impl Into<String>) -> Suggestion {
    Suggestion { label: label.into(), detail: detail.into(), insert: insert.into() }
}

fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}

/// The part before ` #`, when the cursor is not in a comment.
fn in_comment(before: &str) -> bool {
    let mut quote = None;
    let mut last = ' ';
    for c in before.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' && last == ' ' => return true,
            None => {}
        }
        last = c;
    }
    false
}

fn is_key(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The top-level key the line belongs to (`steps`, `env`, …).
fn section(lines: &[String], line: usize) -> Option<&str> {
    lines.get(..line)?.iter().rev().find_map(|l| {
        let key = l.split(':').next()?;
        (indent_of(l) == 0 && l.contains(':') && is_key(key)).then_some(key)
    })
}

/// Suggestions at `cursor`. `asked`: the person asked for them (Ctrl+Space), so an empty line
/// gets them too.
pub fn complete(lines: &[String], cursor: Pos, known: Known, asked: bool) -> Option<Completion> {
    let line = lines.get(cursor.line)?;
    let before: String = line.chars().take(cursor.col).collect();
    let after: String = line.chars().skip(cursor.col).collect();
    if in_comment(&before) || after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let (typed, all) = candidates(lines, cursor.line, &before, &after, known, asked)?;
    let mut items = matching(all, typed);
    // Nothing left to add: the word is complete.
    if items.iter().any(|i| i.insert.trim_end() == typed) {
        return None;
    }
    items.truncate(MOST);
    (!items.is_empty()).then(|| Completion { from: cursor.col - typed.chars().count(), items })
}

/// What fits here, and the part of it typed so far.
fn candidates<'a>(
    lines: &[String],
    line: usize,
    before: &'a str,
    after: &str,
    known: Known,
    asked: bool,
) -> Option<(&'a str, Vec<Suggestion>)> {
    if let Some(i) = before.rfind("${") {
        let typed = &before[i + 2..];
        if !typed.contains('}') {
            return Some((typed, variables(lines, typed, after, known)));
        }
    }
    let indent = indent_of(before);
    let body = &before[indent..];
    let (item, body) = match body.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, body),
    };
    if let Some((key, value)) = body.split_once(':').filter(|(k, _)| is_key(k)) {
        return value.starts_with(' ').then(|| values(key, value.trim_start(), known)).flatten();
    }
    // Typing a key. A line that goes on already has one.
    if !after.trim().is_empty() || !(body.is_empty() || is_key(body)) || (body.is_empty() && !asked) {
        return None;
    }
    let inside = section(lines, line);
    if indent == 0 && !item {
        let used = |k: &str| lines.iter().any(|l| l.split(':').next() == Some(k));
        let keys = FLOW_KEYS.iter().filter(|k| !used(k));
        return Some((body, keys.map(|k| suggestion(k, "flow setting", format!("{k}: "))).collect()));
    }
    if !matches!(inside, Some("steps" | "setup" | "teardown")) {
        return None;
    }
    // Deeper than the step above: an option of that step.
    let above = (0..line).rev().find(|n| lines[*n].trim_start().starts_with("- "));
    if let Some(n) = above.filter(|n| !item && indent > indent_of(&lines[*n])) {
        let used = |k: &str| {
            let siblings = lines[n..].iter().skip(1).take_while(|l| !l.trim_start().starts_with('-'));
            siblings.into_iter().any(|l| l.trim_start().split(':').next() == Some(k) && l.contains(':'))
        };
        let keys = OPTION_KEYS.iter().filter(|k| !used(k));
        return Some((body, keys.map(|k| suggestion(k, option_detail(k), format!("{k}: "))).collect()));
    }
    let dash = if item { "" } else { "- " };
    let end = |k: &str| if stands_alone(k) { "" } else { ": " };
    let steps = STEP_KEYS.iter().map(|k| match template(k) {
        Some(t) => suggestion(k, step_detail(k), format!("{dash}{k}: {t}")),
        None => suggestion(k, step_detail(k), format!("{dash}{k}{}", end(k))),
    });
    Some((body, steps.collect()))
}

/// The value of `key`, typed so far as `value`.
fn values<'a>(key: &str, value: &'a str, known: Known) -> Option<(&'a str, Vec<Suggestion>)> {
    // Inside `{ … }`: the last `key: value` in it.
    if let Some(open) = value.rfind(['{', ',']).filter(|_| value.starts_with('{') && !value.contains('}')) {
        let part = value[open + 1..].trim_start();
        return match part.split_once(':').filter(|(k, _)| is_key(k.trim())) {
            Some(("id", v)) => Some((v.trim_start(), ids(known.screen?))),
            Some((k, v)) => values(k.trim(), v.trim_start(), known),
            None if ELEMENT_KEYS.contains(&key) => {
                let keys = ["id", "text", "desc", "visible", "index", "timeout"];
                let fits = |k: &&str| *k != "visible" || matches!(key, "assert" | "scroll_until");
                let found = keys.iter().filter(|k| fits(k));
                Some((part, found.map(|k| suggestion(k, "find it by", format!("{k}: "))).collect()))
            }
            None => None,
        };
    }
    let words = |list: &[&str], detail: &str| list.iter().map(|w| suggestion(w, detail, *w)).collect::<Vec<_>>();
    let found = match key {
        "key" => Key::ALL.iter().map(|(n, _)| suggestion(n, "key", *n)).collect(),
        "swipe" | "direction" => words(DIRECTIONS, "direction"),
        "optional" | "clear" => words(&["true", "false"], ""),
        "platform" => words(&["android", "ios", "any"], "platform"),
        "device" => words(&["real", "virtual"], "kind of device"),
        "order" => words(&["together", "one-by-one"], "devices"),
        "start" => words(&["hidden", "window"], "devices that are off"),
        "stop_after" => words(&["true", "false"], ""),
        "wait" => words(&["settle", "1s", "5s"], "wait"),
        "run" => known.flows.iter().map(|f| suggestion(f, "flow", orbit_flow::edit::yaml_scalar(f))).collect(),
        k if ELEMENT_KEYS.contains(&k) => elements(known.screen?),
        _ => return None,
    };
    Some((value, found))
}

/// Every element on the screen that a step can name, as the recorder would write it.
fn elements(h: &Hierarchy) -> Vec<Suggestion> {
    let mut out: Vec<Suggestion> = Vec::new();
    for (i, e) in h.nodes.iter().enumerate() {
        if !h.is_visible(i) {
            continue;
        }
        let Some(insert) = orbit_flow::suggest::selector_for(h, i) else { continue };
        // What is typed in a password field shows as its text.
        if e.password && !e.text.is_empty() && !insert.starts_with("{ id:") {
            continue;
        }
        if out.iter().all(|s| s.insert != insert) {
            out.push(suggestion(&insert, e.short_class(), insert.clone()));
        }
    }
    out
}

fn ids(h: &Hierarchy) -> Vec<Suggestion> {
    let mut out: Vec<Suggestion> = Vec::new();
    for (_, e) in h.nodes.iter().enumerate().filter(|(i, e)| h.is_visible(*i) && !e.short_id().is_empty()) {
        if out.iter().all(|s| s.label != e.short_id()) {
            out.push(suggestion(e.short_id(), e.short_class(), orbit_flow::edit::yaml_scalar(e.short_id())));
        }
    }
    out
}

/// Names for `${…}`: the flow's `env`, what its steps `set`, and the window's own.
fn variables(lines: &[String], typed: &str, after: &str, known: Known) -> Vec<Suggestion> {
    let mut names: Vec<(String, &str)> = Vec::new();
    let mut add = |name: &str, detail: &'static str| {
        if is_key(name) && names.iter().all(|(n, _)| n != name) {
            names.push((name.to_string(), detail));
        }
    };
    for (n, l) in lines.iter().enumerate() {
        if indent_of(l) == 0
            && let Some(map) = l.strip_prefix("env:")
        {
            map_keys(map).iter().for_each(|k| add(k, "env"));
        } else if indent_of(l) > 0 && section(lines, n) == Some("env") {
            add(l.trim().split(':').next().unwrap_or_default(), "env");
        }
    }
    for l in lines {
        if let Some(map) = l.trim_start().strip_prefix("- set:") {
            map_keys(map).iter().for_each(|k| add(k, "set by a step"));
        }
    }
    for v in known.vars {
        add(v, "typed while recording");
    }
    let close = if after.starts_with('}') { "" } else { "}" };
    let space = if typed.starts_with("env.") { "env." } else { "" };
    names.iter().map(|(n, d)| suggestion(&format!("{space}{n}"), d, format!("{space}{n}{close}"))).collect()
}

/// The keys of `{ A: 1, B: "x, y" }`.
fn map_keys(map: &str) -> Vec<String> {
    let Some(inner) = map.trim().strip_prefix('{') else { return Vec::new() };
    let mut keys = Vec::new();
    let (mut key, mut reading, mut quote) = (String::new(), true, None);
    for c in inner.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => (key, reading) = (String::new(), true),
            None if c == ':' && reading => {
                keys.push(std::mem::take(&mut key).trim().to_string());
                reading = false;
            }
            None if reading => key.push(c),
            None => {}
        }
    }
    keys
}

/// What fits `typed`: names that start with it first, then names that contain it.
fn matching(all: Vec<Suggestion>, typed: &str) -> Vec<Suggestion> {
    let want = typed.trim_start_matches(['"', '\'']).to_lowercase();
    if want.is_empty() {
        return all;
    }
    let name = |s: &Suggestion| s.label.trim_start_matches(['"', '\'']).to_lowercase();
    let (first, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| name(s).starts_with(&want));
    let long = want.chars().count() > 2;
    let begins_a_word =
        |n: &str| n.match_indices(&want).any(|(i, _)| n[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()));
    let inside = rest.into_iter().filter(|s| {
        let n = name(s);
        if long { n.contains(&want) } else { begins_a_word(&n) }
    });
    first.into_iter().chain(inside).collect()
}

#[cfg(test)]
mod tests {
    use orbit_core::{Bounds, Element, Size};

    use super::*;

    fn el(id: &str, text: &str, password: bool, y: i32) -> Element {
        Element {
            id: id.into(),
            text: text.into(),
            class: "android.widget.Button".into(),
            bounds: Bounds::new(0, y, 100, y + 10),
            password,
            ..Element::default()
        }
    }

    /// Suggestions at the `|` in `text`.
    fn at(text: &str, asked: bool) -> Option<Completion> {
        let h = Hierarchy::new(
            vec![
                el("", "LOGIN", false, 0),
                el("app:id/profile_menu_button", "", false, 10),
                el("", "hunter2", true, 20),
                el("", "Log out: now", false, 30),
                el("", "Below the fold", false, 900),
            ],
            Size::new(100, 100),
        );
        let flows = ["login.yaml".to_string(), "flows/shared.yaml".to_string()];
        let vars = ["PASSWORD".to_string()];
        let before = &text[..text.find('|').unwrap()];
        let line = before.matches('\n').count();
        let col = before.rsplit('\n').next().unwrap().chars().count();
        let lines: Vec<String> = text.replace('|', "").split('\n').map(String::from).collect();
        complete(&lines, Pos::new(line, col), Known { screen: Some(&h), flows: &flows, vars: &vars }, asked)
    }

    fn inserts(text: &str) -> Vec<String> {
        at(text, false).map(|c| c.items.into_iter().map(|i| i.insert).collect()).unwrap_or_default()
    }

    const TOP: &str = "version: 1\nsteps:\n";

    #[test]
    fn step_names_after_a_dash() {
        let c = at(&format!("{TOP}  - ta|"), false).unwrap();
        assert_eq!((c.from, c.items[0].insert.as_str()), (4, "tap: "));
        assert!(inserts(&format!("{TOP}  - ho|")).contains(&"home".to_string()));
    }

    #[test]
    fn device_controls_come_with_a_ready_value() {
        assert!(
            inserts(&format!("{TOP}  - set_lo|")).contains(&"set_location: { lat: 23.8103, lon: 90.4125 }".to_string())
        );
        assert!(inserts(&format!("{TOP}  - appear|")).contains(&"appearance: dark".to_string()));
        assert!(inserts(&format!("{TOP}  - open|")).contains(&"open_link: \"https://example.com\"".to_string()));
    }

    #[test]
    fn short_words_match_only_where_a_word_begins() {
        let names = inserts(&format!("{TOP}  - ta|"));
        assert!(names.contains(&"double_tap: ".to_string()) && !names.iter().any(|n| n.starts_with("clear_data")));
        // Three letters are enough to look inside words.
        assert_eq!(inserts(&format!("{TOP}  - tap: gin|")), ["LOGIN"]);
    }

    #[test]
    fn a_step_can_be_typed_without_its_dash() {
        let c = at(&format!("{TOP}  - launch\n  ta|"), false).unwrap();
        assert_eq!((c.from, c.items[0].insert.as_str()), (2, "- tap: "));
        assert_eq!(inserts(&format!("{TOP}  ta|"))[0], "- tap: ");
    }

    #[test]
    fn options_under_a_step() {
        assert_eq!(inserts(&format!("{TOP}  - tap: OK\n    opt|")), ["optional: "]);
        // An option the step already has is not offered again.
        assert!(inserts(&format!("{TOP}  - tap: OK\n    optional: true\n    opt|")).is_empty());
    }

    #[test]
    fn what_is_on_the_screen_after_tap() {
        let all = inserts(&format!("{TOP}  - tap: |"));
        assert_eq!(all, ["LOGIN", "{ id: profile_menu_button }", "\"Log out: now\""]);
        assert_eq!(inserts(&format!("{TOP}  - tap: log|")), ["LOGIN", "\"Log out: now\""]);
        // In the middle of a name, too, and with a quote typed first.
        assert_eq!(inserts(&format!("{TOP}  - tap: menu|")), ["{ id: profile_menu_button }"]);
        assert_eq!(inserts(&format!("{TOP}  - tap: \"Log o|")), ["\"Log out: now\""]);
        assert_eq!(inserts(&format!("{TOP}  - assert: {{ visible: LO|"))[0], "LOGIN");
    }

    #[test]
    fn a_password_on_the_screen_is_never_offered() {
        assert!(inserts(&format!("{TOP}  - tap: hun|")).is_empty());
        assert!(!format!("{:?}", at(&format!("{TOP}  - tap: |"), true)).contains("hunter2"));
    }

    #[test]
    fn ids_inside_braces() {
        assert_eq!(inserts(&format!("{TOP}  - tap: {{ id: pro|")), ["profile_menu_button"]);
        assert!(inserts(&format!("{TOP}  - tap: {{ i|")).contains(&"id: ".to_string()));
        // The rest of the line stays.
        assert_eq!(inserts(&format!("{TOP}  - tap: {{ id: pro| }}")), ["profile_menu_button"]);
    }

    #[test]
    fn variables_of_the_flow_and_of_the_window() {
        let flow = "version: 1\nenv: { USERNAME: josh, PIN: \"1, 2\" }\nsteps:\n  - type: \"${";
        assert_eq!(inserts(&format!("{flow}|\"")), ["USERNAME}", "PIN}", "PASSWORD}"]);
        assert_eq!(inserts(&format!("{flow}env.US|}}\"")), ["env.USERNAME"]);
        let block = "version: 1\nenv:\n  EMAIL: a@b.c\n  CODE: 1\nsteps:\n  - set: { total: 3 }\n  - type: ${|";
        assert_eq!(inserts(block), ["EMAIL}", "CODE}", "total}", "PASSWORD}"]);
    }

    #[test]
    fn fixed_words_and_files() {
        assert_eq!(inserts(&format!("{TOP}  - key: ent|")), ["enter"]);
        assert_eq!(inserts(&format!("{TOP}  - swipe: |")), ["up", "down", "left", "right"]);
        assert_eq!(inserts(&format!("{TOP}  - run: sha|")), ["flows/shared.yaml"]);
        assert_eq!(inserts(&format!("{TOP}  - tap: OK\n    when: {{ device: |")), ["real", "virtual"]);
        assert_eq!(inserts(&format!("{TOP}  - tap: OK\n    optional: t|")), ["true"]);
    }

    #[test]
    fn keys_at_the_top_of_the_file() {
        let top = inserts("version: 1\nt|\nsteps:\n  - home");
        assert!(top.contains(&"tags: ".to_string()) && !top.iter().any(|k| k.starts_with("version")));
    }

    #[test]
    fn quiet_when_there_is_nothing_to_say() {
        // Already complete, inside a comment, in the middle of a word, on an empty line.
        for t in ["  - home|", "  # - ta|", "  - ta|p: OK", "  |", "  - |", "  - tap: LOGIN|"] {
            assert_eq!(at(&format!("{TOP}{t}"), false), None, "{t:?}");
        }
        assert!(at(&format!("{TOP}  |"), true).unwrap().items.iter().any(|i| i.insert == "- tap: "));
    }

    #[test]
    fn odd_text_does_not_break_it() {
        for t in ["|", "ইউ|", "  - tap: \"লগ|", "  - tap: }{|", "  - type: ${${|", "- - -|", ":::|", "  - tap: {|"]
        {
            let _ = at(t, true);
            let _ = at(&format!("{TOP}{t}"), false);
        }
    }

    /// Everything offered for a step can be run as it is.
    #[test]
    fn what_is_offered_is_a_valid_flow() {
        for c in [" LO", " menu", " Log o"] {
            let text = format!("{TOP}  - tap:{c}|");
            let done = at(&text, false).unwrap();
            let line = format!("{}{}", "  - tap: ".chars().take(done.from).collect::<String>(), done.items[0].insert);
            let parsed = orbit_flow::parse_flow(&format!("{TOP}{line}\n"), std::path::Path::new("a.yaml"));
            assert!(parsed.diagnostics.is_empty(), "{line}: {:?}", parsed.diagnostics);
        }
    }
}
