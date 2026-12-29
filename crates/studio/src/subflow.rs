//! Which sub-flow file a run event belongs to, so the editor can show each file's own step
//! results: the main flow's step `2` that says `run: subflows/x.yaml` reports its steps as
//! `2.run.1`, `2.run.2`, … and those are steps 1, 2, … of that file.

use std::path::{Path, PathBuf};

/// `2.run.3` (or deeper, `2.run.3.then.1`) → `(1, 2)`: the main step and the sub-flow's own
/// top-level step, both counted from 0.
pub fn sub_step(path: &str) -> Option<(usize, usize)> {
    let mut parts = path.split('.');
    let main = parts.next()?.parse::<usize>().ok()?.checked_sub(1)?;
    if parts.next()? != "run" {
        return None;
    }
    let own = parts.next()?.parse::<usize>().ok()?.checked_sub(1)?;
    Some((main, own))
}

/// The file a `run:` step names, from its text (`run: a.yaml` or `run: { file: a.yaml }`),
/// relative to the flow that contains it.
pub fn run_target(step_text: &str, flow: &Path) -> Option<PathBuf> {
    let rest = step_text.trim().trim_start_matches('-').trim().strip_prefix("run:")?.trim();
    let name = match rest.strip_prefix('{') {
        Some(map) => map.split(',').find_map(|kv| kv.trim().strip_prefix("file:"))?.trim().trim_end_matches('}').trim(),
        None => rest.lines().next()?.split(" #").next()?.trim(),
    };
    let name = name.trim_matches(['"', '\'']);
    (!name.is_empty()).then(|| flow.parent().unwrap_or(Path::new("")).join(name))
}

/// Where a file stands in the run going on, for the mark beside its name in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Waiting,
    Running,
    Passed,
    Failed,
}

impl Mark {
    pub fn of(status: orbit_core::StepStatus) -> Mark {
        use orbit_core::StepStatus as S;
        match status {
            S::Failed | S::Error => Mark::Failed,
            _ => Mark::Passed,
        }
    }
}

/// The sub-flow files a flow's own steps run (`run:` steps at the top level), in order.
pub fn run_targets(text: &str, flow: &Path) -> Vec<PathBuf> {
    let doc = orbit_flow::edit::FlowDoc::new(text, flow);
    let n = doc.step_count().unwrap_or(0);
    let mut out: Vec<PathBuf> = Vec::new();
    for i in 0..n {
        if let Some(t) = doc.step_text(i).ok().and_then(|t| run_target(&t, flow))
            && !out.contains(&t)
        {
            out.push(t);
        }
    }
    out
}

/// A name for an env file the person typed: kept as typed (`.env`, `.testenv`, `dev.env`),
/// where a flow would get `.yaml` added.
pub fn is_env_name(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".env")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flows_sub_flows_are_listed_once() {
        let text = "version: 1\nname: m\napp: a.b\nsteps:\n  - launch\n  - run: sub/a.yaml\n  - tap: x\n  - run: sub/a.yaml\n  - run: { file: b.yaml }\n";
        let main = Path::new("/p/main.yaml");
        assert_eq!(run_targets(text, main), vec![PathBuf::from("/p/sub/a.yaml"), PathBuf::from("/p/b.yaml")]);
    }

    #[test]
    fn env_names_are_kept_as_typed() {
        assert!(is_env_name(".testenv"));
        assert!(is_env_name("dev.env"));
        assert!(!is_env_name("login"));
    }

    #[test]
    fn sub_steps_are_found_in_event_paths() {
        assert_eq!(sub_step("2.run.1"), Some((1, 0)));
        assert_eq!(sub_step("2.run.3.then.1"), Some((1, 2)));
        assert_eq!(sub_step("2"), None);
        assert_eq!(sub_step("2.then.1"), None);
        assert_eq!(sub_step("0.run.1"), None);
    }

    #[test]
    fn the_run_file_is_read_from_the_step() {
        let main = Path::new("/p/main.yaml");
        assert_eq!(run_target("- run: subflows/a.yaml", main), Some(PathBuf::from("/p/subflows/a.yaml")));
        assert_eq!(run_target("run: \"a.yaml\"  # note", main), Some(PathBuf::from("/p/a.yaml")));
        assert_eq!(
            run_target("- run: { file: sub/b.yaml, env: { X: 1 } }", main),
            Some(PathBuf::from("/p/sub/b.yaml"))
        );
        assert_eq!(run_target("- tap: x", main), None);
    }
}
