//! Loading a set of flows: discovery in directories, sub-flow resolution, cross-file checks.
//!
//! Discovery rule: given a directory, every `*.yaml`/`*.yml` under it is validated, but only
//! files whose name does not start with `_` and that are not inside a `subflows/` or `_*`
//! directory are *runnable roots*. Sub-flows are reached through `run:`.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::ast::{DataSource, Flow, Step, StepKind};
use crate::diag::{Diagnostic, Severity};
use crate::parse::parse_file;

/// Flows loaded together, keyed by normalised path.
#[derive(Debug, Default)]
pub struct FlowSet {
    pub flows: BTreeMap<PathBuf, Flow>,
    /// The runnable flows, in a stable (sorted) order.
    pub roots: Vec<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
}

impl FlowSet {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(Diagnostic::is_error)
    }

    pub fn errors(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.is_error()).count()
    }

    pub fn warnings(&self) -> usize {
        self.diagnostics.len() - self.errors()
    }

    pub fn get(&self, path: &Path) -> Option<&Flow> {
        self.flows.get(&normalize(path))
    }
}

/// Remove `.` and `..` without touching the file system (so missing files still normalise).
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_yaml(p: &Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()), Some("yaml" | "yml"))
}

fn is_subflow(p: &Path, base: &Path) -> bool {
    let rel = p.strip_prefix(base).unwrap_or(p);
    rel.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s.starts_with('_') || s == "subflows"
    })
}

/// Find flow files. Returns (all files, runnable roots).
pub fn discover(path: &Path) -> std::io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    if path.is_file() {
        let p = normalize(path);
        return Ok((vec![p.clone()], vec![p]));
    }
    let mut all = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let p = entry?.path();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if is_yaml(&p) {
                all.push(normalize(&p));
            }
        }
    }
    all.sort();
    let roots = all.iter().filter(|p| !is_subflow(p, path)).cloned().collect();
    Ok((all, roots))
}

/// Load and validate flows from files and/or directories.
pub fn load(paths: &[PathBuf]) -> FlowSet {
    let mut set = FlowSet::default();
    let mut queue: Vec<PathBuf> = Vec::new();
    for p in paths {
        match discover(p) {
            Ok((all, roots)) => {
                if all.is_empty() {
                    set.diagnostics.push(file_diag(p, "no .yaml or .yml flow files found here".into()));
                }
                queue.extend(all);
                set.roots.extend(roots);
            }
            Err(e) => set.diagnostics.push(file_diag(p, format!("cannot read: {e}"))),
        }
    }
    while let Some(p) = queue.pop() {
        if set.flows.contains_key(&p) {
            continue;
        }
        let parsed = parse_file(&p);
        set.diagnostics.extend(parsed.diagnostics);
        if let Some(flow) = parsed.flow {
            for (file, pos_line, pos_col) in run_targets(&flow) {
                let target = normalize(&file);
                if target.is_file() {
                    queue.push(target);
                } else {
                    set.diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        file: p.clone(),
                        line: pos_line,
                        col: pos_col,
                        message: format!("sub-flow {} does not exist", target.display()),
                        hint: Some("`run:` paths are relative to the file that contains them".into()),
                        snippet: None,
                    });
                }
            }
            check_data(&flow, &mut set.diagnostics);
            set.flows.insert(p, flow);
        }
    }
    set.roots.sort();
    set.roots.dedup();
    check_cycles(&mut set);
    set.diagnostics.sort_by(|a, b| (&a.file, a.line, a.col).cmp(&(&b.file, b.line, b.col)));
    set
}

fn file_diag(p: &Path, message: String) -> Diagnostic {
    Diagnostic { severity: Severity::Error, file: p.to_path_buf(), line: 0, col: 0, message, hint: None, snippet: None }
}

/// Every `run:` target in a flow, with its position.
pub fn run_targets(flow: &Flow) -> Vec<(PathBuf, usize, usize)> {
    fn walk(steps: &[Step], out: &mut Vec<(PathBuf, usize, usize)>) {
        for s in steps {
            if let StepKind::Run { file, .. } = &s.kind {
                out.push((file.clone(), s.pos.line, s.pos.col));
            }
            for c in s.kind.children() {
                walk(c, out);
            }
        }
    }
    let mut out = Vec::new();
    for list in [&flow.setup, &flow.steps, &flow.teardown] {
        walk(list, &mut out);
    }
    out
}

