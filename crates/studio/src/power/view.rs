//! The chosen devices as text to paste: into a test, a terminal, or a file for a pipeline.

use std::path::Path;

use orbit_core::quote;
use orbit_flow::Order;

use super::Choice;

/// `run_on` for the top of a test.
pub fn as_test_code(choice: &Choice) -> String {
    let mut out = String::new();
    if !choice.same_test && choice.devices.len() > 1 {
        out.push_str("# Each of these devices runs the whole test. To split tests between them,\n");
        out.push_str("# use the command or a devices file.\n");
    }
    out.push_str("run_on:\n  devices:\n");
    choice.devices.iter().for_each(|d| out.push_str(&format!("    - {}\n", quote(d))));
    how(choice).iter().for_each(|(key, value)| out.push_str(&format!("  {key}: {value}\n")));
    out
}

/// The file for `orbit run --devices`.
pub fn as_devices_file(choice: &Choice) -> String {
    let mut out = String::from("version: 1\ndevices:\n");
    choice.devices.iter().for_each(|d| out.push_str(&format!("  - {}\n", quote(d))));
    how(choice).iter().for_each(|(key, value)| out.push_str(&format!("{key}: {value}\n")));
    out.push_str(&format!("same_test: {}\n", choice.same_test));
    out
}

fn how(choice: &Choice) -> Vec<(&'static str, String)> {
    let mut keys = vec![("order", choice.order.to_string())];
    keys.extend(choice.start.map(|w| ("start", w.to_string())));
    if choice.stop_after {
        keys.push(("stop_after", "true".into()));
    }
    keys
}

/// The command that runs `path` like this, for sh, bash and zsh.
pub fn as_command(choice: &Choice, path: &Path) -> String {
    let path = path.display().to_string();
    let path = if path.starts_with('-') { format!("./{path}") } else { path };
    let mut words = vec!["orbit".to_string(), "run".into(), shell_word(&path)];
    for d in &choice.devices {
        if d.starts_with('-') {
            words.push(shell_word(&format!("--device={d}")));
        } else {
            words.extend(["-d".into(), shell_word(d)]);
        }
    }
    if choice.order == Order::OneByOne {
        words.push(format!("--order {}", choice.order));
    } else if choice.same_test {
        words.push("--same-test".into());
    }
    words.extend(choice.start.map(|w| format!("--start {w}")));
    if choice.stop_after {
        words.push("--stop-after".into());
    }
    words.join(" ")
}

/// `s` as one word of a shell command, quoted only when it has to be.
fn shell_word(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:=@,+".contains(c);
    if !s.is_empty() && !s.starts_with('=') && s.chars().all(plain) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use orbit_flow::{RunOn, Window, parse_devices_file, parse_flow};

    use super::*;
    use crate::power::settle;

    fn choices() -> Vec<Choice> {
        let names = ["iPhone 18 Pro", "Pixel_9a", "Sam's \"big\" phone", "iPad (A16) \\ #1: x", "- 12", "true"];
        let devices: Vec<String> = names.map(String::from).to_vec();
        let all =
            Choice { devices, order: Order::OneByOne, start: Some(Window::Hidden), stop_after: true, same_test: true };
        vec![
            all.clone(),
            Choice { order: Order::Together, start: Some(Window::Shown), stop_after: false, ..all.clone() },
            Choice { order: Order::Together, start: None, stop_after: false, ..all.clone() },
            Choice { devices: vec!["Pixel_9a".into()], ..all },
        ]
    }

    #[test]
    fn a_test_says_the_same() {
        for choice in choices() {
            let text = as_test_code(&choice);
            let parsed = parse_flow(&format!("{text}steps:\n  - launch\n"), Path::new("a.yaml"));
            assert!(parsed.diagnostics.is_empty(), "{text}\n{:?}", parsed.diagnostics);
            let says = parsed.flow.unwrap().run_on.unwrap();
            let tests = [(PathBuf::from("a.yaml"), says)];
            let back = settle(RunOn::default(), RunOn::default(), &tests, RunOn::default()).unwrap();
            assert_eq!(back, choice, "{text}");
        }
    }

    #[test]
    fn a_devices_file_says_the_same() {
        let split = Choice { order: Order::Together, same_test: false, ..choices().remove(0) };
        for choice in choices().into_iter().chain([split]) {
            let text = as_devices_file(&choice);
            let says = parse_devices_file(&text, Path::new("d.yaml")).unwrap_or_else(|e| panic!("{text}\n{e:?}"));
            let back = settle(RunOn::default(), says, &[], RunOn::default()).unwrap();
            assert_eq!(back, choice, "{text}");
        }
    }

    /// A test that names devices always runs on each of them, so splitting is not possible there.
    #[test]
    fn a_test_cannot_split_and_says_where_to() {
        let split = Choice { order: Order::Together, same_test: false, ..choices().remove(0) };
        let text = as_test_code(&split);
        assert!(text.starts_with("# "), "{text}");
        assert!(text.contains("devices file"), "{text}");
        assert!(parse_flow(&format!("{text}steps:\n  - launch\n"), Path::new("a.yaml")).diagnostics.is_empty());
    }

    #[test]
    fn a_plain_command_stays_plain() {
        let choice = Choice { devices: vec!["Pixel_9a".into()], ..Choice::default() };
        assert_eq!(as_command(&choice, Path::new("tests/login.yaml")), "orbit run tests/login.yaml -d Pixel_9a");
    }
}
