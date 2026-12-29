//! The Test Explorer: the project's folders and flow files as a tree, with the project
//! switcher, new flow / folder, right-click actions and rename in place.

use std::path::{Path, PathBuf};

use gpui::{
    ClickEvent, Context, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, SharedString, Window, div, prelude::*,
    px,
};
use orbit_core::{DeviceInfo, FlowStatus};

use super::Studio;
use super::menu::Menu;
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, FAINT, FIELD, HOVER, LINE, MUTED, PASS, Role, SELECTED, TEXT, WARN, c, dot, flow_color, icon_button,
};

/// The short platform label and its colour for a device.
pub(super) fn device_kind(info: &DeviceInfo) -> (&'static str, Role) {
    match info.platform {
        orbit_core::Platform::Android if info.tags.iter().any(|t| t == "mock") => ("Mock", MUTED),
        orbit_core::Platform::Android if info.is_emulator => ("Emulator", PASS),
        orbit_core::Platform::Android => ("Android", PASS),
        orbit_core::Platform::Ios if info.tags.iter().any(|t| t == "simulator") => ("iOS sim", ACCENT),
        orbit_core::Platform::Ios => ("iOS", ACCENT),
    }
}

impl Studio {
    /// Flow files that match the search, in explorer order.
    pub(super) fn visible_files(&self) -> Vec<PathBuf> {
        self.visible_rows().into_iter().filter(|e| !e.is_dir).map(|e| e.path.clone()).collect()
    }

    /// Tree rows to show: everything under open folders, or, while searching, the matching
    /// flows and the folders that lead to them.
    fn visible_rows(&self) -> Vec<&orbit_studio::files::TreeEntry> {
        let q = self.search.to_lowercase();
        if q.is_empty() {
            return self
                .tree
                .iter()
                .filter(|e| !self.collapsed.iter().any(|d| e.path != *d && e.path.starts_with(d)))
                .collect();
        }
        let rel = |p: &Path| p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy().to_lowercase();
        let hits: Vec<&PathBuf> =
            self.tree.iter().filter(|e| !e.is_dir && rel(&e.path).contains(&q)).map(|e| &e.path).collect();
        self.tree
            .iter()
            .filter(|e| hits.iter().any(|h| if e.is_dir { h.starts_with(&e.path) } else { **h == e.path }))
            .collect()
    }

