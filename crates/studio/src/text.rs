//! The flow editor's text: lines, a cursor, a selection, and undo. The desktop draws it and
//! turns keys into these calls; everything that decides what an edit does lives here, tested.
//!
//! Positions are (line, column) in characters, so a column maps straight to a cell of a
//! monospace font.

/// A place in the text: 0-based line and character column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Which way a cursor move goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    PageUp(usize),
    PageDown(usize),
}

/// What the last edit was, so that typing a word is one undo step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Deleting,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    lines: Vec<String>,
    cursor: Pos,
    anchor: Option<Pos>,
}

const INDENT: usize = 2;
const UNDO_LIMIT: usize = 500;

/// The editable text.
#[derive(Debug, Clone)]
pub struct TextBuffer {
    lines: Vec<String>,
    cursor: Pos,
    /// The other end of the selection, when there is one.
    anchor: Option<Pos>,
    /// Column the cursor wants on up/down moves through shorter lines.
    goal_col: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: Option<EditKind>,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new("")
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn byte_at(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

fn leading_spaces(s: &str) -> usize {
    s.chars().take_while(|c| *c == ' ').count()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextBuffer {
    pub fn new(text: &str) -> Self {
        Self {
            lines: split(text),
            cursor: Pos::default(),
            anchor: None,
            goal_col: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn cursor(&self) -> Pos {
        self.cursor
    }

    /// The selection, start before end; None when it is empty.
    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        if a == self.cursor {
            return None;
        }
        Some(if a < self.cursor { (a, self.cursor) } else { (self.cursor, a) })
    }

    pub fn selected_text(&self) -> Option<String> {
        let (s, e) = self.selection()?;
        Some(self.slice(s, e))
    }

    /// Replace the whole text from outside (a recorded step, a file reload), keeping the cursor
    /// where it was as far as the new text allows. Undo returns to the old text.
    pub fn replace_all(&mut self, text: &str) {
        if self.text() == text {
            return;
        }
        self.checkpoint(EditKind::Other);
        self.lines = split(text);
        self.cursor = self.clamp(self.cursor);
        self.anchor = None;
    }

    /// Start over with this text: no undo history.
    pub fn reset(&mut self, text: &str) {
        *self = Self::new(text);
    }

    // ------------------------------------------------------------ cursor

    fn line_len(&self, line: usize) -> usize {
        self.lines.get(line).map_or(0, |l| char_len(l))
    }

    fn clamp(&self, p: Pos) -> Pos {
        let line = p.line.min(self.lines.len().saturating_sub(1));
        Pos::new(line, p.col.min(self.line_len(line)))
    }

    /// Put the cursor at `p` (from a click); `extend` keeps the selection's other end.
    pub fn set_cursor(&mut self, p: Pos, extend: bool) {
        let p = self.clamp(p);
        self.begin_selection(extend);
        self.cursor = p;
        self.goal_col = None;
        self.last_edit = None;
    }

    fn begin_selection(&mut self, extend: bool) {
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(Pos::default());
        let last = self.lines.len().saturating_sub(1);
        self.cursor = Pos::new(last, self.line_len(last));
    }

    /// Select the word at `p` (double click).
    pub fn select_word(&mut self, p: Pos) {
        let p = self.clamp(p);
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        let mut s = p.col.min(chars.len());
        let mut e = s;
        while s > 0 && is_word(chars[s - 1]) {
            s -= 1;
        }
        while e < chars.len() && is_word(chars[e]) {
            e += 1;
        }
        self.anchor = Some(Pos::new(p.line, s));
        self.cursor = Pos::new(p.line, e);
    }

    /// Select the whole line at `p` (triple click).
    pub fn select_line(&mut self, line: usize) {
        let line = line.min(self.lines.len().saturating_sub(1));
        self.anchor = Some(Pos::new(line, 0));
        self.cursor =
            if line + 1 < self.lines.len() { Pos::new(line + 1, 0) } else { Pos::new(line, self.line_len(line)) };
    }

    pub fn move_cursor(&mut self, m: Move, extend: bool) {
        // Without shift, Left/Right first collapse a selection to its edge.
        if !extend && let Some((s, e)) = self.selection() {
            match m {
                Move::Left => {
                    self.anchor = None;
                    self.cursor = s;
                    return;
                }
                Move::Right => {
                    self.anchor = None;
                    self.cursor = e;
                    return;
                }
                _ => {}
            }
        }
        self.begin_selection(extend);
        self.last_edit = None;
        let c = self.cursor;
        let vertical = |s: &Self, line: usize| {
            let goal = s.goal_col.unwrap_or(c.col);
            Pos::new(line, goal.min(s.line_len(line)))
        };
        let last = self.lines.len().saturating_sub(1);
        let next = match m {
            Move::Left if c.col > 0 => Pos::new(c.line, c.col - 1),
            Move::Left if c.line > 0 => Pos::new(c.line - 1, self.line_len(c.line - 1)),
            Move::Left => c,
            Move::Right if c.col < self.line_len(c.line) => Pos::new(c.line, c.col + 1),
            Move::Right if c.line < last => Pos::new(c.line + 1, 0),
            Move::Right => c,
            Move::Up if c.line > 0 => vertical(self, c.line - 1),
            Move::Up => Pos::new(0, 0),
            Move::Down if c.line < last => vertical(self, c.line + 1),
            Move::Down => Pos::new(last, self.line_len(last)),
            Move::PageUp(n) => vertical(self, c.line.saturating_sub(n)),
            Move::PageDown(n) => vertical(self, (c.line + n).min(last)),
            Move::WordLeft => self.word_left(c),
            Move::WordRight => self.word_right(c),
            Move::LineStart => {
                // First to the text after the indentation, then to column 0.
                let indent = leading_spaces(&self.lines[c.line]);
                Pos::new(c.line, if c.col == indent { 0 } else { indent })
            }
            Move::LineEnd => Pos::new(c.line, self.line_len(c.line)),
            Move::DocStart => Pos::new(0, 0),
            Move::DocEnd => Pos::new(last, self.line_len(last)),
        };
        match m {
            Move::Up | Move::Down | Move::PageUp(_) | Move::PageDown(_) => {
                self.goal_col = Some(self.goal_col.unwrap_or(c.col));
            }
            _ => self.goal_col = None,
        }
        self.cursor = next;
    }

    fn word_left(&self, p: Pos) -> Pos {
        if p.col == 0 {
            return if p.line > 0 { Pos::new(p.line - 1, self.line_len(p.line - 1)) } else { p };
        }
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        let mut i = p.col;
        while i > 0 && !is_word(chars[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(chars[i - 1]) {
            i -= 1;
        }
        Pos::new(p.line, i)
    }

    fn word_right(&self, p: Pos) -> Pos {
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        if p.col >= chars.len() {
            return if p.line + 1 < self.lines.len() { Pos::new(p.line + 1, 0) } else { p };
        }
        let mut i = p.col;
        while i < chars.len() && !is_word(chars[i]) {
            i += 1;
        }
        while i < chars.len() && is_word(chars[i]) {
            i += 1;
        }
        Pos::new(p.line, i)
    }

    // ------------------------------------------------------------ edits

    fn snapshot(&self) -> Snapshot {
        Snapshot { lines: self.lines.clone(), cursor: self.cursor, anchor: self.anchor }
    }

    /// Remember the state before an edit; consecutive typing (or deleting) is one step.
    fn checkpoint(&mut self, kind: EditKind) {
        let merge = kind != EditKind::Other && self.last_edit == Some(kind);
        if !merge {
            self.undo.push(self.snapshot());
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = Some(kind);
        self.goal_col = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(self.snapshot());
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(self.snapshot());
        self.restore(s);
        true
    }

    fn restore(&mut self, s: Snapshot) {
        self.lines = s.lines;
        self.cursor = self.clamp(s.cursor);
        self.anchor = s.anchor.map(|a| self.clamp(a));
        self.last_edit = None;
        self.goal_col = None;
    }

    fn slice(&self, s: Pos, e: Pos) -> String {
        if s.line == e.line {
            let l = &self.lines[s.line];
            return l[byte_at(l, s.col)..byte_at(l, e.col)].to_string();
        }
        let mut out = String::new();
        let first = &self.lines[s.line];
        out.push_str(&first[byte_at(first, s.col)..]);
        for l in &self.lines[s.line + 1..e.line] {
            out.push('\n');
            out.push_str(l);
        }
        out.push('\n');
        let last = &self.lines[e.line];
        out.push_str(&last[..byte_at(last, e.col)]);
        out
    }

    /// Remove `s..e` and put the cursor at `s`.
    fn remove_range(&mut self, s: Pos, e: Pos) {
        let tail = {
            let l = &self.lines[e.line];
            l[byte_at(l, e.col)..].to_string()
        };
        let head = {
            let l = &self.lines[s.line];
            l[..byte_at(l, s.col)].to_string()
        };
        self.lines.splice(s.line..=e.line, std::iter::once(format!("{head}{tail}")));
        self.cursor = s;
        self.anchor = None;
    }

    fn delete_selection(&mut self) -> bool {
        match self.selection() {
            Some((s, e)) => {
                self.remove_range(s, e);
                true
            }
            None => {
                self.anchor = None;
                false
            }
        }
    }

    /// Insert raw text at the cursor (typing or paste), replacing the selection.
    fn insert_raw(&mut self, text: &str) {
        self.delete_selection();
        let c = self.cursor;
        let line = self.lines[c.line].clone();
        let at = byte_at(&line, c.col);
        let (head, tail) = line.split_at(at);
        let parts: Vec<&str> = text.split('\n').collect();
        if parts.len() == 1 {
            self.lines[c.line] = format!("{head}{text}{tail}");
            self.cursor = Pos::new(c.line, c.col + char_len(text));
            return;
        }
        let mut new_lines = Vec::with_capacity(parts.len());
        new_lines.push(format!("{head}{}", parts[0]));
        new_lines.extend(parts[1..parts.len() - 1].iter().map(|p| p.to_string()));
        let last = parts[parts.len() - 1];
        new_lines.push(format!("{last}{tail}"));
        let end = Pos::new(c.line + parts.len() - 1, char_len(last));
        self.lines.splice(c.line..=c.line, new_lines);
        self.cursor = end;
    }

    /// Type text (one key or an IME commit).
    pub fn type_text(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "  ");
        if text.is_empty() {
            return;
        }
        let kind = if text.contains('\n') || text.contains(' ') { EditKind::Other } else { EditKind::Typing };
        self.checkpoint(if self.selection().is_some() { EditKind::Other } else { kind });
        self.insert_raw(&text);
    }

    /// Paste: one undo step.
    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.checkpoint(EditKind::Other);
        self.insert_raw(&text);
    }

    /// Put `text` in place of what stands between column `from` and the cursor: one undo step.
    pub fn replace_before_cursor(&mut self, from: usize, text: &str) {
        self.checkpoint(EditKind::Other);
        self.anchor = None;
        let col = self.cursor.col;
        if from < col {
            self.anchor = Some(Pos::new(self.cursor.line, from));
        }
        self.insert_raw(text);
    }

    /// Cut the selection (or the whole line when nothing is selected) and return it.
    pub fn cut(&mut self) -> Option<String> {
        if self.selection().is_none() {
            let line = self.cursor.line;
            self.select_line(line);
        }
        let text = self.selected_text()?;
        self.checkpoint(EditKind::Other);
        self.delete_selection();
        Some(text)
    }

    /// Enter: a new line indented like this one, one level deeper after `key:` or `- key:`.
    pub fn newline(&mut self) {
        self.checkpoint(EditKind::Other);
        self.delete_selection();
        let line = &self.lines[self.cursor.line];
        let before = &line[..byte_at(line, self.cursor.col)];
        let mut indent = leading_spaces(line).min(self.cursor.col);
        let trimmed = before.trim_end();
        if trimmed.ends_with(':') {
            indent += INDENT;
            if trimmed.trim_start().starts_with("- ") {
                indent += INDENT; // the keys of a list item line up after "- "
            }
        }
        self.insert_raw(&format!("\n{}", " ".repeat(indent)));
    }

    pub fn backspace(&mut self) {
        self.checkpoint(EditKind::Deleting);
        if self.delete_selection() {
            return;
        }
        let c = self.cursor;
        if c.col == 0 {
            if c.line > 0 {
                let prev = Pos::new(c.line - 1, self.line_len(c.line - 1));
                self.remove_range(prev, c);
            }
            return;
        }
        // In the indentation, go back to the previous indent stop.
        let line = &self.lines[c.line];
        let spaces_only = leading_spaces(line) >= c.col;
        let back = if spaces_only { ((c.col - 1) % INDENT) + 1 } else { 1 };
        self.remove_range(Pos::new(c.line, c.col - back), c);
    }

    pub fn delete_forward(&mut self) {
        self.checkpoint(EditKind::Deleting);
        if self.delete_selection() {
            return;
        }
        let c = self.cursor;
        if c.col < self.line_len(c.line) {
            self.remove_range(c, Pos::new(c.line, c.col + 1));
        } else if c.line + 1 < self.lines.len() {
            self.remove_range(c, Pos::new(c.line + 1, 0));
        }
    }

    /// Delete from the cursor back to the start of the word (alt-backspace).
    pub fn delete_word_left(&mut self) {
        self.checkpoint(EditKind::Other);
        if self.delete_selection() {
            return;
        }
        let s = self.word_left(self.cursor);
        let c = self.cursor;
        self.remove_range(s, c);
    }

    fn selected_lines(&self) -> std::ops::RangeInclusive<usize> {
        match self.selection() {
            // A selection that ends at column 0 does not include that line.
            Some((s, e)) if e.col == 0 && e.line > s.line => s.line..=e.line - 1,
            Some((s, e)) => s.line..=e.line,
            None => self.cursor.line..=self.cursor.line,
        }
    }

    /// Tab: indent the selected lines, or insert spaces up to the next indent stop.
    pub fn indent(&mut self) {
        self.checkpoint(EditKind::Other);
        let lines = self.selected_lines();
        if self.selection().is_some_and(|(s, e)| s.line != e.line) {
            for l in lines {
                if !self.lines[l].trim().is_empty() {
                    self.lines[l].insert_str(0, &" ".repeat(INDENT));
                }
            }
            self.shift_selection(INDENT as isize);
            return;
        }
        let n = INDENT - self.cursor.col % INDENT;
        self.insert_raw(&" ".repeat(n));
    }

    /// Shift-Tab: remove one indent level from the selected lines.
    pub fn outdent(&mut self) {
        self.checkpoint(EditKind::Other);
        let mut removed_cursor_line = 0;
        for l in self.selected_lines() {
            let n = leading_spaces(&self.lines[l]).min(INDENT);
            self.lines[l].drain(..n);
            if l == self.cursor.line {
                removed_cursor_line = n;
            }
        }
        if self.selection().is_some() {
            self.shift_selection(-(INDENT as isize));
        } else {
            self.cursor.col = self.cursor.col.saturating_sub(removed_cursor_line);
        }
    }

    fn shift_selection(&mut self, by: isize) {
        let fix = |s: &Self, p: Pos| {
            let col = if by < 0 { p.col.saturating_sub(by.unsigned_abs()) } else { p.col + by as usize };
            s.clamp(Pos::new(p.line, col))
        };
        if let Some(a) = self.anchor {
            self.anchor = Some(fix(self, a));
        }
        self.cursor = fix(self, self.cursor);
    }

    /// Cmd-/: comment the selected lines out with `# `, or back in when all are comments.
    pub fn toggle_comment(&mut self) {
        self.checkpoint(EditKind::Other);
        let range = self.selected_lines();
        let filled: Vec<usize> = range.clone().filter(|l| !self.lines[*l].trim().is_empty()).collect();
        if filled.is_empty() {
            return;
        }
        let all = filled.iter().all(|l| self.lines[*l].trim_start().starts_with('#'));
        let indent = filled.iter().map(|l| leading_spaces(&self.lines[*l])).min().unwrap_or(0);
        let mut delta_cursor: isize = 0;
        for l in filled {
            let line = &mut self.lines[l];
            if all {
                let at = leading_spaces(line);
                let n = if line[at..].starts_with("# ") { 2 } else { 1 };
                line.drain(at..at + n);
                if l == self.cursor.line {
                    delta_cursor = -(n as isize);
                }
            } else {
                line.insert_str(indent, "# ");
                if l == self.cursor.line {
                    delta_cursor = 2;
                }
            }
        }
        let col = self.cursor.col as isize + delta_cursor;
        self.cursor = self.clamp(Pos::new(self.cursor.line, col.max(0) as usize));
        self.anchor = self.anchor.map(|a| self.clamp(a));
    }

    /// Cmd-Shift-D: copy the current line below itself.
    pub fn duplicate_line(&mut self) {
        self.checkpoint(EditKind::Other);
        let l = self.cursor.line;
        let copy = self.lines[l].clone();
        self.lines.insert(l + 1, copy);
        self.cursor.line += 1;
        self.anchor = None;
    }

    /// Cmd-Shift-K: delete the current lines.
    pub fn delete_lines(&mut self) {
        self.checkpoint(EditKind::Other);
        let range = self.selected_lines();
        let start = *range.start();
        self.lines.drain(range);
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.anchor = None;
        self.cursor = self.clamp(Pos::new(start, self.cursor.col));
    }

    /// Alt-Up / Alt-Down: move the current lines up or down by one.
    pub fn move_lines(&mut self, down: bool) {
        let range = self.selected_lines();
        let (s, e) = (*range.start(), *range.end());
        if (!down && s == 0) || (down && e + 1 >= self.lines.len()) {
            return;
        }
        self.checkpoint(EditKind::Other);
        if down {
            let line = self.lines.remove(e + 1);
            self.lines.insert(s, line);
        } else {
            let line = self.lines.remove(s - 1);
            self.lines.insert(e, line);
        }
        let by = |p: Pos| Pos::new(if down { p.line + 1 } else { p.line - 1 }, p.col);
        self.anchor = self.anchor.map(by);
        self.cursor = by(self.cursor);
    }
}

fn split(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n");
    text.split('\n').map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(text: &str, line: usize, col: usize) -> TextBuffer {
        let mut b = TextBuffer::new(text);
        b.set_cursor(Pos::new(line, col), false);
        b
    }

    #[test]
    fn typing_and_undo_as_one_step() {
        let mut b = buf("steps:\n", 1, 0);
        for ch in ["t", "a", "p"] {
            b.type_text(ch);
        }
        assert_eq!(b.text(), "steps:\ntap");
        assert!(b.undo());
        assert_eq!(b.text(), "steps:\n");
        assert!(b.redo());
        assert_eq!(b.text(), "steps:\ntap");
    }

    #[test]
    fn newline_keeps_and_deepens_indentation() {
        let mut b = buf("steps:", 0, 6);
        b.newline();
        assert_eq!(b.text(), "steps:\n  ");
        b.type_text("- tap:");
        b.newline();
        assert_eq!(b.text(), "steps:\n  - tap:\n      ");
        let mut b = buf("  - launch", 0, 10);
        b.newline();
        assert_eq!(b.text(), "  - launch\n  ");
        assert_eq!(b.cursor(), Pos::new(1, 2));
    }

    #[test]
    fn backspace_removes_an_indent_level_then_joins_lines() {
        let mut b = buf("a\n    b", 1, 4);
        b.backspace();
        assert_eq!(b.text(), "a\n  b");
        b.backspace();
        assert_eq!(b.text(), "a\nb");
        b.backspace();
        assert_eq!(b.text(), "ab");
        assert_eq!(b.cursor(), Pos::new(0, 1));
    }

    #[test]
    fn selection_replace_cut_and_multiline_paste() {
        let mut b = buf("name: x\napp: y", 0, 6);
        b.move_cursor(Move::LineEnd, true);
        assert_eq!(b.selected_text().as_deref(), Some("x"));
        b.type_text("Login");
        assert_eq!(b.text(), "name: Login\napp: y");
        let mut b = buf("one\ntwo\nthree", 1, 1);
        assert_eq!(b.cut().as_deref(), Some("two\n"));
        assert_eq!(b.text(), "one\nthree");
        b.set_cursor(Pos::new(0, 3), false);
        b.paste("\nA\nB");
        assert_eq!(b.text(), "one\nA\nB\nthree");
        assert_eq!(b.cursor(), Pos::new(2, 1));
    }

    #[test]
    fn indent_outdent_and_comment_lines() {
        let mut b = buf("- a\n- b", 0, 0);
        b.move_cursor(Move::DocEnd, true);
        b.indent();
        assert_eq!(b.text(), "  - a\n  - b");
        b.outdent();
        assert_eq!(b.text(), "- a\n- b");
        b.toggle_comment();
        assert_eq!(b.text(), "# - a\n# - b");
        b.toggle_comment();
        assert_eq!(b.text(), "- a\n- b");
    }

    #[test]
    fn moves_keep_the_goal_column_and_words() {
        let mut b = buf("long line here\nab\nlong line again", 0, 10);
        b.move_cursor(Move::Down, false);
        assert_eq!(b.cursor(), Pos::new(1, 2));
        b.move_cursor(Move::Down, false);
        assert_eq!(b.cursor(), Pos::new(2, 10));
        b.move_cursor(Move::WordLeft, false);
        assert_eq!(b.cursor(), Pos::new(2, 5));
        b.move_cursor(Move::WordRight, false);
        assert_eq!(b.cursor(), Pos::new(2, 9));
        let mut b = buf("    tap: x", 0, 9);
        b.move_cursor(Move::LineStart, false);
        assert_eq!(b.cursor(), Pos::new(0, 4));
        b.move_cursor(Move::LineStart, false);
        assert_eq!(b.cursor(), Pos::new(0, 0));
    }

    #[test]
    fn line_operations_and_unicode() {
        let mut b = buf("a\nb\nc", 1, 0);
        b.move_lines(false);
        assert_eq!(b.text(), "b\na\nc");
        b.duplicate_line();
        assert_eq!(b.text(), "b\nb\na\nc");
        b.delete_lines();
        assert_eq!(b.text(), "b\na\nc");
        let mut b = buf("type: héllo", 0, 8);
        b.backspace();
        assert_eq!(b.text(), "type: hllo");
        b.select_word(Pos::new(0, 8));
        assert_eq!(b.selected_text().as_deref(), Some("hllo"));
    }

    #[test]
    fn outside_changes_keep_the_cursor_and_can_be_undone() {
        let mut b = buf("steps:\n  - launch", 1, 5);
        b.replace_all("steps:\n  - launch\n  - tap: OK");
        assert_eq!(b.cursor(), Pos::new(1, 5));
        assert!(b.undo());
        assert_eq!(b.text(), "steps:\n  - launch");
    }

    #[test]
    fn a_suggestion_replaces_the_typed_part_in_one_undo_step() {
        let mut b = TextBuffer::new("steps:\n  - ta # note");
        b.set_cursor(Pos::new(1, 6), false);
        b.replace_before_cursor(4, "tap: ");
        assert_eq!(b.text(), "steps:\n  - tap:  # note");
        assert_eq!(b.cursor(), Pos::new(1, 9));
        assert!(b.undo());
        assert_eq!(b.text(), "steps:\n  - ta # note");
    }
}
