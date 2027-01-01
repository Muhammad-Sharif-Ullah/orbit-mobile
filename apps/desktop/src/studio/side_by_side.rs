//! Every ready device next to each other, with its live picture and the step it is on, and the
//! choice of what a run does there: the same flows on every device, or split between them.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{ClickEvent, Context, FontWeight, ImageSource, RenderImage, Window, div, img, prelude::*, px};
use orbit_core::{DeviceId, StepStatus};
use orbit_scheduler::DeviceSlot;

use super::{Mode, Studio, Where, hash_bytes};
use crate::icons::Icon;
use crate::theme::{
    ACCENT, ACCENT_FILL, CARD, FAIL, FAINT, HOVER, Kind, LINE, MUTED, ON_ACCENT, SELECTED, TEXT, WARN, alpha,
    button_icon, c, dot, fixed, flow_color, icon_button, section_title,
};

/// The lines over and under a device's screen.
const NAME_H: f32 = 34.;
const WORDS_H: f32 = 46.;
/// The choices beside the screens.
const PANEL_W: f32 = 230.;
/// Around a screen, where the live one has its frame.
const AROUND: f32 = 12.;

#[derive(Default)]
pub(super) struct Side {
    pub open: bool,
    /// The open test's code with every device's times, instead of their screens.
    pub code: bool,
    /// Share the chosen flows out between the devices instead of running all on each.
    pub split: bool,
    /// The flows to run; empty: the open one.
    pub chosen: BTreeSet<PathBuf>,
    /// What those files say about devices.
    pub says: Vec<(PathBuf, orbit_flow::RunOn)>,
    /// The newest picture per device (the selected one's is `Studio::image`).
    pub pictures: HashMap<DeviceId, (Arc<RenderImage>, u64)>,
    /// The mode to go back to when the screens close: there, a click only uses the device.
    before: Option<Mode>,
    /// Picture loops of an earlier round stop when this changed.
    round: u64,
}

impl Studio {
    pub fn is_side_by_side(&self) -> bool {
        self.side.open
    }

    pub fn show_side_by_side(&mut self, on: bool, cx: &mut Context<Self>) {
        self.side.code = false;
        self.open_side(on, cx);
    }

    /// Show several devices for a run that begins. `code`: it is of the open test alone.
    pub(super) fn show_side_of_run(&mut self, code: bool, cx: &mut Context<Self>) {
        self.side.code = code;
        self.open_side(true, cx);
    }

    fn open_side(&mut self, on: bool, cx: &mut Context<Self>) {
        if on {
            self.close_own_window(cx);
            self.page = super::Page::Explorer;
        }
        self.side.open = on;
        // The code is not in sight beside the screens: nothing is written there unasked.
        if on && !self.side.code {
            if self.mode == Mode::Record {
                self.side.before = Some(self.mode);
                self.set_mode(Mode::Interact, cx);
            }
        } else if let Some(before) = self.side.before.take()
            && self.mode == Mode::Interact
        {
            self.set_mode(before, cx);
        }
        self.watch_side(cx);
        cx.notify();
    }

    pub(super) fn side_devices(&self) -> Vec<&DeviceSlot> {
        self.devices.iter().filter(|d| d.info.status.is_online()).collect()
    }

    /// Start a picture loop per ready device, or end them all.
    pub(super) fn watch_side(&mut self, cx: &mut Context<Self>) {
        self.side.round += 1;
        let ids: Vec<DeviceId> = self.side_devices().iter().map(|d| d.info.id.clone()).collect();
        // The last screen of a device that the run turned off stays beside its times.
        let stays = |id: &DeviceId| ids.contains(id) || self.last_run.names.contains_key(id);
        let gone: Vec<DeviceId> =
            self.side.pictures.keys().filter(|id| !self.side.open || !stays(id)).cloned().collect();
        for id in gone {
            if let Some((old, _)) = self.side.pictures.remove(&id) {
                cx.drop_image(old, None);
            }
        }
        if !self.side.open {
            return;
        }
        for id in ids {
            self.watch_device(id, self.side.round, cx);
        }
    }