    /// The project and its files, under the pages in the sidebar.
    pub(super) fn explorer(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = if self.root_open || !self.search.is_empty() { self.visible_rows() } else { Vec::new() };
        let mut list = div().id("tree").flex().flex_col().py_1().overflow_y_scroll().flex_1().on_mouse_down(
            MouseButton::Right,
            cx.listener(|s, ev: &MouseDownEvent, _, cx| s.open_menu(Menu::Explorer, ev.position, cx)),
        );
        if self.untitled {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_1()
                    .px_2()
                    .h(px(26.))
                    .rounded_md()
                    .bg(c(SELECTED))
                    .child(dot(WARN))
                    .child(div().flex_1().truncate().child("Untitled flow"))
                    .child(div().text_xs().text_color(c(FAINT)).child("unsaved")),
            );
        }
        for (i, e) in rows.iter().enumerate() {
            list = list.child(self.tree_row(i, e, window, cx));
        }
        if rows.is_empty() && self.root_open {
            let hint = if self.search.is_empty() {
                format!(
                    "No flows in {} yet. Click + to create one, or switch to Record and use the phone.",
                    self.root.display()
                )
            } else {
                format!("No flow matches “{}”.", self.search)
            };
            list = list.child(div().px_3().py_2().text_xs().text_color(c(MUTED)).child(hint));
        }
        let project =
            self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Project".into());
        let root = self.root.clone();
        let root2 = self.root.clone();
        let tools = div()
            .flex()
            .flex_none()
            .child(icon_button(
                "new-flow",
                "New flow",
                Icon::Plus,
                self.run_cancel.is_none(),
                cx.listener(move |s, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    s.menu_action(super::menu::Action::NewFlow(root.clone()), window, cx)
                }),
            ))
            .child(icon_button(
                "new-folder",
                "New folder",
                Icon::FolderPlus,
                true,
                cx.listener(move |s, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    s.menu_action(super::menu::Action::NewFolder(root2.clone()), window, cx)
                }),
            ))
            .child(icon_button(
                "collapse-all",
                "Collapse all folders",
                Icon::Collapse,
                true,
                cx.listener(|s, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    s.menu_action(super::menu::Action::CollapseAll, window, cx)
                }),
            ))
            .child(icon_button(
                "rescan-files",
                "Reload files",
                Icon::Refresh,
                true,
                cx.listener(|s, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    s.scan_files(cx);
                }),
            ));
        let switcher = div()
            .id("project-switch")
            .on_hover(cx.listener(|s, over: &bool, _, cx| {
                s.over_project = *over;
                cx.notify();
            }))
            .flex()
            .items_center()
            .gap_2()
            .mt_2()
            .px_2()
            .h(px(30.))
            .flex_none()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|s| s.bg(c(HOVER)))
            .child(
                div()
                    .id("fold-project")
                    .p(px(2.))
                    .rounded_sm()
                    .hover(|s| s.bg(c(HOVER)))
                    .child(
                        icon(if self.root_open { Icon::ChevronDown } else { Icon::ChevronRight }, 14.)
                            .text_color(c(MUTED)),
                    )
                    .tooltip(crate::theme::tip("Fold or open the project"))
                    .on_click(cx.listener(|s, _: &ClickEvent, _, cx| {
                        s.root_open = !s.root_open;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .child(icon(Icon::Project, 15.).text_color(c(ACCENT)))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(project))
            // Only then, so that the name has the room otherwise.
            .when(self.over_project, |d| d.child(tools))
            .child(icon(Icon::ChevronDown, 14.).text_color(c(FAINT)))
            .on_click(cx.listener(|s, ev: &ClickEvent, _, cx| {
                let at = ev.position() + gpui::point(px(0.), px(12.));
                s.open_menu(Menu::Project, at, cx)
            }));
        div().flex_1().min_h_0().flex().flex_col().child(switcher).child(list)
    }

    fn tree_row(
        &self,
        i: usize,
        e: &orbit_studio::files::TreeEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let indent = 10. + e.depth as f32 * 14.;
        let name = e.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let open = !e.is_dir && !self.untitled && e.path == self.doc.path();
        let full = SharedString::from(name.clone());
        let row = div()
            .id(("tree-row", i))
            .tooltip(crate::theme::tip_text(full))
            .flex()
            .items_center()
            .gap_2()
            .h(px(26.))
            .pl(px(indent))
            .pr_2()
            .relative()
            .flex_none()
            .rounded(px(7.))
            .when(open, |d| d.bg(c(SELECTED)).child(super::sidebar::marker()));
        if let Some((target, text)) = &self.renaming
            && *target == e.path
        {
            let focused = self.rename_focus.is_focused(window);
            return row
                .child(div().w(px(12.)))
                .child(
                    div()
                        .id("rename-field")
                        .track_focus(&self.rename_focus)
                        .on_key_down(cx.listener(Self::on_rename_key))
                        .flex_1()
                        .h(px(22.))
                        .px_1()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .bg(c(FIELD))
                        .border_1()
                        .border_color(c(if focused { ACCENT } else { LINE }))
                        .text_color(c(TEXT))
                        .child(SharedString::from(format!("{text}{}", if focused { "▏" } else { "" }))),
                )
                .into_any_element();
        }
        let path = e.path.clone();
        let menu_path = e.path.clone();
        let is_dir = e.path.is_dir() || e.is_dir;
        let row = row.cursor_pointer().hover(|s| s.bg(c(HOVER))).on_mouse_down(
            MouseButton::Right,
            cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                s.open_menu(Menu::Entry(menu_path.clone(), is_dir), ev.position, cx)
            }),
        );
        if e.is_dir {
            let collapsed = self.collapsed.contains(&e.path) && self.search.is_empty();
            return row
                .child(icon(if collapsed { Icon::ChevronRight } else { Icon::ChevronDown }, 14.).text_color(c(FAINT)))
                .child(icon(if collapsed { Icon::Folder } else { Icon::FolderOpen }, 15.).text_color(c(ACCENT)))
                .child(div().flex_1().min_w_0().truncate().text_color(c(MUTED)).child(name))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    if !s.collapsed.remove(&path) {
                        s.collapsed.insert(path.clone());
                    }
                    cx.notify();
                }))
                .into_any_element();
        }
        // A mark from the run going on is newer than a result from an earlier run.
        let status = match self.marks.get(&e.path) {
            Some(orbit_studio::subflow::Mark::Passed) => Some(FlowStatus::Passed),
            Some(orbit_studio::subflow::Mark::Failed) => Some(FlowStatus::Failed),
            Some(_) => None,
            None => self.file_status.get(&e.path).copied(),
        };
        // Where the file stands in the run going on: waiting, running, passed, failed.
        let mark = self.marks.get(&e.path).map(|m| {
            use orbit_studio::subflow::Mark;
            match m {
                Mark::Waiting => ("○", FAINT, "waiting"),
                Mark::Running => ("●", ACCENT, "running"),
                Mark::Passed => ("✓", crate::theme::PASS, "passed"),
                Mark::Failed => ("✕", crate::theme::FAIL, "failed"),
            }
        });
        row.child(div().w(px(14.)))
            .child(icon(Icon::File, 15.).text_color(c(match status {
                Some(s) => flow_color(Some(s)),
                None => MUTED,
            })))
            .child(div().flex_1().min_w_0().truncate().when(open, |d| d.font_weight(FontWeight::MEDIUM)).child(name))
            .when_some(mark, |d, (glyph, role, what)| {
                d.child(
                    div()
                        .id(SharedString::from(format!("mark-{}", e.path.display())))
                        .flex_none()
                        .text_xs()
                        .text_color(c(role))
                        .tooltip(crate::theme::tip_text(what.into()))
                        .child(glyph),
                )
            })
            .when(open && self.dirty, |d| d.child(div().text_xs().text_color(c(FAINT)).child("●")))
            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.page = super::Page::Explorer;
                s.open_path(path.clone(), cx)
            }))
            .into_any_element()
    }

    /// Show an edit box in place of the item's name.
    pub(super) fn start_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = if path.is_dir() || orbit_studio::files::is_env_file(&path) {
            path.file_name().map(|n| n.to_string_lossy().into_owned())
        } else {
            path.file_stem().map(|n| n.to_string_lossy().into_owned())
        }
        .unwrap_or_default();
        self.renaming = Some((path, name));
        self.rename_focus.focus(window, cx);
        cx.notify();
    }

    fn on_rename_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let Some((path, text)) = self.renaming.as_mut() else { return };
        match k.key.as_str() {
            "escape" => self.renaming = None,
            "enter" => {
                let (path, text) = (path.clone(), text.clone());
                self.renaming = None;
                match orbit_studio::files::rename(&path, &text) {
                    Ok(new) => {
                        self.status = format!("renamed to {}", new.display());
                        self.moved_path(&path, &new);
                    }
                    Err(e) => self.status = e,
                }
                self.scan_files(cx);
            }
            "backspace" if k.modifiers.alt || k.modifiers.platform => text.clear(),
            "backspace" => {
                text.pop();
            }
            _ if k.modifiers.platform || k.modifiers.control => return,
            _ => {
                if let Some(ch) = &k.key_char
                    && !ch.chars().any(char::is_control)
                {
                    text.push_str(ch);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
}
