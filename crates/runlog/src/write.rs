//! Writing a run while it goes on.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use orbit_core::secrets::{Secrets, Vault};
use orbit_core::{DeviceId, DeviceInfo, FlowStatus, Hierarchy, RunEvent, rfc3339};

use crate::model::hide;
use crate::read::{events, read_run};
use crate::{At, EVENTS, JobFile, LOCK, RunFile, RunLogError, SCHEMA, State, Totals, cannot_write, replace, write_run};

/// What is known of a run before it starts.
#[derive(Debug, Clone, Default)]
pub struct About {
    pub title: String,
    /// The command line, without the values given with `-e`.
    pub command: String,
    /// Of Orbit.
    pub version: String,
    pub target_fps: Option<u32>,
    pub keep: bool,
}

/// A test that was to run on a device and never started.
#[derive(Debug, Clone)]
pub struct NotStarted {
    pub device: DeviceId,
    /// `None`: there was no device for it.
    pub device_info: Option<DeviceInfo>,
    pub flow: String,
    pub row: Option<String>,
    pub status: FlowStatus,
    pub why: Option<String>,
}

/// Writes one run. Every event is in the file when [`Recorder::record`] returns, so a run that
/// is killed can be opened up to its last event.
#[derive(Debug)]
pub struct Recorder {
    dir: PathBuf,
    began: Instant,
    run: RunFile,
    vault: Vault,
    /// The secrets hidden in the file so far.
    hidden: Secrets,
    /// `None` after a write failed.
    out: Option<File>,
    /// Held, never read.
    lock: File,
}

impl Recorder {
    /// Make a new folder in `runs`, named after the time and the title.
    pub fn begin(runs: &Path, about: About, vault: Vault) -> Result<Self, RunLogError> {
        fs::create_dir_all(runs).map_err(|e| cannot_write(runs, e))?;
        let ignore = runs.join(".gitignore");
        if !ignore.exists() {
            fs::write(&ignore, "*\n").map_err(|e| cannot_write(&ignore, e))?;
        }
        let hidden = vault.get();
        let started = rfc3339(SystemTime::now());
        let mut run = RunFile {
            schema: SCHEMA.into(),
            title: about.title,
            started,
            duration_ms: 0,
            state: State::Running,
            keep: about.keep,
            command: about.command,
            version: about.version,
            target_fps: about.target_fps,
            pid: std::process::id(),
            stopped: None,
            devices: Vec::new(),
            jobs: Vec::new(),
        };
        run.hide(&hidden);
        let dir = new_folder(runs, &format!("{}-{}", run.started.replace(':', "-"), slug(&run.title)))?;
        // The lock comes before `run.json`: whoever finds the run can tell that it goes on.
        let path = dir.join(LOCK);
        let lock = File::create(&path).map_err(|e| cannot_write(&path, e))?;
        // Some network folders have no locks; the run is worth more than knowing that it was cut.
        let _ = lock.try_lock();
        let path = dir.join(EVENTS);
        let out = File::create(&path).map_err(|e| cannot_write(&path, e))?;
        write_run(&dir, &run)?;
        Ok(Self { dir, began: Instant::now(), run, vault, hidden, out: Some(out), lock })
    }

    /// The folder of this run; the files of its jobs belong in it.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Save one event. Gives the reason, once, when saving had to stop; the run goes on.
    pub fn record(&mut self, event: &RunEvent) -> Option<String> {
        let at_ms = u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let mut event = event.clone();
        inside(&mut event, &self.dir);
        let was_saving = self.out.is_some();
        // First the lines so far, then this one with the same secrets: one learned in between is
        // new to the next line, which hides it in this one too.
        let caught_up = self.catch_up();
        hide(&mut event, &self.hidden);
        self.run.apply(at_ms, &event);
        if !was_saving {
            return None;
        }
        let written = caught_up.map_err(|e| e.to_string()).and_then(|()| {
            let mut line = serde_json::to_vec(&At { at_ms, event }).map_err(|e| e.to_string())?;
            line.push(b'\n');
            let Some(out) = &mut self.out else { return Ok(()) };
            out.write_all(&line).map_err(|e| cannot_write(&self.dir.join(EVENTS), e).to_string())
        });
        let why = written.err()?;
        self.out = None;
        self.run.stopped = Some(why.clone());
        Some(why)
    }

    /// Write the lines so far again when a new secret became known.
    fn catch_up(&mut self) -> Result<(), RunLogError> {
        let now = self.vault.get();
        if now == self.hidden {
            return Ok(());
        }
        self.run.hide(&now);
        let path = self.dir.join(EVENTS);
        let mut changed = false;
        let mut bytes = Vec::new();
        for mut at in events(&path)? {
            let before = at.event.clone();
            hide(&mut at.event, &now);
            changed |= at.event != before;
            serde_json::to_writer(&mut bytes, &at).map_err(|e| cannot_write(&path, e))?;
            bytes.push(b'\n');
        }
        if changed {
            let writing = self.out.take().is_some();
            replace(&path, &bytes)?;
            if writing {
                self.out = Some(File::options().append(true).open(&path).map_err(|e| cannot_write(&path, e))?);
            }
        }
        // Tried again at the end, which also tells when it cannot be done.
        let _ = hide_in_files(&self.dir, &now, false);
        // Only now: when it could not be done, the next call tries again.
        self.hidden = now;
        Ok(())
    }

    /// Add what was to run and never started, so that the run tells about it too.
    pub fn not_started(&mut self, job: NotStarted) {
        if let Some(info) = job.device_info {
            self.run.apply(0, &RunEvent::Device { info });
        }
        self.run.jobs.push(JobFile {
            job: 0,
            device: job.device,
            flow: job.flow,
            row: job.row,
            attempt: 1,
            app: None,
            app_version: None,
            started_ms: 0,
            result: Some(job.status),
            message: job.why,
            duration_ms: 0,
            totals: Totals::default(),
            missing: Vec::new(),
            folder: None,
        });
        self.run.hide(&self.hidden);
    }

