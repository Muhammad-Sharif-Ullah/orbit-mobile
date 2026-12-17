//! Diagnostics: errors and warnings with a file position and a fix hint.

use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub file: PathBuf,
    /// 1-based; 0 when the problem is about the whole file.
    pub line: usize,
    pub col: usize,
    pub message: String,
    pub hint: Option<String>,
    /// The source line, for display.
    pub snippet: Option<String>,
}

impl Diagnostic {
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        if self.line > 0 {
            write!(f, "{sev}: {}:{}:{}: {}", self.file.display(), self.line, self.col, self.message)?;
        } else {
            write!(f, "{sev}: {}: {}", self.file.display(), self.message)?;
        }
        if let Some(snippet) = &self.snippet {
            let gutter = self.line.to_string();
            let pad = " ".repeat(gutter.len());
            write!(f, "\n {pad} |\n {gutter} | {snippet}\n {pad} | {}^", " ".repeat(self.col.saturating_sub(1)))?;
        }
        if let Some(hint) = &self.hint {
            write!(f, "\n  = hint: {hint}")?;
        }
        Ok(())
    }
}

/// "did you mean" for a misspelled key.
pub fn suggest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<String> {
    candidates
        .into_iter()
        .map(|c| (orbit_core::selector::edit_distance(word, c), c))
        .filter(|(d, c)| *d <= 2.max(c.len() / 3))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| format!("did you mean `{c}`?"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_with_snippet_and_caret() {
        let d = Diagnostic {
            severity: Severity::Error,
            file: "a.yaml".into(),
            line: 3,
            col: 5,
            message: "unknown step `tapp`".into(),
            hint: Some("did you mean `tap`?".into()),
            snippet: Some("  - tapp: x".into()),
        };
        let s = d.to_string();
        assert!(s.starts_with("error: a.yaml:3:5: unknown step `tapp`"));
        assert!(s.contains("3 |   - tapp: x"));
        assert!(s.contains("|     ^"));
        assert!(s.ends_with("= hint: did you mean `tap`?"));
    }

    #[test]
    fn suggestions() {
        assert_eq!(suggest("tapp", ["tap", "type"]).as_deref(), Some("did you mean `tap`?"));
        assert_eq!(suggest("zzzzzz", ["tap", "type"]), None);
    }
}
