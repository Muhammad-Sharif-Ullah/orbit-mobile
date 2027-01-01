//! Who uses a device right now, across processes.
//!
//! The app and the command, or two windows, can drive one phone at the same time. Before a test
//! deletes an app's data it asks here whether another Orbit is in the middle of something.
//! Each use is a locked file; the system lets go of it when the process ends, however it ends.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use orbit_core::DeviceId;

/// What an Orbit does with a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Using {
    /// Connected to it, to show its screen.
    Open,
    /// Runs a test on it.
    Testing,
}

/// A device in use by this process, until dropped.
#[derive(Debug)]
pub struct InUse {
    path: PathBuf,
    _lock: File,
}

/// Where the uses of this computer's devices are noted.
pub fn folder() -> PathBuf {
    std::env::temp_dir().join("orbit-in-use")
}

/// Say that this process uses `device`. `None` when that cannot be noted: a test goes on without.
pub fn hold(folder: &Path, device: &DeviceId, how: Using) -> Option<InUse> {
    hold_as(folder, device, how, std::process::id())
}

/// [`hold`] for another process, for tests.
#[doc(hidden)]
pub fn hold_as(folder: &Path, device: &DeviceId, how: Using, process: u32) -> Option<InUse> {
    std::fs::create_dir_all(folder).ok()?;
    // A process may use a device twice (two windows, two copies of a test): a file for each.
    for n in 0..100 {
        let path = folder.join(format!("{}~{process}~{n}.{}", name_of(device), ending(how)));
        let Ok(file) = File::options().create(true).truncate(false).write(true).open(&path) else { return None };
        if file.try_lock().is_ok() {
            return Some(InUse { path, _lock: file });
        }
    }
    None
}

impl Drop for InUse {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What other processes do with `device`, with the process that does the most.
pub fn by_others(folder: &Path, device: &DeviceId) -> Option<(Using, u32)> {
    let device = name_of(device);
    std::fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let using = match path.extension()?.to_str()? {
                "testing" => Using::Testing,
                "open" => Using::Open,
                _ => return None,
            };
            let mut parts = path.file_stem()?.to_str()?.split('~');
            let (of, process) = (parts.next()?, parts.next()?.parse().ok()?);
            if of != device || process == std::process::id() {
                return None;
            }
            // Not locked: left behind by an Orbit that was killed.
            let held = matches!(File::open(&path).ok()?.try_lock_shared(), Err(TryLockError::WouldBlock));
            held.then_some((using, process))
        })
        .max()
}

fn ending(how: Using) -> &'static str {
    match how {
        Using::Open => "open",
        Using::Testing => "testing",
    }
}

/// The device's id as part of a file name.
fn name_of(device: &DeviceId) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') { c } else { '_' };
    device.as_str().chars().map(plain).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_process_is_seen_while_it_uses_the_device() {
        let dir = std::env::temp_dir().join(format!("orbit-in-use-test-{}", std::process::id()));
        let (phone, other) = (DeviceId::new("192.168.1.5:5555"), DeviceId::new("192.168.1.5:5556"));
        let theirs = std::process::id() + 1;
        let own = hold(&dir, &phone, Using::Testing).unwrap();
        assert_eq!(by_others(&dir, &phone), None, "this process itself is no other");
        let open = hold_as(&dir, &phone, Using::Open, theirs).unwrap();
        assert_eq!(by_others(&dir, &phone), Some((Using::Open, theirs)));
        let testing = hold_as(&dir, &phone, Using::Testing, theirs).unwrap();
        let twice = hold_as(&dir, &phone, Using::Testing, theirs).unwrap();
        assert_eq!(by_others(&dir, &phone), Some((Using::Testing, theirs)), "a test counts for more");
        assert_eq!(by_others(&dir, &other), None, "another device");
        drop(testing);
        assert_eq!(by_others(&dir, &phone), Some((Using::Testing, theirs)), "still one test left");
        drop((twice, open));
        assert_eq!(by_others(&dir, &phone), None);
        drop(own);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing is left behind");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_left_by_a_killed_orbit_does_not_count() {
        let dir = std::env::temp_dir().join(format!("orbit-in-use-left-{}", std::process::id()));
        let phone = DeviceId::new("p");
        let theirs = std::process::id() + 1;
        let held = hold_as(&dir, &phone, Using::Testing, theirs).unwrap();
        let path = held.path.clone();
        drop(held);
        std::fs::write(&path, "").unwrap();
        assert_eq!(by_others(&dir, &phone), None);
        assert!(hold_as(&dir, &phone, Using::Testing, theirs).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
}
