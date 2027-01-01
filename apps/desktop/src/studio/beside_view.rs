//! The open test beside its code while it runs on several devices: a time per device on every
//! step's line, their last screens, and the table under them. What the columns say comes from
//! `orbit_studio::beside`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui::{ClickEvent, Context, Div, FontWeight, ImageSource, Window, div, img, prelude::*, px};
use orbit_core::{DeviceId, FlowStatus, RunEvent};
use orbit_studio::beside::{Beat, Beside, kept, stand, state};
use orbit_studio::results::Open;
use orbit_studio::timing;

use super::{BottomTab, Studio};
use crate::controls::{segment, segmented};
use crate::theme::{ACCENT, FAIL, FAINT, Kind, LINE, MUTED, PASS, Role, TEXT, button, c, step_mark, tip_text};

/// Between two screens, the lines under each, and the least width those need.
const GAP: f32 = 12.;
const WORDS_H: f32 = 44.;
const WORDS_W: f32 = 104.;
/// What the code keeps beside the screens, and the most of the page those take.
const CODE_BESIDE: f32 = 420.;
const SCREENS_MOST: f32 = 0.45;
/// The narrowest and the widest column of times.
const COLUMN: (f32, f32) = (72., 86.);
/// What the code keeps for itself before a column is left out.
const CODE_MIN: f32 = 200.;

/// The last run, as far as the pages for several devices need it.
#[derive(Default)]
pub(super) struct LastRun {
    /// The test whose code the times belong to, and its steps when the run began.
    test: Option<(PathBuf, Vec<String>)>,
    /// Names of the devices, also of those turned off since.
    pub names: HashMap<DeviceId, String>,
    /// Since when each device is on its step.
    begun: HashMap<DeviceId, Instant>,
    /// Where the run is saved, once it is over.
    pub dir: Option<PathBuf>,
    pub open: Option<Open>,
}

/// The columns for the file as it is now.
pub(super) struct Times {
    pub beside: Beside,
    /// Which step each one was when the run began.
    was: Vec<Option<usize>>,
}

impl Times {
    pub fn failed(&self, step: usize) -> bool {
        self.was.get(step).copied().flatten().is_some_and(|s| self.beside.failed(s))
    }
}

/// How many columns fit beside the code, and how wide each is.
pub(super) fn columns(room: f32, devices: usize) -> (usize, f32) {
    let free = (room - CODE_MIN).max(0.);
    let shown = ((free / COLUMN.0) as usize).clamp(1, devices.max(1));
    (shown, (free / shown as f32).clamp(COLUMN.0, COLUMN.1))
}

/// Width by height.
pub(super) fn shape(p: &gpui::RenderImage) -> f32 {
    let s = p.size(0);
    i32::from(s.width) as f32 / (i32::from(s.height).max(1)) as f32
}

impl Studio {
    /// A new run begins. `follows`: the open test alone, from its first step.
    pub(super) fn begin_last_run(&mut self, follows: bool) {
        let test = follows.then(|| (self.doc.path().to_path_buf(), self.step_texts()));
        self.last_run = LastRun { test, ..LastRun::default() };
    }

    /// The text of every step in the editor.
    fn step_texts(&self) -> Vec<String> {
        let lines = self.buf.lines();
        let ranges = self.doc.step_lines().unwrap_or_default();
        ranges.into_iter().map(|r| lines.get(r).unwrap_or_default().join("\n").trim_end().to_string()).collect()
    }

    pub(super) fn note_last_run(&mut self, ev: &RunEvent) {
        let (RunEvent::JobStarted { device, .. }
        | RunEvent::StepStarted { device, .. }
        | RunEvent::StepFinished { device, .. }) = ev
        else {
            return;
        };
        // A device that this run turned on is listed a moment later.
        if let Some(d) = self.devices.iter().find(|d| d.info.id == *device) {
            self.last_run.names.insert(device.clone(), d.info.name.clone());
        } else {
            self.last_run.names.entry(device.clone()).or_insert_with(|| device.to_string());
        }
        if let RunEvent::StepStarted { path, .. } = ev
            && path.parse::<usize>().is_ok()
        {
            self.last_run.begun.insert(device.clone(), Instant::now());
        }
    }

