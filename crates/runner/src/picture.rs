//! What the screen looked like at each step of a recorded run: one quick picture and the
//! elements on it, in `<job>/steps/`.
//!
//! The test waits only for the device; turning pixels into a file happens beside it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::secrets::Vault;
use orbit_core::{Hierarchy, Size};
use orbit_driver::{Driver, Frame, FrameFormat};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// How long a step waits for its picture.
const PICTURE: Duration = Duration::from_secs(1);
/// Raw pixels wider than this are halved until they are not.
const MAX_WIDTH: u32 = 720;

pub(crate) type Asked = JoinHandle<orbit_driver::Result<Frame>>;

/// One look at the screen; the files may still be on their way to the disk.
pub(crate) struct Shown {
    pub picture: Option<PathBuf>,
    pub elements: Option<PathBuf>,
    pub screen: Option<Size>,
    /// Why there is no picture.
    pub missing: Option<String>,
}

/// The pictures of one job.
pub(crate) struct Pictures {
    driver: Arc<dyn Driver>,
    dir: PathBuf,
    /// Before every file name, so that a retry in the same folder keeps the first pictures.
    prefix: String,
    count: u32,
    /// A picture still being taken. It is never dropped half-way: the next command to the
    /// device would have to clean up after it.
    asked: Option<Asked>,
    writing: JoinSet<Result<(), String>>,
    vault: Vault,
}

impl Pictures {
    /// `asked`: what [`warm_up`] gave.
    pub fn new(driver: Arc<dyn Driver>, asked: Option<Asked>, job_dir: &Path, attempt: u32, vault: Vault) -> Self {
        let prefix = if attempt > 1 { format!("attempt{attempt}-") } else { String::new() };
        Self { driver, dir: job_dir.join("steps"), prefix, count: 0, asked, writing: JoinSet::new(), vault }
    }

    /// Look at the screen now. Never fails: what is missing says why.
    pub async fn take(&mut self, elements: Option<Hierarchy>, cancel: &CancellationToken) -> Shown {
        self.count += 1;
        let name = format!("{}{}", self.prefix, self.count);
        let (picture, missing) = match self.frame(cancel).await {
            Ok(frame) => {
                let ext = if frame.format == FrameFormat::Jpeg { "jpg" } else { "png" };
                let path = self.dir.join(format!("{name}.{ext}"));
                self.write(path.clone(), move || encoded(frame));
                (Some(path), None)
            }
            Err(why) => (None, Some(format!("not taken: {why}"))),
        };
        let screen = elements.as_ref().map(|h| h.screen).filter(|s| s.width > 0);
        let elements = elements.map(|mut h| {
            let path = self.dir.join(format!("{name}.elements.json"));
            let vault = self.vault.clone();
            self.write(path.clone(), move || {
                h.hide_secrets(&vault.get());
                serde_json::to_vec(&h).map_err(|e| e.to_string())
            });
            path
        });
        Shown { picture, elements, screen, missing }
    }

    async fn frame(&mut self, cancel: &CancellationToken) -> Result<Frame, String> {
        let until = Instant::now() + PICTURE;
        // A picture asked for earlier shows an earlier screen: let it end, then ask anew.
        for late in [true, false] {
            if !late {
                self.asked = Some(ask(&self.driver));
            }
            let Some(task) = &mut self.asked else { continue };
            let answer = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err("the run was cancelled".into()),
                r = tokio::time::timeout_at(until, task) => {
                    r.map_err(|_| "the device took longer than 1 s".to_string())?
                }
            };
            self.asked = None;
            if !late {
                return match answer {
                    Ok(r) => r.map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
            }
        }
        Err("the device gave no picture".into())
    }

