//! In-place editing of a flow file's `steps:` list, keeping everything else byte for byte.
//!
//! The desktop recorder and step editor change flows that people also edit by hand, so an edit
//! must not reformat the file or drop comments. Instead of re-serialising the YAML, this module
//! finds the line range of each item in the top-level block sequence `steps:` and splices text.
//! Every edit is re-parsed with the real flow parser; an edit that would make the file invalid
//! is refused and the document is left unchanged.
//!
//! A step snippet is the step without its leading `- `, e.g. `tap: { id: login }` or several
//! lines (`tap: Login` / `timeout: 5s`).
//!
//! Limits: only block-style `steps:` lists can be edited (`steps: [ ... ]` is refused with a
//! hint, except the empty `steps: []`).

use std::path::{Path, PathBuf};

use crate::diag::Diagnostic;
use crate::parse::parse_flow;

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("the flow has no top-level `steps:` key; add `steps:` on its own line")]
    NoSteps,
    #[error(
        "`steps:` is written inline (`steps: [ ... ]`); rewrite it as a block list (one `- step` per line) to edit it here"
    )]
    FlowStyle,
    #[error("there is no step {index}; the flow has {count} step(s)")]
    Index { index: usize, count: usize },
    #[error("the step is empty")]
    EmptySnippet,
    #[error("the edit would make the flow invalid: {}", .0.first().map(ToString::to_string).unwrap_or_default())]
    Invalid(Vec<Diagnostic>),
}

/// A flow document being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowDoc {
    text: String,
    path: PathBuf,
    crlf: bool,
}

/// Where the steps are, in line numbers (0-based, end exclusive).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    /// Line of `steps:`.
    key_line: usize,
    /// Indentation of the `- ` items.
    indent: usize,
    items: Vec<(usize, usize)>,
    /// `steps: []` (empty, inline) that must become `steps:` before the first insert.
    empty_inline: bool,
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn is_item(line: &str, indent: usize) -> bool {
    indent_of(line) == indent && {
        let rest = &line[indent..];
        rest == "-" || rest.starts_with("- ") || rest.starts_with("-\t")
    }
}

/// Render a snippet as a list item at `indent`.
fn render_item(snippet: &str, indent: usize) -> Result<Vec<String>, EditError> {
    let lines: Vec<&str> = snippet.trim_end().lines().collect();
    // Drop the snippet's own common indentation.
    let common = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| indent_of(l)).min().unwrap_or(0);
    let mut out = Vec::new();
    let pad = " ".repeat(indent);
    for (i, l) in lines.iter().enumerate() {
        let body = if l.len() >= common { &l[common..] } else { l.trim_start() };
        if i == 0 {
            if body.trim().is_empty() {
                return Err(EditError::EmptySnippet);
            }
            out.push(format!("{pad}- {body}"));
        } else if body.is_empty() {
            out.push(String::new());
        } else {
            out.push(format!("{pad}  {body}"));
        }
    }
    if out.is_empty() {
        return Err(EditError::EmptySnippet);
    }
    Ok(out)
}

impl FlowDoc {
    pub fn new(text: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        let text = text.into();
        let crlf = text.contains("\r\n");
        let text = if crlf { text.replace("\r\n", "\n") } else { text };
        Self { text, path: path.into(), crlf }
    }

    /// The text of a new, empty flow.
    pub fn template(name: &str, app: Option<&str>) -> String {
        let mut s = format!("# Recorded with Orbit.\nname: {}\n", yaml_scalar(name));
        if let Some(app) = app {
            s.push_str(&format!("app: {}\n", yaml_scalar(app)));
        }
        s.push_str("steps:\n");
        s
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The current text, with the file's original line endings.
    pub fn text(&self) -> String {
        if self.crlf { self.text.replace('\n', "\r\n") } else { self.text.clone() }
    }

    fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }

