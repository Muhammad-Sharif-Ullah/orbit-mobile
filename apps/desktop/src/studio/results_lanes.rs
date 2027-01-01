//! The timeline of a saved run: steps, taps, readings and pictures under one another, on one
//! clock, with one line through all of them.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, MouseDownEvent, ObjectFit, PathBuilder, Stateful, canvas, div,
    fill, img, point, prelude::*, px, relative, size,
};
use orbit_core::TouchKind;
use orbit_studio::results::{Curve, Job, Step, app};

use super::Studio;
use super::results_page::time;
use crate::theme::{CARD, FAIL, FAINT, FIELD, LINE, MUTED, TEXT, WARN, alpha, c, step_mark, tip_text};

const GAP: f32 = 8.;
const LANE_H: f32 = 46.;
const SHOTS_H: f32 = 84.;

/// Room for the names at the left and the values at the right.
fn sides(width: f32) -> (f32, f32) {
    if width < 560. { (76., 78.) } else { (98., 82.) }
}

fn part(ms: u64, end: u64) -> f32 {
    (ms as f64 / end.max(1) as f64).clamp(0., 1.) as f32
}

fn touch_word(kind: TouchKind) -> &'static str {
    match kind {
        TouchKind::Tap => "tap",
        TouchKind::DoubleTap => "double tap",
        TouchKind::LongPress => "long press",
        TouchKind::Swipe => "swipe",
    }
}

fn row(sides: (f32, f32), name: &'static str, note: Option<String>, area: AnyElement, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .child(
            div()
                .w(px(sides.0))
                .flex_none()
                .pr_2()
                .flex()
                .flex_col()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(name))
                .children(note.map(|n| div().text_xs().text_color(c(MUTED)).child(n))),
        )
        .child(div().flex_1().min_w_0().child(area))
        .child(div().w(px(sides.1)).flex_none().pl(px(10.)).text_sm().truncate().child(value))
}

fn track(h: f32) -> Div {
    div().relative().h(px(h)).rounded(px(6.)).bg(c(CARD)).overflow_hidden()
}

/// The readings as a filled curve, with the target and what is above it.
pub(super) fn curve_area(curve: &Curve, end: u64) -> AnyElement {
    if let Some(why) = curve.missing.clone() {
        return div()
            .id(curve.lane.label())
            .min_h(px(32.))
            .flex()
            .items_center()
            .px_3()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_dashed()
            .border_color(c(LINE))
            .text_xs()
            .text_color(c(MUTED))
            .child(why)
            .into_any_element();
    }
    let curve = curve.clone();
    let paint = canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            let at = |ms: u64, v: f64| {
                let up = (v / curve.top).clamp(0., 1.) as f32;
                b.origin + point(px(part(ms, end) * w), px(h - 2. - up * (h - 6.)))
            };
            let floor = b.origin.y + px(h);
            for points in curve.parts() {
                let (Some(first), Some(last)) = (points.first(), points.last()) else { continue };
                if points.len() == 1 {
                    let p = at(first.0, first.1);
                    window.paint_quad(fill(
                        gpui::Bounds::new(p - point(px(1.5), px(1.5)), size(px(3.), px(3.))),
                        alpha(TEXT, 0.85),
                    ));
                    continue;
                }
                let mut area = PathBuilder::fill();
                let mut line = PathBuilder::stroke(px(1.5));
                area.move_to(point(at(first.0, 0.).x, floor));
                for (i, (ms, v)) in points.iter().enumerate() {
                    let p = at(*ms, *v);
                    area.line_to(p);
                    if i == 0 { line.move_to(p) } else { line.line_to(p) }
                }
                area.line_to(point(at(last.0, 0.).x, floor));
                area.close();
                if let Ok(p) = area.build() {
                    window.paint_path(p, alpha(TEXT, 0.14));
                }
                if let Ok(p) = line.build() {
                    window.paint_path(p, alpha(TEXT, 0.85));
                }
            }
            if let Some(limit) = curve.limit {
                let y = at(0, limit).y;
                window.paint_quad(fill(
                    gpui::Bounds::new(point(b.origin.x, y), size(b.size.width, px(1.))),
                    alpha(WARN, 0.7),
                ));
                // Where the app was too slow.
                for (ms, v) in curve.points.iter().filter(|p| p.1 > limit) {
                    let p = at(*ms, *v);
                    window
                        .paint_quad(fill(gpui::Bounds::new(point(p.x - px(1.), p.y), size(px(2.), y - p.y)), c(FAIL)));
                }
            }
        },
    )
    .size_full();
    track(LANE_H).child(paint).into_any_element()
}