    fn write(&mut self, path: PathBuf, bytes: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static) {
        self.writing.spawn_blocking(move || {
            let cannot = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
            let bytes = bytes().map_err(|e| cannot(&e))?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| cannot(&e))?;
            }
            std::fs::write(&path, bytes).map_err(|e| cannot(&e))
        });
    }

    /// Wait until every file is written; the first problem, if there was one.
    pub async fn finish(mut self) -> Result<(), String> {
        if let Some(mut task) = self.asked.take()
            && tokio::time::timeout(PICTURE, &mut task).await.is_err()
        {
            task.abort();
        }
        let mut first = Ok(());
        while let Some(done) = self.writing.join_next().await {
            let r = done.unwrap_or_else(|e| Err(e.to_string()));
            if first.is_ok() {
                first = r;
            }
        }
        first
    }
}

/// Some devices need a moment before their first picture: take one that nobody sees, before the
/// test begins. Gives it back when it is still on its way after a second.
pub(crate) async fn warm_up(driver: &Arc<dyn Driver>, cancel: &CancellationToken) -> Option<Asked> {
    let mut task = ask(driver);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Some(task),
        r = tokio::time::timeout(PICTURE, &mut task) => r.is_err().then_some(task),
    }
}

fn ask(driver: &Arc<dyn Driver>) -> Asked {
    let driver = Arc::clone(driver);
    tokio::spawn(async move { driver.picture().await })
}

/// The bytes of a picture file. A JPEG or PNG stays as the device made it.
fn encoded(frame: Frame) -> Result<Vec<u8>, String> {
    let FrameFormat::Bgra { width, height } = frame.format else { return Ok(frame.bytes) };
    let (width, height, rgb) = small_rgb(width, height, &frame.bytes)?;
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width, height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&rgb).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// The pixels as RGB, each the mean of a square of the source.
fn small_rgb(width: u32, height: u32, bgra: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || bgra.len() != w * h * 4 {
        return Err(format!("the picture of {width}×{height} is not whole"));
    }
    let mut n = 1;
    while width / n > MAX_WIDTH {
        n *= 2;
    }
    let n = n as usize;
    let (out_w, out_h) = (w / n, (h / n).max(1));
    let rows = n.min(h);
    let count = (n * rows) as u32;
    let mut rgb = Vec::with_capacity(out_w * out_h * 3);
    for y in 0..out_h {
        for x in 0..out_w {
            let mut sum = [0u32; 3];
            for row in 0..rows {
                let at = ((y * n + row) * w + x * n) * 4;
                for [b, g, r, _] in bgra.get(at..at + n * 4).unwrap_or_default().as_chunks::<4>().0 {
                    sum[0] += u32::from(*r);
                    sum[1] += u32::from(*g);
                    sum[2] += u32::from(*b);
                }
            }
            rgb.extend(sum.map(|s| u8::try_from(s / count).unwrap_or(u8::MAX)));
        }
    }
    Ok((u32::try_from(out_w).unwrap_or(width), u32::try_from(out_h).unwrap_or(height), rgb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_pictures_are_halved_and_colours_stay() {
        // Two rows of 1000 pixels: pure red (BGRA), then black.
        let mut px = [0, 0, 200, 255].repeat(1000);
        px.extend([0, 0, 0, 255].repeat(1000));
        let (w, h, rgb) = small_rgb(1000, 2, &px).unwrap();
        assert_eq!((w, h, rgb.len()), (500, 1, 1500));
        assert_eq!(&rgb[..3], [100, 0, 0]);
    }

    #[test]
    fn a_picture_that_fits_keeps_its_size() {
        let px = [1, 2, 3, 255].repeat(720 * 2);
        let (w, h, rgb) = small_rgb(720, 2, &px).unwrap();
        assert_eq!((w, h, &rgb[..3]), (720, 2, &[3, 2, 1][..]));
        let file = encoded(Frame { bytes: px, format: FrameFormat::Bgra { width: 720, height: 2 } }).unwrap();
        assert!(file.starts_with(b"\x89PNG"));
    }

    #[test]
    fn a_cut_picture_is_an_error() {
        assert!(small_rgb(10, 10, &[0; 12]).is_err());
        assert!(small_rgb(0, 0, &[]).is_err());
    }
}