    /// The run is over and `dir` holds it: read its numbers for the table.
    pub(super) fn end_last_run(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.last_run.dir.clone_from(&dir);
        let Some(dir) = dir.filter(|_| self.last_run.names.len() > 1) else { return };
        let path = dir.clone();
        let task = self.rt.spawn_blocking(move || Open::read(&path));
        cx.spawn(async move |this, cx| {
            // A run that cannot be read is said when it is opened; the lists below stay.
            let Ok(Ok(open)) = task.await else { return };
            let _ = this.update(cx, |s, cx| {
                if s.last_run.dir.as_ref() == Some(&dir) {
                    s.last_run.open = Some(open);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The columns beside the open test, when the last run was of it and on several devices.
    pub(super) fn times_beside(&self) -> Option<Times> {
        let (path, then) = self.last_run.test.as_ref()?;
        if self.untitled || path != self.doc.path() {
            return None;
        }
        let beside = Beside::read(&self.run, |id| self.device_name(id))?;
        Some(Times { beside, was: kept(&self.step_texts(), then) })
    }

    /// What a step's line says about a device.
    pub(super) fn beat(&self, times: &Times, step: usize, device: usize) -> Option<(String, Role)> {
        let was = times.was.get(step).copied().flatten()?;
        match times.beside.at(was, device) {
            Beat::Waiting => None,
            Beat::NotRun => Some(("– not run".into(), FAINT)),
            Beat::Running => {
                let id = &times.beside.devices.get(device)?.device;
                let took = self.last_run.begun.get(id).map(Instant::elapsed).unwrap_or_default();
                Some((format!("▸ {}", timing::text(took)), ACCENT))
            }
            Beat::Done(t) => {
                let (mark, role) = step_mark(t.status);
                let took = std::time::Duration::from_millis(t.ms);
                Some((format!("{mark} {}", timing::text(took)), role))
            }
        }
    }

    /// The code with its times, the small screens beside it.
    pub(super) fn code_beside(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let times = self.times_beside();
        let inner = self.page_room(window) - 2. * super::layout::PAD;
        let screens = times.as_ref().filter(|_| inner >= 600.).map(|t| self.screens_beside(t, inner, cx));
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_3()
            .child(self.editor(times.as_ref(), window, cx))
            .children(screens)
    }

    /// The title over the code, and what it can do.
    pub(super) fn beside_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let file = self.doc.path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let file = if self.untitled { "Untitled flow".into() } else { file };
        let running = self.run_cancel.is_some();
        let (title, about) = if !self.side.code {
            let n = self.side_devices().len();
            (format!("{n} device{} ready", if n == 1 { "" } else { "s" }), String::new())
        } else if let Some(t) = self.times_beside() {
            let row = t.beside.row.as_ref().map(|r| format!(" Data: {r}.")).unwrap_or_default();
            let about = format!("The time of every step, on every device, beside its line.{row}");
            (format!("{file} on {} devices", t.beside.devices.len()), about)
        } else if running {
            (file, "Waiting for the devices…".into())
        } else {
            (file, "Run it on two or more devices to see the time of every step on each of them.".into())
        };
        let modes = (!self.side.code).then(|| self.mode_buttons(self.page_room(window) >= 900., cx));
        let view = |id: &'static str, label: &'static str, code: bool| {
            let el = segment(id, self.side.code == code).child(label).on_click(cx.listener(
                move |s, _: &ClickEvent, _, cx| {
                    s.show_side_of_run(code, cx);
                },
            ));
            self.spot(id.into(), el)
        };
        let results = button(
            "side-results",
            "Open in Analytics",
            Kind::Secondary,
            self.last_run.dir.is_some() && !running,
            cx.listener(|s, _: &ClickEvent, _, cx| {
                if let Some(dir) = s.last_run.dir.clone() {
                    s.open_results(dir, cx);
                }
            }),
        );
        // Two rows instead of three beside the Inspector in a small window: the screens get the rest.
        let little = self.side_inspects()
            && self.page_room(window) - 2. * super::layout::PAD - self.sizes.props - super::layout::SPLIT_W < 420.;
        let back = button(
            "one-device",
            if little { "One device" } else { "Back to one device" },
            Kind::Secondary,
            true,
            cx.listener(|s, _: &ClickEvent, _, cx| s.show_side_by_side(false, cx)),
        );
        div()
            .flex()
            .flex_wrap()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .py_2()
            .child(
                div()
                    .flex_1()
                    .flex_basis(px(if little { 170. } else { 260. }))
                    .min_w_0()
                    .child(div().text_xl().font_weight(FontWeight::BOLD).child(title))
                    .when(!about.is_empty(), |d| d.child(div().text_sm().text_color(c(MUTED)).child(about))),
            )
            .child(self.spot("side-results".into(), results))
            .children(modes)
            .child(segmented().child(view("side-code", "Code", true)).child(view("side-screens", "Screens", false)))
            .child(back)
    }

    /// The screens of the run, as large as the place beside the code allows. A click on one
    /// goes to all of them, to use that device.
    fn screens_beside(&self, times: &Times, inner: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let devices = &times.beside.devices;
        let selected = self.device().map(|d| &d.info.id);
        let pictures: Vec<_> = devices
            .iter()
            .map(|d| {
                let own = self.image.as_ref().filter(|_| selected == Some(&d.device));
                own.or_else(|| self.side.pictures.get(&d.device)).map(|(p, _)| Arc::clone(p))
            })
            .collect();
        let shapes: Vec<f32> = pictures.iter().map(|p| p.as_ref().map_or(0.46, |p| shape(p))).collect();
        let high = match f32::from(self.tiles_h.get()) {
            h if h > 0. => h,
            _ => 300.,
        };
        let wide = (inner - CODE_BESIDE).min(inner * SCREENS_MOST);
        let fit = stand((wide, high), &shapes, WORDS_H, GAP, WORDS_W);
        let mut out = div()
            .id("small-screens")
            .w(px(fit.per_row as f32 * (fit.tile + GAP) - GAP))
            .h_full()
            .flex()
            .flex_wrap()
            .items_start()
            .content_start()
            .gap(px(GAP))
            .overflow_y_scroll();
        for (i, (d, (picture, shape))) in devices.iter().zip(pictures.into_iter().zip(shapes)).enumerate() {
            let screen = div()
                .w(px(fit.picture * shape))
                .h(px(fit.picture))
                .flex_none()
                .overflow_hidden()
                .rounded(px(12.))
                .border_1()
                .border_color(c(LINE));
            let screen = match picture {
                Some(p) => screen.child(img(ImageSource::Render(p)).size_full()),
                None => screen
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_center()
                    .text_color(c(FAINT))
                    .child("No picture"),
            };
            let job = self.run.jobs.get(d.job);
            let (mark, role) = match job.and_then(|j| j.status) {
                None => ("", ACCENT),
                Some(FlowStatus::Passed | FlowStatus::Flaky) => ("✓ ", PASS),
                Some(FlowStatus::Skipped | FlowStatus::Cancelled) => ("– ", MUTED),
                Some(_) => ("✕ ", FAIL),
            };
            let says = format!("{mark}{}", job.map(state).unwrap_or_default());
            let id = d.device.clone();
            let line = || div().w_full().truncate().text_center();
            let tile = div()
                .id(("small-screen", i))
                .w(px(fit.tile))
                .flex()
                .flex_col()
                .items_center()
                .text_xs()
                .cursor_pointer()
                .tooltip(tip_text(format!("{}: {says}. Click to use this device", d.name).into()))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.select_by_id(id.as_str(), cx);
                    s.show_side_by_side(true, cx);
                }))
                .child(screen)
                .child(line().pt(px(6.)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)).child(d.short.clone()))
                .child(line().text_color(c(role)).child(says));
            out = out.child(self.spot(format!("small-screen-{i}"), tile));
        }
        div().relative().flex_none().h_full().child(self.measure_tiles()).child(out)
    }

    /// The devices of the last run with their readings, when there were several.
    pub(super) fn last_devices(&self, inner: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let open = self.last_run.open.as_ref().filter(|o| o.tests.len() == 1 && o.jobs.len() > 1)?;
        Some(self.device_table(open, inner, Some(open.dir.clone()), cx))
    }

    // ---------------------------------------------------------------- self-test

    /// Per step, what its line says for each device.
    pub fn beside_texts(&self) -> Vec<Vec<String>> {
        let Some(t) = self.times_beside() else { return Vec::new() };
        let of = |step| (0..t.beside.devices.len()).filter_map(|d| self.beat(&t, step, d)).map(|(s, _)| s).collect();
        (0..t.was.len()).map(of).collect()
    }

    pub fn devices_in_table(&self) -> usize {
        self.last_run.open.as_ref().map_or(0, |o| o.jobs.len())
    }

    pub fn shows_code_beside(&self) -> bool {
        self.side.open && self.side.code
    }

    pub fn open_run_devices(&self) -> usize {
        self.results.open.as_ref().map_or(0, |o| o.jobs.len())
    }

    pub fn show_results_tab(&mut self, cx: &mut Context<Self>) {
        self.bottom = BottomTab::Results;
        self.sizes.bottom_open = true;
        cx.notify();
    }

    /// Put this text in the editor, as typing it would.
    pub fn write_code(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buf.replace_all(text);
        self.buffer_edited(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_leave_room_for_the_code() {
        assert_eq!(columns(900., 3), (3, 86.), "never wider than the widest");
        assert_eq!(columns(440., 3), (3, 80.));
        assert_eq!(columns(380., 3), (2, 86.), "the third does not fit");
        assert_eq!(columns(100., 3), (1, 72.), "one is always shown");
    }
}
