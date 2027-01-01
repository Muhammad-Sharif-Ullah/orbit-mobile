//! The Analytics page: one saved run, with its devices, what stands out, its timeline and its
//! pictures. The numbers come from `orbit_studio::results`; this only shows them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, MouseMoveEvent, RenderImage, SharedString, Window, div,
    prelude::*, px, relative,
};
use orbit_core::Hierarchy;
use orbit_studio::results::job::Cell;
use orbit_studio::results::{Job, Open, Pick, Shelf, Tab, shelf, targets, zip};
use orbit_studio::tree;

use super::devices_page::note_box;
use super::menu::Menu;
use super::waking::running_dot;
use super::{Page, Studio};
use crate::controls::{segment, segmented};
use crate::icons::Icon;
use crate::theme::{
    ACCENT, CARD, FAIL, FAINT, HOVER, Kind, LINE, MUTED, PASS, SELECTED, TEXT, WARN, alpha, button, button_icon, c,
    card, empty_state, icon_button, tip_text,
};

/// The card with the picture, and the gap before it.
pub(super) const CARD_W: f32 = 255.;
const GAP: f32 = 16.;
/// How often the files of a run that goes on are read again.
const FOLLOW: Duration = Duration::from_secs(2);
/// Between two moments of a run that plays.
const PLAY_TICK: Duration = Duration::from_millis(40);
/// The width of a small picture in memory: twice the size on screen, for sharp displays.
const THUMB_W: u32 = 150;
/// Small pictures and whole ones kept in memory.
const THUMBS: usize = 240;
const WHOLE: usize = 8;

/// `None`: the file cannot be shown.
type Picture = Option<Arc<RenderImage>>;

#[derive(Default)]
pub(super) struct Results {
    pub shelf: Shelf,
    /// The list was read at least once.
    pub loaded: bool,
    pub open: Option<Open>,
    /// Why the chosen run cannot be shown.
    problem: Option<(PathBuf, String)>,
    pick: Pick,
    /// Answers that come after a newer question are dropped.
    listing: u64,
    opening: u64,
    undoing: u64,
    pub exporting: bool,
    /// The list of runs is open on the page, in a window too narrow for the sidebar.
    listed_here: bool,
    pub scroll: gpui::ScrollHandle,
    pub list_scroll: gpui::ScrollHandle,
    thumbs: HashMap<PathBuf, Picture>,
    whole: VecDeque<(PathBuf, Picture)>,
    loading: HashSet<(PathBuf, bool)>,
    /// The mouse went down here on the timeline, and whether it moved since.
    pub dragging: Option<(f32, bool)>,
    /// Counts the starts and stops of playing; an older start ends by itself.
    plays: u64,
    /// How many times as fast as it was the run plays; 0 is as it was.
    pub speed: u32,
    /// The elements of the shown picture instead of the tab.
    pub inspect: bool,
    pub elements: Option<(PathBuf, Result<Hierarchy, String>)>,
    reading: Option<PathBuf>,
    /// The app's log that is being read, and for which showing of the run.
    reading_log: Option<(PathBuf, u64)>,
    pub tree: tree::TreeState,
    pub rows: Vec<tree::Row>,
    pub picked: Option<usize>,
    pub hover: Option<usize>,
}

impl Results {
    /// The elements belong to the picture that is shown now.
    pub fn hierarchy(&self) -> Option<&Hierarchy> {
        let (path, h) = self.elements.as_ref()?;
        let shown = self.open.as_ref()?.picture()?.elements.as_ref()?;
        h.as_ref().ok().filter(|_| path == shown)
    }

    fn forget_pictures(&mut self, cx: &mut Context<Studio>) {
        let whole = self.whole.drain(..).filter_map(|(_, p)| p);
        for p in self.thumbs.drain().filter_map(|(_, p)| p).chain(whole) {
            cx.drop_image(p, None);
        }
        self.loading.clear();
    }
}

// ---------------------------------------------------------------- the list and the open run

