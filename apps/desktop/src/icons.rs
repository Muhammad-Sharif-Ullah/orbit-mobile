//! Line icons, drawn for Orbit as 24×24 SVG and built into the binary. GPUI draws an SVG as
//! a mask in the element's text colour, so each icon follows the theme.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Svg, prelude::*, px, svg};

/// Every icon the window uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Home,
    Files,
    Devices,
    Folder,
    FolderOpen,
    File,
    ChevronRight,
    ChevronDown,
    Plus,
    FolderPlus,
    Collapse,
    Refresh,
    Play,
    Pause,
    Stop,
    ArrowUp,
    ArrowDown,
    Close,
    Search,
    Back,
    Enter,
    Keyboard,
    Inspect,
    Record,
    Phone,
    Check,
    Project,
    Copy,
    PanelLeft,
    PanelBottom,
    PanelRight,
    PopOut,
    SideBySide,
    Pin,
    HideKeyboard,
    Rotate,
    Camera,
    Video,
    StopVideo,
    RunFrom,
    Hand,
    Minimize,
    Maximize,
    Settings,
    Theme,
    Window,
    Drop,
    Spark,
    Info,
    Code,
    TextSize,
    Globe,
    GitHub,
    LinkedIn,
    External,
    User,
    Scale,
    Bolt,
    Heart,
    Pulse,
    Cpu,
    Memory,
    Transfer,
    Frames,
}

const S: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">"##;

