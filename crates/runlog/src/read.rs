//! Finding and opening saved runs.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use crate::{At, EVENTS, LOCK, RUN, RunFile, RunLogError, SCHEMA, State, write_run};

/// One run in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub dir: PathBuf,
    pub run: RunFile,
    /// Of all its files.
    pub bytes: u64,
    /// Its Orbit ended before the run did.
    pub interrupted: bool,
}

/// A whole run.
#[derive(Debug, Clone, PartialEq)]
pub struct Log {
    pub run: RunFile,
    /// Paths in them are inside the folder of the run, unless they are absolute.
    pub events: Vec<At>,
    pub interrupted: bool,
}

/// The runs in this folder, newest first. Other folders are left out.
pub fn list(runs: &Path) -> Vec<Saved> {
    let mut all: Vec<Saved> = folders(runs)
        .filter_map(|dir| {
            let run = read_run(&dir).ok()?;
            let interrupted = run.state == State::Running && !being_written(&dir);
            let run = if run.state == State::Running {
                // Without its events it can still be seen, and deleted.
                so_far(run, &events(&dir.join(EVENTS)).unwrap_or_default())
            } else {
                run
            };
            Some(Saved { bytes: size(&dir), dir, run, interrupted })
        })
        .collect();
    // Of two in the same second, `name-2` is the newer one.
    all.sort_by(|a, b| {
        let key = |s: &Saved| (s.run.started.clone(), s.dir.as_os_str().len(), s.dir.clone());
        key(b).cmp(&key(a))
    });
    all
}

/// Everything of one run. Lines this Orbit does not know, or that were cut, are left out.
pub fn open(dir: &Path) -> Result<Log, RunLogError> {
    let run = read_run(dir)?;
    let interrupted = run.state == State::Running && !being_written(dir);
    let events = events(&dir.join(EVENTS))?;
    let run = if run.state == State::Running { so_far(run, &events) } else { run };
    Ok(Log { run, events, interrupted })
}

/// Whether the next run may delete this one.
pub fn set_keep(dir: &Path, keep: bool) -> Result<(), RunLogError> {
    let mut run = read_run(dir)?;
    run.keep = keep;
    write_run(dir, &run)
}

/// Delete the runs that are not kept, except those still being written. Gives what went wrong.
pub fn drop_unkept(runs: &Path) -> Vec<RunLogError> {
    folders(runs)
        .filter(|dir| read_run(dir).is_ok_and(|r| !r.keep) && !being_written(dir))
        .filter_map(|dir| fs::remove_dir_all(&dir).err().map(|e| RunLogError::Delete { path: dir, why: e.to_string() }))
        .collect()
}

/// Real folders only: a link could lead out of here.
fn folders(runs: &Path) -> impl Iterator<Item = PathBuf> {
    let entries = fs::read_dir(runs).into_iter().flatten().flatten();
    entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path())
}

/// The elements of the screen at one step.
pub fn elements(file: &Path) -> Result<orbit_core::Hierarchy, RunLogError> {
    let cannot = |why: String| RunLogError::Read { path: file.to_path_buf(), why };
    let bytes = fs::read(file).map_err(|e| cannot(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| cannot(e.to_string()))
}

pub(crate) fn read_run(dir: &Path) -> Result<RunFile, RunLogError> {
    let cannot = |why: String| RunLogError::Read { path: dir.to_path_buf(), why };
    let bytes = fs::read(dir.join(RUN)).map_err(|e| cannot(e.to_string()))?;
    let run: RunFile = serde_json::from_slice(&bytes).map_err(|e| cannot(e.to_string()))?;
    if run.schema != SCHEMA {
        return Err(cannot(format!("its format is {}, this Orbit reads {SCHEMA}", run.schema)));
    }
    Ok(run)
}

pub(crate) fn events(path: &Path) -> Result<Vec<At>, RunLogError> {
    let bytes = fs::read(path).map_err(|e| RunLogError::Read { path: path.to_path_buf(), why: e.to_string() })?;
    Ok(bytes.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice(line).ok()).collect())
}

/// `run.json` of a run that has not ended knows only its start.
fn so_far(mut run: RunFile, events: &[At]) -> RunFile {
    for at in events {
        run.apply(at.at_ms, &at.event);
    }
    run
}

fn being_written(dir: &Path) -> bool {
    let Ok(lock) = File::open(dir.join(LOCK)) else { return false };
    // Free, or held by the Orbit that writes it. Closing the file lets go of it again.
    lock.try_lock_shared().is_err()
}

fn size(dir: &Path) -> u64 {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}
