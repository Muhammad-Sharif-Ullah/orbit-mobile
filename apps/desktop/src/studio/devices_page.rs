//! The Devices page: every device of this computer, on or off, with what can be done with it, and
//! the choice of the devices the next run uses.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Bounds, ClickEvent, ClipboardItem, Context, Div, FontWeight, Pixels, PromptLevel, SharedString, Window,
    canvas, div, prelude::*, px,
};
use orbit_core::{DeviceId, Platform};
use orbit_flow::{Order, RunOn, Window as Show};
use orbit_scheduler::DeviceSlot;
use orbit_studio::power::{self, Choice, Kind as DeviceKind, Known, Machine, Note, Power, PowerError, Target, view};
use tokio_util::sync::CancellationToken;

use super::{Options, Page, Studio, Where};
use crate::controls::{segment, segmented};
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, ACCENT_FILL, FAIL, FAINT, FIELD, Kind, LINE, MUTED, ON_ACCENT, PASS, SELECTED, TEXT, WARN, alpha, button,
    button_icon, c, dot, icon_button, mono,
};

/// A device in the list.
#[derive(Debug, Clone)]
struct Row {
    known: Known,
    /// It is on because Orbit started it.
    ours: bool,
    /// Without a window; `None` when that cannot be told.
    hidden: Option<bool>,
    /// Orbit can start it, turn it off and run on it by name.
    listed: bool,
}

/// A device being started or turned off.
struct Job {
    id: String,
    name: String,
    /// "Starting…"
    doing: &'static str,
    /// `None`: it cannot be stopped.
    cancel: Option<CancellationToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CodeKind {
    #[default]
    Test,
    Command,
    File,
}

/// The devices of this computer and what was chosen for them.
pub(super) struct Fleet {
    machine: Arc<Machine>,
    rows: Vec<Row>,
    /// The list was read at least once.
    loaded: bool,
    /// A reading that finishes after a newer one began is dropped.
    round: u64,
    problems: Vec<String>,
    /// What is ticked and chosen, for this project.
    pub choice: RunOn,
    job: Option<Job>,
    code: CodeKind,
    /// A device brought by a run that the editor follows, but which is not listed yet.
    pub awaited: Option<DeviceId>,
    /// Where each control was drawn last (self-test).
    spots: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    scroll: gpui::ScrollHandle,
}

impl Fleet {
    pub fn new(options: &Options, root: &Path) -> Self {
        let keeps = !options.selftest && options.sources.mocks.is_empty();
        Self {
            machine: Arc::new(Machine::new(options.sources.ios_host.clone())),
            rows: Vec::new(),
            loaded: false,
            round: 0,
            problems: Vec::new(),
            choice: if keeps { orbit_studio::files::run_choice(root) } else { RunOn::default() },
            job: None,
            code: CodeKind::default(),
            awaited: None,
            spots: Rc::default(),
            scroll: gpui::ScrollHandle::new(),
        }
    }

    pub fn splits(&self) -> bool {
        !self.choice.devices.is_empty() && self.choice.same_test == Some(false)
    }

    /// The device being started or turned off now.
    pub fn busy_with(&self) -> Option<&str> {
        self.job.as_ref().map(|j| j.name.as_str())
    }

    fn known(&self) -> Vec<Known> {
        self.rows.iter().filter(|r| r.listed).map(|r| r.known.clone()).collect()
    }
}

/// How the output says what happens to a device during a run.
pub(super) fn say(note: &Note) -> (String, crate::theme::Role) {
    match note {
        Note::Starting(n) => (format!("{n} starting"), MUTED),
        Note::Ready(n, took) => (format!("{n} ready after {}", orbit_core::format_duration(*took)), MUTED),
        Note::NotStarted(_, why) => (why.clone(), FAIL),
        Note::NoTest(n) => (format!("{n} not used: no test is for its platform"), MUTED),
        Note::TurnedOff(n) => (format!("{n} turned off"), MUTED),
        Note::StaysOn(names) if names.len() == 1 => (format!("{} stays on", names[0]), MUTED),
        Note::StaysOn(names) => (format!("{} stay on", names.join(", ")), MUTED),
        Note::Problem(p) => (p.clone(), WARN),
    }
}

/// The part of an error after the device's name, which the status line says itself.
fn why(e: PowerError) -> String {
    match e {
        PowerError::NotStarted { why, .. } | PowerError::NotStopped { why, .. } | PowerError::NoWindow { why, .. } => {
            why
        }
        other => other.to_string(),
    }
}

pub(super) fn tick_box(on: bool) -> Div {
    div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(c(if on { ACCENT } else { FAINT }))
        .when(on, |d| d.bg(c(ACCENT_FILL)).child(icon(Icon::Check, 10.).text_color(c(ON_ACCENT))))
}

pub(super) fn note_box(text: impl Into<SharedString>, color: crate::theme::Role) -> Div {
    div().p_3().rounded_md().bg(alpha(color, 0.1)).text_sm().text_color(c(color)).child(text.into())
}

// ---------------------------------------------------------------- what the devices do

impl Studio {
    /// What turns devices on and off: simulated phones have nothing to turn on.
    pub(super) fn power(&self) -> Arc<dyn Power> {
        if let Some(p) = &self.options.power {
            return p.clone();
        }
        if !self.options.sources.mocks.is_empty() {
            return Arc::new(power::Open(self.devices.clone()));
        }
        self.fleet.machine.clone()
    }

