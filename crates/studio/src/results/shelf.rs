//! The list of saved runs: what is ticked, and what is about to be deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use orbit_runlog::{Saved, State};

/// Deleted runs leave the list at once and their files after this, unless someone clicks Undo.
pub const UNDO_FOR: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, Clone, Default)]
pub struct Shelf {
    all: Vec<Saved>,
    ticked: HashSet<PathBuf>,
    leaving: Vec<PathBuf>,
}

impl Shelf {
    /// What is in the folder now.
    pub fn fill(&mut self, all: Vec<Saved>) {
        self.all = all;
        let there: HashSet<&PathBuf> = self.all.iter().map(|s| &s.dir).collect();
        self.ticked.retain(|d| there.contains(d));
    }

    /// Newest first, without those about to be deleted.
    pub fn runs(&self) -> impl Iterator<Item = &Saved> {
        self.all.iter().filter(|s| !self.leaving.contains(&s.dir))
    }

    pub fn get(&self, dir: &Path) -> Option<&Saved> {
        self.runs().find(|s| s.dir == dir)
    }

    pub fn bytes(&self) -> u64 {
        self.runs().map(|s| s.bytes).sum()
    }

    /// A run still being written can be neither deleted nor exported.
    pub fn busy(saved: &Saved) -> bool {
        saved.run.state == State::Running && !saved.interrupted
    }

    pub fn is_ticked(&self, dir: &Path) -> bool {
        self.ticked.contains(dir)
    }

    pub fn tick(&mut self, dir: &Path) {
        if self.ticked.remove(dir) {
            return;
        }
        if self.get(dir).is_some_and(|s| !Self::busy(s)) {
            self.ticked.insert(dir.to_path_buf());
        }
    }

    /// In the order of the list.
    pub fn ticked(&self) -> Vec<PathBuf> {
        self.runs().filter(|s| self.ticked.contains(&s.dir)).map(|s| s.dir.clone()).collect()
    }

    /// Take these off the list. Gives the ones that were on their way already: their time is up.
    pub fn leave(&mut self, dirs: &[PathBuf]) -> Vec<PathBuf> {
        let going: Vec<PathBuf> =
            self.runs().filter(|s| dirs.contains(&s.dir) && !Self::busy(s)).map(|s| s.dir.clone()).collect();
        if going.is_empty() {
            return Vec::new();
        }
        self.ticked.retain(|d| !going.contains(d));
        std::mem::replace(&mut self.leaving, going)
    }

    pub fn leaving(&self) -> usize {
        self.leaving.len()
    }

    /// Back into the list.
    pub fn undo(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.leaving)
    }

    /// The time for Undo is over: these are to be deleted now.
    pub fn gone(&mut self) -> Vec<PathBuf> {
        let gone = std::mem::take(&mut self.leaving);
        self.all.retain(|s| !gone.contains(&s.dir));
        gone
    }
}

/// Which run the page shows. The list and the runs are read on the side, and a question may be
/// asked again before the first answer is there: what was decided until then still holds.
#[derive(Debug, Clone, Default)]
pub struct Pick {
    /// To be shown when the list was read.
    asked: Option<PathBuf>,
    /// Shown, or being read to be shown.
    chosen: Option<PathBuf>,
    /// The run at the top of the list when it was last looked at.
    newest: Option<PathBuf>,
    /// Nobody was reading a run when the list was asked for.
    away: bool,
    loaded: bool,
}

impl Pick {
    /// Show this run when the list was read.
    pub fn ask(&mut self, dir: Option<PathBuf>) {
        self.asked = dir;
    }

    /// The list is read again; `away`: another page is open.
    pub fn look(&mut self, away: bool) {
        self.away |= away;
    }

    /// This run is opened now.
    pub fn choose(&mut self, dir: &Path) {
        self.chosen = Some(dir.to_path_buf());
    }

    /// The top of the list was seen.
    pub fn see(&mut self, shelf: &Shelf) {
        self.newest = shelf.runs().next().map(|s| s.dir.clone());
    }

    /// The list was read: the run to show. A new run is followed, but nobody's reading place is
    /// taken away from under them.
    pub fn answer(&mut self, shelf: &Shelf) -> Option<PathBuf> {
        let before = self.newest.take();
        self.see(shelf);
        let follow = self.newest != before && (self.away || !self.loaded);
        self.away = false;
        self.loaded = true;
        let shown = self.chosen.clone().filter(|d| !follow && shelf.get(d).is_some());
        self.asked.take().or(shown).or_else(|| self.newest.clone())
    }
}
