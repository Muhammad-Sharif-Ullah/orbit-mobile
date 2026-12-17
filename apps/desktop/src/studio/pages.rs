//! Full-width pages: the Overview (start actions, recent projects, recent runs, the tools on
//! this computer) and the Device Manager (every device with its state and actions).

use gpui::{ClickEvent, ClipboardItem, Context, FontWeight, SharedString, Window, div, prelude::*, px};
use orbit_core::FlowStatus;

use super::menu::Action;
use super::{Page, Studio};
use orbit_studio::panels::DeviceTable;

use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, CARD, FAIL, FAINT, HOVER, Kind, LINE, MUTED, PASS, SELECTED, TEXT, WARN, button, c, dot, flow_color,
    icon_button, mono, pill,
};

/// One finished run, for the overview.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub flow: String,
    pub device: String,
    pub status: FlowStatus,
    pub took: std::time::Duration,
    pub at: std::time::Instant,
}

fn card(title: &'static str) -> gpui::Div {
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
        for r in self.history.iter().rev().take(8) {
            runs = runs.child(
                div()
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
                "Top bar → device menu. Android: USB debugging or an emulator. iOS: a booted simulator.",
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

    pub fn copy_device_id(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(d) = self.devices.get(i) else { return };
        let id = d.info.id.to_string();
        self.status = format!("copied {id}");
        cx.write_to_clipboard(ClipboardItem::new_string(id));
        cx.notify();
    }

    pub(super) fn device_manager(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.run.current();
        let cols = DeviceTable::new(self.page_room(window) - 48.);
        let head = |t: &'static str, w: Option<f32>| {
            let d = div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(c(FAINT)).child(t);
            match w {
                Some(w) => d.w(px(w)).flex_none(),
                None => d.flex_1().min_w_0(),
            }
        };
        let mut table = div().flex().flex_col().rounded_lg().border_1().border_color(c(LINE)).bg(c(CARD)).child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .h(px(34.))
                .border_b_1()
                .border_color(c(LINE))
                .child(head("STATUS", Some(DeviceTable::STATUS)))
                .child(head("DEVICE", None))
                .when(cols.os, |d| d.child(head("OS", Some(DeviceTable::OS))))
                .when(cols.kind, |d| d.child(head("TYPE", Some(DeviceTable::KIND))))
                .when(cols.id, |d| d.child(head("ID", Some(DeviceTable::ID))))
                .child(head("", Some(DeviceTable::ACTIONS))),
        );
        for (i, d) in self.devices.iter().enumerate() {
            let online = d.info.status.is_online();
            let running = current.get(&d.info.id);
            let (state, color) = if !online {
                (orbit_studio::setup::status_label(&d.info).to_string(), super::setup_view::status_color(&d.info))
            } else if let Some((flow, _)) = running {
                (format!("Running {flow}"), ACCENT)
            } else {
                ("Connected".to_string(), PASS)
            };
            let (kind, kind_color) = super::explorer::device_kind(&d.info);
            let name = if d.info.name.is_empty() { d.info.id.to_string() } else { d.info.name.clone() };
            let os = match d.info.platform {
                orbit_core::Platform::Android => format!("Android {}", d.info.os_version),
                orbit_core::Platform::Ios => format!("iOS {}", d.info.os_version),
            };
            // What has no column of its own.
            let about: Vec<String> = [
                (!cols.kind).then(|| kind.to_string()),
                (!cols.os).then(|| os.clone()),
                Some(d.info.model.clone()).filter(|m| !m.is_empty()),
                (!cols.id).then(|| d.info.id.to_string()),
            ]
            .into_iter()
            .flatten()
            .collect();
            let selected = self.selected == Some(i);
            table = table.child(
                div()
                    .id(("dm-row", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .h(px(46.))
                    .border_b_1()
                    .border_color(c(LINE))
                    .when(selected, |d| d.bg(c(SELECTED)))
                    .child(
                        div()
                            .w(px(DeviceTable::STATUS))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(dot(color))
                            .child(div().text_xs().truncate().text_color(c(color)).child(state)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                            .child(div().text_xs().text_color(c(FAINT)).truncate().child(about.join(" · "))),
                    )
                    .when(cols.os, |d| {
                        d.child(div().w(px(DeviceTable::OS)).flex_none().text_sm().text_color(c(MUTED)).child(os))
                    })
                    .when(cols.kind, |d| {
                        d.child(div().w(px(DeviceTable::KIND)).flex_none().flex().child(pill(kind, kind_color)))
                    })
                    .when(cols.id, |row| {
                        row.child(
                            div()
                                .w(px(DeviceTable::ID))
                                .flex_none()
                                .truncate()
                                .font_family(mono())
                                .text_xs()
                                .text_color(c(MUTED))
                                .child(d.info.id.to_string()),
                        )
                    })
                    .child(
                        div()
                            .w(px(DeviceTable::ACTIONS))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap_2()
                            .child(icon_button(
                                ("dm-copy", i),
                                "Copy the device ID",
                                Icon::Copy,
                                true,
                                cx.listener(move |s, _: &ClickEvent, _, cx| s.copy_device_id(i, cx)),
                            ))
                            // As wide for both words, so the buttons of all rows line up.
                            .child(div().w(px(84.)).flex_none().flex().justify_center().child(button(
                                SharedString::from(format!("dm-use-{i}")),
                                if selected { "Selected" } else { "Use" },
                                if selected { Kind::Ghost } else { Kind::Secondary },
                                !selected,
                                cx.listener(move |s, _: &ClickEvent, _, cx| s.select_device(i, cx)),
                            )))
                            .child(button(
                                SharedString::from(format!("dm-inspect-{i}")),
                                "Inspect",
                                Kind::Secondary,
                                online,
                                cx.listener(move |s, _: &ClickEvent, _, cx| {
                                    s.select_device(i, cx);
                                    s.page = Page::Explorer;
                                    s.set_mode(super::Mode::Inspect, cx);
                                }),
                            )),
                    ),
            );
        }
        if self.devices.is_empty() {
            table = table.child(
                div()
                    .p_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(c(MUTED))
                    .when(self.busy > 0, |d| d.child(super::waking::small_orbit("looking")))
                    .child(if self.busy > 0 {
                        "Looking for devices…"
                    } else {
                        "No devices yet. The steps below show how to connect one."
                    }),
            );
        }
        let mut page = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().text_2xl().font_weight(FontWeight::BOLD).child("Device Manager"))
                    .child(div().flex_1())
                    .child(crate::theme::button_icon(
                        "dm-refresh",
                        Some(Icon::Refresh),
                        "Refresh Devices",
                        Kind::Secondary,
                        true,
                        cx.listener(|s, _: &ClickEvent, _, cx| s.rescan(cx)),
                    )),
            )
            .child(div().text_sm().text_color(c(MUTED)).child(format!(
                "{} device{} found",
                self.devices.len(),
                if self.devices.len() == 1 { "" } else { "s" }
            )))
            .child(table);
        if let Some(p) = &self.device_problem {
            page = page.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(crate::theme::alpha(WARN, 0.1))
                    .text_sm()
                    .text_color(c(WARN))
                    .child(p.clone()),
            );
        }
        page = page.child(div().pt_2().font_weight(FontWeight::SEMIBOLD).child("How to connect a device"));
        for g in orbit_studio::setup::connect_guides(std::env::consts::OS) {
            let steps = g.steps.iter().enumerate().map(|(i, text)| {
                let badge = div()
                    .flex_none()
                    .size(px(20.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .when(g.works, |d| d.bg(crate::theme::alpha(ACCENT, 0.15)).text_color(c(ACCENT)))
                    .when(!g.works, |d| d.bg(crate::theme::alpha(WARN, 0.15)).text_color(c(WARN)))
                    .child(if g.works { (i + 1).to_string() } else { "!".to_string() });
                let text = div().flex_1().min_w_0().text_sm().text_color(c(MUTED)).child(*text);
                div().flex().items_start().gap_2().child(badge).child(text)
            });
            page = page.child(card(g.title).children(steps));
        }
        div().id("device-manager").flex_1().min_w_0().overflow_y_scroll().child(page).text_color(c(TEXT))
    }
}
