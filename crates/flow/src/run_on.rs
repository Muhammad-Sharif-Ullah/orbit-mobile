//! Where and how a test runs: `run_on:` in the test, or a devices file.

use std::fmt;
use std::str::FromStr;

pub use crate::parse::parse_devices_file;

/// All devices at the same time, or one after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    #[default]
    Together,
    /// One device is on at a time: it starts, runs the tests, and then the next one starts.
    OneByOne,
}

/// Whether a simulator or emulator that Orbit starts gets a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Hidden,
    Shown,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not known here; use {1}")]
pub struct WordError(String, &'static str);

impl FromStr for Order {
    type Err = WordError;
    fn from_str(s: &str) -> Result<Self, WordError> {
        match s {
            "together" => Ok(Self::Together),
            "one-by-one" => Ok(Self::OneByOne),
            _ => Err(WordError(s.into(), "together or one-by-one")),
        }
    }
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Together => "together",
            Self::OneByOne => "one-by-one",
        })
    }
}

impl FromStr for Window {
    type Err = WordError;
    fn from_str(s: &str) -> Result<Self, WordError> {
        match s {
            "hidden" => Ok(Self::Hidden),
            "window" => Ok(Self::Shown),
            _ => Err(WordError(s.into(), "hidden or window")),
        }
    }
}

impl fmt::Display for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Hidden => "hidden",
            Self::Shown => "window",
        })
    }
}

/// What one place (the command line, a devices file, a test, the app) says about where to run.
/// What it leaves out is taken from the next place, see [`RunOn::or`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunOn {
    /// Names or ids, as written.
    pub devices: Vec<String>,
    pub order: Option<Order>,
    /// Start devices that are off, with or without a window. `None`: do not start any.
    pub start: Option<Window>,
    /// Turn the devices that were started for the run off again after it.
    pub stop_after: Option<bool>,
    /// Every test on every device, instead of dividing the tests among them.
    pub same_test: Option<bool>,
}

