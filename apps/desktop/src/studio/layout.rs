//! Panel sizes and the splitters between panels: drag any edge to resize; the sizes are kept
//! for the next start.

use gpui::{Context, MouseButton, MouseDownEvent, MouseMoveEvent, Window, div, prelude::*, px};

use orbit_studio::panels::{Panels, Split};

use super::Studio;
use super::appearance::layout_file as file;
use crate::theme::{ACCENT, c};

/// The panels as they were left last time, or the defaults.
pub fn load() -> Panels {
    Panels::from_text(&file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())
}

/// A drag in progress: which edge, where the mouse started, and the size then.
#[derive(Debug, Clone, Copy)]
pub struct Drag {
    split: Split,
    start: f32,
    size: f32,
}

impl Drag {
    pub fn is_vertical(&self) -> bool {
        !self.split.is_horizontal()
    }
}

/// Width of the buttons next to the device's picture, and the space around both.
pub const TOOLS_W: f32 = 48.;
/// Between two panels; also where their shared edge is dragged.
pub const SPLIT_W: f32 = 8.;
/// Around the cards in the content panel, and between that panel and the window's edge.
pub const PAD: f32 = 8.;
pub const EDGE: f32 = 8.;
pub const HEADER_H: f32 = 44.;
pub const STATUS_H: f32 = 26.;

impl Studio {
    /// Keep the panels for the next start (not those of a self-test).
    pub(super) fn save_panels(&self) {
        if self.options.selftest {
            return;
        }
        // Folded only for want of room: the next start has it open again.
        let sizes = Panels {
            left_open: self.sizes.left_open || self.narrow.1,
            props_open: self.sizes.props_open || self.tight.1,
            ..self.sizes
        };
        if let Some(f) = file() {
            if let Some(dir) = f.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(f, sizes.to_text());
        }
    }

    /// Fold a side panel away, or bring it back.
    pub fn toggle_panel(&mut self, split: Split, cx: &mut Context<Self>) {
        match split {
            Split::Left => {
                self.sizes.left_open = !self.sizes.left_open;
                self.narrow.1 = false;
            }
            Split::Props => {
                self.sizes.props_open = !self.sizes.props_open;
                self.tight.1 = false;
            }
            Split::Bottom => self.sizes.bottom_open = !self.sizes.bottom_open,
            Split::Preview | Split::Tree => return,
        }
        self.save_panels();
        cx.notify();
    }

    pub fn sidebar_folded(&self) -> bool {
        !self.sizes.left_open
    }

    /// The sidebar folds when the window becomes narrow, and comes back with the room. It can
    /// still be opened in between.
    pub(super) fn fit_sidebar(&mut self, window: &Window) {
        let narrow = window.viewport_size().width < px(960.);
        if narrow == self.narrow.0 {
            return;
        }
        if narrow {
            self.narrow = (true, self.sizes.left_open);
            self.sizes.left_open = false;
        } else {
            self.sizes.left_open |= self.narrow.1;
            self.narrow = (false, false);
        }
    }

    /// What the panels of the Tests page have, without the gaps between them.
    fn panels_width(window: &Window) -> f32 {
        f32::from(window.viewport_size().width) - SPLIT_W - EDGE - 2. * PAD - 2. - 2. * SPLIT_W
    }

    /// The Inspector folds when it no longer fits beside the code and the device, and comes back
    /// with the room. It can still be opened in between; see `code_gives_way`.
    pub(super) fn fit_inspector(&mut self, window: &Window) {
        let tight = !self.sizes.inspector_fits(Self::panels_width(window));
        if tight == self.tight.0 {
            return;
        }
        if tight {
            self.tight = (true, self.sizes.props_open);
            self.sizes.props_open = false;
        } else {
            self.sizes.props_open |= self.tight.1;
            self.tight = (false, false);
        }
    }

    /// The Inspector is open where not all fit: the device and its elements, without the code.
    pub fn code_gives_way(&self) -> bool {
        self.tight.0 && self.sizes.props_open && !self.side.open && self.own_window.is_none()
    }

    pub fn inspector_open(&self) -> bool {
        self.sizes.props_open
    }

    /// How wide the preview is: as wide as the device needs at full height, unless it was
    /// dragged to a size.
    pub(super) fn preview_width(&self, window: &Window) -> f32 {
        let view = window.viewport_size();
        let (w, h) = self.screen_size().unwrap_or((9., 19.5));
        // Toolbar, status line, the preview's header, and the bezel.
        let picture_h = f32::from(view.height) - crate::window::BAR_H - STATUS_H - 2. * PAD - 2. - HEADER_H - 24.;
        let width = self.sizes.preview_width(Self::panels_width(window), picture_h, w / h, TOOLS_W + 24.);
        self.preview_w.set(width);
        width
    }

    fn panel_size(&self, s: Split) -> f32 {
        match s {
            Split::Left => self.sizes.left,
            Split::Preview => self.preview_w.get(),
            Split::Props => self.sizes.props,
            Split::Bottom => self.bottom_h.get(),
            Split::Tree => self.sizes.tree,
        }
    }

    /// The handle on an edge: the gap between two panels, with a line that shows on hover.
    pub(super) fn splitter(&self, split: Split, cx: &mut Context<Self>) -> impl IntoElement {
        let vertical = !split.is_horizontal();
        let active = self.drag.is_some_and(|d| d.split == split);
        let line = div().rounded_full().when(active, |d| d.bg(c(ACCENT))).group_hover("split", |s| s.bg(c(ACCENT)));
        let line = if vertical { line.w(px(2.)).h_full() } else { line.h(px(2.)).w_full() };
        let id: &'static str = match split {
            Split::Left => "split-left",
            Split::Preview => "split-preview",
            Split::Props => "split-props",
            Split::Bottom => "split-bottom",
            Split::Tree => "split-tree",
        };
        let handle =
            div().id(id).flex_none().flex().items_center().justify_center().group("split").child(line).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                    // A double click on the preview's edge lets it fit the device again.
                    if split == Split::Preview && ev.click_count == 2 {
                        s.sizes.preview = None;
                        s.drag = None;
                        s.save_panels();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let start = if vertical { f32::from(ev.position.x) } else { f32::from(ev.position.y) };
                    s.drag = Some(Drag { split, start, size: s.panel_size(split) });
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        if vertical {
            handle.w(px(SPLIT_W)).h_full().cursor_col_resize()
        } else {
            handle.h(px(SPLIT_W)).w_full().cursor_row_resize()
        }
    }

    /// Mouse moves anywhere in the window while an edge is dragged.
    pub(super) fn on_drag_move(&mut self, ev: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.scrub(ev, cx) {
            return;
        }
        let Some(d) = self.drag else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.end_drag(cx);
            return;
        }
        let vertical = !d.split.is_horizontal();
        let pos = if vertical { f32::from(ev.position.x) } else { f32::from(ev.position.y) };
        let delta = pos - d.start;
        // The explorer grows to the right and the tree down; the others sit right of (or below)
        // their edge.
        let size = if matches!(d.split, Split::Left | Split::Tree) { d.size + delta } else { d.size - delta };
        self.sizes.set(d.split, size);
        cx.notify();
    }

    pub(super) fn end_drag(&mut self, cx: &mut Context<Self>) {
        self.results.dragging = None;
        if self.drag.take().is_some() {
            self.save_panels();
            cx.notify();
        }
    }
}