impl Icon {
    fn name(self) -> &'static str {
        match self {
            Icon::Home => "home",
            Icon::Files => "files",
            Icon::Devices => "devices",
            Icon::Folder => "folder",
            Icon::FolderOpen => "folder-open",
            Icon::File => "file",
            Icon::ChevronRight => "chevron-right",
            Icon::ChevronDown => "chevron-down",
            Icon::Plus => "plus",
            Icon::FolderPlus => "folder-plus",
            Icon::Collapse => "collapse",
            Icon::Refresh => "refresh",
            Icon::Play => "play",
            Icon::Pause => "pause",
            Icon::Stop => "stop",
            Icon::ArrowUp => "arrow-up",
            Icon::ArrowDown => "arrow-down",
            Icon::Close => "close",
            Icon::Search => "search",
            Icon::Back => "back",
            Icon::Enter => "enter",
            Icon::Keyboard => "keyboard",
            Icon::Inspect => "inspect",
            Icon::Record => "record",
            Icon::Phone => "phone",
            Icon::Check => "check",
            Icon::Project => "project",
            Icon::Copy => "copy",
            Icon::PanelLeft => "panel-left",
            Icon::PanelBottom => "panel-bottom",
            Icon::PanelRight => "panel-right",
            Icon::PopOut => "pop-out",
            Icon::SideBySide => "side-by-side",
            Icon::Pin => "pin",
            Icon::HideKeyboard => "hide-keyboard",
            Icon::Rotate => "rotate",
            Icon::Camera => "camera",
            Icon::Video => "video",
            Icon::StopVideo => "stop-video",
            Icon::RunFrom => "run-from",
            Icon::Hand => "hand",
            Icon::Minimize => "minimize",
            Icon::Maximize => "maximize",
            Icon::Settings => "settings",
            Icon::Theme => "theme",
            Icon::Window => "window",
            Icon::Drop => "drop",
            Icon::Spark => "spark",
            Icon::Info => "info",
            Icon::Pulse => "pulse",
            Icon::Cpu => "cpu",
            Icon::Memory => "memory",
            Icon::Transfer => "transfer",
            Icon::Frames => "frames",
            Icon::Code => "code",
            Icon::TextSize => "text-size",
            Icon::Globe => "globe",
            Icon::GitHub => "github",
            Icon::LinkedIn => "linkedin",
            Icon::External => "external",
            Icon::User => "user",
            Icon::Scale => "scale",
            Icon::Bolt => "bolt",
            Icon::Heart => "heart",
        }
    }

    /// The shapes inside the `<svg>` element.
    fn body(self) -> &'static str {
        match self {
            Icon::Home => r##"<path d="M3 10.5 12 3l9 7.5"/><path d="M5 9v11h5v-6h4v6h5V9"/>"##,
            Icon::Files => {
                r##"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/><path d="M9 13h6M9 17h6"/>"##
            }
            Icon::Devices => {
                r##"<rect x="3" y="4" width="11" height="16" rx="2"/><path d="M8 17h1"/><rect x="16" y="9" width="5" height="11" rx="1.5"/>"##
            }
            Icon::Folder => {
                r##"<path d="M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"##
            }
            Icon::FolderOpen => {
                r##"<path d="M3 18V6a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v2"/><path d="M3 18l2.6-7.2A2 2 0 0 1 7.5 9.5H21l-3 8.5a2 2 0 0 1-1.9 1.5H4.5A1.5 1.5 0 0 1 3 18z"/>"##
            }
            Icon::File => {
                r##"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>"##
            }
            Icon::ChevronRight => r##"<path d="m9 6 6 6-6 6"/>"##,
            Icon::ChevronDown => r##"<path d="m6 9 6 6 6-6"/>"##,
            Icon::Plus => r##"<path d="M12 5v14M5 12h14"/>"##,
            Icon::FolderPlus => {
                r##"<path d="M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M12 10v6M9 13h6"/>"##
            }
            Icon::Collapse => r##"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M8 12h8"/>"##,
            Icon::Refresh => {
                r##"<path d="M20 11a8 8 0 0 0-14.9-3.5L4 9"/><path d="M4 4v5h5"/><path d="M4 13a8 8 0 0 0 14.9 3.5L20 15"/><path d="M20 20v-5h-5"/>"##
            }
            Icon::Play => r##"<path d="M7 4.5v15l12-7.5z" fill="#000"/>"##,
            Icon::Pause => {
                r##"<rect x="6" y="5" width="4" height="14" rx="1" fill="#000"/><rect x="14" y="5" width="4" height="14" rx="1" fill="#000"/>"##
            }
            Icon::Stop => r##"<rect x="6" y="6" width="12" height="12" rx="1.5" fill="#000"/>"##,
            Icon::ArrowUp => r##"<path d="M12 19V5M6 11l6-6 6 6"/>"##,
            Icon::ArrowDown => r##"<path d="M12 5v14M6 13l6 6 6-6"/>"##,
            Icon::Close => r##"<path d="M6 6l12 12M18 6 6 18"/>"##,
            Icon::Search => r##"<circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/>"##,
            Icon::Back => r##"<path d="M19 12H5M11 6l-6 6 6 6"/>"##,
            Icon::Enter => r##"<path d="M20 5v7a3 3 0 0 1-3 3H5"/><path d="m9 11-4 4 4 4"/>"##,
            Icon::Keyboard => {
                r##"<rect x="2" y="6" width="20" height="12" rx="2"/><path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7 14h10"/>"##
            }
            Icon::Inspect => {
                r##"<circle cx="12" cy="12" r="7"/><path d="M12 2v4M12 18v4M2 12h4M18 12h4"/><circle cx="12" cy="12" r="1.5" fill="#000"/>"##
            }
            Icon::Record => r##"<circle cx="12" cy="12" r="6" fill="#000"/>"##,
            Icon::Phone => r##"<rect x="6" y="2" width="12" height="20" rx="2.5"/><path d="M11 18h2"/>"##,
            Icon::Check => r##"<path d="m5 12 5 5 9-10"/>"##,
            Icon::Copy => {
                r##"<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4a1 1 0 0 1-1-1V5a2 2 0 0 1 2-2h9a1 1 0 0 1 1 1v1"/>"##
            }
            Icon::PanelLeft => r##"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>"##,
            Icon::PanelBottom => r##"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 14h18"/>"##,
            Icon::PanelRight => r##"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>"##,
            Icon::PopOut => {
                r##"<path d="M14 4h6v6M20 4l-9 9"/><path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>"##
            }
            Icon::SideBySide => {
                r##"<rect x="2" y="5" width="6" height="14" rx="1.5"/><rect x="9" y="5" width="6" height="14" rx="1.5"/><rect x="16" y="5" width="6" height="14" rx="1.5"/>"##
            }
            Icon::Pin => r##"<path d="M9 4h6l-1 6 3 3H7l3-3z"/><path d="M12 13v7"/>"##,
            Icon::HideKeyboard => {
                r##"<rect x="2" y="4" width="20" height="11" rx="2"/><path d="M6 8h.01M10 8h.01M14 8h.01M18 8h.01M8 11h8M9 19l3 2 3-2"/>"##
            }
            Icon::Rotate => {
                r##"<rect x="3" y="9" width="10" height="12" rx="2"/><path d="M8 5h7a5 5 0 0 1 5 5v5"/><path d="m17 12.500 3 3 3-3"/>"##
            }
            Icon::Camera => {
                r##"<path d="M4 7h3.500L9 4.500h6L16.500 7H20a1.500 1.500 0 0 1 1.500 1.500V18a1.500 1.500 0 0 1-1.500 1.500H4A1.500 1.500 0 0 1 2.500 18V8.500A1.500 1.500 0 0 1 4 7z"/><circle cx="12" cy="13" r="3.500"/>"##
            }
            Icon::Video => {
                r##"<rect x="2.500" y="6.500" width="13" height="11" rx="2"/><path d="m15.500 10.500 6-3.500v10l-6-3.500"/>"##
            }
            Icon::StopVideo => {
                r##"<circle cx="12" cy="12" r="9"/><rect x="8.500" y="8.500" width="7" height="7" rx="1" fill="#000"/>"##
            }
            Icon::RunFrom => r##"<path d="M5 4v16"/><path d="M10 5v14l10-7z" fill="#000"/>"##,
            Icon::Hand => {
                r##"<path d="M9 11V5a2 2 0 0 1 4 0v5l5 1.2a2 2 0 0 1 1.5 2.2L18.6 19a3 3 0 0 1-3 2.5h-3.2a3 3 0 0 1-2.3-1.1L5.5 15a1.8 1.8 0 0 1 2.6-2.4L9 13.4z"/>"##
            }
            Icon::Minimize => r##"<path d="M6 12h12"/>"##,
            Icon::Maximize => r##"<rect x="6" y="6" width="12" height="12" rx="1.5"/>"##,
            Icon::Settings => {
                r##"<circle cx="12" cy="12" r="3"/><path d="M19.400 15a1.650 1.650 0 0 0 .330 1.820l.060.060a2 2 0 1 1-2.830 2.830l-.060-.060a1.650 1.650 0 0 0-1.820-.330 1.650 1.650 0 0 0-1 1.510V21a2 2 0 1 1-4 0v-.090A1.650 1.650 0 0 0 9 19.400a1.650 1.650 0 0 0-1.820.330l-.060.060a2 2 0 1 1-2.830-2.830l.060-.060A1.650 1.650 0 0 0 4.680 15a1.650 1.650 0 0 0-1.510-1H3a2 2 0 1 1 0-4h.090A1.650 1.650 0 0 0 4.600 9a1.650 1.650 0 0 0-.330-1.820l-.060-.060a2 2 0 1 1 2.830-2.830l.060.060A1.650 1.650 0 0 0 9 4.680a1.650 1.650 0 0 0 1-1.510V3a2 2 0 1 1 4 0v.090a1.650 1.650 0 0 0 1 1.510 1.650 1.650 0 0 0 1.820-.330l.060-.060a2 2 0 1 1 2.830 2.830l-.060.060A1.650 1.650 0 0 0 19.320 9a1.650 1.650 0 0 0 1.510 1H21a2 2 0 1 1 0 4h-.090a1.650 1.650 0 0 0-1.510 1z"/>"##
            }
            Icon::Theme => r##"<circle cx="12" cy="12" r="8.5"/><path d="M12 3.5a8.5 8.5 0 0 1 0 17z" fill="#000"/>"##,
            Icon::Window => r##"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 9h18"/>"##,
            Icon::Drop => r##"<path d="M12 3s6.5 6.6 6.5 11a6.5 6.5 0 0 1-13 0C5.5 9.6 12 3 12 3z"/>"##,
            Icon::Spark => {
                r##"<path d="M11 4l1.8 5.2L18 11l-5.2 1.8L11 18l-1.8-5.2L4 11l5.2-1.8z"/><path d="M19 16v4M17 18h4"/>"##
            }
            Icon::Info => r##"<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5M12 8h.01"/>"##,
            Icon::Cpu => {
                r##"<rect x="6" y="6" width="12" height="12" rx="2"/><rect x="9.500" y="9.500" width="5" height="5" rx="1"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>"##
            }
            Icon::Memory => {
                r##"<rect x="2" y="7" width="20" height="10" rx="2"/><path d="M6 11v2M10 11v2M14 11v2M18 11v2M6 17v3M10 17v3M14 17v3M18 17v3"/>"##
            }
            Icon::Transfer => r##"<path d="M7 4v16M7 4 3 8M7 4l4 4M17 20V4M17 20l-4-4M17 20l4-4"/>"##,
            Icon::Frames => {
                r##"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 4v16M17 4v16M3 9h4M3 15h4M17 9h4M17 15h4"/>"##
            }
            Icon::Pulse => r##"<path d="M3 12h4l3-7 4 14 3-7h4"/>"##,
            Icon::Code => r##"<path d="m8 7-5 5 5 5M16 7l5 5-5 5M14 4l-4 16"/>"##,
            Icon::Globe => {
                r##"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3.500 3.500 3.500 14.500 0 18M12 3c-3.500 3.500-3.500 14.500 0 18"/>"##
            }
            Icon::GitHub => {
                r##"<path d="M9 19c-4 1.300-4-2-6-2.500M15 21v-3.500c0-1 .100-1.400-.500-2 2.800-.300 5.500-1.400 5.500-6a4.600 4.600 0 0 0-1.300-3.200 4.200 4.200 0 0 0-.100-3.200s-1.100-.300-3.500 1.300a12 12 0 0 0-6.200 0C6.500 2.800 5.400 3.100 5.400 3.100a4.200 4.200 0 0 0-.100 3.200A4.600 4.600 0 0 0 4 9.500c0 4.600 2.700 5.700 5.500 6-.600.600-.600 1.200-.500 2V21"/>"##
            }
            Icon::External => {
                r##"<path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>"##
            }
            Icon::User => r##"<circle cx="12" cy="8" r="4"/><path d="M4 21c0-4 3.600-6 8-6s8 2 8 6"/>"##,
            Icon::Scale => r##"<path d="M12 4v16M8 20h8M5 7h14M5 7l-3 6a3 3 0 0 0 6 0zM19 7l-3 6a3 3 0 0 0 6 0z"/>"##,
            Icon::Bolt => r##"<path d="M13 2 4 14h7l-1 8 9-12h-7z"/>"##,
            Icon::Heart => {
                r##"<path d="M12 20s-8-4.600-8-10.500A4.500 4.500 0 0 1 12 6.700 4.500 4.500 0 0 1 20 9.500C20 15.400 12 20 12 20z"/>"##
            }
            Icon::LinkedIn => {
                r##"<rect x="3" y="3" width="18" height="18" rx="3"/><path d="M8 10.500V17M8 7.500h.010M12 17v-6.500M12 13.500a2.750 2.750 0 0 1 5.500 0V17"/>"##
            }
            Icon::TextSize => r##"<path d="M3 18 8 6l5 12M4.800 14h6.400M15 18l3-7 3 7M16 16h4"/>"##,
            Icon::Project => r##"<path d="M3 7l9-4 9 4-9 4z"/><path d="M3 12l9 4 9-4"/><path d="M3 17l9 4 9-4"/>"##,
        }
    }

    const ALL: [Icon; 64] = [
        Icon::Home,
        Icon::Files,
        Icon::Devices,
        Icon::Folder,
        Icon::FolderOpen,
        Icon::File,
        Icon::ChevronRight,
        Icon::ChevronDown,
        Icon::Plus,
        Icon::FolderPlus,
        Icon::Collapse,
        Icon::Refresh,
        Icon::Play,
        Icon::Pause,
        Icon::Stop,
        Icon::ArrowUp,
        Icon::ArrowDown,
        Icon::Close,
        Icon::Search,
        Icon::Back,
        Icon::Enter,
        Icon::Keyboard,
        Icon::Inspect,
        Icon::Record,
        Icon::Phone,
        Icon::Check,
        Icon::Project,
        Icon::Copy,
        Icon::PanelLeft,
        Icon::PanelBottom,
        Icon::PanelRight,
        Icon::PopOut,
        Icon::SideBySide,
        Icon::Pin,
        Icon::HideKeyboard,
        Icon::Rotate,
        Icon::Camera,
        Icon::Video,
        Icon::StopVideo,
        Icon::RunFrom,
        Icon::Hand,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Settings,
        Icon::Theme,
        Icon::Window,
        Icon::Drop,
        Icon::Spark,
        Icon::Info,
        Icon::Code,
        Icon::TextSize,
        Icon::Pulse,
        Icon::Globe,
        Icon::GitHub,
        Icon::LinkedIn,
        Icon::External,
        Icon::User,
        Icon::Scale,
        Icon::Bolt,
        Icon::Heart,
        Icon::Cpu,
        Icon::Memory,
        Icon::Transfer,
        Icon::Frames,
    ];

    fn path(self) -> String {
        format!("icons/{}.svg", self.name())
    }
}

