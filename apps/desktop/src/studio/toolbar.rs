//! The top bar (project path, search, device, files, Run), the activity bar on the far left,
//! and the status line at the bottom.

use gpui::{ClickEvent, Context, FontWeight, KeyDownEvent, SharedString, Window, div, prelude::*, px};

use orbit_studio::panels::Split;

use super::menu::Menu;
use super::{Mode, Page, Studio};
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, FAIL, FAINT, FIELD, HOVER, Kind, LINE, MUTED, PASS, TEXT, button_icon, c, dot, icon_button, mono, tip,
};

/// The least room for the open file's name in the title bar.
const PATH_MIN: f32 = 80.;

impl Studio {
    pub(super) fn toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Run and the window's buttons must stay in reach.
        let narrow = window.viewport_size().width < px(960.);
        let running = self.run_cancel.is_some();
        let has_device = self.device().is_some();
        let has_steps = self.doc.step_count().unwrap_or(0) > 0;
        let project = self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "flows".into());
        let file = if self.untitled {
            "Untitled flow".to_string()
        } else {
            let p = self.doc.path();
            p.strip_prefix(&self.root).unwrap_or(p).display().to_string()
        };
        let short = window.viewport_size().width < px(1160.);
        let mut crumbs = div()
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .text_color(c(MUTED))
            // A short bar keeps the file's name.
            .when(!short, |d| d.child(div().truncate().child(project)).child(div().text_color(c(FAINT)).child("›")));
        // A deep path keeps its last folders, which tell files apart.
        let mut parts: Vec<&str> = file.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
        if short {
            parts.drain(..parts.len().saturating_sub(1));
        } else if parts.len() > 3 {
            parts.splice(..parts.len() - 3, ["…"]);
        }
        for (i, part) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            if i > 0 {
                crumbs = crumbs.child(div().text_color(c(FAINT)).child("›"));
            }
            crumbs = crumbs.child(
                div()
                    .truncate()
                    .relative()
                    .when(last, |d| d.child(self.part_of("title", "file")))
                    .when(last, |d| d.flex_shrink(0.1).text_color(c(TEXT)).font_weight(FontWeight::MEDIUM))
                    .child(part.to_string()),
            );
        }
        if self.dirty {
            crumbs = crumbs.child(div().flex_none().ml_1().text_xs().text_color(c(FAINT)).child(if short {
                "●"
            } else {
                "● unsaved"
            }));
        }

        let focused = self.search_focus.is_focused(window);
        let search = div()
            .id("search")
            .occlude()
            .track_focus(&self.search_focus)
            .on_key_down(cx.listener(Self::on_search_key))
            .on_click(cx.listener(|s, _: &ClickEvent, window, cx| {
                s.page = Page::Explorer;
                s.sizes.left_open = true;
                s.search_focus.focus(window, cx);
                cx.notify();
            }))
            .w(px(if narrow && !focused && self.search.is_empty() {
                36.
            } else if short {
                170.
            } else {
                220.
            }))
            .flex_shrink(1.)
            .min_w(px(if narrow { 36. } else { 90. }))
            .h(px(30.))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .rounded_full()
            .bg(c(FIELD))
            .border_1()
            .border_color(c(if focused { ACCENT } else { LINE }))
            .text_xs()
            .child(icon(Icon::Search, 14.).text_color(c(FAINT)))
            .child(div().flex_1().truncate().text_color(c(if self.search.is_empty() { FAINT } else { TEXT })).child(
                if self.search.is_empty() && !focused {
                    SharedString::from("Search flows")
                } else {
                    SharedString::from(format!("{}{}", self.search, if focused { "▏" } else { "" }))
                },
            ));

        // The selected device; clicking it shows the device list.
        let device = match self.device() {
            Some(d) => {
                let name = if d.info.name.is_empty() { d.info.id.to_string() } else { d.info.name.clone() };
                let (kind, color) = super::explorer::device_kind(&d.info);
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot(super::setup_view::status_color(&d.info)))
                    .child(div().max_w(px(if narrow { 90. } else { 160. })).truncate().child(name))
                    .when(!narrow, |d| d.child(div().text_xs().text_color(c(color)).child(kind)))
            }
            None => div().text_color(c(MUTED)).child("No device"),
        };
        let device = div()
            .id("device-pill")
            .occlude()
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_3()
            .rounded_full()
            .bg(c(FIELD))
            .border_1()
            .border_color(c(LINE))
            .cursor_pointer()
            .hover(|s| s.bg(c(HOVER)))
            .child(device)
            .child(icon(Icon::ChevronDown, 14.).text_color(c(FAINT)))
            .on_click(cx.listener(|s, ev: &ClickEvent, _, cx| {
                let at = ev.position() + gpui::point(px(-40.), px(18.));
                s.open_menu(Menu::Device, at, cx);
            }));

        // Where Run goes when it is not the selected device, and who said so.
        let named = self.named_devices().filter(|_| !running);
        let from = |by_test: bool| if by_test { "as the test says" } else { "as ticked in Devices" };
        let where_to = named
            .as_ref()
            .filter(|_| f32::from(window.viewport_size().width) >= 1240.)
            .map(|(_, by_test)| div().flex_none().pr_1().text_xs().text_color(c(FAINT)).child(from(*by_test)));
        let run_button = if running {
            button_icon(
                "stop",
                Some(Icon::Stop),
                "Stop",
                Kind::Danger,
                true,
                cx.listener(|s, _: &ClickEvent, _, _| s.stop()),
            )
        } else {
            button_icon(
                "run",
                Some(Icon::Play),
                match &named {
                    Some((names, _)) => SharedString::from(format!("Run on {}", names.len())),
                    None => SharedString::from("Run Test"),
                },
                Kind::Primary,
                (has_device || named.is_some()) && has_steps,
                cx.listener(|s, _: &ClickEvent, _, cx| s.run_flow(false, cx)),
            )
            .when_some(named.as_ref(), |d, (names, by_test)| {
                let tip = format!("Runs on {}, {}", names.join(", "), from(*by_test));
                d.tooltip(crate::theme::tip_text(tip.into()))
            })
        };
        let fold = |id: &'static str, label: &'static str, glyph: Icon, split: Split, open: bool| {
            let lit = if open { TEXT } else { FAINT };
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(c(HOVER)))
                .child(icon(glyph, 16.).text_color(c(lit)))
                .tooltip(tip(label))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.toggle_panel(split, cx)))
        };
        let panels = div()
            .occlude()
            .flex()
            .child(fold("fold-left", "Side bar (⌘B)", Icon::PanelLeft, Split::Left, self.sizes.left_open))
            .child(fold("fold-panel", "Output panel (⌘J)", Icon::PanelBottom, Split::Bottom, self.sizes.bottom_open));
        let bar = div().flex().items_center().gap_3().h(px(crate::window::BAR_H)).px_3().flex_none();
        let end = std::rc::Rc::clone(&self.bar_end);
        let measure =
            gpui::canvas(move |b, _, _| end.set(b.right()), |_, _, _, _| {}).absolute().top_0().left_0().size_full();
        let path = std::rc::Rc::clone(&self.path_w);
        let measure_path = gpui::canvas(move |b, _, _| path.set(b.size.width), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        crate::window::movable(bar)
            .child(crate::window::left_buttons(window, cx))
            .child(logo(!narrow))
            .child(
                div()
                    .flex_1()
                    .relative()
                    .min_w(px(PATH_MIN))
                    .child(measure_path)
                    .child(self.room("title"))
                    .h(px(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(c(FIELD))
                    .border_1()
                    .border_color(c(LINE))
                    .overflow_hidden()
                    .child(crumbs),
            )
            .child(search)
            .child(panels)
            .child(device)
            .child(
                div()
                    .relative()
                    .flex_none()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(measure)
                    .children(where_to)
                    .child(run_button.rounded_full())
                    .child(icon_button(
                        "run-more",
                        "Run on all devices, Open, Save and more",
                        Icon::ChevronDown,
                        true,
                        cx.listener(|s, ev: &ClickEvent, _, cx| {
                            let at = ev.position() + gpui::point(px(-180.), px(18.));
                            s.open_menu(Menu::Run, at, cx);
                        }),
                    )),
            )
            .child(crate::window::right_buttons(window, cx))
    }

    /// Where the title bar's last part would end with the path at its smallest (self-test).
    pub fn bar_end(&self) -> gpui::Pixels {
        self.bar_end.get() - (self.path_w.get() - px(PATH_MIN))
    }

    fn on_search_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            "backspace" => {
                self.search.pop();
            }
            "escape" => self.search.clear(),
            "enter" => {
                // Open the first match.
                if let Some(p) = self.visible_files().into_iter().next() {
                    self.open_path(p, cx);
                }
            }
            _ if k.modifiers.platform || k.modifiers.control => return,
            _ => {
                if let Some(ch) = &k.key_char
                    && !ch.chars().any(char::is_control)
                {
                    self.search.push_str(ch);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn status_line(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let m = &self.metrics;
        let avg = if m.renders > 0 { m.render_total.as_secs_f64() * 1000.0 / m.renders as f64 } else { 0.0 };
        let saved = orbit_studio::files::named_in(&self.status, &self.saved).into_iter().next().map(|(_, f)| f);
        let mode = match self.mode {
            Mode::Record => ("● Recording", FAIL),
            Mode::Inspect => ("◎ Inspecting", ACCENT),
            Mode::Interact => ("◉ Interacting", PASS),
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(super::layout::STATUS_H))
            .px_4()
            .flex_none()
            .text_xs()
            .text_color(c(MUTED))
            .child(div().text_color(c(mode.1)).child(mode.0))
            // The device is doing something that was asked for.
            .when(self.steps_running > 0 || !self.waiting.is_empty(), |d| {
                d.child(super::waking::small_orbit("status-working"))
            })
            .child(
                div()
                    .id("status-text")
                    .flex_1()
                    .truncate()
                    .when_some(saved, |d, file| {
                        d.cursor_pointer()
                            .hover(|s| s.text_color(c(ACCENT)))
                            .on_click(cx.listener(move |s, _, _, cx| s.open_saved(&file, cx)))
                    })
                    .when(orbit_studio::status::is_problem(&self.status), |d| d.text_color(c(FAIL)))
                    .child(self.status.clone()),
            )
            .child(div().font_family(mono()).text_color(c(FAINT)).child(format!("UI {avg:.1} ms")))
    }
}

pub(super) fn logo(name: bool) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .pr_2()
        .child(
            div()
                .size(px(20.))
                .rounded_full()
                .border_2()
                .border_color(c(ACCENT))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(6.)).rounded_full().bg(c(ACCENT))),
        )
        .when(name, |d| d.child(div().font_weight(FontWeight::BOLD).child("Orbit")))
}
