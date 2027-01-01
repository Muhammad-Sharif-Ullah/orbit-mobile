//! The Inspector: the whole screen tree next to the phone, linked with its picture both ways,
//! the elements without an ID or label, and the picked element's details below.
//! The rows, folding and lists come from `orbit_studio::tree`.

use std::ops::Range;

use gpui::{
    ClickEvent, ClipboardItem, Context, FontWeight, KeyDownEvent, ScrollStrategy, SharedString, Window, div,
    prelude::*, px, uniform_list,
};
use orbit_studio::panels::Split;
use orbit_studio::tree::{Findable, Row, find_key, key_of, missing_labels, missing_report, tree_text};

use super::{Mode, Studio};
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, FAINT, FIELD, HOVER, Kind, LINE, MUTED, PASS, Role, SELECTED, TEXT, WARN, button_icon, c, dot, empty_state,
    icon_button, mono, panel_header, tip,
};

/// What the top of the Inspector shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Tree,
    Missing,
}

pub const ROW_H: f32 = 22.;

pub fn findable_color(f: Findable) -> Role {
    match f {
        Findable::Id => PASS,
        Findable::Named => ACCENT,
        Findable::Nameless => FAINT,
    }
}

impl Studio {
    /// Work out the rows, the missing labels and the outlines again: after a new read of the
    /// screen, or when the filter, the folding or "show all" changed.
    pub(super) fn rebuild_tree(&mut self) {
        let h = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().ok());
        match h {
            Some(h) => {
                self.tree_rows = self.screen_tree.rows(h);
                self.missing = missing_labels(h);
                self.outlines = self
                    .tree_rows
                    .iter()
                    .filter(|r| r.run == 1 && h.is_visible(r.node))
                    .filter_map(|r| h.nodes.get(r.node).map(|e| (e.bounds, r.findable)))
                    .collect();
            }
            None => {
                self.tree_rows.clear();
                self.missing.clear();
                self.outlines.clear();
            }
        }
    }

    /// The element shown in the details, from the tree, the list or the picture. A pick from
    /// the picture opens the tree down to it and scrolls it into view.
    pub(super) fn pick_element(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        self.picked = idx;
        let h = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().ok());
        self.picked_key = idx.zip(h).map(|(i, h)| key_of(h, i));
        if let (Some(i), Some(h)) = (idx, h) {
            if !self.tree_rows.iter().any(|r| r.node == i) {
                self.screen_tree.reveal(h, i);
                self.rebuild_tree();
            }
            if let Some(row) = self.tree_rows.iter().position(|r| r.node == i) {
                self.tree_scroll.scroll_to_item(row, ScrollStrategy::Center);
            }
            self.sizes.props_open = true;
        }
        cx.notify();
    }

    /// After a new read of the screen: the same element stays picked if it is still there.
    pub(super) fn keep_pick(&mut self) {
        let h = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().ok());
        self.picked = match (self.picked_key, h) {
            (Some(k), Some(h)) => find_key(h, k),
            _ => None,
        };
        if self.picked.is_none() {
            self.picked_key = None;
        }
        self.tree_hover = None;
        self.rebuild_tree();
    }

    pub(super) fn inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.hierarchy().map(|h| h.nodes.len()).unwrap_or(0);
        let header = panel_header("INSPECTOR")
            .child(div().text_xs().text_color(c(FAINT)).truncate().child(if count == 0 {
                String::new()
            } else {
                format!("{count} elements")
            }))
            .child(icon_button(
                "tree-refresh",
                "Read the screen again",
                Icon::Refresh,
                self.device().is_some() && self.busy == 0,
                cx.listener(|s, _: &ClickEvent, _, cx| {
                    s.tree_frame_hash = 0;
                    s.refresh(cx);
                }),
            ))
            .child(icon_button(
                "fold-props",
                "Hide the Inspector",
                Icon::Close,
                true,
                cx.listener(|s, _: &ClickEvent, _, cx| s.toggle_panel(Split::Props, cx)),
            ));
        // The tree takes the whole panel: an element's steps are on its right-click menu and
        // its name is on the tag over the phone.
        let top = div().flex().flex_col().min_h_0().flex_1().child(self.tree_tools(window, cx)).child(
            match self.inspector_tab {
                InspectorTab::Tree => self.tree_list(window, cx).into_any_element(),
                InspectorTab::Missing => self.missing_list(cx).into_any_element(),
            },
        );
        let mode_line = match self.mode {
            Mode::Interact => "Interacting: you use the phone, nothing is recorded.",
            Mode::Record => "Recording: every action becomes a step.",
            Mode::Inspect => "Inspecting: clicks pick elements, nothing is recorded.",
        };
        crate::theme::card()
            .overflow_hidden()
            .w(px(self.sizes.props))
            .flex_none()
            .flex()
            .flex_col()
            .child(header)
            .child(top)
            .child(div().h(px(1.)).bg(c(LINE)))
            .child(div().px_3().py_2().text_xs().text_color(c(FAINT)).font_weight(FontWeight::NORMAL).child(mode_line))
    }

    /// Tabs, the filter and the switches above the tree.
    fn tree_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |id: &'static str, label: String, on: bool, which: InspectorTab, cx: &mut Context<Self>| {
            div()
                .id(id)
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .cursor_pointer()
                .text_color(c(if on { TEXT } else { MUTED }))
                .when(on, |d| d.bg(c(SELECTED)).font_weight(FontWeight::MEDIUM))
                .hover(|s| s.bg(c(HOVER)))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.inspector_tab = which;
                    cx.notify();
                }))
                .child(label)
        };
        let tabs = div()
            .flex()
            .gap_1()
            .child(tab("tab-tree", "Tree".into(), self.inspector_tab == InspectorTab::Tree, InspectorTab::Tree, cx))
            .child(tab(
                "tab-missing",
                format!("Missing labels {}", self.missing.len()),
                self.inspector_tab == InspectorTab::Missing,
                InspectorTab::Missing,
                cx,
            ));
        let toggle = |id: &'static str, label: &'static str, glyph: Icon, on: bool| {
            div()
                .id(id)
                .size(px(24.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .when(on, |d| d.bg(c(SELECTED)))
                .hover(|s| s.bg(c(HOVER)))
                .tooltip(tip(label))
                .child(icon(glyph, 14.).text_color(c(if on { ACCENT } else { MUTED })))
        };
        let switches = div()
            .flex()
            .flex_none()
            .relative()
            .child(self.part_of("tree", "switches"))
            .gap_1()
            .child(
                toggle("tree-outline", "Outline every element on the picture", Icon::Inspect, self.outline_all)
                    .on_click(cx.listener(|s, _: &ClickEvent, _, cx| {
                        s.outline_all = !s.outline_all;
                        cx.notify();
                    })),
            )
            .child(
                toggle(
                    "tree-all",
                    "Show every element, also off screen and empty containers",
                    Icon::Collapse,
                    self.screen_tree.show_all,
                )
                .on_click(cx.listener(|s, _: &ClickEvent, _, cx| {
                    s.screen_tree.show_all = !s.screen_tree.show_all;
                    s.rebuild_tree();
                    cx.notify();
                })),
            )
            .child(toggle("tree-copy", "Copy the tree as text", Icon::Copy, false).on_click(cx.listener(
                |s, _: &ClickEvent, _, cx| {
                    if let Some(h) = s.hierarchy() {
                        cx.write_to_clipboard(ClipboardItem::new_string(tree_text(h)));
                        s.status = format!("copied the tree: {} elements", h.nodes.len());
                    }
                    cx.notify();
                },
            )));
        let tools = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_1()
            .flex_none()
            .child(div().flex().items_center().gap_2().child(tabs).child(div().flex_1()).child(self.tree_age(cx)));
        let mut second = div().flex().items_center().gap_1().relative().child(self.room("tree"));
        if self.inspector_tab == InspectorTab::Tree {
            let focused = self.tree_filter_focus.is_focused(window);
            let empty = self.screen_tree.filter.is_empty();
            second = second.child(
                div()
                    .id("tree-filter")
                    .flex_1()
                    .min_w_0()
                    .track_focus(&self.tree_filter_focus)
                    .on_key_down(cx.listener(Self::on_filter_key))
                    .on_click(cx.listener(|s, _: &ClickEvent, window, cx| {
                        s.tree_filter_focus.focus(window, cx);
                        cx.notify();
                    }))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .bg(c(FIELD))
                    .border_1()
                    .border_color(c(if focused { ACCENT } else { LINE }))
                    .text_xs()
                    .cursor_text()
                    .child(icon(Icon::Search, 12.).text_color(c(FAINT)))
                    .child(div().flex_1().min_w_0().truncate().text_color(c(if empty { FAINT } else { TEXT })).child(
                        if empty && !focused {
                            SharedString::from("Filter by ID, text, label or class")
                        } else {
                            SharedString::from(format!("{}{}", self.screen_tree.filter, if focused { "▏" } else { "" }))
                        },
                    ))
                    .when(!empty, |d| {
                        d.child(icon_button(
                            "tree-filter-clear",
                            "Clear the filter",
                            Icon::Close,
                            true,
                            cx.listener(|s, _: &ClickEvent, _, cx| {
                                s.screen_tree.filter.clear();
                                s.rebuild_tree();
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ))
                    }),
            );
        } else {
            second = second.child(div().flex_1());
        }
        tools.child(second.child(switches))
    }

    fn on_filter_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            "backspace" => {
                self.screen_tree.filter.pop();
            }
            "escape" => self.screen_tree.filter.clear(),
            "down" | "enter" => {
                self.tree_focus.focus(window, cx);
                let first = self.tree_rows.iter().find(|r| r.matched).or(self.tree_rows.first()).map(|r| r.node);
                self.pick_element(first, cx);
            }
            _ if k.modifiers.platform || k.modifiers.control => return,
            _ => {
                if let Some(ch) = &k.key_char
                    && !ch.chars().any(char::is_control)
                {
                    self.screen_tree.filter.push_str(ch);
                } else {
                    return;
                }
            }
        }
        self.rebuild_tree();
        cx.stop_propagation();
        cx.notify();
    }

    /// Arrow keys walk the tree: up and down move the pick, left and right fold.
    fn on_tree_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control {
            return;
        }
        let at = self.picked.and_then(|p| self.tree_rows.iter().position(|r| r.node == p));
        let row = at.and_then(|i| self.tree_rows.get(i).cloned());
        match k.key.as_str() {
            "down" => {
                let next = at.map_or(0, |i| (i + 1).min(self.tree_rows.len().saturating_sub(1)));
                let node = self.tree_rows.get(next).map(|r| r.node);
                self.pick_element(node, cx);
            }
            "up" => {
                let next = at.map_or(0, |i| i.saturating_sub(1));
                let node = self.tree_rows.get(next).map(|r| r.node);
                self.pick_element(node, cx);
            }
            "left" | "right" => {
                let Some(row) = row else { return };
                let opening = k.key == "right";
                if row.has_children && row.open != opening {
                    self.fold_row(&row, cx);
                } else if opening && row.run > 1 {
                    self.unfold_row(&row, cx);
                }
            }
            "escape" => self.pick_element(None, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn fold_row(&mut self, row: &Row, cx: &mut Context<Self>) {
        if let Some(h) = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().ok()) {
            self.screen_tree.toggle(h, row);
            self.rebuild_tree();
        }
        cx.notify();
    }

    fn unfold_row(&mut self, row: &Row, cx: &mut Context<Self>) {
        if let Some(h) = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().ok()) {
            self.screen_tree.unfold(h, row);
            self.rebuild_tree();
        }
        cx.notify();
    }

    fn tree_list(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = self.tree_note(cx);
        if self.tree_rows.is_empty() {
            return div().flex_1().min_h_0().p_2().children(note).into_any_element();
        }
        let list = uniform_list(
            "screen-tree",
            self.tree_rows.len(),
            cx.processor(|s, range: Range<usize>, _window, cx| {
                range.filter_map(|i| s.tree_rows.get(i).cloned().map(|r| s.element_row(i, r, cx))).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.tree_scroll)
        .flex_1()
        .min_h_0();
        div()
            .id("tree-box")
            .track_focus(&self.tree_focus)
            .on_key_down(cx.listener(Self::on_tree_key))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(note)
            .child(list)
            .into_any_element()
    }

    /// Why the tree is empty or may be old, with what to do.
    fn tree_note(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let line = |text: String, retry: bool, cx: &mut Context<Self>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(c(MUTED))
                .child(div().flex_1().min_w_0().child(text))
                .when(retry, |d| {
                    d.child(
                        button_icon(
                            "tree-retry",
                            Some(Icon::Refresh),
                            "Read again",
                            Kind::Secondary,
                            true,
                            cx.listener(|s, _: &ClickEvent, _, cx| {
                                s.tree_frame_hash = 0;
                                s.refresh(cx);
                            }),
                        )
                        .h(px(22.))
                        .text_xs(),
                    )
                })
                .into_any_element()
        };
        if self.device().is_none() {
            return Some(
                div()
                    .p_2()
                    .child(empty_state(Icon::Inspect, "No device", "Pick a device to see its screen's elements."))
                    .into_any_element(),
            );
        }
        match self.snapshot.as_ref().map(|s| &s.hierarchy) {
            None => Some(line("Reading the screen…".into(), false, cx)),
            Some(Err(e)) => Some(line(format!("The screen's elements could not be read: {e}"), true, cx)),
            Some(Ok(_)) if self.tree_rows.is_empty() && !self.screen_tree.filter.is_empty() => {
                Some(line(format!("Nothing matches “{}”.", self.screen_tree.filter), false, cx))
            }
            _ => None,
        }
    }

    /// How long ago the tree was read, in a fixed-width spot so nothing moves; orange when the
    /// screen has changed since. Click to read it again.
    fn tree_age(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let changed = self.image.is_some() && self.frame_hash != self.tree_frame_hash;
        let text = match self.snapshot_at.map(|t| t.elapsed().as_secs()) {
            _ if self.busy > 0 => "reading…".to_string(),
            None => String::new(),
            Some(s) if s < 60 => format!("{s}s ago"),
            Some(s) => format!("{}m ago", s / 60),
        };
        let tint = if changed { WARN } else { FAINT };
        div()
            .id("tree-age")
            .w(px(78.))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .px_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(c(HOVER)))
            .text_xs()
            .text_color(c(tint))
            .child(icon(Icon::Refresh, 11.).text_color(c(tint)))
            .child(text)
            .tooltip(tip(if changed {
                "The screen changed since this was read: click to read it again"
            } else {
                "When the tree was read: click to read it again"
            }))
            .on_click(cx.listener(|s, _: &ClickEvent, _, cx| {
                s.tree_frame_hash = 0;
                s.refresh(cx);
            }))
            .into_any_element()
    }

    fn element_row(&mut self, i: usize, r: Row, cx: &mut Context<Self>) -> gpui::AnyElement {
        let picked = self.picked == Some(r.node);
        let hovered = self.tree_hover == Some(r.node) || self.hover == Some(r.node);
        let node = r.node;
        let fold = r.clone();
        let arrow = if r.has_children {
            div()
                .id(("tree-fold", i))
                .size(px(14.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(icon(if r.open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.).text_color(c(MUTED)))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.fold_row(&fold, cx);
                    cx.stop_propagation();
                }))
                .into_any_element()
        } else {
            div().w(px(14.)).flex_none().into_any_element()
        };
        let unfold = r.clone();
        let text_role = if r.matched {
            ACCENT
        } else if r.run > 1 {
            FAINT
        } else {
            TEXT
        };
        div()
            .id(("tree-row", i))
            .w_full()
            .h(px(ROW_H))
            .flex()
            .items_center()
            .gap_1()
            .pl(px(6. + f32::from(r.depth) * 12.))
            .pr_2()
            .cursor_pointer()
            .when(picked, |d| d.bg(c(SELECTED)))
            .when(hovered && !picked, |d| d.bg(c(HOVER)))
            .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                let now = if *over { Some(node) } else { s.tree_hover.filter(|n| *n != node) };
                if now != s.tree_hover {
                    s.tree_hover = now;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |s, ev: &ClickEvent, window, cx| {
                s.tree_focus.focus(window, cx);
                if ev.click_count() == 2 && unfold.run > 1 {
                    s.unfold_row(&unfold, cx);
                    s.pick_element(Some(node), cx);
                } else if ev.click_count() == 1 && s.picked == Some(node) {
                    // A second click on the picked row closes its details.
                    s.pick_element(None, cx);
                } else {
                    s.pick_element(Some(node), cx);
                }
            }))
            .when(r.run > 1, |d| d.tooltip(tip("Empty containers, folded: double-click to show each")))
            .child(arrow)
            .child(dot(findable_color(r.findable)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono())
                    .text_xs()
                    .text_color(c(text_role))
                    .child(r.label),
            )
            .into_any_element()
    }

    fn missing_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().id("missing-list").flex().flex_col().flex_1().min_h_0().overflow_y_scroll();
        if self.missing.is_empty() {
            list = list.child(div().p_2().text_xs().text_color(c(MUTED)).child(if self.hierarchy().is_some() {
                "Every element a person can tap or read here has an ID or a label."
            } else {
                "No screen read yet."
            }));
        }
        for (i, m) in self.missing.iter().enumerate() {
            let node = m.node;
            let picked = self.picked == Some(node);
            let b = m.bounds;
            list = list.child(
                div()
                    .id(("missing", i))
                    .flex()
                    .flex_col()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .border_b_1()
                    .border_color(c(LINE))
                    .when(picked, |d| d.bg(c(SELECTED)))
                    .hover(|s| s.bg(c(HOVER)))
                    .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                        s.tree_hover = if *over { Some(node) } else { None };
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.pick_element(Some(node), cx)))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(dot(WARN))
                            .child(div().font_family(mono()).text_xs().text_color(c(TEXT)).child(m.class.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(c(FAINT))
                                    .child(format!("[{},{} – {},{}]", b.left, b.top, b.right, b.bottom)),
                            ),
                    )
                    .when(!m.path.is_empty(), |d| {
                        d.child(div().pl(px(16.)).text_xs().text_color(c(MUTED)).truncate().child(m.path.clone()))
                    }),
            );
        }
        let platform = self.device().map(|d| d.info.platform);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .flex_none()
                    .border_t_1()
                    .border_color(c(LINE))
                    .child(
                        button_icon(
                            "missing-copy",
                            Some(Icon::Copy),
                            "Copy for developers",
                            Kind::Secondary,
                            !self.missing.is_empty() && platform.is_some(),
                            cx.listener(move |s, _: &ClickEvent, _, cx| {
                                if let (Some(h), Some(p)) = (s.hierarchy(), platform) {
                                    let text = missing_report(h, &s.missing, p);
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    s.status = format!("copied {} missing labels", s.missing.len());
                                }
                                cx.notify();
                            }),
                        )
                        .h(px(26.))
                        .text_xs(),
                    )
                    .child(div().text_xs().text_color(c(FAINT)).child(
                        "Only elements in the tree are listed. Text with no outline under Outline all has no element at all.",
                    )),
            )
    }
}

