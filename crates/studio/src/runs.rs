//! Saving the runs of a project: whether, where, and what is written at the end.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use orbit_core::secrets::Secrets;
use orbit_flow::FlowSet;
use orbit_report::{Formats, RunMeta};
use orbit_runlog::{NotStarted, Recorder};
use orbit_scheduler::{Summary, WorkItem};

use crate::files::FileResult;

/// The folder with the saved runs of `project`.
pub fn folder(project: &Path) -> PathBuf {
    project.join("orbit-artifacts").join("runs")
}

/// Whether the runs of `project` are kept. They are, until someone turns it off.
pub fn saves(project: &Path) -> bool {
    let text = settings_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    saved_in(&text, project)
}

pub fn remember_saves(project: &Path, on: bool) -> FileResult<()> {
    let file = settings_file()
        .ok_or("there is no folder for settings; set HOME (APPDATA on Windows) and start Orbit again")?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    remember_in(&file, project, on)
}

fn remember_in(file: &Path, project: &Path, on: bool) -> FileResult<()> {
    let old = match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        old => old.map_err(|e| format!("cannot read {}: {e}; repair or delete it", file.display()))?,
    };
    // Whole or not at all: it also holds the choice of other projects.
    let new = file.with_extension(format!("new{}", std::process::id()));
    std::fs::write(&new, with_saving(&old, project, on)).and_then(|()| std::fs::rename(&new, file)).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("cannot write {}: {e}", file.display())
    })
}

/// Lists the projects whose runs are not kept, one a line.
fn settings_file() -> Option<PathBuf> {
    Some(crate::look::config_dir(|v| std::env::var_os(v), std::env::consts::OS)?.join("runs-not-saved"))
}

fn saved_in(text: &str, project: &Path) -> bool {
    !text.lines().any(|l| Path::new(l) == project)
}

fn with_saving(text: &str, project: &Path, on: bool) -> String {
    let mut lines: Vec<String> = text.lines().filter(|l| Path::new(l) != project).map(String::from).collect();
    if !on {
        lines.push(project.display().to_string());
    }
    lines.join("\n")
}

/// The secrets that can be told before any job runs. The jobs add what they learn.
pub fn known_secrets(set: &FlowSet, env: &BTreeMap<String, String>) -> Secrets {
    let mut secrets = Secrets::default();
    env.iter().for_each(|(k, v)| secrets.add(k, v));
    for (k, v) in set.flows.values().flat_map(|f| &f.env) {
        let v = v.to_string();
        // Made of other values, which the job works out.
        if !v.contains("${") {
            secrets.add(k, &v);
        }
    }
    secrets
}

/// The test's name, or how many more there are.
pub fn title(items: &[WorkItem]) -> String {
    let mut names: Vec<&str> = items.iter().map(|i| i.flow.name.as_str()).collect();
    names.dedup();
    match names.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
    }
}

/// End a saved run with its three reports. Gives its folder, and what is missing from it.
pub fn finish(mut recorder: Recorder, summary: &Summary, meta: &RunMeta) -> (PathBuf, Result<(), String>) {
    let dir = recorder.dir().to_path_buf();
    for r in summary.outcomes.iter().map(|o| &o.result).filter(|r| r.job == 0) {
        recorder.not_started(NotStarted {
            device: r.device.clone(),
            device_info: summary.devices.iter().find(|d| d.id == r.device).cloned(),
            flow: r.secrets.hide(&r.flow),
            row: r.row.as_ref().map(|t| r.secrets.hide(t)),
            status: r.status,
            why: r.message.as_ref().map(|t| r.secrets.hide(t)),
        });
    }
    let reports = orbit_report::write_all(&dir, summary, meta, Formats::all());
    let whole = recorder.finish().map(|_| ()).map_err(|e| e.to_string());
    (dir, whole.and(reports.map(|_| ()).map_err(|e| e.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_saved_until_a_project_says_no() {
        let (a, b) = (Path::new("/w/a"), Path::new("/w/b"));
        assert!(saved_in("", a));
        let off = with_saving("", a, false);
        assert!(!saved_in(&off, a) && saved_in(&off, b));
        let both = with_saving(&off, b, false);
        assert!(!saved_in(&both, a) && !saved_in(&both, b));
        // Off twice is one line; on again forgets the project.
        assert_eq!(with_saving(&both, b, false), both);
        let on = with_saving(&both, a, true);
        assert!(saved_in(&on, a) && !saved_in(&on, b));
        assert_eq!(with_saving(&on, b, true), "");
    }

    #[test]
    fn a_choice_that_cannot_be_read_is_not_lost() {
        let dir = std::env::temp_dir().join(format!("orbit-choice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("runs-not-saved");
        remember_in(&file, Path::new("/w/a"), false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "/w/a");
        std::fs::write(&file, b"/w/a\n/w/\xff").unwrap();
        assert!(remember_in(&file, Path::new("/w/b"), false).unwrap_err().contains("cannot read"));
        assert_eq!(std::fs::read(&file).unwrap(), b"/w/a\n/w/\xff");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn set_of(files: &[(&str, &str)]) -> orbit_flow::FlowSet {
        let dir = std::env::temp_dir().join(format!("orbit-runs-{}-{}", std::process::id(), files[0].0));
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<PathBuf> = files.iter().map(|(n, _)| dir.join(n)).collect();
        for (p, (_, text)) in paths.iter().zip(files) {
            std::fs::write(p, text).unwrap();
        }
        let set = orbit_flow::load(&paths);
        std::fs::remove_dir_all(&dir).unwrap();
        set
    }

    #[test]
    fn the_title_names_the_test() {
        let one = set_of(&[("one.yaml", "version: 1\nname: Login\nsteps:\n  - home\n")]);
        assert_eq!(title(&orbit_scheduler::expand(&one, &one.roots).unwrap()), "Login");
        let step = "version: 1\nname: N\nsteps:\n  - home\n";
        let many =
            set_of(&[("a.yaml", &step.replace('N', "A")), ("b.yaml", &step.replace('N', "B")), ("c.yaml", step)]);
        assert_eq!(title(&orbit_scheduler::expand(&many, &many.roots).unwrap()), "A and 2 more");
        assert_eq!(title(&[]), "");
    }

    #[test]
    fn secrets_are_known_before_the_first_test() {
        let set = set_of(&[(
            "s.yaml",
            "version: 1\nenv:\n  PASSWORD: from-file\n  API_TOKEN: x-${PASSWORD}\nsteps:\n  - home\n",
        )]);
        let env = [("LOGIN_PASSWORD", "from-outside"), ("CITY", "Oslo")];
        let env = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let secrets = known_secrets(&set, &env);
        let hidden = secrets.hide("from-file from-outside Oslo ${PASSWORD}");
        assert!(!hidden.contains("from-"), "{hidden}");
        assert!(hidden.contains("Oslo ${PASSWORD}"), "{hidden}");
    }
}
