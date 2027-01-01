//! The saved runs of the project, in the sidebar while the Analytics page is open.

use std::path::PathBuf;

use gpui::{ClickEvent, Context, FontWeight, SharedString, div, prelude::*, px};
use orbit_studio::results::{Shelf, Tone, outcome};

use super::Studio;
use super::devices_page::tick_box;
use super::waking::running_dot;
use crate::theme::{ACCENT, FAIL, FAINT, HOVER, Kind, LINE, MUTED, PASS, SELECTED, button, c, tip};

impl Studio {
    /// `inside`: on the page itself, in a narrow window.
    pub(super) fn runs_list(&self, inside: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let r = &self.results;
        let shown = r.open.as_ref().map(|o| &o.dir);
        let mut rows = div().id("runs").flex().flex_col().gap(px(2.)).flex_1().min_h_0().overflow_y_scroll();
        rows = rows.track_scroll(&r.list_scroll);
        for (i, saved) in r.shelf.runs().enumerate() {
            let dir = saved.dir.clone();
            let (text, tone) = outcome(&saved.run, saved.interrupted);
            let role = match tone {
                Tone::Good => PASS,
                Tone::Bad => FAIL,
                Tone::Running => ACCENT,
                Tone::Plain => MUTED,
            };
            let devices = match &saved.run.devices[..] {
                [one] => format!(", {}", one.name),
                _ => String::new(),
            };
            let mut about = format!("{}{devices}", crate::when::local(&saved.run.started));
            let mut more = orbit_runner::perf::bytes(saved.bytes);
            if saved.run.duration_ms > 0 {
                more = format!("{}, {more}", super::results_page::time(saved.run.duration_ms));
            }
            if !saved.run.keep {
                more += ", not kept";
            }
            if inside {
                about = format!("{about}, {more}");
            }
            let busy = Shelf::busy(saved);
            let tick = div()
                .id(("run-tick", i))
                .p(px(4.))
                .mt(px(-2.))
                .when(busy, |d| d.opacity(0.35))
                .when(!busy, |d| {
                    let dir = dir.clone();
                    d.cursor_pointer().on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                        s.results.shelf.tick(&dir);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                })
                .child(tick_box(r.shelf.is_ticked(&saved.dir)));
            let small = || div().text_xs().text_color(c(MUTED)).truncate();
            let row = div()
                .id(("run", i))
                .relative()
                .flex()
                .flex_none()
                .gap(px(6.))
                .px(px(6.))
                .py(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .when(shown == Some(&saved.dir), |d| d.bg(c(SELECTED)))
                .when(shown != Some(&saved.dir), |d| d.hover(|s| s.bg(c(HOVER))))
                .child(self.spot(format!("run-tick-{i}"), tick).self_start())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(SharedString::from(saved.run.title.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .text_xs()
                                .text_color(c(role))
                                .when(busy, |d| d.child(running_dot(("run-beat", i))))
                                .child(div().min_w_0().truncate().child(text)),
                        )
                        .child(small().child(about))
                        .when(!inside, |d| d.child(small().text_color(c(FAINT)).child(more))),
                )
                .child(self.mark(format!("run-{i}")))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.show_run(dir.clone(), cx)));
            rows = rows.child(row);
        }
        let ticked: Vec<PathBuf> = r.shelf.ticked();
        let any = !ticked.is_empty();
        let export = button("runs-export", "Export", Kind::Secondary, any && !r.exporting, {
            let dirs = ticked.clone();
            cx.listener(move |s, _: &ClickEvent, _, cx| s.ask_export(dirs.clone(), cx))
        });
        let delete = button(
            "runs-delete",
            "Delete",
            Kind::Secondary,
            any,
            cx.listener(move |s, _: &ClickEvent, _, cx| s.delete_runs(&ticked, cx)),
        );
        let on = self.saves_logs();
        let switch = div()
            .id("runs-save")
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .child(tick_box(on))
            .child("Save logs of each run")
            .tooltip(tip("Off: each run replaces the one before"))
            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.set_save_logs(!on, cx)));
        let leaving = r.shelf.leaving();
        let total = orbit_runner::perf::bytes(r.shelf.bytes());
        let empty = r.loaded && r.shelf.runs().next().is_none();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .when(!inside, |d| d.mt_2().pr_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .child(div().flex_1().text_sm().font_weight(FontWeight::BOLD).child("Saved runs"))
                    .when(!empty, |d| d.child(div().text_xs().text_color(c(FAINT)).child(total))),
            )
            .when(empty, |d| d.child(div().px(px(10.)).text_xs().text_color(c(MUTED)).child("None yet.")))
            .child(rows)
            .when(leaving > 0, |d| {
                let what = if leaving == 1 { "1 run deleted".into() } else { format!("{leaving} runs deleted") };
                let undo = div()
                    .id("runs-undo")
                    .text_color(c(ACCENT))
                    .cursor_pointer()
                    .child("Undo")
                    .on_click(cx.listener(|s, _: &ClickEvent, _, cx| s.undo_delete(cx)));
                d.child(
                    div()
                        .flex()
                        .gap_2()
                        .px(px(10.))
                        .text_sm()
                        .child(div().flex_1().min_w_0().child(what))
                        .child(self.spot("runs-undo".into(), undo)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .px(px(10.))
                    .child(self.spot("runs-export".into(), export))
                    .child(self.spot("runs-delete".into(), delete))
                    .child(self.import_button(cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .pb_2()
                    .px(px(10.))
                    .border_t_1()
                    .border_color(c(LINE))
                    .child(self.spot("runs-save".into(), switch))
                    .child(div().text_xs().text_color(c(MUTED)).child(if on {
                        "Kept in this project until you delete them."
                    } else {
                        "Only the last run is there, until the next one."
                    })),
            )
    }
}