/// Every reading of one kind, and the value at the shown moment.
pub(super) fn curve_row(curve: &Curve, end: u64, at: u64, width: f32) -> Div {
    let note = curve.missing.is_none().then(|| curve.peak_text());
    let value = curve.at(at).map_or("–".into(), |v| curve.lane.text(v));
    row(sides(width), curve.lane.label(), note, curve_area(curve, end), value)
}

impl Studio {
    /// Mouse down on a thing with its own moment: show it, and drag from there.
    fn grab(
        el: Stateful<Div>,
        cx: &mut Context<Self>,
        go: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        el.cursor_pointer().on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                s.results.dragging = Some((f32::from(ev.position.x), false));
                go(s, cx);
                cx.stop_propagation();
            }),
        )
    }

    fn step_blocks(&self, j: &Job, shown: Option<&str>, lane_w: f32, cx: &mut Context<Self>) -> Div {
        let end = j.end_ms();
        let mut lane = div().relative().h(px(30.));
        let mut drawn = -1.;
        for (i, s) in j.leaves() {
            let from = part(s.at_ms, end);
            let long = part(s.end_ms.unwrap_or(end), end) - from;
            let w = (long * lane_w - 1.).max(3.);
            let left = (from * lane_w).min(lane_w - w);
            let on = shown == Some(s.path.as_str());
            // Too many for the room: those that would lie on one another are left out.
            if left + w <= drawn + 1. && !on && !s.failed() {
                continue;
            }
            drawn = left + w;
            let (mark, role) = step_mark(s.status);
            let took = if s.end_ms.is_some() { time(s.took_ms) } else { "did not end".into() };
            let block = div()
                .id(("run-step", i))
                .absolute()
                .top_0()
                .left(px(left))
                .w(px(w))
                .h_full()
                .rounded(px(4.))
                .bg(alpha(role, if s.failed() { 0.5 } else { 0.34 }))
                .border_1()
                .border_color(if on { c(TEXT) } else { alpha(TEXT, 0.) })
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .when(w >= 9. + 7. * s.path.len() as f32, |d| d.child(s.path.clone()))
                .tooltip(tip_text(format!("{mark} {}. {} ({took})", s.path, s.label).into()));
            lane = lane.child(
                Self::grab(block, cx, move |s, cx| {
                    s.on_open(cx, |o| {
                        if let Some(at) = o.job().map(|j| j.moment_of(i)) {
                            o.go_to(at);
                        }
                    });
                })
                .child(self.mark(format!("run-step-{i}"))),
            );
        }
        lane
    }

    /// The API calls, each as long as it took. A click shows the moment of its answer.
    fn call_lane(&self, j: &Job, step: Option<&Step>, sides: (f32, f32), lane_w: f32, cx: &mut Context<Self>) -> Div {
        let end = j.end_ms();
        let mut lane = track(LANE_H);
        // Calls less than 2 px apart are one block: they could not be told apart, and thousands
        // of blocks would make the page slow.
        for g in app::call_groups(&j.calls, (end as f32 * 2. / lane_w) as u64) {
            let Some(call) = j.calls.get(g.first) else { continue };
            let from = part(g.from_ms, end) * lane_w;
            let w = (part(g.to_ms, end) * lane_w - from).max(4.);
            let role = if g.failed > 0 { FAIL } else { TEXT };
            let mut about = format!("{} at {}", call.short(), time(call.at_ms));
            if g.count > 1 {
                about = format!("{} calls, {} failed\nThe first: {about}", g.count, g.failed);
            }
            let block = div()
                .id(("run-call", g.first))
                .absolute()
                .top(px(12.))
                .bottom(px(12.))
                .left(px(from.min(lane_w - w)))
                .w(px(w))
                .rounded(px(2.))
                .bg(alpha(role, 0.65))
                .tooltip(tip_text(about.into()));
            let at = call.at_ms;
            lane = lane.child(
                Self::grab(block, cx, move |s, cx| s.on_open(cx, |o| o.go_to(at)))
                    .child(self.mark(format!("run-call-{}", g.first))),
            );
        }
        let within = |s: &Step| {
            let until = s.end_ms.unwrap_or(end);
            j.calls.iter().rfind(|c| (s.at_ms..=until).contains(&c.at_ms))
        };
        let value = step.and_then(within).map_or("–".into(), |c| c.result());
        row(sides, "API calls", Some(j.calls.len().to_string()), lane.into_any_element(), value)
    }

    pub(super) fn run_timeline(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let sides = sides(width);
        let lane_w = (width - sides.0 - sides.1).max(80.);
        let Some(o) = &self.results.open else { return div() };
        let Some(j) = o.job() else {
            return div().p_4().text_sm().text_color(c(MUTED)).child("No test ran on this device.");
        };
        let (at, end) = (o.at_ms(), j.end_ms());
        let step = o.step();
        let path = step.map(|s| s.path.clone());
        let steps = self.step_blocks(j, path.as_deref(), lane_w, cx);
        // Taps: thin bars, wide ones for swipes.
        let mut taps = track(LANE_H);
        for (i, t) in j.touches.iter().enumerate() {
            let w = if t.kind == TouchKind::Swipe { 9. } else { 4. };
            taps = taps.child(
                div()
                    .id(("run-touch", i))
                    .absolute()
                    .top(px(12.))
                    .bottom(px(12.))
                    .left(px((part(t.at_ms, end) * lane_w - w / 2.).clamp(0., lane_w - w)))
                    .w(px(w))
                    .rounded(px(1.))
                    .bg(alpha(TEXT, 0.65))
                    .tooltip(tip_text(format!("{} at {}", touch_word(t.kind), time(t.at_ms)).into())),
            );
        }
        let touched = step.and_then(|s| {
            let until = s.end_ms.unwrap_or(end);
            j.touches.iter().rfind(|t| (s.at_ms..=until).contains(&t.at_ms))
        });
        let touched = touched.map_or("–", |t| touch_word(t.kind));
        let mut lanes = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(row(
                sides,
                "Steps",
                None,
                steps.into_any_element(),
                // A long place, as in `teardown.1`, needs the room of the word.
                path.map_or("–".into(), |p| if p.len() > 4 { p } else { format!("step {p}") }),
            ))
            .child(row(sides, "Taps", None, taps.into_any_element(), touched.into()));
        if !j.calls.is_empty() {
            lanes = lanes.child(self.call_lane(j, step, sides, lane_w, cx));
        }
        for curve in &o.curves {
            lanes = lanes.child(curve_row(curve, end, at, width));
        }
        // Where the app crashed, through all lanes.
        let crashes = j.ends.iter().filter(|e| e.crash).enumerate().map(|(i, e)| {
            div()
                .id(("run-crash", i))
                .absolute()
                .top_0()
                .bottom_0()
                .left(px((part(e.at_ms, end) * lane_w - 4.).clamp(0., lane_w - 8.)))
                .w(px(8.))
                .flex()
                .justify_center()
                .child(div().w(px(2.)).h_full().bg(c(FAIL)))
                .tooltip(tip_text(format!("{} at {}", e.how, time(e.at_ms)).into()))
                .child(self.mark("run-crash".into()))
        });
        let crashes: Vec<_> = crashes.collect();
        // The pictures that fit, each at its time.
        let shape = j.shots.iter().find_map(|s| s.screen).map_or(0.46, |s| s.width as f32 / s.height.max(1) as f32);
        let picture_w = (SHOTS_H * shape).clamp(38., 120.);
        let strip = o.strip(lane_w, picture_w);
        let (shot, all) = (o.shot(), j.shots.len());
        let files: Vec<_> =
            strip.iter().map(|(i, x)| (*i, *x, j.shots.get(*i).and_then(|s| s.picture.clone()))).collect();
        let mut shots = div().relative().h(px(SHOTS_H));
        for (i, x, file) in files {
            let picture = file.as_ref().and_then(|f| self.run_picture(f, true, cx));
            let on = shot == Some(i);
            let el = div()
                .id(("run-shot", i))
                .absolute()
                .top_0()
                .left(px(x))
                .w(px(picture_w))
                .h_full()
                .rounded(px(5.))
                .overflow_hidden()
                .border_1()
                .border_color(if on { c(TEXT) } else { c(LINE) })
                .bg(c(FIELD))
                .map(|d| match picture {
                    Some(Some(p)) => {
                        d.child(img(Arc::clone(&p)).size_full().object_fit(ObjectFit::Cover).rounded(px(4.)))
                    }
                    None if file.is_some() => d,
                    _ => d.flex().items_center().justify_center().text_xs().text_color(c(FAINT)).child("none"),
                });
            shots = shots.child(
                Self::grab(el, cx, move |s, cx| s.on_open(cx, |o| o.pick_shot(i)))
                    .child(self.mark(format!("run-shot-{i}"))),
            );
        }
        let count = shot.map_or("–".into(), |i| format!("{} of {all}", i + 1));
        let shots = if all == 0 {
            div().text_xs().text_color(c(MUTED)).child("No pictures were taken.").into_any_element()
        } else {
            shots.into_any_element()
        };
        lanes = lanes.child(row(sides, "Screens", None, shots, count));
        let now = part(at, end);
        let slider = div()
            .relative()
            .h(px(16.))
            .child(div().absolute().top(px(6.)).left_0().w_full().h(px(4.)).rounded_full().bg(c(LINE)))
            .child(div().absolute().top(px(6.)).left_0().w(relative(now)).h(px(4.)).rounded_full().bg(alpha(TEXT, 0.8)))
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px((now * lane_w - 7.).clamp(-2., lane_w - 12.)))
                    .size(px(14.))
                    .rounded_full()
                    .bg(c(TEXT)),
            )
            .child(self.mark("slider".into()));
        let play = div().w(px(sides.0)).flex_none().flex().items_center().child(self.play_button("run-play", cx));
        let play = play.when(sides.0 >= 70., |d| d.child(self.speed_button(cx)));
        lanes = lanes.child(
            div()
                .flex()
                .items_center()
                .child(play)
                .child(div().flex_1().min_w_0().child(slider))
                .child(div().w(px(sides.1)).flex_none()),
        );
        // Where time runs from left to right, for the line and the mouse.
        let over = div().absolute().top_0().bottom(px(12.)).left(px(sides.0)).right(px(sides.1));
        let over = over.child(self.mark("lanes".into())).child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px((now * lane_w - 1.).clamp(0., lane_w - 2.)))
                .w(px(2.))
                .bg(alpha(TEXT, 0.9)),
        );
        let over = over.children(crashes);
        let lanes = lanes.child(over).on_mouse_down(
            MouseButton::Left,
            cx.listener(|s, ev: &MouseDownEvent, _, cx| {
                let x = f32::from(ev.position.x);
                let inside =
                    s.control("lanes").is_some_and(|b| x >= f32::from(b.left()) - 6. && x <= f32::from(b.right()) + 6.);
                if inside {
                    s.results.dragging = Some((x, true));
                    s.scrub_to(x, cx);
                }
            }),
        );
        let scale = row(
            sides,
            "",
            None,
            div()
                .flex()
                .justify_between()
                .text_xs()
                .text_color(c(MUTED))
                .child("0 s")
                .child("Drag to any moment")
                .child(time(end))
                .into_any_element(),
            String::new(),
        );
        div().flex().flex_col().gap_1().child(lanes).child(scale)
    }
}
