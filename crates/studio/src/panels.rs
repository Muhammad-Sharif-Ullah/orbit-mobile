//! Which panels are open and how big they are, kept between starts.

/// An edge that can be dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// Between the explorer and the editor.
    Left,
    /// Between the editor and the live preview.
    Preview,
    /// Between the live preview and the properties.
    Props,
    /// Above the bottom panel.
    Bottom,
    /// Between the screen tree and the element's details, in the Inspector.
    Tree,
}

impl Split {
    /// Dragged up and down rather than sideways.
    pub fn is_horizontal(self) -> bool {
        matches!(self, Split::Bottom | Split::Tree)
    }
}

/// Panel sizes in pixels and what is folded away; the editor takes what is left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Panels {
    pub left: f32,
    /// `None`: as wide as the device's picture needs at full height.
    pub preview: Option<f32>,
    pub props: f32,
    pub bottom: f32,
    /// The screen tree's height in the Inspector.
    pub tree: f32,
    pub left_open: bool,
    pub props_open: bool,
    pub bottom_open: bool,
}

/// The editor keeps at least this much.
const EDITOR_MIN: f32 = 300.;
const PREVIEW_MIN: f32 = 240.;
/// The bottom panel's tabs and a line.
const BOTTOM_MIN: f32 = 80.;
/// The folded sidebar: its icons stay.
pub const SIDEBAR_FOLDED: f32 = 52.;

impl Default for Panels {
    fn default() -> Self {
        Self {
            left: 236.,
            preview: None,
            props: 300.,
            bottom: 210.,
            tree: 300.,
            left_open: true,
            props_open: false,
            bottom_open: true,
        }
    }
}

impl Panels {
    pub fn set(&mut self, s: Split, v: f32) {
        if !v.is_finite() {
            return;
        }
        match s {
            Split::Left => self.left = v.clamp(160., 520.),
            Split::Preview => self.preview = Some(v.clamp(PREVIEW_MIN, 1600.)),
            Split::Props => self.props = v.clamp(200., 520.),
            Split::Bottom => self.bottom = v.clamp(BOTTOM_MIN, 700.),
            Split::Tree => self.tree = v.clamp(90., 1200.),
        }
    }

    /// How wide the sidebar is now.
    pub fn sidebar(&self) -> f32 {
        if self.left_open { self.left } else { SIDEBAR_FOLDED }
    }

    /// How high the bottom panel is when it shares `room` with what is above it.
    pub fn bottom_in(&self, room: f32, many_devices: bool) -> f32 {
        // The code's tabs, its buttons and a few lines; many devices have a title above them.
        let above = if many_devices { 340. } else { 240. };
        self.bottom.min((room - above).max(BOTTOM_MIN))
    }

    /// Is there room for the Inspector beside the code and the device?
    pub fn inspector_fits(&self, window_w: f32) -> bool {
        window_w >= self.sidebar() + self.props + EDITOR_MIN + PREVIEW_MIN
    }

    /// The preview's width in a window `window_w` wide, when the device's picture (width over
    /// height) may be `picture_h` tall and `beside` pixels are needed next to it.
    pub fn preview_width(&self, window_w: f32, picture_h: f32, aspect: f32, beside: f32) -> f32 {
        let left = self.sidebar();
        let props = if self.props_open { self.props } else { 0. };
        // Where not all fit and the Inspector is open, the code gives way to the device.
        let editor = if self.props_open && !self.inspector_fits(window_w) { 0. } else { EDITOR_MIN };
        let room = (window_w - left - props - editor).max(PREVIEW_MIN);
        self.preview.unwrap_or(picture_h * aspect + beside).clamp(PREVIEW_MIN, room)
    }

    pub fn to_text(&self) -> String {
        let preview = self.preview.map_or("auto".to_string(), |p| p.to_string());
        format!(
            "left={}\npreview={preview}\nprops={}\nbottom={}\ntree={}\nleft_open={}\nprops_open={}\nbottom_open={}\n",
            self.left, self.props, self.bottom, self.tree, self.left_open, self.props_open, self.bottom_open
        )
    }

