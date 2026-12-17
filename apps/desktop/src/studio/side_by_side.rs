//! Every ready device next to each other, with its live picture and the step it is on, and the
//! choice of what a run does there: the same flows on every device, or split between them.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    ClickEvent, Context, FontWeight, Image, ImageFormat, ImageSource, RenderImage, Window, div, img, prelude::*, px,
};
use orbit_core::{DeviceId, StepStatus};
use orbit_scheduler::{DeviceSlot, Strategy};

use super::{Studio, hash_bytes};
use crate::icons::Icon;
use crate::theme::{
    ACCENT, ACCENT_FILL, CARD, FAIL, FAINT, HOVER, Kind, LINE, MUTED, ON_ACCENT, SELECTED, TEXT, alpha, button,
    button_icon, c, dot, fixed, flow_color, icon_button, section_title,
};

#[derive(Default)]
pub(super) struct Side {
    pub open: bool,
    /// Share the chosen flows out between the devices instead of running all on each.
    pub split: bool,
    /// The flows to run; empty: the open one.
    pub chosen: BTreeSet<PathBuf>,
    /// The newest picture per device (the selected one's is `Studio::image`).
    pictures: HashMap<DeviceId, (Arc<RenderImage>, u64)>,
    /// Picture loops of an earlier round stop when this changed.
    round: u64,
}

impl Studio {
    pub fn is_side_by_side(&self) -> bool {
        self.side.open
    }

    pub fn show_side_by_side(&mut self, on: bool, cx: &mut Context<Self>) {
        if on {
            self.close_own_window(cx);
            self.page = super::Page::Explorer;
        }
        self.side.open = on;
        self.watch_side(cx);
        cx.notify();
    }

    fn side_devices(&self) -> Vec<&DeviceSlot> {
        self.devices.iter().filter(|d| d.info.status.is_online()).collect()
    }

    /// Start a picture loop per ready device, or end them all.
    pub(super) fn watch_side(&mut self, cx: &mut Context<Self>) {
        self.side.round += 1;
        let ids: Vec<DeviceId> = self.side_devices().iter().map(|d| d.info.id.clone()).collect();
        let gone: Vec<DeviceId> =
            self.side.pictures.keys().filter(|id| !self.side.open || !ids.contains(id)).cloned().collect();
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
                        let format = match frame.format {
                            orbit_driver::FrameFormat::Png => ImageFormat::Png,
                            orbit_driver::FrameFormat::Jpeg => ImageFormat::Jpeg,
                        };
                        let svg = cx.update(|cx| cx.svg_renderer());
                        let decode = cx
                            .background_executor()
                            .spawn(async move { Image::from_bytes(format, frame.bytes).to_image_data(svg) });
                        if let Ok(picture) = decode.await {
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
        let paths: Vec<PathBuf> = if self.side.chosen.is_empty() {
            vec![self.doc.path().to_path_buf()]
        } else {
            self.side.chosen.iter().cloned().collect()
        };
        let strategy = if self.side.split { Strategy::Shard } else { Strategy::Replicate };
        self.start_run(paths, true, strategy, 0, cx);
    }

    /// Choose flows for the next run there (self-test).
    pub fn choose_side(&mut self, paths: Vec<PathBuf>, split: bool) {
        self.side.chosen = paths.into_iter().collect();
        self.side.split = split;
    }

    pub(super) fn side_by_side(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let devices = self.side_devices();
        let running = self.run_cancel.is_some();
        let count = devices.len();
        let choice = |id: &'static str, title: &'static str, hint: &'static str, split: bool| {
            let on = self.side.split == split;
            div()
                .id(id)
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
                    s.side.split = split;
                    cx.notify();
                }))
        };
        let mut files = div().id("side-files").flex().flex_col().flex_1().min_h_0().overflow_y_scroll();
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
                        cx.notify();
                    })),
            );
        }
        let label = format!("Run on {count} device{}", if count == 1 { "" } else { "s" });
        let panel = div()
            .w(px(230.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .p_3()
            .border_r_1()
            .border_color(c(LINE))
            .child(section_title("HOW TO RUN"))
            .child(choice("same", "Same tests on every device", "Finds problems on one screen or system", false))
            .child(choice("split", "Split tests between devices", "Finishes many tests sooner", true))
            .child(section_title("TESTS"))
            .child(files)
            .child(if running {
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
            });
        let mut tiles = div().id("tiles").flex().flex_1().min_w_0().min_h_0().gap_3().p_3().overflow_x_scroll();
        for (i, d) in devices.iter().enumerate() {
            tiles = tiles.child(self.tile(i, d, window, cx));
        }
        if count == 0 {
            tiles =
                tiles.child(div().text_color(c(MUTED)).child("No device is ready. Connect one, or start a simulator."));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(38.))
                    .px_3()
                    .flex_none()
                    .bg(c(CARD))
                    .border_b_1()
                    .border_color(c(LINE))
                    .child(div().flex_1().child(format!("{count} device{} ready", if count == 1 { "" } else { "s" })))
                    .child(button(
                        "one-device",
                        "Back to one device",
                        Kind::Secondary,
                        true,
                        cx.listener(|s, _: &ClickEvent, _, cx| s.show_side_by_side(false, cx)),
                    )),
            )
            .child(div().flex().flex_1().min_h_0().child(panel).child(tiles))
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
        // The room under the toolbar, the headers and the bottom panel.
        let bottom = if self.sizes.bottom_open { self.sizes.bottom + super::layout::SPLIT_W } else { 42. };
        let h = (f32::from(window.viewport_size().height)
            - crate::window::BAR_H
            - super::layout::STATUS_H
            - 2. * super::layout::PAD
            - 38.
            - bottom
            - 24.
            - 34.
            - 46.)
            .max(140.);
        let aspect = picture.as_ref().map_or(0.46, |p| {
            let s = p.size(0);
            i32::from(s.width) as f32 / (i32::from(s.height).max(1)) as f32
        });
        let w = h * aspect;
        let marks = self.pointers.get(id).and_then(|(p, screen)| {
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
                .p_3()
                .text_xs()
                .text_center()
                .text_color(c(MUTED))
                .child("No picture yet"),
        };
        let name = d.info.name.clone();
        div()
            .id(("tile", i))
            .flex_none()
            .w(px(w.max(190.) + 22.))
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(c(CARD))
            .border_1()
            .border_color(if job.is_some_and(|j| j.status.is_none()) { alpha(ACCENT, 0.7) } else { c(LINE) })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(34.))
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
            .child(div().flex().justify_center().child(screen.children(marks.into_iter().flatten())))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h(px(46.))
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