    /// Nothing happened in this run: take its folder away again.
    pub fn discard(self) -> Result<(), RunLogError> {
        fs::remove_dir_all(&self.dir).map_err(|e| RunLogError::Delete { path: self.dir.clone(), why: e.to_string() })
    }

    /// The run has ended and every file of its jobs is written.
    pub fn finish(mut self) -> Result<RunFile, RunLogError> {
        let clean = self.catch_up().and_then(|()| hide_in_files(&self.dir, &self.hidden, true));
        self.run.duration_ms = u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.run.state = State::Done;
        // It may have been changed while the run went on.
        if let Ok(on_disk) = read_run(&self.dir) {
            self.run.keep = on_disk.keep;
        }
        write_run(&self.dir, &self.run)?;
        drop(self.lock);
        let _ = fs::remove_file(self.dir.join(LOCK));
        clean.map(|()| self.run)
    }
}

/// `name`, or `name-2`, `name-3`… when it is taken.
fn new_folder(runs: &Path, name: &str) -> Result<PathBuf, RunLogError> {
    let mut n = 1;
    loop {
        let dir = runs.join(if n == 1 { name.to_string() } else { format!("{name}-{n}") });
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return Err(cannot_write(&dir, e)),
        }
    }
}

fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars().flat_map(char::to_lowercase).take(40) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "run".into() } else { out.into() }
}

/// Paths in the folder of the run are written from there on, so that it can be moved.
fn inside(event: &mut RunEvent, dir: &Path) {
    let paths: Vec<&mut String> = match event {
        RunEvent::Screen { picture, elements, .. } => picture.iter_mut().chain(elements).collect(),
        RunEvent::Artifact { path, .. } => vec![path],
        RunEvent::AppLog { file, .. } => file.iter_mut().collect(),
        _ => Vec::new(),
    };
    for p in paths {
        if let Ok(short) = Path::new(p.as_str()).strip_prefix(dir) {
            *p = short.display().to_string();
        }
    }
}

/// The elements of a screen and the app's log were written with the secrets known at that
/// moment. `ended`: nobody writes them any more.
fn hide_in_files(dir: &Path, secrets: &Secrets, ended: bool) -> Result<(), RunLogError> {
    if secrets.is_empty() {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|e| cannot_write(dir, e))?.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            hide_in_files(&path, secrets, ended)?;
        } else if ended && path.to_string_lossy().ends_with("app.log") {
            // While its test runs, the one who writes it does this.
            let bytes = fs::read(&path).map_err(|e| cannot_write(&path, e))?;
            let old = String::from_utf8_lossy(&bytes);
            let new = secrets.hide(&old);
            if new != old {
                replace(&path, new.as_bytes())?;
            }
        } else if path.to_string_lossy().ends_with(".elements.json") {
            let bytes = fs::read(&path).map_err(|e| cannot_write(&path, e))?;
            // Half a file (the disk was full) cannot be read by anyone, only searched.
            let Ok(old) = serde_json::from_slice::<Hierarchy>(&bytes) else {
                if ended {
                    fs::remove_file(&path).map_err(|e| cannot_write(&path, e))?;
                }
                continue;
            };
            let mut new = old.clone();
            new.hide_secrets(secrets);
            if new != old {
                replace(&path, &serde_json::to_vec(&new).map_err(|e| cannot_write(&path, e))?)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_is_told_once_and_the_run_can_be_opened() {
        let runs = std::env::temp_dir().join(format!("orbit-runlog-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&runs);
        let mut r = Recorder::begin(&runs, About::default(), Vault::default()).unwrap();
        let dir = r.dir().to_path_buf();
        let log = |m: &str| RunEvent::Log { job: 1, device: DeviceId::new("d"), message: m.into() };
        assert_eq!(r.record(&log("one")), None);
        // A file that refuses to be written stands in for a full disk.
        r.out = Some(File::open(dir.join(EVENTS)).unwrap());
        assert!(r.record(&log("two")).unwrap().contains("disk"));
        assert_eq!(r.record(&log("three")), None);
        let run = r.finish().unwrap();
        assert!(run.stopped.is_some());
        let back = crate::open(&dir).unwrap();
        assert_eq!((back.events.len(), back.run.stopped), (1, run.stopped));
        let _ = fs::remove_dir_all(&runs);
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_that_could_not_be_hidden_at_once_is_hidden_at_the_end() {
        use std::os::unix::fs::PermissionsExt;
        let runs = std::env::temp_dir().join(format!("orbit-runlog-retry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&runs);
        let vault = Vault::default();
        let mut r = Recorder::begin(&runs, About::default(), vault.clone()).unwrap();
        let dir = r.dir().to_path_buf();
        let log = |m: &str| RunEvent::Log { job: 1, device: DeviceId::new("d"), message: m.into() };
        r.record(&log("hunter2"));
        let mut s = Secrets::default();
        s.add("PASSWORD", "hunter2");
        vault.extend(&s);
        // No new file can be made, as on a full disk.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(r.record(&log("two")).is_some());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        r.finish().unwrap();
        assert!(!fs::read_to_string(dir.join(EVENTS)).unwrap().contains("hunter2"));
        let _ = fs::remove_dir_all(&runs);
    }

    #[test]
    fn folder_names() {
        assert_eq!(slug("Log in: über alles!"), "log-in-über-alles");
        assert_eq!(slug("../../etc"), "etc");
        assert_eq!(slug("•••"), "run");
    }
}
