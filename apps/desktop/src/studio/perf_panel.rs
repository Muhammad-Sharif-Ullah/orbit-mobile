//! The Performance strip under the device: the app in front, read about once a second, as four
//! small charts. The numbers and their reasons come from `orbit_studio::perf_view`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{ClickEvent, Context, FontWeight, PathBuilder, SharedString, canvas, div, point, prelude::*, px};
use orbit_studio::perf_view::Measure;

use super::Studio;
use crate::icons::Icon;
use crate::theme::{ACCENT, CARD, FAINT, LINE, MUTED, PASS, Role, TEXT, WARN, c, icon_button, mono, section_title};

/// How often the strip reads the app, and how long one reading may take.
const EVERY: Duration = Duration::from_secs(1);
const LIMIT: Duration = Duration::from_secs(5);

impl Studio {
    pub fn toggle_perf(&mut self, cx: &mut Context<Self>) {
        self.perf_open = !self.perf_open;
        if self.perf_open {
            self.perf.restart();
            self.perf_since = Instant::now();
            self.perf_ticks += 1;
            let generation = self.perf_ticks;
            cx.spawn(async move |this, cx| {
                loop {
                    let go = this.update(cx, |s, cx| {
                        let on = s.perf_open && s.perf_ticks == generation;
                        if on {
                            s.read_perf(cx);
                        }
                        on
                    });
                    if !matches!(go, Ok(true)) {
                        return;
                    }
                    cx.background_executor().timer(EVERY).await;
                }
            })
            .detach();
        }
        cx.notify();
    }

    pub fn perf_open(&self) -> bool {
        self.perf_open
    }

    pub fn perf_samples(&self) -> usize {
        self.perf.samples().len()
    }

    pub fn perf_findings(&self) -> Option<String> {
        self.perf.findings.clone()
    }