    fn layout(&self) -> Result<Layout, EditError> {
        let lines = self.lines();
        let key_line = lines.iter().position(|l| l.starts_with("steps:")).ok_or(EditError::NoSteps)?;
        let after = lines[key_line]["steps:".len()..].trim();
        let after = after.split(" #").next().unwrap_or("").trim();
        if after == "[]" {
            return Ok(Layout { key_line, indent: 2, items: Vec::new(), empty_inline: true });
        }
        if !after.is_empty() && !after.starts_with('#') {
            return Err(EditError::FlowStyle);
        }
        // The first content line decides the item indent.
        let first = lines.iter().enumerate().skip(key_line + 1).find(|(_, l)| !is_blank_or_comment(l));
        let indent = match first {
            Some((_, l)) if l.trim_start().starts_with('-') && (indent_of(l) > 0 || l.starts_with('-')) => indent_of(l),
            _ => return Ok(Layout { key_line, indent: 2, items: Vec::new(), empty_inline: false }),
        };
        let mut items = Vec::new();
        let mut current: Option<usize> = None;
        let mut last_content = key_line;
        let mut i = key_line + 1;
        while i < lines.len() {
            let l = lines[i];
            if is_blank_or_comment(l) {
                // A comment indented deeper than the items belongs to the item; others separate.
                if current.is_some() && !l.trim().is_empty() && indent_of(l) > indent {
                    last_content = i;
                }
                i += 1;
                continue;
            }
            if is_item(l, indent) {
                if let Some(s) = current {
                    items.push((s, last_content + 1));
                }
                current = Some(i);
                last_content = i;
            } else if indent_of(l) > indent {
                last_content = i;
            } else {
                break; // the next key at the same or a lower level
            }
            i += 1;
        }
        if let Some(s) = current {
            items.push((s, last_content + 1));
        }
        Ok(Layout { key_line, indent, items, empty_inline: false })
    }

    /// The lines of each step (0-based, end exclusive), for showing the file with per-step marks.
    pub fn step_lines(&self) -> Result<Vec<std::ops::Range<usize>>, EditError> {
        Ok(self.layout()?.items.into_iter().map(|(a, b)| a..b).collect())
    }

    /// Number of steps in `steps:`.
    pub fn step_count(&self) -> Result<usize, EditError> {
        Ok(self.layout()?.items.len())
    }

    /// The snippet of step `index` (without `- `, dedented).
    pub fn step_text(&self, index: usize) -> Result<String, EditError> {
        let layout = self.layout()?;
        let &(s, e) = layout.items.get(index).ok_or(EditError::Index { index, count: layout.items.len() })?;
        let lines = self.lines();
        let mut out = Vec::new();
        for (k, l) in lines[s..e].iter().enumerate() {
            if k == 0 {
                out.push(l[layout.indent..].trim_start_matches('-').trim_start().to_string());
            } else {
                let cut = (layout.indent + 2).min(indent_of(l));
                out.push(l[cut..].to_string());
            }
        }
        Ok(out.join("\n"))
    }

    /// Replace lines `[start, end)` with `new`, validate, and commit.
    fn splice(&mut self, layout: &Layout, start: usize, end: usize, new: Vec<String>) -> Result<(), EditError> {
        let mut lines: Vec<String> = self.lines().into_iter().map(str::to_string).collect();
        if layout.empty_inline
            && let Some(l) = lines.get_mut(layout.key_line)
        {
            // Drop only the `[]`, so trailing comments keep their exact spacing.
            *l = l.replacen("[]", "", 1).trim_end().to_string();
        }
        let start = start.min(lines.len());
        let end = end.min(lines.len()).max(start);
        lines.splice(start..end, new);
        let mut text = lines.join("\n");
        // Keep exactly the original "ends with newline" property.
        if self.text.ends_with('\n') && !text.ends_with('\n') {
            text.push('\n');
        }
        let parsed = parse_flow(&text, &self.path);
        let errors: Vec<Diagnostic> = parsed.diagnostics.into_iter().filter(Diagnostic::is_error).collect();
        if !errors.is_empty() {
            return Err(EditError::Invalid(errors));
        }
        self.text = text;
        Ok(())
    }

    /// Line where a new item goes when inserted at `index` (== count means append).
    fn insert_line(&self, layout: &Layout, index: usize) -> usize {
        match layout.items.get(index) {
            Some(&(s, _)) => s,
            None => match layout.items.last() {
                Some(&(_, e)) => e,
                None => {
                    // Right after `steps:`, but keep a trailing line break structure intact.
                    layout.key_line + 1
                }
            },
        }
    }

    /// Insert a step before `index` (`index == count` appends). Returns the new step's index.
    pub fn insert(&mut self, index: usize, snippet: &str) -> Result<usize, EditError> {
        let layout = self.layout()?;
        let count = layout.items.len();
        if index > count {
            return Err(EditError::Index { index, count });
        }
        let item = render_item(snippet, layout.indent)?;
        let at = self.insert_line(&layout, index);
        // If the file does not end with a newline and we append after the last line, the join
        // takes care of separators: splice inserts whole lines.
        self.splice(&layout, at, at, item)?;
        Ok(index)
    }

