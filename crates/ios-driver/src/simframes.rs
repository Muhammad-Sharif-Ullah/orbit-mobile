//! Fast live preview for simulators, and a finger that follows the person:
//! `agent-ios/SimFrames/main.swift`, compiled once per Xcode into Orbit's cache, streams the
//! simulator's framebuffer as plain pixels (up to 60 a second, only when the picture changes)
//! and takes touches. One stream per simulator; it ends with its driver.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

const SOURCE: &str = include_str!("../../../agent-ios/SimFrames/main.swift");
const COMPILE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_FPS: u32 = 60;
/// No picture is larger than this: more means the stream is out of step.
const MAX_SIDE: u32 = 8192;

/// Plain pixels (BGRA).
#[derive(Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// What the stream has to show.
#[derive(Debug, Clone)]
pub enum Latest {
    Starting,
    Frame(Arc<Picture>, u64),
    Failed(String),
}

/// A running stream; stopping it (or dropping it) ends the tool.
#[derive(Debug)]
pub struct Stream {
    pub latest: watch::Receiver<Latest>,
    /// Touches, a line each.
    touches: mpsc::UnboundedSender<String>,
    touch_ready: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.touch_ready.store(false, Ordering::Relaxed);
        self.task.abort();
    }
}

impl Stream {
    pub fn start(binary: PathBuf, udid: &str, developer_dir: &str, width: u32, touch_ready: Arc<AtomicBool>) -> Self {
        let (touches, lines) = mpsc::unbounded_channel();
        let ready = Arc::clone(&touch_ready);
        let (tx, rx) = watch::channel(Latest::Starting);
        let mut cmd = Command::new(binary);
        cmd.arg(udid)
            .arg(developer_dir)
            .arg(width.to_string())
            .arg(MAX_FPS.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let task = tokio::spawn(async move {
            let failed = match run(cmd, &tx, lines, &ready).await {
                Ok(()) => "the simulator preview stream ended".to_string(),
                Err(e) => e,
            };
            ready.store(false, Ordering::Relaxed);
            let _ = tx.send(Latest::Failed(failed));
        });
        Self { latest: rx, touches, touch_ready, task }
    }

    /// False when the tool has ended.
    pub fn touch(&self, line: String) -> bool {
        self.touches.send(line).is_ok()
    }

    pub fn failed(&self) -> Option<String> {
        match &*self.latest.borrow() {
            Latest::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }
}

async fn run(
    mut cmd: Command,
    tx: &watch::Sender<Latest>,
    mut touches: mpsc::UnboundedReceiver<String>,
    touch_ready: &Arc<AtomicBool>,
) -> Result<(), String> {
    let mut child = cmd.spawn().map_err(|e| format!("cannot start the simulator preview: {e}"))?;
    // Kept open: the tool exits when it closes.
    let mut stdin = child.stdin.take().ok_or("the simulator preview takes no input")?;
    let mut stdout = child.stdout.take().ok_or("the simulator preview has no output")?;
    let stderr = child.stderr.take().ok_or("the simulator preview has no error output")?;
    let ready = Arc::clone(touch_ready);
    let messages = async move {
        let mut last = String::new();
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            match l.trim() {
                "touch ready" => ready.store(true, Ordering::Relaxed),
                // Whole gestures through the helper still work.
                l if l.starts_with("touch failed") => {}
                l => last = l.to_string(),
            }
        }
        last
    };
    let write = async move {
        while let Some(line) = touches.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
        // Until the stream ends: closing stdin would end it.
        std::future::pending::<()>().await;
        drop(stdin);
    };
    let pictures = async {
        let mut serial = 0u64;
        loop {
            let mut header = [0u8; 8];
            if stdout.read_exact(&mut header).await.is_err() {
                return Ok(None);
            }
            let [a, b, c, d, e, f, g, h] = header;
            let (width, height) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, g, h]));
            if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
                return Err(format!("the simulator preview sent a bad picture size ({width}x{height})"));
            }
            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            stdout.read_exact(&mut pixels).await.map_err(|e| format!("the simulator preview stopped: {e}"))?;
            serial += 1;
            if tx.send(Latest::Frame(Arc::new(Picture { width, height, pixels }), serial)).is_err() {
                return Ok(Some(())); // nobody is watching any more
            }
        }
    };
    let mut messages = std::pin::pin!(messages);
    let mut write = std::pin::pin!(write);
    let mut pictures = std::pin::pin!(pictures);
    let mut said = None;
    let ended = loop {
        tokio::select! {
            r = &mut pictures => break r?,
            m = &mut messages, if said.is_none() => said = Some(m),
            () = &mut write => {}
        }
    };
    if ended.is_some() {
        return Ok(());
    }
    let msg = match said {
        Some(m) => m,
        None => tokio::time::timeout(Duration::from_secs(1), messages).await.unwrap_or_default(),
    };
    Err(if msg.is_empty() { "the simulator preview stopped".to_string() } else { msg })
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
        // The reader above depends on these: the size before each picture, the words on stderr,
        // and exiting when stdin closes.
        assert!(super::SOURCE.contains("littleEndian"));
        assert!(super::SOURCE.contains("touch ready") && super::SOURCE.contains("touch failed"));
        assert!(super::SOURCE.contains("standardInput"));
    }
}
