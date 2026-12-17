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
        let settings = item(Page::Settings, Icon::Settings, "go-settings", "Settings");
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
            .map(|d| if folded { d.child(div().flex_1()) } else { d.child(self.explorer(window, cx)) })
            .child(settings)
    }
}