    pub fn from_text(text: &str) -> Self {
        let mut p = Self::default();
        // Until December 2026 the file held four numbers: left, preview, properties, bottom.
        let nums: Vec<f32> = text.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        if let [left, _, props, bottom] = nums[..] {
            p.set(Split::Left, left);
            p.set(Split::Props, props);
            p.set(Split::Bottom, bottom);
            return p;
        }
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let size = v.parse::<f32>().ok();
            let open = v.parse::<bool>().ok();
            match (k, size, open) {
                ("left", Some(n), _) => p.set(Split::Left, n),
                ("preview", Some(n), _) => p.set(Split::Preview, n),
                ("props", Some(n), _) => p.set(Split::Props, n),
                ("bottom", Some(n), _) => p.set(Split::Bottom, n),
                ("tree", Some(n), _) => p.set(Split::Tree, n),
                ("left_open", _, Some(b)) => p.left_open = b,
                ("props_open", _, Some(b)) => p.props_open = b,
                ("bottom_open", _, Some(b)) => p.bottom_open = b,
                _ => {}
            }
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folded_sidebar_keeps_its_strip() {
        let p = Panels { left_open: false, ..Panels::default() };
        assert_eq!(p.sidebar(), 52.);
        // A picture that wants all the room leaves the strip and the editor alone.
        assert_eq!(p.preview_width(1000., 4000., 1., 0.), 1000. - 52. - EDITOR_MIN);
    }

    #[test]
    fn folded_panels_and_sizes_come_back_after_a_restart() {
        let mut p = Panels::default();
        p.set(Split::Left, 300.);
        p.set(Split::Preview, 700.);
        p.left_open = false;
        p.props_open = true;
        p.set(Split::Tree, 420.);
        assert_eq!(Panels::from_text(&p.to_text()), p);
    }

    #[test]
    fn the_old_file_keeps_its_sizes_but_not_its_small_preview() {
        let p = Panels::from_text("320 420 280 200");
        assert_eq!((p.left, p.props, p.bottom), (320., 280., 200.));
        assert_eq!(p.preview, None);
        assert!(p.left_open && !p.props_open && p.bottom_open);
    }

    #[test]
    fn the_bottom_panel_gives_way_in_a_short_window() {
        let mut p = Panels::default();
        // Room for all: the height that was chosen.
        assert_eq!(p.bottom_in(900., false), 210.);
        // The code keeps its 240, below the head of the view of many devices 340.
        assert_eq!(p.bottom_in(400., false), 160.);
        assert_eq!(p.bottom_in(500., true), 160.);
        // Never less than its tabs and a line, and never more than was chosen.
        assert_eq!(p.bottom_in(200., true), 80.);
        p.set(Split::Bottom, 100.);
        assert_eq!(p.bottom_in(400., false), 100.);
    }

    #[test]
    fn a_damaged_file_gives_the_defaults() {
        for text in ["", "left", "left=NaN\npreview=-4x", "1 2 3"] {
            assert_eq!(Panels::from_text(text), Panels::default(), "{text:?}");
        }
    }

    #[test]
    fn the_preview_fits_the_device_at_full_height() {
        let p = Panels::default();
        // An iPad in a 1440 px window: the picture's 500 px plus the tools.
        assert_eq!(p.preview_width(1440., 750., 2. / 3., 80.), 580.);
    }

    #[test]
    fn the_inspector_needs_room_beside_the_code_and_the_device() {
        let p = Panels { left_open: false, props_open: true, ..Panels::default() };
        let least = SIDEBAR_FOLDED + p.props + EDITOR_MIN + PREVIEW_MIN;
        assert!(p.inspector_fits(least));
        assert!(!p.inspector_fits(least - 1.));
        // Open all the same: the device gets the room of the code, and nothing overlaps.
        let w = least - 100.;
        assert_eq!(p.preview_width(w, 4000., 1., 0.), w - SIDEBAR_FOLDED - p.props);
    }

    #[test]
    fn the_preview_never_squeezes_out_the_editor() {
        let mut p = Panels::default();
        let room = |p: &Panels, w: f32| w - p.preview_width(w, 800., 1.5, 80.) - p.left;
        assert!(room(&p, 1200.) >= 300.);
        p.set(Split::Preview, 1100.);
        assert!(room(&p, 1200.) >= 300.);
        // A folded explorer gives its room away.
        let with = p.preview_width(1200., 800., 1.5, 80.);
        p.left_open = false;
        assert!(p.preview_width(1200., 800., 1.5, 80.) > with);
        // Even a tiny window leaves something to look at.
        assert!(p.preview_width(300., 800., 1.5, 80.) >= 240.);
    }
}