    /// One reading of the app in front, unless one is still on its way.
    fn read_perf(&mut self, cx: &mut Context<Self>) {
        if self.perf_busy {
            return;
        }
        let Some(driver) = self.device().map(|d| Arc::clone(&d.driver)) else {
            self.perf.error = Some("No device".into());
            return;
        };
        let app = self.front_app();
        self.perf.follow(app.clone());
        let Some(app) = app else {
            self.perf.error = Some("Open an app on the device to measure it".into());
            cx.notify();
            return;
        };
        self.perf_busy = true;
        let at = self.perf_since.elapsed();
        let task = self.rt.spawn(async move { tokio::time::timeout(LIMIT, driver.app_stats(&app)).await });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.perf_busy = false;
                match r {
                    Ok(Ok(Ok(stats))) => s.perf.add(at, stats),
                    Ok(Ok(Err(e))) => s.perf.error = Some(e.to_string()),
                    Ok(Err(_)) => s.perf.error = Some("the device took too long to answer; it may be busy".into()),
                    Err(e) => s.perf.error = Some(format!("the reading stopped: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn perf_strip(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.perf.app().unwrap_or("no app").to_string();
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(section_title("PERFORMANCE"))
            .child(div().flex_1().min_w_0().truncate().text_xs().font_family(mono()).text_color(c(FAINT)).child(app))
            .child(
                icon_button(
                    "perf-close",
                    "Hide performance",
                    Icon::Close,
                    true,
                    cx.listener(|s, _: &ClickEvent, _, cx| s.toggle_perf(cx)),
                )
                .size(px(22.)),
            );
        // One row of four; two rows only when the device panel is very narrow.
        let per_row = if width >= 640. { 4 } else { 2 };
        // A name and its number need 130 px to stand on one line.
        let narrow = width < 340.;
        let problem = self.perf.error.clone().map(|e| div().text_xs().text_color(c(WARN)).child(e));
        let tiles = Measure::ALL.map(|m| self.perf_tile(m, narrow));
        let mut grid = div().flex().flex_col().gap_1p5();
        let mut tiles = tiles.into_iter();
        for _ in 0..(4 / per_row) {
            grid = grid.child(div().flex().gap_1p5().children(tiles.by_ref().take(per_row)));
        }
        let findings = self.perf.findings.as_ref().map(|f| {
            div().flex().flex_col().gap_1().pt_1().child(section_title("LAST RUN")).children(
                f.lines().take(8).enumerate().map(|(i, l)| {
                    let leak = l.contains("possible leak");
                    div()
                        .text_xs()
                        .font_family(mono())
                        .truncate()
                        .id(("finding", i))
                        .tooltip(crate::theme::tip_text(l.trim().to_string().into()))
                        .text_color(c(if leak { WARN } else { MUTED }))
                        .child(SharedString::from(l.trim().to_string()))
                }),
            )
        });
        div()
            .id("perf-strip")
            .relative()
            .child(self.room("perf"))
            .flex()
            .flex_col()
            .gap_1p5()
            .mx_3()
            .mb_3()
            .px_2()
            .py_1p5()
            .rounded_lg()
            .border_1()
            .border_color(c(LINE))
            .bg(c(CARD))
            .flex_none()
            // The device keeps its part of a short window; the rest is a scroll away.
            .max_h(gpui::relative(0.55))
            .child(header)
            .child(
                div()
                    .id("perf-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().gap_1p5().children(problem).child(grid).children(findings)),
            )
    }

    /// `narrow`: the number under the name, beside its line.
    fn perf_tile(&self, m: Measure, narrow: bool) -> impl IntoElement {
        let (value, under) = self.perf.now(m);
        let series = self.perf.series(m);
        let growing = m == Measure::Memory && self.perf.growing();
        let color: Role = match m {
            Measure::Memory if growing => WARN,
            Measure::Frames => PASS,
            _ => ACCENT,
        };
        let under = match &series {
            Err(why) => why.clone(),
            Ok(_) if growing => "keeps growing".into(),
            Ok(_) => under,
        };
        let values = series.unwrap_or_default();
        let line = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if values.len() < 2 {
                    return;
                }
                let (lo, hi) = values.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
                // A flat line sits in the middle; CPU and frames start from zero.
                let lo = if matches!(m, Measure::Cpu | Measure::Frames | Measure::Data) { 0. } else { lo };
                let span = (hi - lo).max(f32::EPSILON);
                let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                // A minute fills the width; after that the line scrolls left.
                let step = w / (values.len().max(60) as f32 - 1.);
                let x0 = w - step * (values.len() as f32 - 1.);
                let at = |i: usize, v: f32| {
                    let y = if (hi - lo).abs() < f32::EPSILON { h / 2. } else { h - 2. - (v - lo) / span * (h - 4.) };
                    bounds.origin + point(px(x0 + step * i as f32), px(y))
                };
                // A soft area under the line, then the line.
                let mut area = PathBuilder::fill();
                area.move_to(bounds.origin + point(px(x0), px(h)));
                for (i, v) in values.iter().enumerate() {
                    area.line_to(at(i, *v));
                }
                area.line_to(bounds.origin + point(px(x0 + step * (values.len() as f32 - 1.)), px(h)));
                area.close();
                if let Ok(p) = area.build() {
                    window.paint_path(p, crate::theme::alpha(color, 0.18));
                }
                let mut path = PathBuilder::stroke(px(1.5));
                for (i, v) in values.iter().enumerate() {
                    if i == 0 { path.move_to(at(i, *v)) } else { path.line_to(at(i, *v)) }
                }
                if let Ok(p) = path.build() {
                    window.paint_path(p, c(color));
                }
            },
        )
        .w_full()
        .h(px(18.));
        // Compact: name and value on one line, the last minute under it, the detail on hover.
        let warn = growing;
        let number = div()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .font_family(mono())
            .text_color(c(if value == "—" { FAINT } else { TEXT }))
            .child(value);
        let (beside, below) = if narrow { (None, Some(number)) } else { (Some(number), None) };
        div()
            .id(m.title())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(crate::theme::alpha(TEXT, 0.03))
            .border_1()
            .border_color(c(if warn { WARN } else { LINE }))
            .tooltip(crate::theme::tip_text(under.clone().into()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        crate::icons::icon(
                            match m {
                                Measure::Cpu => Icon::Cpu,
                                Measure::Memory => Icon::Memory,
                                Measure::Data => Icon::Transfer,
                                Measure::Frames => Icon::Frames,
                            },
                            12.,
                        )
                        .text_color(c(color)),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(c(MUTED))
                            .child(self.part_of("perf", m.title()))
                            .child(m.title()),
                    )
                    .children(beside),
            )
            .child(div().flex().items_center().gap_1p5().children(below).child(div().flex_1().min_w_0().child(line)))
    }
}
