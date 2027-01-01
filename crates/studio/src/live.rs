//! The small badge over the live picture: what the picture is worth right now.

/// What is known about the picture.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    /// The device is no longer connected.
    pub gone: bool,
    /// Pictures shown in the last second.
    pub fps: usize,
    /// A picture was shown since the screen was last asked for.
    pub picture: bool,
    /// Seconds since the last answer about the screen.
    pub age: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Slow,
    Waiting,
}

/// The words of the badge. A stream sends a picture only when the screen changes: quiet means a
/// still screen, not a pause. Without a picture, the age of the last answer says it.
pub fn badge(seen: Seen) -> (String, Tone) {
    let rate = |fps: usize| (format!("{fps} fps"), if fps >= 15 { Tone::Good } else { Tone::Slow });
    match seen {
        Seen { gone: true, .. } => ("not connected".into(), Tone::Slow),
        Seen { picture: true, fps, .. } if fps > 0 => rate(fps),
        Seen { picture: true, .. } => ("live".into(), Tone::Good),
        Seen { age: None, .. } => ("connecting".into(), Tone::Waiting),
        Seen { age: Some(s), .. } if s >= 3 => (format!("paused {s}s"), Tone::Slow),
        Seen { fps, .. } => rate(fps),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn badge(gone: bool, fps: usize, picture: bool, age: Option<u64>) -> (String, Tone) {
        super::badge(Seen { gone, fps, picture, age })
    }

    #[test]
    fn a_device_that_left_is_never_live() {
        for fps in [0, 30] {
            for age in [None, Some(0), Some(9)] {
                assert_eq!(badge(true, fps, true, age), ("not connected".into(), Tone::Slow));
            }
        }
    }

    #[test]
    fn a_connected_device_says_how_fresh_its_picture_is() {
        assert_eq!(badge(false, 30, true, Some(1)), ("30 fps".into(), Tone::Good));
        assert_eq!(badge(false, 14, true, Some(1)), ("14 fps".into(), Tone::Slow));
        assert_eq!(badge(false, 0, true, Some(9)), ("live".into(), Tone::Good), "a still screen");
        assert_eq!(badge(false, 0, false, None), ("connecting".into(), Tone::Waiting));
        assert_eq!(badge(false, 0, false, Some(3)), ("paused 3s".into(), Tone::Slow));
    }
}
