//! Saved runs.
//!
//! A run is one folder of plain files: `run.json` (what the list of runs needs), `events.jsonl`
//! (everything that happened, one event per line) and the pictures, videos and reports beside
//! them. It can be opened, moved, zipped or read by other tools without Orbit.
//!
//! No file holds a secret the run knew of: texts are hidden before they are written, and what
//! was written before a secret became known is written again.

mod model;
mod read;
mod write;

use std::path::{Path, PathBuf};

pub use model::{At, DeviceFile, JobFile, RunFile, SCHEMA, State, Totals};
pub use read::{Log, Saved, drop_unkept, elements, list, open, set_keep};
pub use write::{About, NotStarted, Recorder};

const RUN: &str = "run.json";
const EVENTS: &str = "events.jsonl";
/// Locked while the run is being written. The system lets go of it however the process ends.
pub const LOCK: &str = "running.lock";

#[derive(Debug, thiserror::Error)]
pub enum RunLogError {
    #[error("cannot write {}: {why}; check that the disk is not full and that you may write there", path.display())]
    Write { path: PathBuf, why: String },
    #[error("cannot read the saved run {}: {why}; choose a folder with a run.json made by Orbit", path.display())]
    Read { path: PathBuf, why: String },
    #[error("cannot delete the saved run {}: {why}; delete the folder by hand", path.display())]
    Delete { path: PathBuf, why: String },
}

fn cannot_write(path: &Path, why: impl std::fmt::Display) -> RunLogError {
    RunLogError::Write { path: path.to_path_buf(), why: why.to_string() }
}

/// The whole file or the old one, never half of it.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), RunLogError> {
    let new = path.with_extension("new");
    std::fs::write(&new, bytes).and_then(|()| std::fs::rename(&new, path)).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        cannot_write(path, e)
    })
}

fn write_run(dir: &Path, run: &RunFile) -> Result<(), RunLogError> {
    let path = dir.join(RUN);
    let bytes = serde_json::to_vec_pretty(run).map_err(|e| cannot_write(&path, e))?;
    replace(&path, &bytes)
}
