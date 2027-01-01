//! The bottom panel: Output (run log and messages), Test Steps (each step's result) and
//! Results (summary and per-device results). It can be folded away to give the phone room.

use std::time::Instant;

use gpui::{
    ClickEvent, ClipboardItem, Context, Div, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    SharedString, Stateful, Window, div, prelude::*, px,
};
use orbit_core::{FlowStatus, StepStatus};
use orbit_studio::timing;

use super::{BottomTab, Studio};
use crate::controls::{segment, segmented};
use crate::theme::{
    ACCENT, CARD, FAIL, FAINT, LINE, MENU, MUTED, PASS, Role, TEXT, alpha, c, dot, empty_state, flow_color,
    icon_button, mono, pill, section_title, step_mark,
};

impl Studio {
    /// `room`: how wide it is.
    pub(super) fn bottom_panel(&self, room: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |t: BottomTab, label: String, id: &'static str| {
            let active = self.bottom == t && self.sizes.bottom_open;
            segment(id, active).child(label).on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                if s.bottom == t {
                    s.sizes.bottom_open = !s.sizes.bottom_open;
                    s.save_panels();
                } else {
                    s.bottom = t;
                    if t == BottomTab::Output {
                        s.follow_output.set(true);
                        s.panel_scrolled.set(false);
                    }
                    s.picked_rows.clear();
                    s.sizes.bottom_open = true;
                }
                cx.notify();
            }))
        };
        let failed =
            self.step_status.iter().filter(|s| matches!(s, Some(StepStatus::Failed | StepStatus::Error))).count();
        let width = f32::from(self.panel_w.get());
        let narrow = width > 0. && width < if failed > 0 { 390. } else { 320. };
        let steps_label = match (failed, narrow) {
            (0, false) => "Test Steps".to_string(),
            (0, true) => "Steps".to_string(),
            (n, false) => format!("Test Steps ({n} failed)"),
            (n, true) => format!("Steps ✗{n}"),
        };
        let tools = div()
            .flex()
            .flex_none()
            .items_center()
            .when(self.sizes.bottom_open, |d| {
                let text = self.panel_text();
                d.child(
                    icon_button(
                        "copy-panel",
                        "Copy everything in this tab",
                        crate::icons::Icon::Copy,
                        !text.is_empty(),
                        cx.listener(|s, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(s.panel_text()));
                            s.status = match s.bottom {
                                BottomTab::Output => "copied the output",
                                BottomTab::Steps => "copied the test steps",
                                BottomTab::Results => "copied the results",
                            }
                            .into();
                            cx.notify();
                        }),
                    )
                    .relative()
                    .child(self.part_of("panel", "copy")),
                )
            })
            .when(self.bottom == BottomTab::Output && self.sizes.bottom_open, |d| {
                d.child(icon_button(
                    "clear-log",
                    "Clear output",
                    crate::icons::Icon::Close,
                    !self.log.is_empty(),
                    cx.listener(|s, _: &ClickEvent, _, cx| {
                        s.log.clear();
                        s.picked_rows.clear();
                        cx.notify();
                    }),
                ))
            });
        // With little room they get a line of their own.
        let (beside, below) = if narrow { (None, Some(tools)) } else { (Some(tools), None) };
        let measure = {
            let width = std::rc::Rc::clone(&self.panel_w);
            gpui::canvas(
                move |b, window, _| {
                    if width.replace(b.size.width) != b.size.width {
                        // This frame was laid out for the width before.
                        window.on_next_frame(|window, _| window.refresh());
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        let header = div()
            .flex()
            .items_center()
            .h(px(40.))
            .pl_2()
            .flex_none()
            .pr_2()
            .border_b_1()
            .border_color(c(LINE))
            .relative()
            .child(self.room("panel"))
            .child(measure)
            .child(
                segmented()
                    .child(tab(BottomTab::Output, "Output".into(), "bt-output"))
                    .child(tab(BottomTab::Steps, steps_label, "bt-steps"))
                    .child(tab(BottomTab::Results, "Results".into(), "bt-results")),
            )
            .child(div().flex_1())
            .children(beside)
            .child(
                icon_button(
                    "fold-bottom",
                    "Show or hide this panel",
                    if self.sizes.bottom_open { crate::icons::Icon::ChevronDown } else { crate::icons::Icon::ArrowUp },
                    true,
                    cx.listener(|s, _: &ClickEvent, _, cx| {
                        s.sizes.bottom_open = !s.sizes.bottom_open;
                        s.save_panels();
                        cx.notify();
                    }),
                )
                .relative()
                .child(self.part_of("panel", "fold")),
            );
        // When open, the splitter above draws the edge.
        let mut panel = crate::theme::card()
            .overflow_hidden()
            .flex()
            .flex_col()
            .flex_none()
            .when(!self.sizes.bottom_open, |d| d.mt(px(super::layout::SPLIT_W)))
            .child(header)
            .when(self.sizes.bottom_open, |d| {
                d.children(below.map(|tools| div().flex().flex_none().justify_end().px_2().pt_1().child(tools)))
            });
        if self.sizes.bottom_open {
            let body = match self.bottom {
                BottomTab::Output => self.output(cx).into_any_element(),
                BottomTab::Steps => self.step_results(cx).into_any_element(),
                BottomTab::Results => {
                    if self.run.jobs.is_empty() && self.run_cancel.is_none() {
                        empty_state(crate::icons::Icon::Play, "No results yet", "Press Run Test to run the open flow.")
                            .into_any_element()
                    } else {
                        let lists = div()
                            .flex()
                            .items_start()
                            .gap_4()
                            .child(div().flex_none().child(self.run_summary()))
                            .child(div().flex_1().min_w_0().child(self.runs(cx)));
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(self.last_devices(room - 18., cx))
                            .child(lists)
                            .into_any_element()
                    }
                }
            };
            // Another tab begins at its top, not where the one before was scrolled to.
            if self.panel_shown.replace(self.bottom) != self.bottom && self.bottom != BottomTab::Output {
                self.panel_scroll.set_offset(gpui::point(px(0.), px(0.)));
            }
            if self.bottom == BottomTab::Output {
                // Also after the panel changed size: longer or shorter lines move the end.
                if self.panel_scrolled.take() {
                    let below = self.panel_scroll.max_offset().y + self.panel_scroll.offset().y;
                    self.follow_output.set(below < px(40.));
                }
                if self.follow_output.get() {
                    self.panel_scroll.scroll_to_bottom();
                }
            }
            panel = panel.h(px(self.bottom_h.get())).child(
                div()
                    .id("bottom-body")
                    .track_scroll(&self.panel_scroll)
                    .on_scroll(cx.listener(|s, _, _, cx| {
                        s.panel_scrolled.set(true);
                        cx.notify();
                    }))
                    .track_focus(&self.panel_focus)
                    .on_key_down(cx.listener(Self::on_panel_key))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .child(body),
            );
        }
        panel
    }

    /// The open tab as plain text, for the Copy button.
    pub fn panel_text(&self) -> String {
        if self.bottom == BottomTab::Output {
            return self
                .log
                .iter()
                .map(|l| {
                    let secs = l.at.as_secs();
                    format!("{:02}:{:02}  {}\n", secs / 60, secs % 60, l.text)
                })
                .collect();
        }
        self.panel_rows().into_iter().map(|r| r + "\n").collect()
    }

    /// The open tab's rows as they are copied one by one.
    pub fn panel_rows(&self) -> Vec<String> {
        match self.bottom {
            BottomTab::Output => self.log.iter().map(|l| l.text.trim_start().to_string()).collect(),
            BottomTab::Steps => (0..self.doc.step_count().unwrap_or(0))
                .map(|i| {
                    let status = self.step_status.get(i).copied().flatten();
                    let mark = if status.is_some() { step_mark(status).0 } else { "○" };
                    let step = self.doc.step_text(i).unwrap_or_default();
                    let took = self.times.get(i).filter(|t| !t.is_running());
                    let took =
                        took.map(|t| format!(" ({})", timing::text(t.elapsed(Instant::now())))).unwrap_or_default();
                    format!("{mark} {} {}{took}", i + 1, step.trim_end().replace('\n', "\n    "))
                })
                .collect(),
            BottomTab::Results => self.run.report(|id| self.device_name(id)).lines().map(String::from).collect(),
        }
    }

    /// Copy the picked rows; false when nothing is picked.
    pub fn copy_picked(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.picked_rows.text(&self.panel_rows());
        if text.is_empty() {
            return false;
        }
        let n = text.lines().count();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status = format!("copied {n} line{}", if n == 1 { "" } else { "s" });
        cx.notify();
        true
    }

    fn on_panel_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "c" if m.platform || m.control => {
                self.copy_picked(cx);
            }
            "a" if m.platform || m.control => self.picked_rows.all(self.panel_rows().len()),
            "escape" => self.picked_rows.clear(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A row that can be picked (click, shift-click, drag) and copied (⌘C or its button).
    fn row(&self, i: usize, content: impl IntoElement, cx: &mut Context<Self>) -> Stateful<Div> {
        let group = SharedString::from(format!("row-{i}"));
        let picked = self.picked_rows.contains(i);
        div()
            .id(("panel-row", i))
            .group(group.clone())
            .relative()
            .pl_2()
            .pr_6()
            .rounded_sm()
            .bg(if picked { alpha(ACCENT, 0.28) } else { alpha(ACCENT, 0.0) })
            .when(!picked, |d| d.hover(|s| s.bg(alpha(TEXT, 0.05))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseDownEvent, window, cx| {
                    s.panel_focus.focus(window, cx);
                    s.picked_rows.click(i, ev.modifiers.shift);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |s, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) && s.drag.is_none() && !s.picked_rows.contains(i) {
                    s.picked_rows.drag(i);
                    cx.notify();
                }
            }))
            .child(content)
            .child(
                div()
                    .id(("copy-row", i))
                    .absolute()
                    .right(px(2.))
                    .top(px(0.))
                    .px_1()
                    .rounded_sm()
                    .bg(c(MENU))
                    .cursor_pointer()
                    .opacity(0.)
                    .group_hover(group, |s| s.opacity(1.))
                    .child(crate::icons::icon(crate::icons::Icon::Copy, 12.).text_color(c(TEXT)))
                    .tooltip(crate::theme::tip("Copy this line"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                        s.picked_rows.click(i, false);
                        s.copy_picked(cx);
                    })),
            )
    }

    /// A device's name, also when it was turned off after the last run; its id when it never had one.
    pub(super) fn device_name(&self, id: &orbit_core::DeviceId) -> String {
        self.devices.iter().find(|d| d.info.id == *id).map_or_else(
            || self.last_run.names.get(id).cloned().unwrap_or_else(|| id.to_string()),
            |d| d.info.name.clone(),
        )
    }

    fn output(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(self.panel_w.get());
        let mut col = div().flex().flex_col().font_family(mono()).text_xs();
        if self.log.is_empty() {
            return col.child(div().text_color(c(FAINT)).child("Messages and run progress appear here."));
        }
        // Newest last, like a terminal; only the tail is drawn.
        let start = self.log.len().saturating_sub(300);
        for (i, line) in self.log.iter().enumerate().skip(start) {
            let secs = line.at.as_secs();
            // In a narrow panel "Show in folder" goes under its line.
            let under = width > 0. && width < 480.;
            let content = div()
                .flex()
                .gap_3()
                .py(px(1.))
                .child(div().flex_none().text_color(c(FAINT)).child(format!("{:02}:{:02}", secs / 60, secs % 60)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .when(under, |d| d.flex_col())
                        .when(!under, |d| d.gap_3())
                        .child(
                            div()
                                .when(!under, |d| d.flex_1())
                                .min_w_0()
                                .text_color(c(line.color))
                                .child(message(i, line, cx)),
                        )
                        .children(line.files.first().map(|(_, file)| {
                            let file = file.clone();
                            div()
                                .id(("show-saved", i))
                                .flex_none()
                                .cursor_pointer()
                                .text_color(c(FAINT))
                                .hover(|s| s.text_color(c(TEXT)))
                                .child("Show in folder")
                                .on_click(move |_, _, cx| cx.reveal_path(&file))
                        })),
                );
            col = col.child(self.row(i, content, cx));
        }
        col
    }

    fn step_results(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.doc.step_count().unwrap_or(0);
        let mut col = div().flex().flex_col().gap(px(1.));
        if n == 0 {
            return col.child(empty_state(
                crate::icons::Icon::Record,
                "No steps yet",
                "Record on the phone to add steps.",
            ));
        }
        for i in 0..n {
            let text = self.doc.step_text(i).unwrap_or_default();
            let first = text.lines().next().unwrap_or("").to_string();
            let status = self.step_status.get(i).copied().flatten();
            let (mark, color) = step_mark(status);
            let selected = self.selected_step == Some(i);
            let took = self.times.get(i).map(|t| timing::text(t.elapsed(Instant::now()))).unwrap_or_default();
            let content = div()
                .flex()
                .items_center()
                .gap_3()
                .h(px(24.))
                .child(
                    div()
                        .w(px(16.))
                        .text_color(c(if status.is_some() { color } else { LINE }))
                        .child(if status.is_some() { mark } else { "○" }),
                )
                .child(div().w(px(24.)).text_xs().text_color(c(FAINT)).child(format!("{}", i + 1)))
                .child(div().flex_1().min_w_0().font_family(mono()).text_xs().truncate().child(first))
                .child(div().text_xs().text_color(c(if status.is_some() { color } else { FAINT })).child(
                    match status {
                        Some(s) => format!("{s:?}").to_lowercase(),
                        None => "not run".into(),
                    },
                ))
                .child(div().w(px(64.)).pr_4().flex().justify_end().text_xs().text_color(c(MUTED)).child(took));
            let row =
                self.row(i, content, cx).cursor_pointer().when(selected, |d| d.border_l_2().border_color(c(ACCENT)));
            col = col.child(row.on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.go_to_step(i, cx))));
        }
        col
    }

    /// Big result of the last run, like a test runner's summary.
    fn run_summary(&self) -> impl IntoElement {
        let mut card = div().flex().flex_col();
        if self.run.jobs.is_empty() && self.run_cancel.is_none() {
            return card;
        }
        let running = self.run_cancel.is_some();
        let failed = self.run.count(FlowStatus::Failed) + self.run.count(FlowStatus::Error);
        let passed = self.run.count(FlowStatus::Passed) + self.run.count(FlowStatus::Flaky);
        let (glyph, color, title) = if running {
            ("◌", ACCENT, format!("Running {}/{}", self.run.done(), self.run.total_jobs.max(1)))
        } else if failed > 0 {
            ("✕", FAIL, "Run failed".to_string())
        } else if passed > 0 {
            ("✓", PASS, "Run passed".to_string())
        } else {
            ("–", MUTED, "Run stopped".to_string())
        };
        let steps = self.step_status.len();
        let ok = self.step_status.iter().filter(|s| **s == Some(StepStatus::Passed)).count();
        let bad = self.step_status.iter().filter(|s| matches!(s, Some(StepStatus::Failed | StepStatus::Error))).count();
        let not_run = self.step_status.iter().filter(|s| s.is_none()).count();
        let stat = |label: &'static str, v: usize, col: Role| {
            div()
                .flex()
                .flex_col()
                .child(div().text_xs().text_color(c(MUTED)).child(label))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(c(col)).child(v.to_string()))
        };
        card = card
            .p_3()
            .gap_3()
            .rounded_xl()
            .bg(alpha(color, 0.08))
            .border_1()
            .border_color(alpha(color, 0.35))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(34.))
                            .rounded_full()
                            .bg(c(color))
                            .text_color(c(MENU))
                            .font_weight(FontWeight::BOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(glyph),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(c(color)).child(title))
                            .child(div().text_xs().text_color(c(MUTED)).child(format!(
                                "{} device(s) · {passed} passed · {failed} failed",
                                self.run.total_jobs
                            ))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_6()
                    .child(stat("Steps", steps, TEXT))
                    .child(stat("Passed", ok, PASS))
                    .child(stat("Failed", bad, if bad > 0 { FAIL } else { MUTED }))
                    .child(stat("Not run", not_run, MUTED)),
            );
        card
    }

    fn runs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div().flex().flex_col().gap_2();
        if self.run.jobs.is_empty() {
            return col;
        }
        col = col.child(section_title("RESULTS PER DEVICE"));
        for j in self.run.jobs.iter().rev().take(20) {
            let label = j.status.map_or("running", |s| s.label());
            let color = flow_color(j.status);
            let name = self.device_name(&j.device);
            let mut row = div().flex().flex_col().gap_1().px_3().py_2().rounded_lg().bg(c(CARD)).child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(dot(color))
                    .child(div().flex_1().min_w_0().truncate().child(format!("{} · {name}", j.flow)))
                    .when(j.status.is_some(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(c(MUTED))
                                .child(format!("{:.1} s", j.duration_ms as f64 / 1000.0)),
                        )
                    })
                    .child(pill(label, color)),
            );
            if let Some(s) = j.failed_step() {
                let what = format!("Failed at step {}: {}", s.path, s.label);
                row = row.child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(c(FAIL)).child(what));
            }
            if let Some(m) = j.reason(&name) {
                row = row.child(div().w_full().min_w_0().text_xs().text_color(c(MUTED)).child(m));
            }
            col = col.child(row);
        }
        col = col.child(section_title("STEP BY STEP"));
        for (i, line) in self.panel_rows().into_iter().enumerate() {
            let color = match line.trim_start().chars().next() {
                Some('✓') => PASS,
                Some('✕') => FAIL,
                _ if line.starts_with("      ") => FAIL,
                _ => MUTED,
            };
            let text = div().font_family(mono()).text_xs().pr_4().text_color(c(color));
            let indent = line.len() - line.trim_start().len();
            let content = text.pl(px(indent as f32 * 6.)).child(line.trim_start().to_string());
            col = col.child(self.row(i, content, cx));
        }
        col
    }
}

/// A message; the saved files in it open with a click.
fn message(i: usize, line: &super::LogLine, cx: &mut Context<Studio>) -> gpui::AnyElement {
    if line.files.is_empty() {
        return line.text.clone().into_any_element();
    }
    let link = gpui::HighlightStyle {
        color: Some(c(ACCENT)),
        underline: Some(gpui::UnderlineStyle { thickness: px(1.), ..Default::default() }),
        ..Default::default()
    };
    let (ranges, files): (Vec<_>, Vec<_>) = line.files.iter().cloned().unzip();
    let text = gpui::StyledText::new(line.text.clone()).with_highlights(ranges.iter().map(|r| (r.clone(), link)));
    let studio = cx.weak_entity();
    gpui::InteractiveText::new(("message", i), text)
        .on_click(ranges, move |n, _, cx| {
            if let Some(file) = files.get(n) {
                let _ = studio.update(cx, |s, cx| s.open_saved(file, cx));
            }
        })
        .into_any_element()
}