    /// Append a step. Returns its index.
    pub fn append(&mut self, snippet: &str) -> Result<usize, EditError> {
        let n = self.step_count()?;
        self.insert(n, snippet)
    }

    pub fn replace(&mut self, index: usize, snippet: &str) -> Result<(), EditError> {
        let layout = self.layout()?;
        let &(s, e) = layout.items.get(index).ok_or(EditError::Index { index, count: layout.items.len() })?;
        let item = render_item(snippet, layout.indent)?;
        self.splice(&layout, s, e, item)
    }

    pub fn remove(&mut self, index: usize) -> Result<(), EditError> {
        let layout = self.layout()?;
        let &(s, e) = layout.items.get(index).ok_or(EditError::Index { index, count: layout.items.len() })?;
        self.splice(&layout, s, e, Vec::new())
    }

    /// Move step `from` so that it ends up at position `to`.
    pub fn move_step(&mut self, from: usize, to: usize) -> Result<(), EditError> {
        let count = self.step_count()?;
        if from >= count {
            return Err(EditError::Index { index: from, count });
        }
        if to >= count {
            return Err(EditError::Index { index: to, count });
        }
        if from == to {
            return Ok(());
        }
        let snippet = self.step_text(from)?;
        let backup = self.clone();
        let result = self.remove(from).and_then(|()| self.insert(to, &snippet).map(|_| ()));
        if result.is_err() {
            *self = backup;
        }
        result
    }
}