/// The icon at `size` pixels, in the muted text colour; recolour it with `.text_color(...)`
/// on the icon itself: GPUI draws an SVG only in its own colour, never the parent's.
pub fn icon(i: Icon, size: f32) -> Svg {
    svg().path(i.path()).size(px(size)).flex_none().text_color(crate::theme::c(crate::theme::MUTED))
}

/// Serves the icons to GPUI (`Application::with_assets`).
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let found = Icon::ALL.iter().find(|i| i.path() == path);
        Ok(found.map(|i| Cow::Owned(format!("{S}{}</svg>", i.body()).into_bytes())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL.iter().map(|i| SharedString::from(i.path())).filter(|p| p.starts_with(path)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_valid_svg_markup() {
        for i in Icon::ALL {
            let bytes = Assets.load(&i.path()).ok().flatten().expect("icon served");
            let text = String::from_utf8(bytes.into_owned()).expect("utf-8");
            assert!(text.starts_with("<svg") && text.ends_with("</svg>"), "{i:?}");
            assert_eq!(text.matches('"').count() % 2, 0, "{i:?} has an unbalanced quote");
        }
        assert!(Assets.load("icons/none.svg").ok().flatten().is_none());
    }

    /// Parsed and drawn by the same library GPUI uses: an icon it cannot read, or one that
    /// draws nothing, would be invisible in the window.
    #[test]
    fn every_icon_draws_something() {
        use resvg::{tiny_skia, usvg};
        for i in Icon::ALL {
            let bytes = Assets.load(&i.path()).ok().flatten().expect("icon served");
            let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).expect("parses");
            let mut pixmap = tiny_skia::Pixmap::new(24, 24).expect("pixmap");
            resvg::render(&tree, tiny_skia::Transform::identity(), &mut pixmap.as_mut());
            let inked = pixmap.pixels().iter().filter(|p| p.alpha() > 0).count();
            assert!(inked > 20, "{i:?} draws only {inked} pixels");
        }
    }
}
