//! The sidebar on every page: the pages, the project's files, and Settings at the bottom. Folded,
//! it keeps the icons, so that no page is out of reach.

use gpui::{ClickEvent, Context, Div, Stateful, Window, div, prelude::*, px};

use super::{Page, Studio};
use crate::icons::{Icon, icon};
use crate::theme::{ACCENT, FAINT, HOVER, SELECTED, c, tip};

/// The bar at the left of the selected row.
pub(super) fn marker() -> Div {
    div().absolute().left_0().top(px(7.)).bottom(px(7.)).w(px(3.)).rounded_full().bg(c(ACCENT))
}

/// A row with an icon, as in the sidebar and the list of settings.
pub(super) fn nav_row(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    selected: bool,
    folded: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .h(px(30.))
        .px(px(10.))
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|s| s.bg(c(HOVER)))
        .when(selected, |d| d.bg(c(SELECTED)).child(marker()))
        .child(icon(glyph, 16.).text_color(c(ACCENT)))
        .map(|d| if folded { d.tooltip(tip(label)) } else { d.child(div().flex_1().min_w_0().truncate().child(label)) })
}

impl Studio {
    /// Show a page.
    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        if page == Page::Overview && self.env.is_none() {
            self.load_env(cx);
        }
        if page == Page::Devices {
            self.look_at_devices(cx);
        }
        if page == Page::Results {
            self.look_at_runs(cx);
        }
        cx.notify();
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub(super) fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let folded = !self.sizes.left_open;
        let item = |page: Page, glyph: Icon, id: &'static str, label: &'static str| {
            nav_row(id, glyph, label, self.page == page, folded)
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.go(page, cx)))
        };
        let count = self.devices.len();
        let devices = item(Page::Devices, Icon::Devices, "go-devices", "Devices")
            .when(!folded && count > 0, |d| d.child(div().text_xs().text_color(c(FAINT)).child(count.to_string())));
        let overview = item(Page::Overview, Icon::Home, "go-overview", "Overview");
        let tests = item(Page::Explorer, Icon::Files, "go-tests", "Tests");
        let runs = self.results.shelf.runs().count();
        let results = item(Page::Results, Icon::Pulse, "go-results", "Analytics")
            .when(!folded && runs > 0, |d| d.child(div().text_xs().text_color(c(FAINT)).child(runs.to_string())));
        let alerts = self.settings_alerts();
        let settings = item(Page::Settings, Icon::Settings, "go-settings", "Settings").when(alerts > 0, |d| {
            // A count on the gear, like an app badge.
            d.child(
                div()
                    .absolute()
                    .left(px(18.))
                    .top(px(2.))
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .rounded_full()
                    .bg(c(ACCENT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(gpui::white())
                    .child(alerts.to_string()),
            )
        });
        div()
            .w(px(self.sizes.sidebar()))
            .flex_none()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(1.))
            .pl_2()
            .when(folded, |d| d.pr_2())
            .pb_1()
            .child(overview)
            .child(tests)
            .child(devices)
            .child(results)
            .map(|d| match (folded, self.page) {
                (true, _) => d.child(div().flex_1()),
                (_, Page::Results) => d.child(self.runs_list(false, cx)),
                _ => d.child(self.explorer(window, cx)),
            })
            .child(settings)
            .child(
                // Fold the side bar to its icons, or open it again (also ⌘B).
                div()
                    .id("fold-sidebar")
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(10.))
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(c(FAINT))
                    .hover(|s| s.bg(c(crate::theme::HOVER)).text_color(c(crate::theme::TEXT)))
                    .child(crate::icons::icon(crate::icons::Icon::PanelLeft, 16.))
                    .map(|d| {
                        if folded {
                            d.tooltip(crate::theme::tip("Expand side bar (⌘B)"))
                        } else {
                            d.child("Collapse")
                        }
                    })
                    .on_click(cx.listener(|s, _: &gpui::ClickEvent, _, cx| {
                        s.toggle_panel(orbit_studio::panels::Split::Left, cx)
                    })),
            )
    }
}
