//! One helper start per device at a time, across processes.
//!
//! The desktop app and the CLI may both want the helper of a simulator at the same moment.
//! Starting one ends the other (a simulator runs one test session), so the second waits for the
//! first and then finds its helper to share.

use std::fs::{File, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

/// Held while a helper starts. The system releases it when the process ends, however it ends.
#[derive(Debug)]
pub(crate) struct StartLock(#[allow(dead_code)] File);

/// Wait until no other process starts the helper that `path` stands for. `Ok(None)` when the
/// file cannot be locked at all: a start without the lock is better than none.
pub(crate) async fn acquire(path: &Path, wait: Duration) -> Result<Option<StartLock>, String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(file) = File::options().create(true).truncate(false).write(true).open(path) else { return Ok(None) };
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(StartLock(file))),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "another Orbit has been starting the iOS helper on this device for {} s: close it, then run again",
                    wait.as_secs()
                ));
            }
            Err(TryLockError::Error(_)) => return Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_second_start_waits_for_the_first() {
        let path = std::env::temp_dir().join(format!("orbit-start-lock-{}/a.lock", std::process::id()));
        let first = acquire(&path, Duration::from_secs(1)).await.unwrap();
        assert!(first.is_some());
        let refused = acquire(&path, Duration::from_millis(50)).await.unwrap_err();
        assert!(refused.contains("another Orbit"), "{refused}");
        let release = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(first);
        };
        let (second, ()) = tokio::join!(acquire(&path, Duration::from_secs(5)), release);
        assert!(second.unwrap().is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
