//! Which devices Orbit started, kept in a small file so that the app and the command line agree.

use std::path::PathBuf;

/// One line per device: its id, a tab, and what tells this start of it from the next one.
/// When the file cannot be read or written, a device counts as not Orbit's.
#[derive(Debug, Clone)]
pub struct Record {
    file: Option<PathBuf>,
}

impl Record {
    pub fn at(file: PathBuf) -> Self {
        Self { file: Some(file) }
    }

    /// The one in Orbit's settings folder.
    pub fn of_this_computer() -> Self {
        let dir = crate::look::config_dir(|v| std::env::var_os(v), std::env::consts::OS);
        Self { file: dir.map(|d| d.join("started-devices")) }
    }

    pub fn add(&self, id: &str, mark: &str) {
        self.replace(id, Some(mark));
    }

    pub fn remove(&self, id: &str) {
        self.replace(id, None);
    }

    /// Whether Orbit did the start that `mark` stands for.
    pub fn is_ours(&self, id: &str, mark: Option<&str>) -> bool {
        mark.is_some_and(|m| self.lines().iter().any(|l| *l == format!("{id}\t{m}")))
    }

    fn lines(&self) -> Vec<String> {
        let text = self.file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    fn replace(&self, id: &str, mark: Option<&str>) {
        let Some(file) = &self.file else { return };
        let mut lines = self.lines();
        lines.retain(|l| l.split_once('\t').is_none_or(|(i, _)| i != id));
        lines.extend(mark.map(|m| format!("{id}\t{m}")));
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, lines.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str) -> (Record, PathBuf) {
        let dir = std::env::temp_dir().join(format!("orbit-record-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Record::at(dir.join("settings/started")), dir)
    }

    #[test]
    fn what_was_added_is_ours_until_removed() {
        let (r, dir) = record("add");
        assert!(!r.is_ours("A", Some("monday")));
        r.add("A", "monday");
        r.add("B", "monday");
        assert!(r.is_ours("A", Some("monday")) && r.is_ours("B", Some("monday")));
        assert!(Record::at(dir.join("settings/started")).is_ours("A", Some("monday")), "another program reads it");
        r.remove("A");
        assert!(!r.is_ours("A", Some("monday")) && r.is_ours("B", Some("monday")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Review Focus 2: turned off outside of Orbit, then turned on by the user.
    #[test]
    fn an_old_record_does_not_claim_a_new_start() {
        let (r, dir) = record("old");
        r.add("A", "monday");
        assert!(!r.is_ours("A", Some("tuesday")));
        assert!(!r.is_ours("A", None), "in doubt it is not Orbit's");
        r.add("A", "wednesday");
        assert!(r.is_ours("A", Some("wednesday")) && !r.is_ours("A", Some("monday")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
