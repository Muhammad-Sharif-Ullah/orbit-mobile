//! The other tabs of a saved run: Compare, Steps, Readings, Logs and Network.

use gpui::{
    ClickEvent, Context, Div, FontWeight, SharedString, Stateful, div, img, prelude::*, px, relative, uniform_list,
};
use orbit_runner::perf;
use orbit_studio::results::{Call, Lane, LogLine, Open, Show, Tab, compare, slow_of};

use super::Studio;
use super::results_lanes::curve_row;
use super::results_page::{cell, time};
use crate::controls::{segment, segmented};
use crate::theme::{
    FAIL, FAINT, FIELD, HOVER, LINE, MUTED, SELECTED, TEXT, WARN, alpha, c, card, mono, step_mark, tip_text,
};

/// A list in a tab is at most this high; then it scrolls.
const LIST_H: f32 = 460.;

fn head(text: &'static str) -> Div {
    div().text_xs().text_color(c(MUTED)).child(text)
}

fn note(text: impl Into<gpui::SharedString>) -> Div {
    div().text_sm().text_color(c(MUTED)).child(text.into())
}

/// How deep a step is inside others: `6[2].1` is in one.
fn depth(path: &str) -> usize {
    path.matches('.').count()
}

impl Studio {
    /// A row that shows its step on the timeline's clock.
    fn step_row(&self, id: &'static str, i: usize, path: &str, h: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let shown = self.results.open.as_ref().and_then(|o| o.step()).is_some_and(|s| s.path == path);
        let path = path.to_string();
        div()
            .id((id, i))
            .relative()
            .w_full()
            .h(px(h))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(c(LINE))
            .cursor_pointer()
            .when(shown, |d| d.bg(c(SELECTED)))
            .hover(|s| s.bg(c(HOVER)))
            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.on_open(cx, |o| {
                    let at = o.job().and_then(|j| {
                        let step = j.steps.iter().rposition(|s| s.path == path)?;
                        Some(j.moment_of(step))
                    });
                    if let Some(at) = at {
                        o.go_to(at);
                    }
                })
            }))
            .child(self.mark(format!("{id}-{i}")))
    }

    // ------------------------------------------------------------ Compare

    pub(super) fn run_compare(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const ROW: f32 = 48.;
        let out = div().flex().flex_col().gap_3();
        let Some(o) = &self.results.open else { return out };
        let col = ((width * 0.66) / o.jobs.len().max(1) as f32).clamp(96., 200.);
        let names = o.jobs.iter().map(|j| div().w(px(col)).flex_none().truncate().child(j.name.clone()));
        let header = div()
            .flex()
            .gap_2()
            .px_2()
            .text_xs()
            .text_color(c(MUTED))
            .child(div().flex_1().min_w(px(110.)).child("Step"))
            .children(names);
        let n = o.lines.len();
        let list = uniform_list(
            "run-compare",
            n,
            cx.processor(move |s, range: std::ops::Range<usize>, _window, cx| {
                range.filter_map(|i| s.compare_row(i, ROW, col, cx)).collect::<Vec<_>>()
            }),
        );
        // The same step on every device.
        let path = o.step().map(|s| s.path.clone());
        let shots: Vec<_> = o
            .jobs
            .iter()
            .map(|j| {
                let shot = path.as_deref().and_then(|p| j.shot_of(p)).and_then(|i| j.shots.get(i));
                (j.name.clone(), shot.and_then(|s| s.picture.clone()), shot.and_then(|s| s.missing.clone()))
            })
            .collect();
        let mut row = div().flex().flex_wrap().gap_3();
        for (name, file, missing) in shots {
            let picture = file.as_ref().and_then(|f| self.run_picture(f, false, cx));
            let why = missing.unwrap_or_else(|| "No picture of this step".into());
            row = row.child(
                div().w(px(130.)).flex().flex_col().gap_1().text_xs().child(div().truncate().child(name)).child(
                    match picture.flatten() {
                        Some(p) => img(p).w(px(130.)).rounded(px(8.)).into_any_element(),
                        None => div()
                            .h(px(120.))
                            .p_2()
                            .rounded(px(8.))
                            .bg(c(FIELD))
                            .text_color(c(MUTED))
                            .when(file.is_none(), |d| d.child(why))
                            .into_any_element(),
                    },
                ),
            );
        }
        let wide = 118. + (col + 8.) * self.results.open.as_ref().map_or(0, |o| o.jobs.len()) as f32 + 16.;
        out.child(
            // Many devices: the table goes sideways.
            div().id("compare-table").overflow_x_scroll().child(
                div()
                    .min_w(px(wide))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(header)
                    .child(list.h(px((n as f32 * ROW).min(LIST_H)))),
            ),
        )
        .children(
            path.map(|p| div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("Step {p} on each device"))),
        )
        .child(row)
    }

    fn compare_row(&mut self, i: usize, h: f32, col: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let o = self.results.open.as_ref()?;
        let line = o.lines.get(i)?;
        let scale = compare::scale(&o.lines).max(1);
        let mut row = self.step_row("compare", i, &line.path, h, cx).child(
            div()
                .flex_1()
                .min_w(px(110.))
                .truncate()
                .pl(px(10. * depth(&line.path) as f32))
                .child(format!("{}. {}", line.path, line.label)),
        );
        for (d, took) in line.on.iter().enumerate() {
            let one = div().w(px(col)).flex_none().flex().flex_col().gap(px(3.));
            row = row.child(match took {
                None => one.text_color(c(MUTED)).child("– not run"),
                Some(t) => {
                    let (mark, role) = step_mark(t.status);
                    // Less would read "+0.0 s".
                    let more = line.behind(d).filter(|ms| *ms >= 50).map(|ms| format!("+{}", time(ms)));
                    let part = (t.ms as f32 / scale as f32).min(1.);
                    one.child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .child(div().text_color(c(role)).child(mark))
                            .child(
                                div()
                                    .when(t.failed(), |d| d.text_color(c(FAIL)))
                                    .child(t.time().map_or("did not end".into(), time)),
                            )
                            .children(more.map(|m| div().text_xs().text_color(c(MUTED)).child(m))),
                    )
                    .child(div().h(px(3.)).w_full().rounded_full().bg(alpha(TEXT, 0.08)).child(
                        div().h_full().rounded_full().w(relative(part)).bg(if t.failed() {
                            c(FAIL)
                        } else {
                            alpha(TEXT, 0.45)
                        }),
                    ))
                }
            });
        }
        Some(row)
    }

    // ------------------------------------------------------------ Steps

    pub(super) fn run_steps(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const ROW: f32 = 32.;
        let n = self.results.open.as_ref().and_then(|o| o.job()).map_or(0, |j| j.steps.len());
        if n == 0 {
            return div().child(note("No step ran."));
        }
        let list = uniform_list(
            "run-steps",
            n,
            cx.processor(|s, range: std::ops::Range<usize>, _window, cx| {
                range.filter_map(|i| s.saved_step(i, ROW, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .px_2()
                    .child(head("Step").flex_1())
                    .child(head("Starts at").w(px(70.)))
                    .child(head("Time").w(px(70.))),
            )
            .child(list.h(px((n as f32 * ROW).min(LIST_H))))
    }

    fn saved_step(&mut self, i: usize, h: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let s = self.results.open.as_ref()?.job()?.steps.get(i)?;
        let (mark, role) = step_mark(s.status);
        let took = if s.end_ms.is_some() { time(s.took_ms) } else { "did not end".into() };
        let row = self
            .step_row("step", i, &s.path, h, cx)
            .child(div().w(px(12.)).flex_none().text_color(c(role)).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .pl(px(10. * depth(&s.path) as f32))
                    .child(div().flex_none().max_w(relative(0.7)).truncate().child(format!("{}. {}", s.path, s.label)))
                    .children(s.message.clone().map(|m| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(c(if s.failed() { FAIL } else { MUTED }))
                            .child(m)
                    })),
            )
            .child(div().w(px(70.)).flex_none().text_color(c(MUTED)).child(time(s.at_ms)))
            .child(div().w(px(70.)).flex_none().child(took));
        Some(match s.message.clone() {
            Some(m) => row.tooltip(tip_text(m.into())),
            None => row,
        })
    }

    // ------------------------------------------------------------ Readings

    pub(super) fn run_readings(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const ROW: f32 = 30.;
        let out = div().flex().flex_col().gap_3().text_sm();
        let Some((o, j)) = self.results.open.as_ref().and_then(|o| Some((o, o.job()?))) else { return out };
        let p = &j.perf;
        let memory = |v: Option<u64>| v.map(perf::mb).ok_or_else(|| j.why_not(Lane::Memory));
        let frames = p.frames.map(|f| f.to_string()).ok_or_else(|| j.why_not(Lane::Frames));
        let target = o.target().map_or("Slow frames".into(), |t| format!("Slow frames at {t} FPS"));
        let totals: [(String, _); 10] = [
            ("CPU peak".into(), j.cpu_peak()),
            ("Memory at the start".into(), memory(p.memory_start)),
            ("Memory peak".into(), j.memory_peak()),
            ("Memory at the end".into(), memory(p.memory_end)),
            ("Frames".into(), frames),
            (target, j.slow_frames()),
            ("Average FPS while moving".into(), j.fps()),
            ("Data received".into(), j.received()),
            ("Data sent".into(), j.sent()),
            ("Readings taken".into(), Ok(p.samples.len().to_string())),
        ];
        let w = if width >= 560. { 0.3 } else { 0.46 };
        let totals = totals.into_iter().enumerate().map(|(i, (name, value))| {
            div()
                .w(relative(w))
                .flex()
                .flex_col()
                .child(div().text_xs().text_color(c(MUTED)).child(name))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(cell(("total", i), value)))
        });
        // The same reason is said once, with all it stands for.
        let mut whys: Vec<(String, String)> = Vec::new();
        let why = |c: &orbit_studio::results::Curve| c.missing.clone().or_else(|| j.reason(c.lane.word()));
        for (lane, why) in o.curves.iter().filter_map(|c| Some((c.lane.label(), why(c)?))) {
            match whys.iter_mut().find(|(_, w)| *w == why) {
                Some((lanes, _)) => *lanes = format!("{lanes}, {lane}"),
                None => whys.push((lane.into(), why)),
            }
        }
        let leaks = p.leaks.iter().map(|l| {
            let text =
                format!("Memory grew {} on each of {} passes of step {}", perf::mb(l.per_pass), l.passes, l.path);
            div().text_color(c(WARN)).child(text)
        });
        let n = p.steps.len();
        let out = out
            .child(card().p_3().flex().flex_wrap().gap_3().children(totals))
            .children(
                whys.into_iter()
                    .map(|(lane, why)| div().text_xs().text_color(c(MUTED)).child(format!("{lane}: {why}"))),
            )
            .children(leaks);
        if p.samples.is_empty() || n == 0 {
            return out;
        }
        let list = uniform_list(
            "run-costs",
            n,
            cx.processor(|s, range: std::ops::Range<usize>, _window, cx| {
                range.filter_map(|i| s.cost_row(i, ROW, cx)).collect::<Vec<_>>()
            }),
        );
        let heads = ["CPU peak", "Memory", "Data", "Slow frames"].map(|t| head(t).w(px(76.)));
        out.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().flex().gap_2().px_2().child(head("Each step").flex_1()).children(heads))
                .child(list.h(px((n as f32 * ROW).min(LIST_H)))),
        )
    }

    fn cost_row(&mut self, i: usize, h: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let s = self.results.open.as_ref()?.job()?.perf.steps.get(i)?;
        let change = |v: i64| format!("{}{}", if v < 0 { "−" } else { "+" }, perf::mb(v.unsigned_abs()));
        let values = [
            s.cpu_peak.map(|v| format!("{v:.0}%")),
            s.memory_change.map(change),
            s.bytes.map(perf::bytes),
            s.janky.zip(s.frames).map(|(slow, all)| slow_of(slow, all)),
        ];
        let values = values.map(|v| {
            let none = v.is_none();
            let text = v.unwrap_or_else(|| "–".into());
            div().w(px(76.)).flex_none().truncate().when(none, |d| d.text_color(c(FAINT))).child(text)
        });
        Some(
            self.step_row("cost", i, &s.path, h, cx)
                .child(div().flex_1().min_w_0().truncate().child(format!("{}. {}", s.path, s.label)))
                .children(values),
        )
    }

    // ------------------------------------------------------------ Logs and Network

    pub(super) fn run_logs(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const ROW: f32 = 22.;
        let reading = self.read_app_log(cx);
        let out = div().flex().flex_col().gap_2();
        let Some(o) = &self.results.open else { return out };
        let (n, (show, problems), why) = (o.log_lines.len(), o.shown_lines(), o.log_problem());
        let mut whose = segmented();
        for one in Show::ALL {
            let id = SharedString::from(format!("show-{}", one.label()));
            let el = segment(id.clone(), one == show)
                .child(one.label())
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.on_open(cx, |o| o.show_lines(one, problems))));
            whose = whose.child(self.spot(id.to_string(), el));
        }
        let only = segment("only-problems", problems)
            .child("Only problems")
            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.on_open(cx, |o| o.show_lines(show, !problems))));
        let only = segmented().child(self.spot("only-problems".into(), only));
        let list = uniform_list(
            "run-logs",
            n,
            cx.processor(|s, range: std::ops::Range<usize>, _window, _cx| {
                let lines = s.results.open.as_ref().map_or(&[][..], |o| &o.log_lines[..]);
                range.filter_map(|i| lines.get(i).map(|l| log_line(i, l, ROW))).collect::<Vec<_>>()
            }),
        );
        let empty = match (reading, problems) {
            (true, _) => "Reading the app's log…",
            (false, true) => "No problems in these lines.",
            (false, false) => "No lines.",
        };
        out.child(div().flex().flex_wrap().gap_2().child(whose).child(only))
            .when(n > 0, |d| d.child(card().p_2().child(list.h(px((n as f32 * ROW).min(LIST_H))))))
            .when(n == 0, |d| d.child(note(empty)))
            .children(why.map(|w| note(format!("The app's log: {w}"))))
    }

    pub(super) fn run_network(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let out = div().flex().flex_col().gap_3().text_sm();
        let Some((o, j)) = self.results.open.as_ref().and_then(|o| Some((o, o.job()?))) else { return out };
        let total = |i: usize, name: &'static str, value| {
            div()
                .w(px(150.))
                .flex()
                .flex_col()
                .child(head(name))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(cell(("net", i), value)))
        };
        let heavy = j.perf.heaviest_data(5);
        let heavy = heavy.iter().map(|s| {
            div()
                .flex()
                .gap_2()
                .child(div().w(px(76.)).flex_none().child(perf::bytes(s.bytes.unwrap_or(0))))
                .child(div().flex_1().min_w_0().truncate().child(format!("{}. {}", s.path, s.label)))
        });
        let some = heavy.len() > 0;
        const ROW: f32 = 28.;
        let n = j.calls.len();
        let calls = uniform_list(
            "run-calls",
            n,
            cx.processor(move |s, range: std::ops::Range<usize>, _window, cx| {
                let calls = s.results.open.as_ref().and_then(Open::job).map_or(&[][..], |j| &j.calls);
                range.filter_map(|i| calls.get(i).map(|call| s.call_row(i, call, ROW, width, cx))).collect::<Vec<_>>()
            }),
        );
        let mut servers = div().flex().flex_col();
        for (i, s) in j.servers.iter().enumerate() {
            let when = if s.first_ms == s.last_ms {
                format!("seen at {}", time(s.first_ms))
            } else {
                format!("seen from {} to {}", time(s.first_ms), time(s.last_ms))
            };
            servers = servers.child(
                div()
                    .relative()
                    .flex()
                    .flex_wrap()
                    .gap_x_3()
                    .py(px(3.))
                    .child(div().font_family(mono()).text_xs().child(s.address.clone()))
                    .child(div().text_xs().text_color(c(MUTED)).child(when))
                    .child(self.mark(format!("net-server-{i}"))),
            );
        }
        let no_calls = j.calls.is_empty().then(|| note(j.why_no_calls()));
        let no_servers = if j.servers.is_empty() {
            j.why_no_servers()
        } else {
            "Read once a second: a connection shorter than that can be missed.".into()
        };
        out.child(card().p_3().flex().gap_3().child(total(0, "Data received", j.received())).child(total(
            1,
            "Data sent",
            j.sent(),
        )))
        .children(o.curves.iter().find(|c| c.lane == Lane::Data).map(|c| curve_row(c, j.end_ms(), o.at_ms(), width)))
        .when(some, |d| d.child(head("Steps with the most data")).children(heavy))
        .child(head("API calls the app told of"))
        .when(!j.calls.is_empty(), |d| d.child(card().p_2().child(calls.h(px((n as f32 * ROW).min(LIST_H))))))
        .children(no_calls)
        .child(head("Servers the app was connected to"))
        .when(!j.servers.is_empty(), |d| d.child(card().px_3().py_2().child(servers)))
        .child(note(no_servers))
        .child(note("The data is that of the whole app, not of single calls."))
    }

    /// One API call. A click shows its moment.
    fn call_row(&self, i: usize, call: &Call, h: f32, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let at = call.at_ms;
        let size = |b: Option<u64>| b.map_or("–".into(), perf::bytes);
        let took = call.took();
        let more = format!(
            "{} {}\n{}, took {took}, sent {}, received {}",
            call.method,
            call.url,
            call.result(),
            size(call.sent),
            size(call.received)
        );
        let small = |w: f32, text: String| div().w(px(w)).flex_none().truncate().child(text);
        div()
            .id(("net-call", i))
            .w_full()
            .relative()
            .h(px(h))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|s| s.bg(c(HOVER)))
            .child(small(56., time(at)).text_color(c(FAINT)))
            .child(small(52., call.method.clone()))
            .child(div().flex_1().min_w_0().truncate().child(call.url.clone()))
            .child(small(74., call.result()).when(call.failed(), |d| d.text_color(c(FAIL))))
            .when(width >= 560., |d| d.child(small(60., took)).child(small(70., size(call.received))))
            .tooltip(tip_text(more.into()))
            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.on_open(cx, |o| {
                    o.show(Tab::Timeline);
                    o.go_to(at);
                })
            }))
            .child(self.mark(format!("net-call-{i}")))
    }
}

fn log_line(i: usize, line: &LogLine, h: f32) -> impl IntoElement + use<> {
    let text = line.text.clone();
    div()
        .id(("run-log", i))
        .w_full()
        .h(px(h))
        .flex()
        .items_center()
        .gap_2()
        .font_family(mono())
        .text_xs()
        .child(div().w(px(64.)).flex_none().text_color(c(FAINT)).child(time(line.at_ms)))
        .child(div().w(px(40.)).flex_none().text_color(c(FAINT)).child(if line.app { "app" } else { "orbit" }))
        .child(div().flex_1().min_w_0().truncate().when(line.bad, |d| d.text_color(c(FAIL))).child(text.clone()))
        .tooltip(tip_text(text.into()))
}