    fn watch_device(&self, id: DeviceId, round: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let started = Instant::now();
                let job = this.update(cx, |s, _| {
                    if s.side.round != round {
                        return None;
                    }
                    // The selected device has its own loop already.
                    if s.device().is_some_and(|d| d.info.id == id) {
                        return Some(None);
                    }
                    let driver = s.devices.iter().find(|d| d.info.id == id).map(|d| Arc::clone(&d.driver))?;
                    Some(Some(s.rt.spawn(orbit_studio::session::frame(driver, Duration::from_secs(10)))))
                });
                let Ok(Some(job)) = job else { break };
                if let Some(task) = job
                    && let Ok(Ok((frame, _))) = task.await
                    && frame.bytes.len() > 100
                {
                    let hash = hash_bytes(&frame.bytes);
                    let known = this.update(cx, |s, _| s.side.pictures.get(&id).is_some_and(|(_, h)| *h == hash));
                    if !known.unwrap_or(true) {
                        let svg = cx.update(|cx| cx.svg_renderer());
                        let decode = cx.background_executor().spawn(async move { super::picture_of(frame, svg) });
                        if let Some(picture) = decode.await {
                            let _ = this.update(cx, |s, cx| {
                                if s.side.round != round {
                                    cx.drop_image(picture, None);
                                } else if let Some((old, _)) = s.side.pictures.insert(id.clone(), (picture, hash)) {
                                    cx.drop_image(old, None);
                                }
                                cx.notify();
                            });
                        }
                    }
                }
                // Several devices at once: a calm rate each, so that the runs keep their speed.
                let rest = Duration::from_millis(250).saturating_sub(started.elapsed());
                cx.background_executor().timer(rest.max(Duration::from_millis(50))).await;
            }
        })
        .detach();
    }

    /// Run the chosen flows on the devices shown.
    pub fn run_side(&mut self, cx: &mut Context<Self>) {
        self.run_side_on(false, cx);
    }

    /// `all`: on every ready device, whatever is named.
    pub(super) fn run_side_on(&mut self, all: bool, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = if self.side.chosen.is_empty() {
            vec![self.doc.path().to_path_buf()]
        } else {
            self.side.chosen.iter().cloned().collect()
        };
        let on = Where::All { split: self.side.split };
        let on = if all { Ok(on) } else { self.run_where(&paths, on) };
        self.start_run_on(paths, on, cx);
    }

    /// Choose flows for the next run there (self-test).
    pub fn choose_side(&mut self, paths: Vec<PathBuf>, split: bool) {
        self.side.chosen = paths.into_iter().collect();
        self.side.split = split;
        self.read_side();
    }

    /// What the chosen files say about devices, for the button.
    pub(super) fn read_side(&mut self) {
        self.side.says = self.side.chosen.iter().map(|p| (p.clone(), self.says(p))).collect();
    }

    /// The view for several devices: the test's code with their times, or their screens.
    pub(super) fn side_by_side(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.forget_spots();
        let body = if self.side.code {
            self.code_beside(window, cx).into_any_element()
        } else {
            self.side_screens(window, cx).into_any_element()
        };
        div().flex().flex_col().flex_1().min_h_0().min_w_0().child(self.beside_header(window, cx)).child(body)
    }

    fn side_screens(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let devices = self.side_devices();
        let running = self.run_cancel.is_some();
        let count = self.named_devices().map_or(devices.len(), |(names, _)| names.len());
        let choice = |id: &'static str, title: &'static str, hint: &'static str, split: bool| {
            let on = self.side.split == split;
            div()
                .id(id)
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_lg()
                .border_1()
                .border_color(c(if on { ACCENT } else { LINE }))
                .bg(c(if on { SELECTED } else { CARD }))
                .cursor_pointer()
                .hover(|s| s.bg(c(HOVER)))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_xs().text_color(c(MUTED)).child(hint))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    if s.fleet.choice.devices.is_empty() {
                        s.side.split = split;
                        cx.notify();
                    } else {
                        s.set_split(split, cx);
                    }
                }))
        };
        let mut files = div().flex().flex_col().flex_none();
        for (i, f) in self.files.iter().enumerate() {
            let name = f.strip_prefix(&self.root).unwrap_or(f).display().to_string();
            let open = self.side.chosen.is_empty() && f == self.doc.path();
            let on = open || self.side.chosen.contains(f);
            let path = f.clone();
            let check = div()
                .size(px(14.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .border_1()
                .border_color(c(if on { ACCENT } else { FAINT }))
                .when(on, |d| {
                    d.bg(c(ACCENT_FILL)).child(crate::icons::icon(Icon::Check, 10.).text_color(c(ON_ACCENT)))
                });
            let tint = self.file_status.get(f).map(|s| flow_color(Some(*s)));
            files = files.child(
                div()
                    .id(("side-file", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(26.))
                    .px_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(HOVER)))
                    .child(check)
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .children(tint.map(dot))
                    .tooltip(crate::theme::tip_text(name.into()))
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                        // The first choice starts from the open flow, which was chosen until now.
                        if s.side.chosen.is_empty() && !s.untitled {
                            s.side.chosen.insert(s.doc.path().to_path_buf());
                        }
                        if !s.side.chosen.remove(&path) {
                            s.side.chosen.insert(path.clone());
                        }
                        s.read_side();
                        cx.notify();
                    })),
            );
        }
        let label = format!("Run on {count} device{}", if count == 1 { "" } else { "s" });
        let panel = div()
            .relative()
            .child(self.room("side"))
            .w(px(PANEL_W))
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .p_3()
            .border_r_1()
            .border_color(c(LINE))
            // All of it scrolls, so that the button under it is there in a low window too.
            .child(
                div()
                    .id("side-files")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .overflow_y_scroll()
                    .child(section_title("HOW TO RUN"))
                    .child(choice(
                        "same",
                        "Same tests on every device",
                        "Finds problems on one screen or system",
                        false,
                    ))
                    .child(choice("split", "Split tests between devices", "Finishes many tests sooner", true))
                    .child(section_title("TESTS"))
                    .child(files),
            )
            .children(self.run_problem().map(|p| div().text_sm().text_color(c(WARN)).child(p)))
            .child(div().relative().flex_none().child(self.part_of("side", "run")).child(if running {
                button_icon(
                    "side-stop",
                    Some(Icon::Stop),
                    "Stop all",
                    Kind::Danger,
                    true,
                    cx.listener(|s, _: &ClickEvent, _, _| s.stop()),
                )
            } else {
                button_icon(
                    "side-run",
                    Some(Icon::Play),
                    label,
                    Kind::Primary,
                    count > 0,
                    cx.listener(|s, _: &ClickEvent, _, cx| s.run_side(cx)),
                )
            }));
        let mut tiles =
            div().id("tiles").flex().flex_1().min_w_0().min_h_0().items_start().gap_3().p_3().overflow_scroll();
        for (i, d) in devices.iter().enumerate() {
            tiles = tiles.child(self.tile(i, d, window, cx));
        }
        let ready = devices.len();
        if ready == 0 {
            tiles =
                tiles.child(div().text_color(c(MUTED)).child("No device is ready. Connect one, or start a simulator."));
        }
        let tiles = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.measure_tiles())
            .child(self.room("tiles"))
            .child(tiles);
        let room = self.page_room(window)
            - 2. * super::layout::PAD
            - if self.side_inspects() { self.sizes.props + super::layout::SPLIT_W } else { 0. };
        let here = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(tiles)
            .when(self.type_open, |d| d.child(self.type_field(window, cx)))
            .when(self.perf_open, |d| d.child(self.perf_strip(room - PANEL_W, cx)));
        // The elements take the place of the choices where there is no room for both.
        let choices = !self.side_inspects() || room >= PANEL_W + 340.;
        div().flex().flex_1().min_h_0().when(choices, |d| d.child(panel)).child(here)
    }

    /// The elements of the selected device are shown beside all of them.
    pub(super) fn side_inspects(&self) -> bool {
        self.side.open && !self.side.code && self.mode == Mode::Inspect && self.sizes.props_open
    }

    /// Measures the height that the screens have.
    pub(super) fn measure_tiles(&self) -> impl IntoElement + use<> {
        let height = std::rc::Rc::clone(&self.tiles_h);
        gpui::canvas(
            move |b, window, _| {
                if height.replace(b.size.height) != b.size.height {
                    // This frame was laid out for the height before.
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn tile(&self, i: usize, d: &DeviceSlot, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = &d.info.id;
        let selected = self.device().is_some_and(|s| s.info.id == *id);
        let picture =
            if selected { self.image.as_ref() } else { self.side.pictures.get(id) }.map(|(p, _)| Arc::clone(p));
        let job = self.run.jobs.iter().rev().find(|j| j.device == *id);
        let color = job.map_or(MUTED, |j| flow_color(j.status));
        let state = job.map_or("ready", |j| j.status.map_or("running", |s| s.label()));
        let step = job.and_then(|j| {
            let s = j.failed_step().or(j.steps.last())?;
            Some(format!("{}: step {} {}", j.flow, s.path, s.label))
        });
        let failed = job.is_some_and(|j| j.failed_step().is_some());
        let done = job.map_or(0, |j| j.steps.iter().filter(|s| s.status == Some(StepStatus::Passed)).count());
        // What the row leaves: its padding, the borders and the lines over and under the screen.
        let h = match f32::from(self.tiles_h.get()) {
            h if h > 0. => (h - 24. - 2. - NAME_H - WORDS_H - 2. * AROUND).max(80.),
            _ => 140.,
        };
        let own = self.screen_size().filter(|_| selected).map(|(w, h)| w / h.max(1.));
        let w = h * own.or(picture.as_deref().map(super::beside_view::shape)).unwrap_or(0.46);
        // A checklist or a message in the place of the picture needs some width.
        let live_w = if selected && self.showing_setup() { w.max(300.) } else { w } + 2. * AROUND;
        let marks = self.pointers.get(id).filter(|_| !selected).and_then(|(p, screen)| {
            let (frame, screen) = (p.frame(Instant::now())?, (*screen)?);
            window.request_animation_frame();
            let (sx, sy) = (w / screen.width.max(1) as f32, h / screen.height.max(1) as f32);
            Some(super::preview::pointer_marks(frame, |x, y| (x * sx, y * sy)))
        });
        let (kind, tint) = super::explorer::device_kind(&d.info);
        let screen = div().relative().w(px(w)).h(px(h)).overflow_hidden().rounded_lg().bg(fixed(0x05070b));
        let screen = match picture {
            Some(p) => screen.child(img(ImageSource::Render(p)).size_full()),
            // A simulated device never has one; a real one is on its way.
            None if kind != "Mock" => screen
                .flex()
                .items_center()
                .justify_center()
                .child(super::waking::waking_phone(("tile-waking", i), (w * 0.8).min(220.))),
            None => screen
                .flex()
                .items_center()
                .justify_center()
                .p_1()
                .text_xs()
                .text_center()
                .text_color(c(MUTED))
                .child(div().w_full().child("No picture yet")),
        };
        let screen = screen.children(marks.into_iter().flatten());
        let screen = if selected {
            // The same live view as for one device: clicks, keys, outlines and menus work there.
            div()
                .flex()
                .h(px(h + 2. * AROUND))
                .child(div().flex().w(px(live_w)).h_full().child(self.screen(window, cx)))
                .child(self.device_buttons(window, cx))
                .into_any_element()
        } else {
            let id = id.to_string();
            let pick = div()
                .id(("tile-use", i))
                .m(px(AROUND))
                .cursor_pointer()
                .tooltip(crate::theme::tip_text("Click to use this device".into()))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.select_by_id(&id, cx);
                }))
                .child(screen);
            self.spot(format!("tile-use-{i}"), pick).into_any_element()
        };
        let wide = if selected { live_w + super::layout::TOOLS_W } else { w + 2. * AROUND };
        let name = d.info.name.clone();
        div()
            .id(("tile", i))
            .flex_none()
            .w(px(wide.max(212.)))
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(c(CARD))
            .border_1()
            .border_color(if selected {
                c(ACCENT)
            } else if job.is_some_and(|j| j.status.is_none()) {
                alpha(ACCENT, 0.7)
            } else {
                c(LINE)
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(NAME_H))
                    .px_2()
                    .child(dot(color))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name))
                    .child(div().text_xs().text_color(c(tint)).child(kind))
                    .child(icon_button(
                        ("tile-open", i),
                        "Show this device in its own window",
                        Icon::PopOut,
                        true,
                        cx.listener(move |s, _: &ClickEvent, _, cx| {
                            let ready = s.side_devices().get(i).map(|d| d.info.id.to_string());
                            if let Some(id) = ready {
                                s.select_by_id(&id, cx);
                                s.show_side_by_side(false, cx);
                                s.open_own_window(cx);
                            }
                        }),
                    )),
            )
            .child(div().flex().justify_center().child(screen))
            .child(
                div()
                    .relative()
                    .child(self.part_of("tiles", &format!("words-{i}")))
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h(px(WORDS_H))
                    .justify_center()
                    .px_2()
                    .text_xs()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(div().text_color(c(color)).font_weight(FontWeight::MEDIUM).child(state))
                            .when(job.is_some(), |d| {
                                d.child(div().text_color(c(MUTED)).child(format!("{done} steps passed")))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_color(c(if failed { FAIL } else { MUTED }))
                            .child(step.unwrap_or_default()),
                    ),
            )
            .text_color(c(TEXT))
    }
}
