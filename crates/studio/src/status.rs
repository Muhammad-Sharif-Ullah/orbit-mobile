//! Which status messages are problems: the app shows those in red and opens the Output panel.

/// Whether a status message reports something that did not work.
///
/// Only the start is looked at, up to the first `:`: the rest may hold a file name, or a step's
/// text.
pub fn is_problem(message: &str) -> bool {
    let head = message.split(':').next().unwrap_or_default();
    const STARTS: [&str; 6] = ["could not ", "cannot ", "flow has errors", "not added", "no device", "run failed"];
    // These name a file or a step the user chose, which may contain any word.
    const QUOTES: [&str; 6] = ["saved ", "opened ", "copied ", "moved ", "renamed ", "added "];
    STARTS.iter().any(|s| head.starts_with(s))
        || (head.ends_with(" failed") && !QUOTES.iter().any(|s| head.starts_with(s)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_stand_out_from_progress() {
        for m in [
            "could not save /p/main.yaml: Not a directory (os error 20)",
            "flow has errors: error: /p/main.yaml: cannot read",
            "step 3 failed: no text field has focus after 10.0s",
            "run failed (exit code 1)",
            "typing on the device failed: timed out",
            "not added: bad step",
            "cannot record yet: the screen has not been read",
            "no device selected",
        ] {
            assert!(is_problem(m), "{m}");
        }
        for m in [
            "saved /p/main.yaml",
            "run passed",
            "added step 3: tap: Login failed",
            "opened /p/could not login.yaml",
            "reading the screen before recording…",
        ] {
            assert!(!is_problem(m), "{m}");
        }
    }
}
