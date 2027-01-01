//! The video button and filmed runs: each recording is its own file in the project.

use std::path::{Path, PathBuf};

use orbit_driver::Film;

use crate::files::next_file;

/// The project folder the videos go to.
const FOLDER: &str = "recordings";

/// End `film` and save it as `recordings/<name>-<number>.mp4`. A long one can have more parts.
pub async fn save(film: Box<dyn Film>, project: &Path, name: &str) -> Result<Vec<PathBuf>, String> {
    let file = next_file(project, FOLDER, name, "mp4")?;
    let saved = film.save(&file).await;
    if saved.is_err() {
        // Only the empty placeholder.
        let _ = std::fs::remove_file(&file);
    }
    saved.map_err(|e| format!("no video: {e}"))
}

/// Bring the videos of a run out of the folder the next run writes to: as a copy when that
/// folder is a recorded run that can still be looked at, else moved.
pub fn keep(files: &[PathBuf], project: &Path, name: &str, copy: bool) -> Result<Vec<PathBuf>, String> {
    let mut kept = Vec::new();
    for from in files.iter().filter(|f| f.extension().is_some_and(|e| e == "mp4")) {
        let to = next_file(project, FOLDER, name, "mp4")?;
        let done = if copy { std::fs::copy(from, &to).map(|_| ()) } else { std::fs::rename(from, &to) };
        if let Err(e) = done {
            // Only the placeholder, or half a copy.
            let _ = std::fs::remove_file(&to);
            return Err(format!("the video stays at {}: {e}", from.display()));
        }
        kept.push(to);
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_driver::Driver;
    use orbit_mock::MockDevice;

    #[tokio::test]
    async fn each_recording_is_its_own_file() {
        let dir = std::env::temp_dir().join(format!("orbit-clip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dev = MockDevice::new("m");
        let a = save(dev.film().await.unwrap(), &dir, "My-iPad").await.unwrap();
        let b = save(dev.film().await.unwrap(), &dir, "My-iPad").await.unwrap();
        assert_eq!(a, [dir.join("recordings/My-iPad-1.mp4")]);
        assert_eq!(b, [dir.join("recordings/My-iPad-2.mp4")]);

        // A run's video moves there too; its pictures stay.
        let (video, picture) = (dir.join("video.mp4"), dir.join("01-home.png"));
        std::fs::write(&video, "v").unwrap();
        std::fs::write(&picture, "p").unwrap();
        let files = [picture.clone(), video.clone()];
        // A saved run that the next one deletes still shows its own video until then.
        let kept = keep(&files, &dir, "login-My-iPad", true).unwrap();
        assert_eq!(kept, [dir.join("recordings/login-My-iPad-1.mp4")]);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "v");
        assert!(video.exists());
        let kept = keep(&files, &dir, "login-My-iPad", false).unwrap();
        assert_eq!(kept, [dir.join("recordings/login-My-iPad-2.mp4")]);
        assert!(picture.exists() && !video.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