    /// Read the list of devices again, for the page.
    pub fn look_at_devices(&mut self, cx: &mut Context<Self>) {
        self.fleet.round += 1;
        let round = self.fleet.round;
        let power = self.power();
        let (android, ios) = match self.options.power.is_none() && self.options.sources.mocks.is_empty() {
            true => (self.options.sources.android, self.options.sources.ios),
            false => (true, true),
        };
        let task = self.rt.spawn(async move {
            let (known, problems) = power.known().await;
            let mut rows = Vec::new();
            for known in known {
                if !(if known.platform() == Platform::Ios { ios } else { android }) {
                    continue;
                }
                let on = known.on.is_some();
                let ours = on && power.is_ours(&known).await;
                let hidden = if on { power.hidden(&known).await } else { None };
                rows.push(Row { known, ours, hidden, listed: true });
            }
            (rows, problems)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if s.fleet.round != round {
                    return;
                }
                if let Ok((rows, problems)) = result {
                    (s.fleet.rows, s.fleet.problems) = (rows, problems);
                    s.fleet.loaded = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Everything to list: what the tools know, then devices only the app sees.
    fn device_rows(&self) -> Vec<(Row, Option<usize>)> {
        let mut rows: Vec<(Row, Option<usize>)> = self
            .fleet
            .rows
            .iter()
            .map(|r| {
                let on = r.known.on.as_ref().map(|i| i.id.as_str());
                let at = self
                    .devices
                    .iter()
                    .position(|d| Some(d.info.id.as_str()) == on || d.info.id.as_str() == r.known.id);
                (r.clone(), at)
            })
            .collect();
        for (i, d) in self.devices.iter().enumerate() {
            if rows.iter().any(|(_, at)| *at == Some(i)) {
                continue;
            }
            let kind = if d.info.tags.iter().any(|t| t == "simulator") {
                DeviceKind::Simulator
            } else if d.info.is_emulator {
                DeviceKind::Emulator
            } else {
                DeviceKind::Phone
            };
            let known = Known {
                kind,
                name: if d.info.name.is_empty() { d.info.id.to_string() } else { d.info.name.clone() },
                id: d.info.id.to_string(),
                os: d.info.os_version.clone(),
                on: d.info.status.is_online().then(|| d.info.clone()),
            };
            rows.push((Row { known, ours: false, hidden: None, listed: false }, Some(i)));
        }
        rows
    }

    /// Use a device that was just started. It is selected when nothing is, or when the running
    /// test is followed on it.
    pub(super) fn adopt(&mut self, slot: DeviceSlot, cx: &mut Context<Self>) {
        let id = slot.info.id.clone();
        self.scans.came(&id);
        if !self.options.sources.only.is_empty() && !self.options.sources.only.iter().any(|o| *o == id.as_str()) {
            self.options.sources.only.push(id.to_string());
        }
        let at = match self.devices.iter().position(|d| d.info.id == id) {
            Some(i) if self.devices[i].info.status.is_online() => i,
            Some(i) => {
                self.devices[i] = slot;
                i
            }
            None => {
                self.devices.push(slot);
                self.devices.len() - 1
            }
        };
        self.watch_side(cx);
        if self.fleet.awaited.as_ref() == Some(&id) {
            self.fleet.awaited = None;
            self.select_device(at, cx);
        } else if self.selected.is_none() {
            self.select_device(at, cx);
        }
        cx.notify();
    }

    /// Stop using a device that is about to be turned off.
    pub(super) fn forget_device(&mut self, id: &DeviceId, cx: &mut Context<Self>) {
        self.scans.leaves(id);
        let selected = self.device().map(|d| d.info.id.clone());
        self.devices.retain(|d| d.info.id != *id);
        self.selected = selected.as_ref().and_then(|s| self.devices.iter().position(|d| d.info.id == *s));
        if selected.as_ref() == Some(id) {
            self.waiting.clear();
            self.snapshot = None;
            // Its last screen stays beside its times, while those are shown.
            if self.side.open
                && self.last_run.names.contains_key(id)
                && let Some(last) = self.image.take()
                && let Some((old, _)) = self.side.pictures.insert(id.clone(), last)
            {
                cx.drop_image(old, None);
            }
            self.drop_image(cx);
            (self.hover, self.picked, self.picked_key) = (None, None, None);
            self.rebuild_tree();
        }
        self.watch_side(cx);
        cx.notify();
    }

    /// Nothing else is being started or turned off, and no run is going on.
    fn power_is_free(&self) -> bool {
        self.fleet.job.is_none() && self.run_cancel.is_none()
    }

    fn start_known(&mut self, known: Known, window: Show, cx: &mut Context<Self>) {
        if !self.power_is_free() {
            return;
        }
        let cancel = CancellationToken::new();
        self.fleet.job = Some(Job {
            id: known.id.clone(),
            name: known.name.clone(),
            doing: "Starting…",
            cancel: Some(cancel.clone()),
        });
        self.status = format!("starting {}", known.name);
        let (power, name) = (self.power(), known.name.clone());
        let task = self.rt.spawn(async move { power.start(&known, window, &cancel).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.fleet.job = None;
                match result {
                    Ok(Ok(started)) => {
                        s.status = started.note.unwrap_or_else(|| format!("{name} is on"));
                        s.adopt(started.slot, cx);
                    }
                    Ok(Err(PowerError::Cancelled { .. })) => s.status = format!("stopped starting {name}"),
                    Ok(Err(e)) => s.status = format!("could not start {name}: {}", why(e)),
                    Err(e) => s.status = format!("could not start {name}: {e}; try again"),
                }
                s.rescan(cx);
                s.look_at_devices(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel_start(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.fleet.job
            && let Some(cancel) = &job.cancel
        {
            cancel.cancel();
            self.status = format!("stopping {}", job.name);
        }
        cx.notify();
    }

    /// Turn a device off; with `again`, start it again like that.
    fn turn_off_known(&mut self, known: Known, again: Option<Show>, cx: &mut Context<Self>) {
        if !self.power_is_free() {
            return;
        }
        let doing = if again.is_some() { "Restarting…" } else { "Turning off…" };
        let cancel = CancellationToken::new();
        // Turning off always goes on to its end; the start after it can be stopped.
        let can_stop = again.is_some().then(|| cancel.clone());
        self.fleet.job = Some(Job { id: known.id.clone(), name: known.name.clone(), doing, cancel: can_stop });
        let id = known.on.as_ref().map_or_else(|| DeviceId::new(&known.id), |i| i.id.clone());
        let driver = self.devices.iter().find(|d| d.info.id == id).map(|d| Arc::clone(&d.driver));
        self.forget_device(&id, cx);
        self.status = format!("{} {}", if again.is_some() { "restarting" } else { "turning off" }, known.name);
        let (power, name) = (self.power(), known.name.clone());
        let task = self.rt.spawn(async move {
            if let Some(d) = driver {
                let _ = tokio::time::timeout(Duration::from_secs(20), d.close()).await;
            }
            power.stop(&known).await?;
            match again {
                Some(window) => {
                    let off = Known { on: None, ..known };
                    power.start(&off, window, &cancel).await.map(Some)
                }
                None => Ok(None),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.fleet.job = None;
                match result {
                    Ok(Ok(Some(started))) => {
                        s.status = started.note.unwrap_or_else(|| format!("{name} is on"));
                        s.adopt(started.slot, cx);
                    }
                    Ok(Ok(None) | Err(PowerError::Cancelled { .. })) => s.status = format!("{name} is off"),
                    Ok(Err(e @ PowerError::NotStarted { .. })) => {
                        s.status = format!("could not start {name} again: {}", why(e));
                    }
                    Ok(Err(e)) => s.status = format!("could not turn off {name}: {}", why(e)),
                    Err(e) => s.status = format!("could not turn off {name}: {e}; try again"),
                }
                s.scans.settled();
                s.rescan(cx);
                s.look_at_devices(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask, then turn it off.
    fn confirm_off(
        &mut self,
        known: Known,
        again: Option<Show>,
        [question, detail, yes]: [&str; 3],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(PromptLevel::Warning, question, Some(detail), &[yes, "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |s, cx| s.turn_off_known(known, again, cx));
        })
        .detach();
    }

    fn ask_turn_off(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        // Asked again: since the list was read, someone may have restarted it.
        let (power, known) = (self.power(), row.known.clone());
        let task = self.rt.spawn(async move { power.is_ours(&known).await });
        let known = row.known.clone();
        cx.spawn_in(window, async move |this, cx| {
            let ours = task.await.unwrap_or(false);
            let _ = this.update_in(cx, |s, window, cx| {
                if ours {
                    s.turn_off_known(known, None, cx);
                    return;
                }
                let question = format!("Turn off {}?", known.name);
                let detail = "Orbit did not start it. Something else may be using it.";
                s.confirm_off(known, None, [&question, detail, "Turn Off"], window, cx);
            });
        })
        .detach();
    }

    fn show_window(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        if row.hidden == Some(true) {
            let question = "The emulator has to restart to get a window. Restart?";
            let detail = "Apps that are open on it are closed.";
            self.confirm_off(row.known.clone(), Some(Show::Shown), [question, detail, "Restart"], window, cx);
            return;
        }
        let (power, known) = (self.power(), row.known.clone());
        let name = known.name.clone();
        let task = self.rt.spawn(async move { power.show(&known).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Ok(Err(e)) = result {
                    s.status = format!("could not open the window of {name}: {}", why(e));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn copy_device_id(&mut self, id: String, cx: &mut Context<Self>) {
        self.status = format!("copied {id}");
        cx.write_to_clipboard(ClipboardItem::new_string(id));
        cx.notify();
    }
}

// ---------------------------------------------------------------- what the next run uses

impl Studio {
    /// Where these tests run: on the devices a test names, else on the ticked ones, else
    /// `otherwise`.
    pub(super) fn run_where(&self, paths: &[PathBuf], otherwise: Where) -> Result<Where, PowerError> {
        let tests: Vec<(PathBuf, RunOn)> = paths.iter().map(|p| (p.clone(), self.says(p))).collect();
        Ok(match power::target(&tests, &self.fleet.choice)? {
            Target::Devices { choice, .. } => Where::Named(choice),
            Target::Selected => otherwise,
        })
    }

    /// What a test says about its devices.
    pub(super) fn says(&self, path: &Path) -> RunOn {
        if path == self.doc.path() {
            return self.doc_run_on.clone();
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        orbit_flow::parse_flow(&text, path).flow.and_then(|f| f.run_on).unwrap_or_default()
    }

    /// The devices named for the next run of the open test, and whether the test names them.
    pub(super) fn named_devices(&self) -> Option<(Vec<String>, bool)> {
        match power::target(&self.next_tests(), &self.fleet.choice) {
            Ok(Target::Devices { choice, by_test }) => Some((choice.devices, by_test)),
            _ => None,
        }
    }

    /// The tests Run would run now, and what they say about devices.
    fn next_tests(&self) -> Vec<(PathBuf, RunOn)> {
        if self.side.open && !self.side.chosen.is_empty() {
            return self.side.says.clone();
        }
        vec![(self.doc.path().to_path_buf(), self.doc_run_on.clone())]
    }

    /// The names of those that name devices themselves.
    pub fn naming_tests(&self) -> Vec<String> {
        let tests = self.next_tests();
        let naming = tests.iter().filter(|(_, says)| !says.devices.is_empty());
        naming.filter_map(|(p, _)| Some(p.file_name()?.to_string_lossy().into_owned())).collect()
    }

    /// Why Run could not start, before anyone presses it.
    pub fn run_problem(&self) -> Option<String> {
        power::target(&self.next_tests(), &self.fleet.choice).err().map(|e| power::problem(&e))
    }

    /// Whether the selected device is one of these.
    pub(super) fn selected_is_in(&self, names: &[String]) -> bool {
        let Some(at) = self.selected else { return false };
        let Some((row, _)) = self.device_rows().into_iter().find(|(_, i)| *i == Some(at)) else { return false };
        names.iter().any(|n| power::choose(std::slice::from_ref(&row.known), std::slice::from_ref(n), true).is_ok())
    }

    /// What is chosen on this page, with the defaults filled in.
    fn ticked(&self) -> Choice {
        match power::target(&[], &self.fleet.choice) {
            Ok(Target::Devices { choice, .. }) => choice,
            _ => {
                let r = &self.fleet.choice;
                Choice {
                    devices: Vec::new(),
                    order: r.order.unwrap_or_default(),
                    start: Some(r.start.unwrap_or(Show::Hidden)),
                    stop_after: r.stop_after.unwrap_or_default(),
                    same_test: r.same_test.unwrap_or(true),
                }
            }
        }
    }

    /// The devices ticked now, by id.
    fn ticked_ids(&self, known: &[Known]) -> Vec<(String, Option<String>)> {
        let id = |name: &String| power::choose(known, std::slice::from_ref(name), true).ok()?.pop().map(|k| k.id);
        self.fleet.choice.devices.iter().map(|name| (name.clone(), id(name))).collect()
    }

    fn keep_choice(&mut self, cx: &mut Context<Self>) {
        if self.keeps_files()
            && let Err(e) = orbit_studio::files::remember_run_choice(&self.root, &self.fleet.choice)
        {
            self.status = format!("could not remember the devices for this project: {e}");
        }
        cx.notify();
    }

    fn toggle_tick(&mut self, device: &Known, cx: &mut Context<Self>) {
        let known = self.fleet.known();
        let ticked = self.ticked_ids(&known);
        let of_it = |(_, id): &&(String, Option<String>)| id.as_ref() == Some(&device.id);
        if ticked.iter().any(|t| of_it(&t)) {
            self.fleet.choice.devices = ticked.iter().filter(|t| !of_it(t)).map(|(n, _)| n.clone()).collect();
        } else {
            self.fleet.choice.devices.push(power::label(&known, device));
        }
        self.side.split = self.fleet.splits();
        self.keep_choice(cx);
    }

    /// Split the tests between the devices, or run all on each.
    pub(super) fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.side.split = split;
        self.fleet.choice.same_test = Some(!split);
        if split {
            self.fleet.choice.order = Some(Order::Together);
        }
        self.keep_choice(cx);
    }

    fn set_order(&mut self, order: Order, cx: &mut Context<Self>) {
        self.fleet.choice.order = Some(order);
        if order == Order::OneByOne {
            self.fleet.choice.same_test = Some(true);
            self.side.split = false;
        }
        self.keep_choice(cx);
    }

    /// The same run, written down.
    fn run_as_code(&self) -> String {
        let choice = self.ticked();
        match self.fleet.code {
            CodeKind::Test => view::as_test_code(&choice),
            CodeKind::File => view::as_devices_file(&choice),
            CodeKind::Command => {
                let path = self.doc.path();
                let path =
                    if self.untitled { Path::new("test.yaml") } else { path.strip_prefix(&self.root).unwrap_or(path) };
                view::as_command(&choice, path)
            }
        }
    }
}

// ---------------------------------------------------------------- the page

impl Studio {
    /// `el`, with its place remembered under `name`.
    pub(super) fn spot(&self, name: String, el: impl IntoElement) -> Div {
        div().relative().flex_none().child(self.mark(name)).child(el)
    }

    /// Remembers where its parent was drawn, under this name.
    pub(super) fn mark(&self, name: String) -> impl IntoElement + use<> {
        let spots = Rc::clone(&self.fleet.spots);
        canvas(
            move |b, _, _| {
                spots.borrow_mut().insert(name, b);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The part that everything marked with [`Self::part_of`] this name must stay inside.
    pub(super) fn room(&self, name: &str) -> impl IntoElement + use<> {
        self.mark(format!("room/{name}"))
    }

    pub(super) fn part_of(&self, room: &str, name: &str) -> impl IntoElement + use<> {
        self.mark(format!("{room}/{name}"))
    }

    /// What was drawn outside its room or squeezed to nothing (self-test).
    pub fn cut_off(&self) -> Vec<String> {
        let spots = self.fleet.spots.borrow();
        let near = px(0.5);
        let mut out: Vec<String> = spots
            .iter()
            .filter(|(name, _)| !name.starts_with("room/"))
            .filter_map(|(name, b)| {
                let room = spots.get(&format!("room/{}", name.split_once('/')?.0))?;
                let across = b.left() >= room.left() - near && b.right() <= room.right() + near;
                let upright = b.top() >= room.top() - near && b.bottom() <= room.bottom() + near;
                // Most rooms scroll up and down; these do not, and the row of screens scrolls across.
                let inside = match name.split_once('/')?.0 {
                    "side" => across && upright,
                    "tiles" => upright,
                    _ => across,
                };
                (!inside || b.size.width < px(12.)).then(|| format!("{name} {b:?} in {room:?}"))
            })
            .collect();
        out.sort();
        out
    }

    /// Forgets where things were, so that only what is drawn next counts (self-test).
    pub fn look_again(&self) {
        self.forget_spots();
    }

    pub(super) fn forget_spots(&self) {
        self.fleet.spots.borrow_mut().clear();
    }

    /// Where a control of the Devices or the Analytics page is.
    pub fn control(&self, name: &str) -> Option<Bounds<Pixels>> {
        self.fleet.spots.borrow().get(name).copied()
    }

    /// Scroll the page by this much (self-test).
    pub fn scroll_devices(&mut self, by: Pixels, cx: &mut Context<Self>) {
        let scroll = if self.page == Page::Results { &self.results.scroll } else { &self.fleet.scroll };
        let at = scroll.offset();
        let y = (at.y - by).clamp(-scroll.max_offset().y, px(0.));
        scroll.set_offset(gpui::point(at.x, y));
        cx.notify();
    }

    /// Start a device again with a window, as after "Restart" (self-test).
    pub fn restart_with_window(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(row) = self.fleet.rows.iter().find(|r| r.known.id == id).cloned() {
            self.turn_off_known(row.known, Some(Show::Shown), cx);
        }
    }

    /// Start a device that is off, with a window (self-test).
    pub fn start_shown(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(row) = self.fleet.rows.iter().find(|r| r.known.id == id).cloned() {
            self.start_known(row.known, Show::Shown, cx);
        }
    }

    /// Choose what was chosen before (self-test).
    pub fn restore_choice(&mut self, choice: RunOn) {
        self.fleet.choice = choice;
        self.side.split = self.fleet.splits();
    }

    /// What is ticked and chosen (self-test).
    pub fn chosen_devices(&self) -> RunOn {
        self.fleet.choice.clone()
    }

    /// Whether the emulator with this id is listed as running without a window (self-test).
    pub fn is_hidden(&self, id: &str) -> bool {
        self.fleet.rows.iter().any(|r| r.known.id == id && r.hidden == Some(true))
    }

    /// The list is read and nothing is being started or turned off (self-test).
    pub fn devices_settled(&self) -> bool {
        self.fleet.loaded && self.fleet.job.is_none()
    }

    /// Whether a device is listed as on (self-test).
    pub fn is_on(&self, id: &str) -> bool {
        self.device_rows().iter().any(|(r, at)| r.known.id == id && r.known.on.is_some() && at.is_some())
    }

    /// What the page says the next run does (self-test).
    pub fn plan_title(&self) -> String {
        power::plan(&self.fleet.known(), &self.ticked()).title
    }

    pub(super) fn device_manager(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fleet.spots.borrow_mut().clear();
        let rows = self.device_rows();
        let known = self.fleet.known();
        let ticked = self.ticked_ids(&known);
        let room = self.page_room(window);
        let small = room < 560.;
        let mut table = crate::theme::card().flex().flex_col().overflow_hidden();
        for (i, (row, at)) in rows.iter().enumerate() {
            let on = ticked.iter().any(|(_, id)| id.as_ref() == Some(&row.known.id));
            table = table.child(self.device_row(i, row, *at, on, room >= 860., cx));
        }
        // Ticked before, and not on this computer (any more).
        if self.fleet.loaded {
            for (name, _) in ticked.iter().filter(|(_, id)| id.is_none()) {
                table = table.child(self.missing_row(name.clone(), cx));
            }
        }
        if rows.is_empty() {
            let looking = self.busy > 0 || !self.fleet.loaded;
            table = table.child(
                div()
                    .p_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(c(MUTED))
                    .when(looking, |d| d.child(super::waking::small_orbit("looking")))
                    .child(if looking {
                        "Looking for devices…"
                    } else {
                        "No devices yet. The steps below show how to connect one."
                    }),
            );
        }
        let title = div()
            .flex_1()
            .flex_basis(px(260.))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_2xl().font_weight(FontWeight::BOLD).child("Devices"))
            .child(
                div()
                    .text_sm()
                    .text_color(c(MUTED))
                    .child("Tick the devices for the next run. Orbit starts the ones that are off."),
            );
        let refresh = button_icon(
            "dm-refresh",
            Some(Icon::Refresh),
            "Refresh",
            Kind::Secondary,
            true,
            cx.listener(|s, _: &ClickEvent, _, cx| {
                s.rescan(cx);
                s.look_at_devices(cx);
            }),
        );
        let mut page = div()
            .flex()
            .flex_col()
            .gap_4()
            .map(|d| if small { d.p_4() } else { d.p_6() })
            .child(div().flex().flex_wrap().items_center().gap_3().child(title).child(refresh))
            .children(self.device_problem.iter().map(|p| note_box(p.clone(), WARN)))
            .children(
                self.fleet
                    .problems
                    .iter()
                    .filter(|p| self.device_problem.as_ref() != Some(p))
                    .map(|p| note_box(p.clone(), WARN)),
            );
        if let Some((names, true)) = self.named_devices() {
            page = page.child(note_box(
                format!(
                    "{}: {}. Run uses those, not the ticks here.",
                    match &self.naming_tests()[..] {
                        [one] => format!("{one} names its own devices"),
                        many => format!("{} name their own devices", many.join(", ")),
                    },
                    names.join(", ")
                ),
                ACCENT,
            ));
        }
        page = page.children(self.run_problem().map(|p| note_box(p, WARN)));
        page = page.child(table).child(self.plan_card(&known, cx));
        if !self.fleet.choice.devices.is_empty() {
            page = page.child(self.code_card(cx));
        }
        page = page.child(div().pt_2().font_weight(FontWeight::SEMIBOLD).child("How to connect a device"));
        for g in orbit_studio::setup::connect_guides(std::env::consts::OS) {
            page = page.child(guide(&g));
        }
        div()
            .id("device-manager")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&self.fleet.scroll)
            .child(page)
            .text_color(c(TEXT))
    }

    /// The colour and words for what a device is doing, and a faint second line.
    fn device_state(&self, row: &Row, at: Option<usize>) -> (crate::theme::Role, String, &'static str) {
        if let Some(job) = self.fleet.job.as_ref().filter(|j| j.id == row.known.id) {
            return (WARN, job.doing.to_string(), "");
        }
        let slot = at.and_then(|i| self.devices.get(i));
        if let Some(d) = slot.filter(|d| !d.info.status.is_online()) {
            let color = super::setup_view::status_color(&d.info);
            return (color, orbit_studio::setup::status_label(&d.info).to_string(), "");
        }
        let window = match row.hidden {
            Some(true) => "Running without a window",
            Some(false) => "Its window is open",
            None => "",
        };
        if let Some((flow, _)) = slot.and_then(|d| self.run.current().get(&d.info.id).cloned()) {
            return (ACCENT, format!("Running {flow}"), window);
        }
        match (&row.known.on, row.known.kind) {
            (Some(_), DeviceKind::Phone) => (PASS, "Connected".into(), window),
            (Some(_), _) => (PASS, "On".into(), window),
            (None, DeviceKind::Phone) => (FAINT, "Not ready".into(), "Connect it and unlock it"),
            (None, _) => (FAINT, "Off".into(), ""),
        }
    }

    fn device_row(
        &self,
        i: usize,
        row: &Row,
        at: Option<usize>,
        ticked: bool,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let known = &row.known;
        let id = known.on.as_ref().map_or(known.id.clone(), |i| i.id.to_string());
        let kind = match (known.kind, at.and_then(|i| self.devices.get(i))) {
            (DeviceKind::Simulator, _) => "iOS simulator",
            (DeviceKind::Emulator, _) => "Android emulator",
            (DeviceKind::Phone, Some(d)) => super::explorer::device_kind(&d.info).0,
            (DeviceKind::Phone, None) => "Phone",
        };
        let system = if known.platform() == Platform::Ios { "iOS" } else { "Android" };
        let model = known.on.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty() && *m != known.name);
        let about: Vec<String> = [
            Some(kind.to_string()),
            (!known.os.is_empty()).then(|| format!("{system} {}", known.os)),
            model,
            Some(id.clone()).filter(|id| *id != known.name),
        ]
        .into_iter()
        .flatten()
        .collect();
        let (color, state, how) = self.device_state(row, at);
        let selected = at.is_some() && self.selected == at;
        let tick = {
            let known = known.clone();
            let name = format!("tick:{}", known.id);
            self.spot(
                name,
                div()
                    .id(("dm-tick", i))
                    .p(px(6.))
                    .when(row.listed, |d| {
                        d.cursor_pointer()
                            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.toggle_tick(&known, cx)))
                            .tooltip(crate::theme::tip("Run on this device"))
                    })
                    .when(!row.listed, |d| d.invisible())
                    .child(tick_box(ticked)),
            )
        };
        div()
            .id(("dm-row", i))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(9.))
            .when(i > 0, |d| d.border_t_1().border_color(c(LINE)))
            .when(selected, |d| d.bg(c(SELECTED)))
            .child(tick)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .gap_y_1()
                    .child(
                        div()
                            .flex_1()
                            .flex_basis(px(190.))
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(known.name.clone()))
                            .child(div().text_xs().text_color(c(FAINT)).truncate().child(about.join(" · "))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex_basis(px(150.))
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(dot(color))
                                    .child(div().min_w_0().truncate().text_sm().text_color(c(color)).child(state)),
                            )
                            .child(self.spot(format!("state:{}", known.id), div()))
                            .when(!how.is_empty(), |d| {
                                d.child(div().pl_4().text_xs().text_color(c(FAINT)).truncate().child(how))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            // Room for the most buttons a row has, or a line of their own, so
                            // that the states line up.
                            .map(|d| if wide { d.flex_none().w(px(372.)).justify_end() } else { d.w_full() })
                            .children(self.device_actions(i, row, at, id, cx)),
                    ),
            )
    }

    fn device_actions(
        &self,
        i: usize,
        row: &Row,
        at: Option<usize>,
        id: String,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let known = &row.known;
        let free = self.power_is_free();
        let key = |what: &str| SharedString::from(format!("dm-{what}-{i}"));
        let mut out: Vec<AnyElement> = Vec::new();
        if let Some(job) = self.fleet.job.as_ref().filter(|j| j.id == known.id) {
            if job.cancel.as_ref().is_some_and(|c| !c.is_cancelled()) {
                let cancel = button(
                    key("cancel"),
                    "Cancel",
                    Kind::Secondary,
                    true,
                    cx.listener(|s, _: &ClickEvent, _, cx| s.cancel_start(cx)),
                );
                out.push(self.spot(format!("cancel:{}", known.id), cancel).into_any_element());
            }
            return out;
        }
        let can_power = row.listed && known.kind != DeviceKind::Phone;
        if known.on.is_none() && at.is_none() {
            if can_power {
                for (what, label, show) in [
                    ("start-hidden", "Start without window", Show::Hidden),
                    ("start-shown", "Start with window", Show::Shown),
                ] {
                    let device = known.clone();
                    let start = button(
                        key(what),
                        label,
                        Kind::Secondary,
                        free,
                        cx.listener(move |s, _: &ClickEvent, _, cx| s.start_known(device.clone(), show, cx)),
                    );
                    out.push(self.spot(format!("{what}:{}", known.id), start).into_any_element());
                }
            }
            return out;
        }
        let copied = id.clone();
        let copy = icon_button(
            ("dm-copy", i),
            "Copy the device ID",
            Icon::Copy,
            true,
            cx.listener(move |s, _: &ClickEvent, _, cx| s.copy_device_id(copied.clone(), cx)),
        );
        out.push(self.spot(format!("copy:{}", known.id), copy).into_any_element());
        if let Some(at) = at {
            let selected = self.selected == Some(at);
            let online = self.devices.get(at).is_some_and(|d| d.info.status.is_online());
            let chosen = id.clone();
            let select = button(
                key("use"),
                if selected { "Selected" } else { "Use" },
                if selected { Kind::Ghost } else { Kind::Secondary },
                !selected,
                cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.select_by_id(&chosen, cx);
                }),
            );
            out.push(self.spot(format!("use:{}", known.id), select).into_any_element());
            let inspect = button(
                key("inspect"),
                "Inspect",
                Kind::Secondary,
                online,
                cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.select_by_id(&id, cx);
                    s.page = Page::Explorer;
                    s.set_mode(super::Mode::Inspect, cx);
                }),
            );
            out.push(inspect.into_any_element());
        }
        if can_power && known.on.is_some() {
            // An emulator gets a window only by starting again, which is not for Orbit to do to
            // one that someone else started.
            let show = known.kind == DeviceKind::Simulator || (row.hidden == Some(true) && row.ours);
            if show {
                let r = row.clone();
                let show = button(
                    key("show"),
                    "Show window",
                    Kind::Secondary,
                    row.hidden != Some(true) || free,
                    cx.listener(move |s, _: &ClickEvent, window, cx| s.show_window(&r, window, cx)),
                );
                out.push(self.spot(format!("show:{}", known.id), show).into_any_element());
            }
            let r = row.clone();
            let off = button(
                key("off"),
                "Turn off",
                Kind::Secondary,
                free,
                cx.listener(move |s, _: &ClickEvent, window, cx| s.ask_turn_off(&r, window, cx)),
            );
            out.push(self.spot(format!("off:{}", known.id), off).into_any_element());
        }
        out
    }

    fn missing_row(&self, name: String, cx: &mut Context<Self>) -> impl IntoElement {
        let key = SharedString::from(format!("dm-remove-{name}"));
        let gone = name.clone();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(9.))
            .border_t_1()
            .border_color(c(LINE))
            .child(div().p(px(6.)).child(tick_box(true)))
            .child(
                div().flex_1().min_w_0().child(div().truncate().font_weight(FontWeight::MEDIUM).child(name)).child(
                    div().text_xs().text_color(c(WARN)).child("Not found on this computer, or not the only one"),
                ),
            )
            .child(button(
                key,
                "Remove",
                Kind::Secondary,
                true,
                cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.fleet.choice.devices.retain(|d| *d != gone);
                    s.keep_choice(cx);
                }),
            ))
    }

    /// What the next run does, and the choices for it.
    fn plan_card(&self, known: &[Known], cx: &mut Context<Self>) -> impl IntoElement {
        let choice = self.ticked();
        let plan = power::plan(known, &choice);
        // Before the list is read, every name looks unknown.
        let problem = plan.problem.filter(|_| self.fleet.loaded);
        let split = !choice.same_test;
        let pick = |id: &'static str, label: &'static str, on: bool| segment(id, on).child(label);
        let shared = segmented()
            .child(
                self.spot(
                    "same".into(),
                    pick("plan-same", "Same test on every device", !split)
                        .on_click(cx.listener(|s, _: &ClickEvent, _, cx| s.set_split(false, cx))),
                ),
            )
            .child(
                self.spot(
                    "split".into(),
                    pick("plan-split", "Split tests between devices", split)
                        .on_click(cx.listener(|s, _: &ClickEvent, _, cx| s.set_split(true, cx))),
                ),
            );
        let order = segmented()
            .child(
                self.spot(
                    "together".into(),
                    pick("plan-together", "Together", choice.order == Order::Together)
                        .on_click(cx.listener(|s, _: &ClickEvent, _, cx| s.set_order(Order::Together, cx))),
                ),
            )
            .child(
                self.spot(
                    "one-by-one".into(),
                    pick("plan-turns", "One by one", choice.order == Order::OneByOne)
                        .on_click(cx.listener(|s, _: &ClickEvent, _, cx| s.set_order(Order::OneByOne, cx))),
                ),
            );
        let hidden = choice.start != Some(Show::Shown);
        let start = segmented()
            .child(self.spot(
                "run-hidden".into(),
                pick("plan-hidden", "Without window", hidden).on_click(cx.listener(|s, _: &ClickEvent, _, cx| {
                    s.fleet.choice.start = Some(Show::Hidden);
                    s.keep_choice(cx);
                })),
            ))
            .child(self.spot(
                "run-shown".into(),
                pick("plan-shown", "With window", !hidden).on_click(cx.listener(|s, _: &ClickEvent, _, cx| {
                    s.fleet.choice.start = Some(Show::Shown);
                    s.keep_choice(cx);
                })),
            ));
        let stop = choice.stop_after;
        let stop_after = self.spot(
            "stop-after".into(),
            div()
                .id("plan-stop")
                .flex()
                .items_center()
                .gap_2()
                .h(px(28.))
                .text_sm()
                .cursor_pointer()
                .child(tick_box(stop))
                .child("Turn off what Orbit started")
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.fleet.choice.stop_after = Some(!stop);
                    s.keep_choice(cx);
                })),
        );
        let labelled = |label: &'static str, control: Div| {
            div().flex().items_center().gap_2().child(div().text_xs().text_color(c(MUTED)).child(label)).child(control)
        };
        crate::theme::card()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(plan.title))
                    .child(div().text_sm().text_color(c(MUTED)).child(plan.text))
                    .children(problem.map(|p| div().text_sm().text_color(c(WARN)).child(p))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_4()
                    .gap_y_2()
                    .child(shared)
                    .child(order)
                    .child(labelled("Start new ones", start))
                    .child(stop_after),
            )
    }

    fn code_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.fleet.code;
        let hint = match kind {
            CodeKind::Test => "Put this at the top of the test, above its steps.",
            CodeKind::Command => "For a terminal or a build server.",
            CodeKind::File => "Save it as devices.yaml, then run with --devices devices.yaml.",
        };
        let pick = |name: &'static str, label: &'static str, of: CodeKind| {
            self.spot(
                name.into(),
                segment(name, kind == of).child(label).on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.fleet.code = of;
                    cx.notify();
                })),
            )
        };
        let kinds = segmented()
            .child(pick("code-test", "In the test", CodeKind::Test))
            .child(pick("code-command", "Command", CodeKind::Command))
            .child(pick("code-file", "Devices file", CodeKind::File));
        let copy = button_icon(
            "code-copy",
            Some(Icon::Copy),
            "Copy",
            Kind::Secondary,
            true,
            cx.listener(|s, _: &ClickEvent, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(s.run_as_code()));
                s.status = "copied the code for this run".into();
                cx.notify();
            }),
        );
        let lines = self.run_as_code();
        crate::theme::card()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .flex_basis(px(220.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("The same run by code"))
                            .child(div().text_xs().text_color(c(MUTED)).child(hint)),
                    )
                    .child(kinds)
                    .child(self.spot("code-copy".into(), copy)),
            )
            .child(
                div()
                    .p_3()
                    .rounded(px(8.))
                    .bg(c(FIELD))
                    .font_family(mono())
                    .text_xs()
                    .flex()
                    .flex_col()
                    .children(lines.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>()),
            )
    }
}

/// How to connect one kind of device, step by step.
fn guide(g: &orbit_studio::setup::ConnectGuide) -> Div {
    let color = if g.works { ACCENT } else { WARN };
    let steps = g.steps.iter().enumerate().map(|(i, text)| {
        let badge = div()
            .flex_none()
            .size(px(20.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .bg(alpha(color, 0.15))
            .text_color(c(color))
            .child(if g.works { (i + 1).to_string() } else { "!".to_string() });
        let text = div().flex_1().min_w_0().text_sm().text_color(c(MUTED)).child(*text);
        div().flex().items_start().gap_2().child(badge).child(text)
    });
    super::pages::card(g.title).children(steps)
}