/// For the self-test: the Inspector driven the way a person would.
impl Studio {
    /// An element with an ID on the screen now: its index, ID and centre.
    pub fn tree_target(&self) -> Option<(usize, String, orbit_core::Point)> {
        let h = self.hierarchy()?;
        h.nodes
            .iter()
            .enumerate()
            .find(|(i, e)| h.is_visible(*i) && !e.id.is_empty())
            .map(|(i, e)| (i, e.short_id().to_string(), e.bounds.center()))
    }

    pub fn set_tree_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        self.screen_tree.filter = text.to_string();
        self.rebuild_tree();
        cx.notify();
    }

    /// The rows' elements, and whether each matches the filter.
    pub fn tree_nodes(&self) -> Vec<(usize, bool)> {
        self.tree_rows.iter().map(|r| (r.node, r.matched)).collect()
    }

    pub fn picked_element(&self) -> Option<usize> {
        self.picked
    }

    pub fn pick_in_tree(&mut self, node: Option<usize>, cx: &mut Context<Self>) {
        self.pick_element(node, cx);
    }

    pub fn set_outline_all(&mut self, on: bool, cx: &mut Context<Self>) {
        self.outline_all = on;
        cx.notify();
    }

    pub fn outline_count(&self) -> usize {
        if self.outline_all { self.outlines.len() } else { 0 }
    }

    /// What "Copy for developers" would copy.
    pub fn missing_text(&self) -> Option<String> {
        let p = self.device()?.info.platform;
        Some(missing_report(self.hierarchy()?, &self.missing, p))
    }
}
