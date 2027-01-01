//! Keeping passwords out of the files Orbit writes.
//!
//! A variable is secret by its name (`PASSWORD`, `API_TOKEN`, …). Its value is replaced by
//! [`MASK`] in every text that goes into a report or a saved run.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What stands in place of a secret.
pub const MASK: &str = "•••";

/// A name with one of these in it, in any case, holds a secret.
const SECRET_PARTS: [&str; 7] = ["PASS", "SECRET", "TOKEN", "KEY", "PIN", "OTP", "CREDENTIAL"];

/// Shorter values are left alone: hiding every `1` would destroy the text.
const MIN_CHARS: usize = 3;

/// Whether a variable of this name holds a secret.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.to_uppercase();
    SECRET_PARTS.iter().any(|p| name.contains(p))
}

/// The command line as one text, without any value given with `-e` or `--env`.
pub fn hide_in_command(args: &[String]) -> String {
    let hide = |pair: &str| match pair.split_once('=') {
        Some((name, _)) => format!("{name}={MASK}"),
        // Not a pair: a mistake, and maybe the password itself.
        None => MASK.to_string(),
    };
    let mut out: Vec<String> = Vec::with_capacity(args.len());
    let mut value_next = false;
    for a in args {
        if std::mem::take(&mut value_next) {
            out.push(hide(a));
        } else if a == "-e" || a == "--env" {
            value_next = true;
            out.push(a.clone());
        } else if let Some(pair) = a.strip_prefix("--env=") {
            out.push(format!("--env={}", hide(pair)));
        } else if let Some(pair) = a.strip_prefix("-e") {
            out.push(format!("-e{}", hide(pair)));
        } else {
            out.push(a.clone());
        }
    }
    out.join(" ")
}

/// The secret values of a run.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    /// Longest first, so that a value inside another one does not leave a rest of it.
    values: Vec<String>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secrets({})", self.values.len())
    }
}

impl Secrets {
    /// Remember `value` when `name` is a secret's name and the value is long enough to be one.
    pub fn add(&mut self, name: &str, value: &str) {
        if !is_secret_name(name) || value.chars().count() < MIN_CHARS {
            return;
        }
        self.insert(value.to_string());
        // Step labels show texts quoted, with `"` and `\\` escaped.
        let quoted = crate::quote(value);
        if let Some(inner) = quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"')) {
            self.insert(inner.to_string());
        }
    }

    pub fn extend(&mut self, other: &Secrets) {
        for v in &other.values {
            self.insert(v.clone());
        }
    }

    fn insert(&mut self, value: String) {
        if !self.values.contains(&value) {
            let at = self.values.partition_point(|v| v.len() >= value.len());
            self.values.insert(at, value);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// `text` with every secret value replaced by [`MASK`].
    pub fn hide(&self, text: &str) -> String {
        self.values.iter().fold(text.to_string(), |t, v| if t.contains(v) { t.replace(v, MASK) } else { t })
    }
}

/// The secrets of a whole run, shared by everything that takes part in it. A value learned by
/// one job is hidden for all from then on.
#[derive(Debug, Clone, Default)]
pub struct Vault(Arc<Mutex<Secrets>>);

impl Vault {
    fn lock(&self) -> MutexGuard<'_, Secrets> {
        // The list is whole after every change, so a panic elsewhere does not spoil it.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn extend(&self, more: &Secrets) {
        self.lock().extend(more);
    }

    pub fn hide(&self, text: &str) -> String {
        self.lock().hide(text)
    }

    pub fn get(&self) -> Secrets {
        self.lock().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for n in ["userPassword", "API_TOKEN", "Pin", "otp", "client_secret", "apiKey", "MyCredentials"] {
            assert!(is_secret_name(n), "{n}");
        }
        for n in ["USER", "LANG", "email", "count"] {
            assert!(!is_secret_name(n), "{n}");
        }
    }

    #[test]
    fn command_hides_all_four_forms() {
        let args: Vec<String> = ["orbit", "run", "a.yaml", "-e", "A=1 2", "-eB=2", "--env", "C=x=y", "--env=D=4", "-v"]
            .map(String::from)
            .to_vec();
        assert_eq!(hide_in_command(&args), "orbit run a.yaml -e A=••• -eB=••• --env C=••• --env=D=••• -v");
    }

    #[test]
    fn a_value_without_a_name_is_hidden_whole() {
        let args = ["orbit", "-e", "hunter2"].map(String::from);
        assert_eq!(hide_in_command(&args), "orbit -e •••");
    }

    #[test]
    fn longer_values_first() {
        let mut s = Secrets::default();
        s.add("PASS", "abc");
        s.add("TOKEN", "abcdef");
        assert_eq!(s.hide("abcdef and abc"), "••• and •••");
    }

    #[test]
    fn short_values_and_plain_names_stay() {
        let mut s = Secrets::default();
        s.add("PIN", "12");
        s.add("USER", "alice");
        assert!(s.is_empty());
        assert_eq!(s.hide("12 alice"), "12 alice");
    }

    #[test]
    fn values_quoted_in_labels_are_hidden() {
        let mut s = Secrets::default();
        s.add("PASS", "a\"b\\c");
        assert_eq!(s.hide(&format!("type {}", crate::quote("a\"b\\c"))), "type \"•••\"");
        assert_eq!(s.hide("raw a\"b\\c"), "raw •••");
    }

    #[test]
    fn debug_never_prints_a_value() {
        let mut s = Secrets::default();
        s.add("PASS", "hunter2");
        assert!(!format!("{s:?}").contains("hunter2"));
    }
}
