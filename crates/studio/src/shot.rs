//! The screenshot button: a full-quality picture of the device, saved in the project.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::Point;
use orbit_driver::Driver;

use crate::fullpage::{Added, Stitch};

/// The project folder the pictures go to.
const FOLDER: &str = "screenshots";

/// A saved picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub file: PathBuf,
    pub png: Vec<u8>,
    /// Something the person should know about the picture.
    pub note: Option<&'static str>,
}

/// What the picture shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    /// What is on the screen now.
    Screen,
    /// From here to the end of the page: Orbit scrolls down.
    Page,
}

/// A page is scrolled at most this often (a feed may have no end).
const MAX_SCROLLS: usize = 40;
/// How long the screen may take to come to rest after a scroll.
const REST: Duration = Duration::from_secs(4);

/// Take a picture and save it under `project`. `limit` is for one picture or scroll.
pub async fn take(
    driver: Arc<dyn Driver>,
    extent: Extent,
    project: &Path,
    device: &str,
    limit: Duration,
) -> Result<Shot, String> {
    let (png, note) = match extent {
        Extent::Screen => (within(limit, driver.screenshot()).await?, None),
        Extent::Page => page(driver.as_ref(), limit).await?,
    };
    let file = save(project, device, &png)?;
    Ok(Shot { file, png, note })
}

async fn within<T>(limit: Duration, work: impl Future<Output = orbit_driver::Result<T>>) -> Result<T, String> {
    match tokio::time::timeout(limit, work).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(format!("no screenshot: {e}")),
        Err(_) => Err(format!("the screenshot took longer than {}s; check the device and try again", limit.as_secs())),
    }
}

/// Scroll down to the end of the page and join the pictures.
async fn page(driver: &dyn Driver, limit: Duration) -> Result<(Vec<u8>, Option<&'static str>), String> {
    let screen = within(limit, driver.hierarchy()).await?.screen;
    let at = |part: f32| Point::new(screen.width / 2, (screen.height as f32 * part) as i32);
    let first = decode(within(limit, driver.screenshot()).await?).await?;
    let mut stitch = Stitch::new(first);
    let mut note = Some("the page goes on: only the first part is in the picture");
    for _ in 0..MAX_SCROLLS {
        // Slow and short, so that it does not glide past what the last picture showed.
        within(limit, driver.swipe(at(0.65), at(0.4), Duration::from_millis(1000))).await?;
        let next = at_rest(driver, limit).await?;
        let (back, added) = blocking(move || {
            let added = stitch.add(next);
            (stitch, added)
        })
        .await?;
        stitch = back;
        match added {
            Added::Rows(_) => {}
            Added::End => {
                note = None;
                break;
            }
            Added::Stop => {
                note = Some("the page changed while scrolling: the picture ends there");
                break;
            }
        }
    }
    let png = blocking(move || {
        let mut out = std::io::Cursor::new(Vec::new());
        stitch.finish().write_to(&mut out, image::ImageFormat::Png).map(|()| out.into_inner())
    })
    .await?
    .map_err(|e| format!("the picture of the page could not be written: {e}; try the visible screen instead"))?;
    Ok((png, note))
}

/// The screen once two pictures in a row are the same, or as it is after [`REST`].
async fn at_rest(driver: &dyn Driver, limit: Duration) -> Result<image::RgbaImage, String> {
    let start = tokio::time::Instant::now();
    let mut last = within(limit, driver.screenshot()).await?;
    while start.elapsed() < REST {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let next = within(limit, driver.screenshot()).await?;
        let same = next == last;
        last = next;
        if same {
            break;
        }
    }
    decode(last).await
}

async fn decode(png: Vec<u8>) -> Result<image::RgbaImage, String> {
    blocking(move || image::load_from_memory_with_format(&png, image::ImageFormat::Png).map(|i| i.to_rgba8()))
        .await?
        .map_err(|e| format!("the device sent a picture that cannot be read: {e}; try again"))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| format!("the screenshot stopped: {e}; try it again"))
}

/// Write `png` as `screenshots/<device>-<number>.png`.
fn save(project: &Path, device: &str, png: &[u8]) -> Result<PathBuf, String> {
    let file = crate::files::next_file(project, FOLDER, device, "png")?;
    std::fs::write(&file, png).map_err(|e| format!("could not save {}: {e}; free some space", file.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_mock::MockDevice;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("orbit-shot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn pictures_are_saved_next_to_each_other() {
        let dir = folder("saved");
        let dev: Arc<dyn Driver> = Arc::new(MockDevice::new("m"));
        let limit = Duration::from_secs(5);
        let a = take(dev.clone(), Extent::Screen, &dir, "Anna’s iPad/2", limit).await.unwrap();
        let b = take(dev, Extent::Screen, &dir, "Anna’s iPad/2", limit).await.unwrap();
        assert_eq!(a.file, dir.join("screenshots/Anna-s-iPad-2-1.png"));
        assert_eq!(b.file, dir.join("screenshots/Anna-s-iPad-2-2.png"));
        assert_eq!(std::fs::read(&a.file).unwrap(), a.png);
        assert!(a.png.starts_with(b"\x89PNG"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The mock's screen does not move: the page ends where it starts.
    #[tokio::test]
    async fn a_page_that_does_not_scroll_is_one_screen() {
        let dir = folder("page");
        let app = orbit_mock::build::login_app();
        let package = app.package.clone();
        let dev = MockDevice::new("m").with_app(app);
        dev.launch_app(&package, &orbit_driver::LaunchOptions::default()).await.unwrap();
        let before = decode(dev.screenshot().await.unwrap()).await.unwrap();
        let shot = take(Arc::new(dev), Extent::Page, &dir, "m", Duration::from_secs(5)).await.unwrap();
        assert_eq!(shot.note, None);
        assert_eq!(decode(shot.png).await.unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_written_says_what_to_do() {
        let dir = folder("blocked");
        let file = dir.join("not-a-folder");
        std::fs::write(&file, "x").unwrap();
        let e =
            take(Arc::new(MockDevice::new("m")), Extent::Screen, &file, "m", Duration::from_secs(5)).await.unwrap_err();
        assert!(e.contains("could not save") && e.contains("open another project"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