impl RunOn {
    /// This place's choices, and `lower`'s where this one says nothing.
    pub fn or(self, lower: RunOn) -> RunOn {
        RunOn {
            devices: if self.devices.is_empty() { lower.devices } else { self.devices },
            order: self.order.or(lower.order),
            start: self.start.or(lower.start),
            stop_after: self.stop_after.or(lower.stop_after),
            same_test: self.same_test.or(lower.same_test),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == RunOn::default()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::parse_flow;

    fn run_on(yaml: &str) -> RunOn {
        let r = parse_flow(&format!("{yaml}\nsteps:\n  - launch\n"), Path::new("a.yaml"));
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        r.flow.unwrap().run_on.unwrap()
    }

    fn problem(yaml: &str) -> String {
        let r = parse_flow(&format!("{yaml}\nsteps:\n  - launch\n"), Path::new("a.yaml"));
        r.diagnostics.iter().map(|d| format!("{} / {}", d.message, d.hint.clone().unwrap_or_default())).collect()
    }

    #[test]
    fn long_form() {
        let r = run_on(
            "run_on:\n  devices: [iPhone 18 Pro, Pixel_9a]\n  order: one-by-one\n  start: hidden\n  stop_after: true",
        );
        assert_eq!(r.devices, ["iPhone 18 Pro", "Pixel_9a"]);
        assert_eq!(r.order, Some(Order::OneByOne));
        assert_eq!(r.start, Some(Window::Hidden));
        assert_eq!(r.stop_after, Some(true));
        assert_eq!(r.same_test, Some(true), "a test that names devices runs on each of them");
    }

    #[test]
    fn short_form() {
        assert_eq!(run_on("run_on: [A, B]").devices, ["A", "B"]);
        assert_eq!(run_on("run_on: iPhone 18 Pro").devices, ["iPhone 18 Pro"]);
        assert_eq!(run_on("run_on: [A]").order, None);
    }

    #[test]
    fn only_the_order() {
        let r = run_on("run_on: { order: together, start: window }");
        assert_eq!((r.order, r.start), (Some(Order::Together), Some(Window::Shown)));
        assert!(r.devices.is_empty());
        assert_eq!(r.same_test, None);
    }

    #[test]
    fn a_name_that_looks_like_a_number_is_text() {
        assert_eq!(run_on("run_on: [12345]").devices, ["12345"]);
    }

    #[test]
    fn mistakes_say_what_to_write() {
        let p = problem("run_on: { order: parallel }");
        assert!(p.contains("together") && p.contains("one-by-one"), "{p}");
        let p = problem("run_on: { start: visible }");
        assert!(p.contains("hidden") && p.contains("window"), "{p}");
        let p = problem("run_on: { device: [A] }");
        assert!(p.contains("`device`") && p.contains("devices"), "{p}");
        let p = problem("run_on: { same_test: true }");
        assert!(p.contains("`same_test`"), "{p}");
        let p = problem("run_on: [\"\"]");
        assert!(p.contains("empty"), "{p}");
        let p = problem("run_on: { stop_after: later }");
        assert!(p.contains("true or false"), "{p}");
        let p = problem("run_on:");
        assert!(p.contains("run_on"), "{p}");
    }

    #[test]
    fn a_test_without_it_has_none() {
        assert!(parse_flow("steps:\n  - launch\n", Path::new("a.yaml")).flow.unwrap().run_on.is_none());
    }

    fn file(yaml: &str) -> Result<RunOn, String> {
        parse_devices_file(yaml, Path::new("devices.yaml"))
            .map_err(|d| d.iter().map(|d| format!("{} / {}", d.message, d.hint.clone().unwrap_or_default())).collect())
    }

    #[test]
    fn devices_file() {
        let r = file(
            "version: 1\nstart: window\nstop_after: false\nsame_test: true\norder: together\ndevices:\n  - Pixel_9a\n",
        )
        .unwrap();
        assert_eq!(
            r,
            RunOn {
                devices: vec!["Pixel_9a".into()],
                order: Some(Order::Together),
                start: Some(Window::Shown),
                stop_after: Some(false),
                same_test: Some(true),
            }
        );
        assert_eq!(file("version: 1\ndevices: [A]").unwrap().same_test, None);
    }

    #[test]
    fn devices_file_mistakes() {
        assert!(file("devices: [A]").unwrap_err().contains("version: 1"));
        assert!(file("version: 2\ndevices: [A]").unwrap_err().contains("version 2"));
        assert!(file("version: 1").unwrap_err().contains("devices"));
        assert!(file("version: 1\ndevices: []").unwrap_err().contains("devices"));
        assert!(file("version: 1\ndevices: [A]\nsteps: []").unwrap_err().contains("`steps`"));
        assert!(file("- A").unwrap_err().contains("version: 1"));
        assert!(file("a: [").is_err());
    }

    #[test]
    fn the_higher_layer_wins_key_by_key() {
        let high = RunOn { devices: vec!["A".into()], stop_after: Some(false), ..RunOn::default() };
        let low = RunOn {
            devices: vec!["B".into()],
            order: Some(Order::OneByOne),
            stop_after: Some(true),
            ..RunOn::default()
        };
        let r = high.or(low);
        assert_eq!(r.devices, ["A"]);
        assert_eq!((r.order, r.stop_after, r.start), (Some(Order::OneByOne), Some(false), None));
        assert!(RunOn::default().is_empty() && !r.is_empty());
    }

    #[test]
    fn words_round_trip() {
        for o in [Order::Together, Order::OneByOne] {
            assert_eq!(o.to_string().parse::<Order>().unwrap(), o);
        }
        for w in [Window::Hidden, Window::Shown] {
            assert_eq!(w.to_string().parse::<Window>().unwrap(), w);
        }
    }
}
