//! Picking lines in a list to copy them: click, shift-click and drag, as in any list.

/// The picked lines, from where the pick began to where it is now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Picked(Option<(usize, usize)>);

impl Picked {
    /// A click on `line`; with shift the pick grows from where it began.
    pub fn click(&mut self, line: usize, shift: bool) {
        let from = self.0.filter(|_| shift).map_or(line, |(from, _)| from);
        self.0 = Some((from, line));
    }

    /// The pointer is over `line` with the button down.
    pub fn drag(&mut self, line: usize) {
        self.click(line, true);
    }

    pub fn all(&mut self, lines: usize) {
        self.0 = lines.checked_sub(1).map(|last| (0, last));
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }

    pub fn contains(&self, line: usize) -> bool {
        self.0.is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&line))
    }

    /// The picked lines as text.
    pub fn text(&self, lines: &[String]) -> String {
        let picked = lines.iter().enumerate().filter(|(i, _)| self.contains(*i)).map(|(_, l)| l.as_str());
        picked.collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_or_several_can_be_copied() {
        let lines: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let mut p = Picked::default();
        assert_eq!(p.text(&lines), "");
        p.click(2, false);
        assert_eq!(p.text(&lines), "c");
        p.click(0, true);
        assert_eq!(p.text(&lines), "a\nb\nc");
        p.drag(3);
        assert_eq!(p.text(&lines), "c\nd");
        p.all(4);
        assert_eq!(p.text(&lines), "a\nb\nc\nd");
        // Lines that are gone (the output was cleared) copy as nothing.
        p.click(9, false);
        assert_eq!(p.text(&lines), "");
    }
}
