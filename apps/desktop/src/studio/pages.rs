//! Full-width pages: the Overview (start actions, recent projects, recent runs, the tools on
//! this computer).

use gpui::{ClickEvent, Context, FontWeight, Window, div, prelude::*, px};
use orbit_core::FlowStatus;

use super::Studio;
use super::menu::Action;

use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, CARD, FAIL, FAINT, HOVER, LINE, MUTED, PASS, SELECTED, WARN, c, flow_color, mono, pill, tip_text,
};

/// One finished run, for the overview.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub flow: String,
    pub device: String,
    pub status: FlowStatus,
    pub took: std::time::Duration,
    pub at: std::time::Instant,
    /// Where its files are.
    pub dir: Option<std::path::PathBuf>,
}

pub(super) fn card(title: &'static str) -> gpui::Div {
    crate::theme::card().flex().flex_col().gap_2().p_4().child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}

fn ago(t: std::time::Instant) -> String {
    let s = t.elapsed().as_secs();
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        _ => format!("{}h ago", s / 3600),
    }
}

impl Studio {
    /// How wide the page next to the sidebar is.
    pub(super) fn page_room(&self, window: &Window) -> f32 {
        f32::from(window.viewport_size().width)
            - self.sizes.sidebar()
            - super::layout::SPLIT_W
            - super::layout::EDGE
            - 2.
    }
    pub(super) fn overview(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stacked = self.page_room(window) < 820.;
        let small = self.page_room(window) < 560.;
        let action = |id: &'static str, glyph: Icon, title: &'static str, hint: &'static str, a: Action| {
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded_lg()
                .bg(c(CARD))
                .border_1()
                .border_color(c(LINE))
                .cursor_pointer()
                .hover(|s| s.bg(c(HOVER)))
                .child(
                    div()
                        .size(px(34.))
                        .flex_none()
                        .rounded_md()
                        .bg(c(SELECTED))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c(ACCENT))
                        .child(icon(glyph, 18.).text_color(c(ACCENT))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                        .child(div().text_xs().text_color(c(MUTED)).truncate().child(hint)),
                )
                .on_click(cx.listener(move |s, _: &ClickEvent, window, cx| s.menu_action(a.clone(), window, cx)))
        };
        let mut recent = card("Recent Projects");
        if self.recent.is_empty() {
            recent = recent.child(div().text_xs().text_color(c(MUTED)).child("Projects you open appear here."));
        }
        for (i, p) in self.recent.iter().take(6).enumerate() {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let dir = p.clone();
            recent = recent.child(
                div()
                    .id(("recent", i))
                    .flex()
                    .flex_col()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(HOVER)))
                    .child(div().text_color(c(ACCENT)).child(name))
                    .child(div().text_xs().text_color(c(FAINT)).truncate().child(p.display().to_string()))
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.open_project(dir.clone(), cx))),
            );
        }
        let mut runs = card("Recent Test Runs");
        if self.history.is_empty() {
            runs = runs.child(
                div()
                    .text_xs()
                    .text_color(c(MUTED))
                    .child("Runs from this window appear here. Open a flow and press Run Test."),
            );
        }
        for (i, r) in self.history.iter().rev().take(8).enumerate() {
            // A run that is not kept is replaced by the next one.
            let dir = r.dir.clone().filter(|d| self.results.shelf.get(d).is_some());
            let row = div().id(("recent-run", i)).relative().px_2().mx(px(-8.)).rounded_md();
            let row = match dir {
                Some(dir) => row
                    .cursor_pointer()
                    .hover(|s| s.bg(c(HOVER)))
                    .tooltip(tip_text("Open the report of this run".into()))
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.open_results(dir.clone(), cx))),
                None => row.tooltip(tip_text(
                    "The files of this run are gone. Turn on \"Save logs of each run\" in Analytics to keep them"
                        .into(),
                )),
            };
            runs = runs.child(
                row.child(self.mark(format!("recent-run-{i}")))
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_b_1()
                    .border_color(c(LINE))
                    .child(div().flex_1().min_w_0().truncate().child(r.flow.clone()))
                    .when(!small, |d| {
                        d.child(div().w(px(150.)).truncate().text_xs().text_color(c(MUTED)).child(r.device.clone()))
                    })
                    .child(div().w(px(70.)).text_xs().text_color(c(FAINT)).child(ago(r.at)))
                    .child(
                        div().w(px(60.)).text_xs().font_family(mono()).child(format!("{:.1}s", r.took.as_secs_f32())),
                    )
                    .child(pill(format!("{:?}", r.status).to_uppercase(), flow_color(Some(r.status)))),
            );
        }
        let mut env = card("Environment");
        match &self.env {
            None => env = env.child(div().text_xs().text_color(c(MUTED)).child("Checking…")),
            Some(checks) => {
                for e in checks {
                    env = env.child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(div().text_color(c(if e.ok { PASS } else { FAIL })).child(if e.ok {
                                "✓"
                            } else {
                                "✗"
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(div().text_sm().child(e.name))
                                    .child(div().text_xs().text_color(c(MUTED)).child(e.detail.clone())),
                            ),
                    );
                }
            }
        }
        let online = self.devices.iter().filter(|d| d.info.status.is_online()).count();
        env = env.child(
            div()
                .flex()
                .gap_2()
                .child(div().text_color(c(if online > 0 { PASS } else { WARN })).child(if online > 0 {
                    "✓"
                } else {
                    "!"
                }))
                .child(
                    div().text_sm().child(format!("{online} device{} connected", if online == 1 { "" } else { "s" })),
                ),
        );
        let mut help = card("Quick Start");
        for (title, text) in [
            (
                "1. Pick a device",
                "Top bar → device menu. Android: USB debugging or an emulator. iOS: a simulator. Devices starts one that is off.",
            ),
            ("2. Record", "Open a flow, switch to Record and use the phone. Click a field and type on your keyboard."),
            ("3. Edit", "Steps are plain YAML: edit them in the editor. Problems are marked as you type."),
            ("4. Run", "Run Test (⌘R) runs the flow; Run on all uses every connected device."),
        ] {
            help = help.child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().text_xs().text_color(c(MUTED)).child(text)),
            );
        }
        div().id("overview").flex_1().min_w_0().overflow_y_scroll().child(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .p_6()
                .max_w(px(1200.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_2xl().font_weight(FontWeight::BOLD).child("Welcome to Orbit"))
                        .child(div().text_sm().text_color(c(MUTED)).child(format!(
                            "Mobile test automation for Android and iOS · v{}",
                            env!("CARGO_PKG_VERSION")
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .when(small, |d| d.flex_col())
                        .child(action(
                            "ov-new",
                            Icon::Plus,
                            "New Flow",
                            "Start a test in this project",
                            Action::NewFlow(self.root.clone()),
                        ))
                        .child(action(
                            "ov-open",
                            Icon::Project,
                            "Open Project",
                            "A folder of flow files",
                            Action::ChooseProject,
                        ))
                        .child(action(
                            "ov-dev",
                            Icon::Devices,
                            "Devices",
                            "Phones, emulators, simulators",
                            Action::ShowDevices,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_4()
                        .map(|d| if stacked { d.flex_col() } else { d.items_start() })
                        .child(
                            div()
                                .when(!stacked, |d| d.flex_1())
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(recent)
                                .child(runs),
                        )
                        .child(
                            div()
                                .map(|d| if stacked { d.w_full() } else { d.w(px(380.)) })
                                .flex_none()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(env)
                                .child(help),
                        ),
                ),
        )
    }
}