fn check_data(flow: &Flow, diags: &mut Vec<Diagnostic>) {
    let Some(DataSource::Csv(path)) = &flow.data else {
        return;
    };
    let headers = match crate::data::csv_headers(path) {
        Ok(h) => h,
        Err(e) => {
            diags.push(Diagnostic {
                hint: Some("`data:` paths are relative to the flow file".into()),
                ..file_diag(&flow.path, e.to_string())
            });
            return;
        }
    };
    // Look for `row.NAME` inside `${...}` in the source and check NAME is a column.
    let Ok(src) = std::fs::read_to_string(&flow.path) else {
        return;
    };
    for (lineno, line) in src.lines().enumerate() {
        let mut rest = line;
        while let Some(i) = rest.find("row.") {
            let before = &rest[..i];
            let after = &rest[i + 4..];
            let name: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let in_expr = before.rfind("${").is_some_and(|o| before[o..].find('}').is_none());
            let ident_start = before.chars().last().is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
            if in_expr && ident_start && !name.is_empty() && !headers.contains(&name) {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    file: flow.path.clone(),
                    line: lineno + 1,
                    col: line.len() - rest.len() + i + 1,
                    message: format!("data column `{name}` does not exist in {}", path.display()),
                    hint: Some(format!("columns are: {}", headers.join(", "))),
                    snippet: Some(line.to_string()),
                });
            }
            rest = after;
        }
    }
}

fn check_cycles(set: &mut FlowSet) {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn visit(
        p: &Path,
        set: &FlowSet,
        marks: &mut BTreeMap<PathBuf, Mark>,
        stack: &mut Vec<PathBuf>,
        found: &mut Vec<Vec<PathBuf>>,
    ) {
        match marks.get(p) {
            Some(Mark::Done) => return,
            Some(Mark::Visiting) => {
                let start = stack.iter().position(|s| s == p).unwrap_or(0);
                let mut cycle = stack[start..].to_vec();
                cycle.push(p.to_path_buf());
                found.push(cycle);
                return;
            }
            None => {}
        }
        marks.insert(p.to_path_buf(), Mark::Visiting);
        stack.push(p.to_path_buf());
        if let Some(flow) = set.flows.get(p) {
            for (t, _, _) in run_targets(flow) {
                visit(&normalize(&t), set, marks, stack, found);
            }
        }
        stack.pop();
        marks.insert(p.to_path_buf(), Mark::Done);
    }
    let mut marks = BTreeMap::new();
    let mut found = Vec::new();
    let keys: Vec<PathBuf> = set.flows.keys().cloned().collect();
    for k in keys {
        visit(&k, set, &mut marks, &mut Vec::new(), &mut found);
    }
    for cycle in found {
        let chain: Vec<String> = cycle.iter().map(|p| p.display().to_string()).collect();
        set.diagnostics.push(Diagnostic {
            hint: Some("a flow cannot `run:` itself, directly or through other flows".into()),
            ..file_diag(&cycle[0], format!("sub-flow cycle: {}", chain.join(" → ")))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("orbit-load-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(p.join("subflows")).unwrap();
            Self(p)
        }
        fn write(&self, rel: &str, s: &str) {
            std::fs::write(self.0.join(rel), s).unwrap();
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discovers_roots_and_resolves_subflows() {
        let d = TempDir::new("ok");
        d.write("login.yaml", "steps:\n  - run: subflows/logout.yaml\n");
        d.write("subflows/logout.yaml", "steps:\n  - back\n");
        d.write("_helper.yaml", "steps:\n  - home\n");
        let set = load(std::slice::from_ref(&d.0));
        assert!(!set.has_errors(), "{:#?}", set.diagnostics);
        assert_eq!(set.roots.len(), 1);
        assert!(set.roots[0].ends_with("login.yaml"));
        assert_eq!(set.flows.len(), 3);
    }

    #[test]
    fn missing_subflow_and_cycle() {
        let d = TempDir::new("bad");
        d.write("a.yaml", "steps:\n  - run: b.yaml\n  - run: missing.yaml\n");
        d.write("b.yaml", "steps:\n  - run: a.yaml\n");
        let set = load(std::slice::from_ref(&d.0));
        let msgs: Vec<_> = set.diagnostics.iter().map(|d| d.message.clone()).collect();
        assert!(msgs.iter().any(|m| m.contains("does not exist")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("cycle")), "{msgs:?}");
    }

    #[test]
    fn data_columns_checked() {
        let d = TempDir::new("data");
        d.write("users.csv", "username,password\na,b\n");
        d.write("f.yaml", "data: users.csv\nsteps:\n  - type: \"${row.username}\"\n  - type: \"${row.pasword}\"\n");
        let set = load(&[d.0.join("f.yaml")]);
        assert_eq!(set.errors(), 1, "{:#?}", set.diagnostics);
        assert!(set.diagnostics[0].message.contains("pasword"));
        assert_eq!(set.diagnostics[0].line, 4);
    }

    #[test]
    fn normalizes_paths() {
        assert_eq!(normalize(Path::new("a/./b/../c.yaml")), PathBuf::from("a/c.yaml"));
        assert_eq!(normalize(Path::new("../x")), PathBuf::from("../x"));
    }
}
