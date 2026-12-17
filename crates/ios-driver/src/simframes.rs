//! Fast live preview for simulators: `agent-ios/SimFrames/main.swift`, compiled once per Xcode
//! into Orbit's cache, streams the simulator's framebuffer as JPEG frames (up to 30 a second,
//! only when the picture changes). One stream per simulator; it ends with its driver.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

const SOURCE: &str = include_str!("../../../agent-ios/SimFrames/main.swift");
const COMPILE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_FPS: u32 = 30;
const QUALITY: u32 = 70;
/// No frame is larger than this: a bigger length means the stream is out of step.
const MAX_FRAME: usize = 16 * 1024 * 1024;

/// What the stream has to show.
#[derive(Debug, Clone)]
pub enum Latest {
    Starting,
    Frame(Arc<Vec<u8>>, u64),
    Failed(String),
}

/// A running stream; stopping it (or dropping it) ends the tool.
#[derive(Debug)]
pub struct Stream {
    pub latest: watch::Receiver<Latest>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Stream {
    pub fn start(binary: PathBuf, udid: &str, developer_dir: &str, width: u32) -> Self {
        let (tx, rx) = watch::channel(Latest::Starting);
        let mut cmd = Command::new(binary);
        cmd.arg(udid)
            .arg(developer_dir)
            .arg(width.to_string())
            .arg(QUALITY.to_string())
            .arg(MAX_FPS.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let task = tokio::spawn(async move {
            let failed = match run(cmd, &tx).await {
                Ok(()) => "the simulator preview stream ended".to_string(),
                Err(e) => e,
            };
            let _ = tx.send(Latest::Failed(failed));
        });
        Self { latest: rx, task }
    }

    pub fn failed(&self) -> Option<String> {
        match &*self.latest.borrow() {
            Latest::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }
}

async fn run(mut cmd: Command, tx: &watch::Sender<Latest>) -> Result<(), String> {
    let mut child = cmd.spawn().map_err(|e| format!("cannot start the simulator preview: {e}"))?;
    // Kept open: the tool exits when it closes.
    let _stdin = child.stdin.take();
    let mut stdout = child.stdout.take().ok_or("the simulator preview has no output")?;
    let mut stderr = child.stderr.take().ok_or("the simulator preview has no error output")?;
    let mut serial = 0u64;
    loop {
        let mut header = [0u8; 4];
        if stdout.read_exact(&mut header).await.is_err() {
            let mut msg = String::new();
            let _ = tokio::time::timeout(Duration::from_secs(1), stderr.read_to_string(&mut msg)).await;
            let msg = msg.trim();
            return Err(if msg.is_empty() { "the simulator preview stopped".to_string() } else { msg.to_string() });
        }
        let len = u32::from_be_bytes(header) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(format!("the simulator preview sent a bad frame length ({len})"));
        }
        let mut frame = vec![0u8; len];
        stdout.read_exact(&mut frame).await.map_err(|e| format!("the simulator preview stopped: {e}"))?;
        serial += 1;
        if tx.send(Latest::Frame(Arc::new(frame), serial)).is_err() {
            return Ok(()); // nobody is watching any more
        }
    }
}

/// The compiled tool for this Xcode, compiling it on first use (about 1 s).
pub async fn binary() -> Result<PathBuf, String> {
    let version = crate::simctl::xcrun_output(&["swiftc", "--version"], Duration::from_secs(30)).await?;
    let hash = crate::runner::fnv(&[SOURCE, &version]);
    let dir = crate::runner::cache_root().join("sim-frames").join(format!("{hash:016x}"));
    let bin = dir.join("orbit-simframes");
    if bin.is_file() {
        return Ok(bin);
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let pid = std::process::id();
    let src = dir.join(format!("main-{pid}.swift"));
    let tmp = dir.join(format!("orbit-simframes.tmp-{pid}"));
    std::fs::write(&src, SOURCE).map_err(|e| format!("{}: {e}", src.display()))?;
    let mut cmd = Command::new("xcrun");
    cmd.args(["swiftc", "-O", "-o"])
        .arg(&tmp)
        .arg(&src)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| format!("cannot run swiftc ({e}); install Xcode"))?;
    let out = tokio::time::timeout(COMPILE_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "compiling the simulator preview took too long".to_string())?
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&src);
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().find(|l| l.contains("error")).unwrap_or("unknown error");
        return Err(format!("the simulator preview did not compile with this Xcode: {first}"));
    }
    // Two Orbit processes may compile at once: whichever renames last wins, both work.
    std::fs::rename(&tmp, &bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    Ok(bin)
}

#[cfg(test)]
mod tests {
    #[test]
    fn source_states_its_protocol() {
        // The reader above depends on these: a 4-byte big-endian length per frame, and exiting
        // when stdin closes.
        assert!(super::SOURCE.contains("bigEndian"));
        assert!(super::SOURCE.contains("standardInput"));
    }
}
