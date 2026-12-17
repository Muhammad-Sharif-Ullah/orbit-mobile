//! Filming the screen: with `simctl` on a simulator. A real device has no recorder Orbit can
//! start, so there the helper joins its own pictures into a video.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orbit_driver::{Film, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

use crate::{IosDriver, LONG};

const START: Duration = Duration::from_secs(20);
const FINISH: Duration = Duration::from_secs(30);
/// One piece of the video on its way from a real device.
const PIECE: usize = 2 * 1024 * 1024;

static NEXT: AtomicU32 = AtomicU32::new(0);

fn temp_file() -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("orbit-ios-video-{}-{n}.mp4", std::process::id()))
}

/// Ends `simctl` the way Ctrl-C does, which completes the file. A line on stdin keeps the
/// video; the end of stdin (the film was dropped, or Orbit is gone) deletes it.
const SCRIPT: &str = r#"xcrun simctl io "$1" recordVideo --codec=h264 --force "$2" & p=$!
read x && keep=1
kill -INT $p; wait $p; r=$?
[ -n "$keep" ] || rm -f "$2"
exit $r"#;

pub(crate) struct SimFilm {
    driver: IosDriver,
    file: PathBuf,
    /// Not killed on drop: closing its stdin ends it, and `simctl` with it.
    child: Child,
    stdin: ChildStdin,
}

pub(crate) async fn simulator(driver: IosDriver) -> Result<SimFilm> {
    let file = temp_file();
    let mut child = Command::new("sh")
        .args(["-c", SCRIPT, "orbit-video", driver.udid()])
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| driver.cmd_err("video", format!("cannot run simctl: {e}; install Xcode")))?;
    let (Some(stdin), Some(stderr)) = (child.stdin.take(), child.stderr.take()) else {
        return Err(driver.cmd_err("video", "simctl gave no connection; try again"));
    };
    let mut lines = BufReader::new(stderr).lines();
    let mut last = String::new();
    let started = async {
        while let Ok(Some(l)) = lines.next_line().await {
            if l.contains("Recording started") {
                return true;
            }
            if !l.trim().is_empty() && !l.starts_with("Note:") {
                last = l;
                // It gives the reason and ends, but the script still waits for us.
                if last.to_ascii_lowercase().contains("error") {
                    return false;
                }
            }
        }
        false
    };
    if !tokio::time::timeout(START, started).await.unwrap_or(false) {
        return Err(
            driver.cmd_err("video", format!("the simulator did not start recording {last}; open it and try again"))
        );
    }
    // Keep reading, or it stops when nobody takes its messages.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    Ok(SimFilm { driver, file, child, stdin })
}

#[async_trait]
impl Film for SimFilm {
    async fn save(mut self: Box<Self>, to: &Path) -> Result<Vec<PathBuf>> {
        let _ = self.stdin.write_all(b"stop\n").await;
        let done = tokio::time::timeout(FINISH, self.child.wait()).await;
        let moved = match done {
            Ok(Ok(s)) if s.success() => move_file(&self.file, to).await,
            _ => Err("the simulator did not finish the video; try again".to_string()),
        };
        let _ = tokio::fs::remove_file(&self.file).await;
        moved.map(|()| vec![to.to_path_buf()]).map_err(|e| self.driver.cmd_err("video", e))
    }
}

async fn move_file(from: &Path, to: &Path) -> std::result::Result<(), String> {
    // The temp folder can be on another disk.
    if tokio::fs::rename(from, to).await.is_ok() {
        return Ok(());
    }
    tokio::fs::copy(from, to).await.map(|_| ()).map_err(|e| format!("cannot write {}: {e}", to.display()))
}

/// What the helper films. Shared by the driver's copies: closing the driver ends the helper,
/// so the video is fetched first and waits here.
#[derive(Debug, Default)]
pub(crate) enum OnDevice {
    #[default]
    Idle,
    Filming,
    Fetched(PathBuf),
}

pub(crate) type FilmSlot = Arc<Mutex<OnDevice>>;

fn take(slot: &FilmSlot) -> OnDevice {
    slot.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default()
}

pub(crate) struct HelperFilm {
    driver: IosDriver,
}

pub(crate) async fn helper(driver: IosDriver) -> Result<HelperFilm> {
    driver.helper("video", "/film/start", LONG).await?;
    if let Ok(mut s) = driver.film.lock() {
        *s = OnDevice::Filming;
    }
    Ok(HelperFilm { driver })
}

#[async_trait]
impl Film for HelperFilm {
    async fn save(self: Box<Self>, to: &Path) -> Result<Vec<PathBuf>> {
        match take(&self.driver.film) {
            OnDevice::Filming => fetch(&self.driver, to).await?,
            OnDevice::Fetched(file) => {
                let moved = move_file(&file, to).await;
                let _ = tokio::fs::remove_file(&file).await;
                moved.map_err(|e| self.driver.cmd_err("video", e))?;
            }
            OnDevice::Idle => return Err(self.driver.cmd_err("video", "the video was lost; film again")),
        }
        Ok(vec![to.to_path_buf()])
    }
}

impl Drop for HelperFilm {
    fn drop(&mut self) {
        match take(&self.driver.film) {
            OnDevice::Filming => {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let driver = self.driver.clone();
                    rt.spawn(async move { driver.helper("video", "/film/drop", LONG).await });
                }
            }
            OnDevice::Fetched(file) => {
                let _ = std::fs::remove_file(file);
            }
            OnDevice::Idle => {}
        }
    }
}

/// End the helper's film and copy it here.
async fn fetch(driver: &IosDriver, to: &Path) -> Result<()> {
    let err = |e: String| driver.cmd_err("video", e);
    let size = driver.helper("video", "/film/stop", LONG).await?;
    let size: usize = size.trim().parse().map_err(|_| err(format!("the helper answered {size:?}; try again")))?;
    let mut file = tokio::fs::File::create(to).await.map_err(|e| err(format!("cannot write {}: {e}", to.display())))?;
    let mut got = 0;
    while got < size {
        let b64 = driver.helper("video", &format!("/film/part?from={got}&count={PIECE}"), LONG).await?;
        let bytes = orbit_core::base64_decode(&b64).map_err(err)?;
        if bytes.is_empty() {
            return Err(err("the video arrived incomplete; film again".into()));
        }
        got += bytes.len();
        file.write_all(&bytes).await.map_err(|e| err(format!("cannot write {}: {e}", to.display())))?;
    }
    file.flush().await.map_err(|e| err(format!("cannot write {}: {e}", to.display())))?;
    driver.helper("video", "/film/drop", LONG).await.map(|_| ())
}

/// Before the helper ends: keep what it filmed.
pub(crate) async fn rescue(driver: &IosDriver) {
    if !matches!(take(&driver.film), OnDevice::Filming) {
        return;
    }
    let file = temp_file();
    if fetch(driver, &file).await.is_ok()
        && let Ok(mut s) = driver.film.lock()
    {
        *s = OnDevice::Fetched(file);
    }
}