impl Studio {
    /// Read the list of runs again, and show the newest one when there is a new one.
    pub fn look_at_runs(&mut self, cx: &mut Context<Self>) {
        self.results.listing += 1;
        let round = self.results.listing;
        let folder = orbit_studio::runs::folder(&self.root);
        self.results.pick.look(self.page != Page::Results);
        let task = self.rt.spawn_blocking(move || orbit_runlog::list(&folder));
        cx.spawn(async move |this, cx| {
            let Ok(all) = task.await else { return };
            let _ = this.update(cx, |s, cx| {
                if s.results.listing != round {
                    return;
                }
                let r = &mut s.results;
                r.shelf.fill(all);
                r.loaded = true;
                match r.pick.answer(&r.shelf) {
                    Some(dir) => s.show_run(dir, cx),
                    None => r.open = None,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Show this run on the Analytics page.
    pub fn open_results(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.results.pick.ask(Some(dir));
        self.go(Page::Results, cx);
    }

    pub(super) fn show_run(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.results.opening += 1;
        self.results.pick.choose(&dir);
        let round = self.results.opening;
        let same = self.results.open.as_ref().is_some_and(|o| o.dir == dir);
        let path = dir.clone();
        let task = self.rt.spawn_blocking(move || {
            // The same run again keeps what was chosen in it.
            if same {
                orbit_runlog::open(&path).map(|log| (None, Some(log))).map_err(|e| e.to_string())
            } else {
                Open::read(&path).map(|open| (Some(open), None))
            }
        });
        cx.spawn(async move |this, cx| {
            let Ok(read) = task.await else { return };
            let _ = this.update(cx, |s, cx| {
                let r = &mut s.results;
                if r.opening != round {
                    return;
                }
                r.problem = None;
                match read {
                    Ok((Some(open), _)) => {
                        // The tab stays while going through the runs.
                        let tab = r.open.as_ref().map(Open::tab);
                        r.open = Some(open);
                        if let (Some(o), Some(tab)) = (&mut r.open, tab) {
                            o.show(tab);
                        }
                        r.elements = None;
                        r.picked = None;
                        r.scroll.set_offset(gpui::point(px(0.), px(0.)));
                        r.forget_pictures(cx);
                    }
                    Ok((None, log)) => {
                        if let (Some(o), Some(log)) = (&mut r.open, log) {
                            let went_on = o.goes_on();
                            o.renew(log);
                            // The list tells its result too.
                            if went_on && !o.goes_on() {
                                s.look_at_runs(cx);
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        r.open = None;
                        r.problem = Some((dir, e));
                    }
                }
                s.follow_run(round, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// While the open run goes on, its files are read again every few seconds.
    fn follow_run(&mut self, round: u64, cx: &mut Context<Self>) {
        let Some(dir) = self.results.open.as_ref().filter(|o| o.goes_on()).map(|o| o.dir.clone()) else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOLLOW).await;
            let _ = this.update(cx, |s, cx| {
                if s.results.opening == round && s.page == Page::Results {
                    s.show_run(dir, cx);
                }
            });
        })
        .detach();
    }

    /// Let the open run play from the shown moment, or hold it.
    pub(super) fn play_run(&mut self, on: bool, cx: &mut Context<Self>) {
        self.on_open(cx, |o| o.play(on));
        self.results.plays += 1;
        let round = self.results.plays;
        if !on {
            return;
        }
        // The elements are those of one picture.
        self.results.inspect = false;
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(PLAY_TICK).await;
                let gone = last.elapsed();
                let more = this.update(cx, |s, cx| {
                    let here = s.results.plays == round && s.page == Page::Results;
                    if !here || !s.results.open.as_ref().is_some_and(Open::playing) {
                        if s.results.plays == round {
                            s.on_open(cx, |o| o.play(false));
                        }
                        return false;
                    }
                    let ms = gone.as_millis() as u64 * u64::from(s.results.speed.max(1));
                    s.on_open(cx, |o| o.advance(ms));
                    true
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
                last += Duration::from_millis(gone.as_millis() as u64);
            }
        })
        .detach();
    }

    /// The button that plays the run, and the one for how fast.
    pub(super) fn play_button(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let on = self.results.open.as_ref().is_some_and(Open::playing);
        let (glyph, label) = if on { (Icon::Pause, "Pause") } else { (Icon::Play, "Play the run") };
        let go = cx.listener(move |s, _: &ClickEvent, _, cx| s.play_run(!on, cx));
        self.spot(id.into(), icon_button(id, label, glyph, true, go))
    }

    pub(super) fn speed_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let speed = self.results.speed.max(1);
        let el = button(
            "run-speed",
            format!("{speed}×"),
            Kind::Ghost,
            true,
            cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.results.speed = if speed >= 8 { 1 } else { speed * 2 };
                cx.notify();
            }),
        );
        self.spot("run-speed".into(), el.px(px(4.)).tooltip(tip_text("How fast the run plays".into())))
    }

    /// Read the app's log in the background when the Logs tab lacks it. True while it is read.
    pub(super) fn read_app_log(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(file) = self.results.open.as_ref().and_then(Open::log_to_read) else { return false };
        let asked = (file, self.results.opening);
        if self.results.reading_log.as_ref() == Some(&asked) {
            return true;
        }
        self.results.reading_log = Some(asked.clone());
        let path = asked.0.clone();
        let task = self.rt.spawn_blocking(move || orbit_studio::results::app::read(&path));
        cx.spawn(async move |this, cx| {
            let Ok(lines) = task.await else { return };
            let _ = this.update(cx, |s, cx| {
                // Another device, or the run was read again since: that asks for its own.
                if s.results.reading_log.as_ref() == Some(&asked) {
                    s.results.reading_log = None;
                    s.on_open(cx, |o| o.take_log(asked.0, lines));
                }
            });
        })
        .detach();
        true
    }

    /// Change what is shown of the open run.
    pub fn on_open(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Open)) {
        if let Some(o) = &mut self.results.open {
            change(o);
        }
        cx.notify();
    }

    pub(super) fn keep_run(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.results.open.as_ref().map(|o| o.dir.clone()) else { return };
        match orbit_runlog::set_keep(&dir, true) {
            Ok(()) => self.status = "This run is kept until you delete it".into(),
            Err(e) => self.status = format!("the run could not be kept: {e}"),
        }
        self.look_at_runs(cx);
    }

    /// Another project: nothing of the old one stays.
    pub(super) fn leave_results(&mut self) {
        self.empty_the_bin();
        let r = std::mem::take(&mut self.results);
        // Answers that are still on their way belong to the old project. Its pictures are freed
        // once the new list is there.
        self.results = Results {
            listing: r.listing + 1,
            opening: r.opening + 1,
            undoing: r.undoing + 1,
            thumbs: r.thumbs,
            whole: r.whole,
            ..Default::default()
        };
    }
}

/// What the self-test looks at.
impl Studio {
    pub fn shelf(&self) -> &Shelf {
        &self.results.shelf
    }

    pub fn open_run(&self) -> Option<&Open> {
        self.results.open.as_ref()
    }

    pub fn exporting(&self) -> bool {
        self.results.exporting
    }

    pub fn run_elements_shown(&self) -> usize {
        self.results.hierarchy().map_or(0, |_| self.results.rows.len())
    }

    pub fn run_element(&self) -> Option<usize> {
        self.results.picked
    }

    pub fn forget_results(&mut self) {
        self.leave_results();
    }

    #[cfg(feature = "pictures")]
    pub fn show_run_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.on_open(cx, |o| o.show(tab));
    }
}

// ---------------------------------------------------------------- export and delete

impl Studio {
    /// Runs leave the list now and the disk after the time for Undo.
    pub fn delete_runs(&mut self, dirs: &[PathBuf], cx: &mut Context<Self>) {
        let due = self.results.shelf.leave(dirs);
        self.trash_runs(due);
        if self.results.shelf.leaving() == 0 {
            return;
        }
        self.after_leaving(cx);
        self.results.undoing += 1;
        let round = self.results.undoing;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(shelf::UNDO_FOR).await;
            let _ = this.update(cx, |s, cx| {
                if s.results.undoing == round {
                    s.empty_the_bin();
                    s.look_at_runs(cx);
                }
            });
        })
        .detach();
    }

    /// The open run was deleted: show the next one.
    fn after_leaving(&mut self, cx: &mut Context<Self>) {
        let r = &mut self.results;
        let newest = r.shelf.runs().next().map(|s| s.dir.clone());
        r.pick.see(&r.shelf);
        if r.open.as_ref().is_some_and(|o| r.shelf.get(&o.dir).is_none()) {
            r.open = None;
            if let Some(dir) = newest {
                self.show_run(dir, cx);
            }
        }
        cx.notify();
    }

    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        self.results.undoing += 1;
        let back = self.results.shelf.undo();
        let r = &mut self.results;
        r.pick.see(&r.shelf);
        if let Some(dir) = back.into_iter().next() {
            self.show_run(dir, cx);
        }
        cx.notify();
    }

    /// The time for Undo is over.
    pub(super) fn empty_the_bin(&mut self) {
        let gone = self.results.shelf.gone();
        self.trash_runs(gone);
    }

    fn trash_runs(&mut self, dirs: Vec<PathBuf>) {
        for dir in dirs.iter().filter(|d| d.exists()) {
            // The self-test keeps out of the person's Trash.
            let moved = if self.options.selftest {
                orbit_studio::files::move_into(dir, &std::env::temp_dir().join("orbit-selftest-trash"))
            } else {
                orbit_studio::files::move_to_trash(dir)
            };
            if let Err(e) = moved {
                self.status = e;
            }
        }
    }

    /// Ask where, then write one zip file.
    pub(super) fn ask_export(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        let name = match &dirs[..] {
            [] => return,
            [one] => one.file_name().map_or("run".into(), |n| n.to_string_lossy().into_owned()),
            many => format!("{} runs", many.len()),
        };
        let downloads = std::env::home_dir().map(|h| h.join("Downloads")).filter(|d| d.is_dir());
        let rx = cx.prompt_for_new_path(downloads.as_deref().unwrap_or(&self.root), Some(&format!("{name}.zip")));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let _ = this.update(cx, |s, cx| s.export_runs(dirs, path, true, cx));
            }
        })
        .detach();
    }

    /// `show`: in the Finder, to send it to someone.
    pub fn export_runs(&mut self, dirs: Vec<PathBuf>, to: PathBuf, show: bool, cx: &mut Context<Self>) {
        self.results.exporting = true;
        self.status = "Exporting…".into();
        let file = to.clone();
        let task = self.rt.spawn_blocking(move || zip::write(&dirs, &file));
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |s, cx| {
                s.results.exporting = false;
                match done {
                    Ok(Ok(bytes)) => {
                        s.status = format!("exported {}: {}", orbit_runner::perf::bytes(bytes), to.display());
                        if show {
                            cx.reveal_path(&to);
                        }
                        s.saved.push(to);
                    }
                    Ok(Err(e)) => s.status = e,
                    Err(e) => s.status = format!("the export stopped: {e}; try again"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask for an exported file, and show the runs in it.
    fn ask_import(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |s, cx| s.import_runs(path, cx));
            }
        })
        .detach();
    }

    /// Put the runs of an exported file into this project, and show the first.
    pub fn import_runs(&mut self, from: PathBuf, cx: &mut Context<Self>) {
        self.results.exporting = true;
        self.status = "Opening…".into();
        let runs = orbit_studio::runs::folder(&self.root);
        let task = self.rt.spawn_blocking(move || zip::read(&from, &runs));
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |s, cx| {
                s.results.exporting = false;
                match done {
                    Ok(Ok(dirs)) => {
                        s.status = match dirs.len() {
                            1 => "the exported run is in the list now".into(),
                            n => format!("{n} exported runs are in the list now"),
                        };
                        s.results.pick.ask(dirs.into_iter().next());
                        s.look_at_runs(cx);
                    }
                    Ok(Err(e)) => s.status = e,
                    Err(e) => s.status = format!("opening the file stopped: {e}; try again"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn import_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ask = cx.listener(|s, _: &ClickEvent, _, cx| s.ask_import(cx));
        let el = button("runs-import", "Open export…", Kind::Secondary, !self.results.exporting, ask)
            .tooltip(tip_text("Show the runs of a .zip that was exported here or on another computer".into()));
        self.spot("runs-import".into(), el)
    }
}

// ---------------------------------------------------------------- pictures and elements

impl Studio {
    /// The picture in `path`, once it is read. `None`: not yet; `Some(None)`: it cannot be shown.
    pub(super) fn run_picture(&mut self, path: &Path, small: bool, cx: &mut Context<Self>) -> Option<Picture> {
        let r = &mut self.results;
        let have = if small {
            r.thumbs.get(path).cloned()
        } else {
            r.whole.iter().find(|(p, _)| p == path).map(|(_, p)| p.clone())
        };
        if have.is_some() {
            return have;
        }
        let key = (path.to_path_buf(), small);
        if r.loading.insert(key.clone()) {
            let (svg, file, round) = (cx.svg_renderer(), key.0.clone(), r.opening);
            let task = self.rt.spawn_blocking(move || read_picture(&file, small, svg));
            cx.spawn(async move |this, cx| {
                let picture = task.await.ok().flatten();
                let _ = this.update(cx, |s, cx| {
                    let r = &mut s.results;
                    // Another run is shown by now.
                    if !r.loading.remove(&key) || (r.opening != round && r.open.is_none()) {
                        return;
                    }
                    let mut old = Vec::new();
                    if small {
                        if r.thumbs.len() >= THUMBS {
                            old.extend(r.thumbs.drain().filter_map(|(_, p)| p));
                        }
                        r.thumbs.insert(key.0, picture);
                    } else {
                        let most = WHOLE.max(r.open.as_ref().map_or(0, |o| o.jobs.len() + 2));
                        r.whole.push_back((key.0, picture));
                        while r.whole.len() > most {
                            old.extend(r.whole.pop_front().and_then(|(_, p)| p));
                        }
                    }
                    for p in old {
                        cx.drop_image(p, None);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        None
    }

    /// While the elements are shown: read those of the shown picture.
    fn follow_elements(&mut self, cx: &mut Context<Self>) {
        let r = &mut self.results;
        let Some(path) = r.open.as_ref().and_then(|o| o.picture()?.elements.clone()).filter(|_| r.inspect) else {
            return;
        };
        if r.elements.as_ref().is_some_and(|(p, _)| *p == path) || r.reading.as_ref() == Some(&path) {
            return;
        }
        r.reading = Some(path.clone());
        let file = path.clone();
        let task = self.rt.spawn_blocking(move || orbit_runlog::elements(&file).map_err(|e| e.to_string()));
        cx.spawn(async move |this, cx| {
            let read = task.await.unwrap_or_else(|e| Err(format!("the reading stopped: {e}")));
            let _ = this.update(cx, |s, cx| {
                let r = &mut s.results;
                if r.reading.as_ref() != Some(&path) {
                    return;
                }
                r.reading = None;
                r.rows = read.as_ref().map(|h| r.tree.rows(h)).unwrap_or_default();
                r.elements = Some((path, read));
                r.picked = None;
                r.hover = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// The mouse goes over the timeline with its button down. Says whether it was for that.
    pub(super) fn scrub(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let Some((from, moved)) = self.results.dragging else { return false };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.results.dragging = None;
            return false;
        }
        let x = f32::from(ev.position.x);
        // A click on a step or a picture is not a drag.
        if moved || (x - from).abs() > 3. {
            self.results.dragging = Some((from, true));
            self.scrub_to(x, cx);
        }
        true
    }

    pub(super) fn scrub_to(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(area) = self.control("lanes") else { return };
        let part = ((x - f32::from(area.left())) / f32::from(area.size.width).max(1.)).clamp(0., 1.);
        self.on_open(cx, |o| {
            let end = o.job().map_or(0, Job::end_ms);
            o.go_to((f64::from(part) * end as f64).round() as u64);
        });
    }
}

fn read_picture(file: &Path, small: bool, svg: gpui::SvgRenderer) -> Picture {
    let bytes = std::fs::read(file).ok()?;
    let png = file.extension().is_some_and(|e| e == "png");
    let format = if png { orbit_driver::FrameFormat::Png } else { orbit_driver::FrameFormat::Jpeg };
    let picture = super::picture_of(orbit_driver::Frame { bytes, format }, svg)?;
    if !small {
        return Some(picture);
    }
    let size = picture.size(0);
    let (w, h) = (u32::try_from(size.width.0).ok()?, u32::try_from(size.height.0).ok()?);
    if w <= THUMB_W {
        return Some(picture);
    }
    let pixels = image::RgbaImage::from_raw(w, h, picture.as_bytes(0)?.to_vec())?;
    let less = image::imageops::thumbnail(&pixels, THUMB_W, (h * THUMB_W / w).max(1));
    Some(Arc::new(RenderImage::new([image::Frame::new(less)])))
}

// ---------------------------------------------------------------- the page

/// "12.3 s"
pub(super) fn time(ms: u64) -> String {
    orbit_studio::timing::text(std::time::Duration::from_millis(ms))
}

/// A number in a table; without one, the reason on hover.
pub(super) fn cell(id: (&'static str, usize), value: Cell) -> AnyElement {
    match value {
        Ok(v) => div().truncate().child(v).into_any_element(),
        Err(why) => div()
            .id(id)
            .truncate()
            .text_color(c(MUTED))
            .child("No reading")
            .tooltip(tip_text(why.into()))
            .into_any_element(),
    }
}

impl Studio {
    pub(super) fn results_page(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.forget_spots();
        self.follow_elements(cx);
        let room = self.page_room(window);
        let pad = if room < 560. { 12. } else { 16. };
        let inner = room - 2. * pad;
        let folded = !self.sizes.left_open;
        let mut page = div().flex().flex_col().gap(px(14.)).p(px(pad));
        if folded && self.results.loaded {
            page = page.child(self.runs_here(cx));
        }
        if let Some((dir, why)) = self.results.problem.clone() {
            page = page.child(note_box(format!("This run cannot be shown: {why}"), FAIL)).child(
                div().flex().gap_2().child(button("run-again", "Try again", Kind::Secondary, true, {
                    let dir = dir.clone();
                    cx.listener(move |s, _: &ClickEvent, _, cx| s.show_run(dir.clone(), cx))
                })),
            );
        } else if self.results.open.is_some() {
            page = page
                .children(self.run_title(inner, cx))
                .children(self.run_devices(inner, cx))
                .children(self.run_points(cx));
            let wide = inner >= 820.;
            let main_w = if wide { inner - CARD_W - GAP } else { inner };
            let body = self.run_body(main_w, cx);
            let screen = self.run_screen(if wide { CARD_W } else { inner }, cx);
            page = page.child(
                div()
                    .flex()
                    .gap(px(GAP))
                    .when(!wide, |d| d.flex_col())
                    .child(div().flex_1().min_w_0().when(wide, |d| d.w(px(main_w))).child(body))
                    .child(screen),
            );
        } else if !self.results.loaded || self.results.shelf.runs().next().is_some() {
            page = page.child(div().p_4().text_sm().text_color(c(MUTED)).child("Reading the runs…"));
        } else {
            page = page.child(empty_state(
                Icon::Pulse,
                "No saved runs",
                "Run a test. Its steps, pictures and readings are shown here.",
            ));
            if !folded {
                page = page.child(div().flex().justify_center().child(self.import_button(cx)));
            }
        }
        div()
            .id("results-page")
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&self.results.scroll)
            .child(page)
    }

    /// The list on the page itself, when the sidebar is folded.
    fn runs_here(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.results.listed_here;
        let n = self.results.shelf.runs().count();
        let glyph = if open { Icon::ChevronDown } else { Icon::ChevronRight };
        let toggle = button_icon(
            "runs-here",
            Some(glyph),
            format!("Saved runs · {n}"),
            Kind::Secondary,
            true,
            cx.listener(|s, _: &ClickEvent, _, cx| {
                s.results.listed_here = !s.results.listed_here;
                cx.notify();
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().child(self.spot("runs-here".into(), toggle)))
            .when(open, |d| d.child(card().flex().flex_col().max_h(px(360.)).p_2().child(self.runs_list(true, cx))))
    }

    fn run_title(&self, inner: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let o = self.results.open.as_ref()?;
        let busy = o.goes_on();
        let menu = |id: &'static str, label: String, menu: Menu| {
            let el = button_icon(
                id,
                Some(Icon::ChevronDown),
                label,
                Kind::Secondary,
                true,
                cx.listener(move |s, ev: &ClickEvent, _, cx| s.open_menu(menu.clone(), ev.position(), cx)),
            );
            self.spot(id.into(), el.h(px(26.)))
        };
        let mut names = div().flex().flex_wrap().items_center().gap_2();
        if busy {
            names = names.child(running_dot("run-beat-title"));
        }
        names = names.child(div().text_xl().font_weight(FontWeight::BOLD).child(o.title()));
        if o.tests.len() > 1 {
            let name = o.tests.get(o.test()).map(|t| t.name()).unwrap_or_default();
            names = names.child(menu("run-tests", name, Menu::RunTests));
        }
        let (shown, all) = o.attempts();
        if all > 1 {
            names = names.child(menu("run-attempts", format!("Attempt {shown} of {all}"), Menu::Attempts));
        }
        let about = format!("{}, {}", crate::when::local(&o.log.run.started), o.about());
        let wide = inner >= 820.;
        let left = div()
            .when(wide, |d| d.flex_1().flex_basis(px(260.)))
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(names)
            .child(div().text_sm().text_color(c(MUTED)).child(about));
        let refresh = o.job().and_then(|j| j.device.as_ref()?.refresh_us);
        let rate = orbit_studio::results::rate(refresh);
        // Without frame times there is nothing to hold against a target.
        let no_frames = o.job().and_then(|j| j.slow_frames().err());
        let mut fps = segmented();
        for (t, can) in targets(refresh) {
            let id = SharedString::from(format!("fps-{t}"));
            let mut one = segment(id.clone(), o.target() == Some(t)).child(t.to_string());
            if let Some(why) = &no_frames {
                one = one.opacity(0.4).cursor_default().tooltip(tip_text(format!("No frame times: {why}").into()));
            } else if can {
                one = one.on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.on_open(cx, |o| o.aim(t))));
            } else {
                let most = rate.map_or_else(String::new, |r| format!("This screen shows at most {r} frames a second"));
                one = one.opacity(0.4).cursor_default().tooltip(tip_text(most.into()));
            }
            fps = fps.child(self.spot(id.to_string(), one));
        }
        let kept = o.log.run.keep;
        let keep = button_icon(
            "run-keep",
            kept.then_some(Icon::Check),
            if kept { "Kept" } else { "Keep" },
            Kind::Secondary,
            !kept && !busy,
            cx.listener(|s, _: &ClickEvent, _, cx| s.keep_run(cx)),
        )
        .tooltip(tip_text(
            if kept { "It stays until you delete it" } else { "Without this, the next run replaces it" }.into(),
        ));
        let dir = o.dir.clone();
        let delete = button("run-delete", "Delete", Kind::Secondary, !busy, {
            let dir = dir.clone();
            cx.listener(move |s, _: &ClickEvent, _, cx| s.delete_runs(std::slice::from_ref(&dir), cx))
        });
        let export = button(
            "run-export",
            "Export",
            Kind::Secondary,
            !busy && !self.results.exporting,
            cx.listener(move |s, _: &ClickEvent, _, cx| s.ask_export(vec![dir.clone()], cx)),
        );
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().text_sm().text_color(c(MUTED)).child("Target FPS"))
            .child(fps)
            .child(self.spot("run-keep".into(), keep))
            .child(self.spot("run-delete".into(), delete))
            .child(self.spot("run-export".into(), export));
        Some(
            div().flex().gap_3().map(|d| if wide { d.items_center() } else { d.flex_col() }).child(left).child(actions),
        )
    }

    fn run_devices(&self, inner: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.results.open.as_ref().map(|o| self.device_table(o, inner, None, cx))
    }

    /// The devices of a run with their readings. A click chooses one, or opens the run `opens`.
    pub(super) fn device_table(
        &self,
        o: &Open,
        inner: f32,
        opens: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        const HEADS: [&str; 5] = ["Time", "CPU peak", "Memory peak", "Slow frames", "Data received"];
        let table = inner >= 760.;
        let w = if inner >= 1000. { 106. } else { 92. };
        let result_w = if inner >= 1000. { 190. } else { 140. };
        let mut out = card().relative().flex().flex_col().overflow_hidden().text_sm();
        if table {
            let head = |t: &'static str| div().w(px(w)).flex_none().child(t);
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .h(px(34.))
                    .px_3()
                    .gap_2()
                    .text_color(c(MUTED))
                    .child(div().flex_1().child("Device"))
                    .child(div().w(px(result_w)).flex_none().child("Result"))
                    .children(HEADS.map(head)),
            );
        }
        let last = o.jobs.len().saturating_sub(1);
        for (i, j) in o.jobs.iter().enumerate() {
            let on = opens.is_none() && i == o.device();
            let run = opens.clone();
            // While an earlier attempt is shown, its own numbers.
            let j = if on { o.job().unwrap_or(j) } else { j };
            let (mark, role) = match (j.passed(), j.file.result) {
                (true, _) => ("✓", PASS),
                (_, None) if j.running() => ("", ACCENT),
                (_, None) => ("–", MUTED),
                _ => ("✕", FAIL),
            };
            let result = div().flex().items_center().gap(px(5.)).text_color(c(role));
            let result =
                if j.running() { result.child(running_dot(("run-beat-device", i))) } else { result.child(mark) };
            let result = result.child(div().min_w_0().truncate().child(j.result()));
            let values = [j.time(), j.cpu_peak(), j.memory_peak(), j.slow_frames(), j.received()];
            let name = div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(j.name.clone());
            let row = div()
                .id(("run-device", i))
                .px_3()
                .when(table || i > 0, |d| d.border_t_1().border_color(c(LINE)))
                // The card does not cut its corners off what is in it.
                .when(!table && i == 0, |d| d.rounded_t(px(9.)))
                .when(i == last, |d| d.rounded_b(px(9.)))
                .when(on, |d| d.bg(c(SELECTED)))
                .cursor_pointer()
                .hover(|s| s.bg(c(HOVER)))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| match run.clone() {
                    Some(dir) => s.open_results(dir, cx),
                    None => s.on_open(cx, |o| o.pick_device(i)),
                }));
            let ids = ["dev-time", "dev-cpu", "dev-memory", "dev-slow", "dev-data"];
            let cells = values.into_iter().zip(ids).map(|(v, id)| cell((id, i), v));
            let row = if table {
                row.flex()
                    .items_center()
                    .gap_2()
                    .h(px(38.))
                    .child(name)
                    .child(div().w(px(result_w)).flex_none().child(result))
                    .children(cells.map(|v| div().w(px(w)).flex_none().child(v)))
            } else {
                let few = HEADS.iter().zip(cells).map(|(head, v)| {
                    div().w(px(92.)).flex().flex_col().child(div().text_xs().text_color(c(FAINT)).child(*head)).child(v)
                });
                row.flex()
                    .flex_col()
                    .gap_1()
                    .py_2()
                    .child(div().flex().gap_2().child(name).child(result))
                    .child(div().flex().flex_wrap().gap_2().children(few))
            };
            out = out.child(row.child(self.mark(format!("run-device-{i}"))).relative());
        }
        out
    }

    /// What stands out, each with its place on the timeline.
    fn run_points(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let o = self.results.open.as_ref()?;
        let mut out = div().flex().flex_wrap().items_center().gap_2().text_sm();
        out = out.child(div().mr_1().font_weight(FontWeight::SEMIBOLD).child("What to look at"));
        if o.findings.is_empty() {
            out = out.child(div().text_color(c(MUTED)).child("Nothing stands out."));
        }
        for (i, f) in o.findings.iter().enumerate() {
            let at = f.at_ms;
            let role = if f.bad { FAIL } else { WARN };
            let chip = div()
                .id(("run-point", i))
                .relative()
                .max_w_full()
                .flex()
                .gap(px(6.))
                .px(px(11.))
                .py(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(LINE))
                .bg(c(CARD))
                .cursor_pointer()
                .hover(|s| s.bg(c(HOVER)))
                .child(div().flex_none().font_weight(FontWeight::BOLD).text_color(c(role)).child(time(at)))
                .child(div().min_w_0().child(f.text.clone()))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.results.inspect = false;
                    s.on_open(cx, |o| {
                        o.show(Tab::Timeline);
                        o.go_to(at);
                    });
                }))
                .child(self.mark(format!("run-point-{i}")));
            out = out.child(chip);
        }
        Some(out)
    }

    /// The tabs and what the chosen one shows.
    fn run_body(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut tabs = div().flex().flex_wrap().gap_1().pb_2().border_b_1().border_color(c(LINE));
        let (shown, all) = self.results.open.as_ref().map(|o| (o.tab(), o.tabs())).unwrap_or_default();
        for tab in all {
            let on = tab == shown && !self.results.inspect;
            let el = div()
                .id(tab.label())
                .px_3()
                .py(px(5.))
                .rounded(px(7.))
                .text_sm()
                .cursor_pointer()
                .text_color(c(if on { TEXT } else { MUTED }))
                .when(on, |d| d.bg(c(SELECTED)))
                .when(!on, |d| d.hover(|s| s.text_color(c(TEXT)).bg(alpha(TEXT, 0.05))))
                .child(tab.label())
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.results.inspect = false;
                    s.on_open(cx, |o| o.show(tab));
                }));
            tabs = tabs.child(self.spot(format!("tab-{}", tab.label()), el));
        }
        let content = if self.results.inspect {
            self.run_elements(cx).into_any_element()
        } else {
            match shown {
                Tab::Timeline => self.run_timeline(width, cx).into_any_element(),
                Tab::Compare => self.run_compare(width, cx).into_any_element(),
                Tab::Steps => self.run_steps(cx).into_any_element(),
                Tab::Readings => self.run_readings(width, cx).into_any_element(),
                Tab::Logs => self.run_logs(cx).into_any_element(),
                Tab::Network => self.run_network(width, cx).into_any_element(),
            }
        };
        div().w(relative(1.)).flex().flex_col().gap_3().child(tabs).child(content)
    }
}