/// A YAML scalar that reads back as the same string.
pub fn yaml_scalar(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || " _-./".contains(c))
        && !s.starts_with([' ', '-'])
        && !s.ends_with(' ')
        && !matches!(s.to_ascii_lowercase().as_str(), "true" | "false" | "yes" | "no" | "null" | "on" | "off" | "~")
        && s.parse::<f64>().is_err();
    if plain {
        s.to_string()
    } else {
        let mut q = String::with_capacity(s.len() + 2);
        q.push('"');
        for c in s.chars() {
            match c {
                '"' => q.push_str("\\\""),
                '\\' => q.push_str("\\\\"),
                '\n' => q.push_str("\\n"),
                '\t' => q.push_str("\\t"),
                '\r' => q.push_str("\\r"),
                c if (c as u32) < 0x20 => q.push_str(&format!("\\x{:02x}", c as u32)),
                c => q.push(c),
            }
        }
        q.push('"');
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMENTED: &str = "# Login flow, maintained by hand.
name: Login   # shown in reports
app: com.example.login
steps:
  # open the app fresh
  - launch: { clear: true }

  - tap: { id: username }   # the email field
  - type: demo
  # submit
  - tap: \"Sign in\"
    timeout: 5s
teardown:
  - stop
";

    fn doc(s: &str) -> FlowDoc {
        FlowDoc::new(s, "flow.yaml")
    }

    #[test]
    fn step_lines_cover_each_item() {
        let doc = FlowDoc::new("name: x\nsteps:\n  - launch\n  # note\n  - tap:\n      id: a\n  - back\n", "x.yaml");
        assert_eq!(doc.step_lines().unwrap(), vec![2..3, 4..6, 6..7]);
    }

    #[test]
    fn finds_items_and_their_text() {
        let d = doc(COMMENTED);
        assert_eq!(d.step_count().unwrap(), 4);
        assert_eq!(d.step_text(1).unwrap(), "tap: { id: username }   # the email field");
        assert_eq!(d.step_text(3).unwrap(), "tap: \"Sign in\"\ntimeout: 5s");
    }

    #[test]
    fn append_keeps_every_other_byte() {
        let mut d = doc(COMMENTED);
        assert_eq!(d.append("assert: { visible: Home }").unwrap(), 4);
        let expected = COMMENTED
            .replace("    timeout: 5s\nteardown:", "    timeout: 5s\n  - assert: { visible: Home }\nteardown:");
        assert_eq!(d.text(), expected);
    }

    #[test]
    fn remove_and_insert_keep_comments() {
        let mut d = doc(COMMENTED);
        d.remove(2).unwrap();
        assert!(!d.text().contains("- type: demo"));
        assert!(d.text().contains("  # submit\n  - tap: \"Sign in\""));
        d.insert(0, "log: start").unwrap();
        assert!(d.text().contains("  # open the app fresh\n  - log: start\n  - launch"), "{}", d.text());
    }

    #[test]
    fn replace_multiline() {
        let mut d = doc(COMMENTED);
        d.replace(3, "tap: \"Log in\"\ntimeout: 8s\nretries: 1").unwrap();
        assert!(d.text().contains("  - tap: \"Log in\"\n    timeout: 8s\n    retries: 1\nteardown:"), "{}", d.text());
    }

    #[test]
    fn move_step_reorders() {
        let mut d = doc(COMMENTED);
        d.move_step(3, 0).unwrap();
        assert_eq!(d.step_text(0).unwrap(), "tap: \"Sign in\"\ntimeout: 5s");
        assert_eq!(d.step_text(1).unwrap(), "launch: { clear: true }");
        assert_eq!(d.step_count().unwrap(), 4);
    }

    #[test]
    fn invalid_edits_are_refused_and_change_nothing() {
        let mut d = doc(COMMENTED);
        let before = d.text();
        assert!(matches!(d.append("tapp: Login"), Err(EditError::Invalid(_))));
        assert!(matches!(d.append("tap: [unclosed"), Err(EditError::Invalid(_))));
        assert!(matches!(d.remove(9), Err(EditError::Index { .. })));
        assert_eq!(d.text(), before);
    }

    #[test]
    fn empty_and_inline_empty_steps() {
        let mut d = doc(&FlowDoc::template("Recorded", Some("com.android.settings")));
        d.append("launch").unwrap();
        d.append("tap: \"Network & internet\"").unwrap();
        assert_eq!(
            d.text(),
            "# Recorded with Orbit.\nname: Recorded\napp: com.android.settings\nsteps:\n  - launch\n  - tap: \"Network & internet\"\n"
        );
        let mut d = doc("app: x\nsteps: []   # nothing yet\n");
        d.append("launch").unwrap();
        assert_eq!(d.text(), "app: x\nsteps:    # nothing yet\n  - launch\n");
        let mut d = doc("app: x\nsteps: [launch]\n");
        assert!(matches!(d.append("back"), Err(EditError::FlowStyle)));
    }

    #[test]
    fn zero_indent_items_and_crlf() {
        let mut d = doc("app: x\r\nsteps:\r\n- launch\r\n- back\r\n");
        assert_eq!(d.step_count().unwrap(), 2);
        d.append("home").unwrap();
        assert_eq!(d.text(), "app: x\r\nsteps:\r\n- launch\r\n- back\r\n- home\r\n");
    }

    #[test]
    fn no_trailing_newline_is_kept() {
        let mut d = doc("app: x\nsteps:\n  - launch");
        d.append("back").unwrap();
        assert_eq!(d.text(), "app: x\nsteps:\n  - launch\n  - back");
    }

    #[test]
    fn block_scalars_stay_inside_their_item() {
        let src = "app: x\nsteps:\n  - script: |\n      let a = 1;\n      # not a yaml comment\n  - back\n";
        let d = doc(src);
        assert_eq!(d.step_count().unwrap(), 2);
        assert!(d.step_text(0).unwrap().contains("# not a yaml comment"));
    }

    #[test]
    fn scalars_round_trip() {
        assert_eq!(yaml_scalar("Sign in"), "Sign in");
        assert_eq!(yaml_scalar("Network & internet"), "\"Network & internet\"");
        assert_eq!(yaml_scalar("yes"), "\"yes\"");
        assert_eq!(yaml_scalar("42"), "\"42\"");
        assert_eq!(yaml_scalar("a: b"), "\"a: b\"");
        assert_eq!(yaml_scalar("say \"hi\"\\"), r#""say \"hi\"\\""#);
        // Whatever we write must parse back to the same string.
        for v in ["Sign in", "a: b", "say \"hi\"", "tab\there", "100%", "#tag", "- dash", "yes"] {
            let src = format!("app: x\nsteps:\n  - log: {}\n", yaml_scalar(v));
            let p = crate::parse_flow(&src, Path::new("f.yaml"));
            let f = p.flow.unwrap();
            let crate::StepKind::Log(t) = &f.steps[0].kind else { panic!("not a log step") };
            assert_eq!(t.to_string(), v, "{src}");
        }
    }
}
