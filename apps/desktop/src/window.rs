//! What differs between windows on macOS, Windows and Linux: the title bar Orbit draws itself,
//! its buttons and edges, and what can be seen behind the window.

use gpui::{
    App, Bounds, Decorations, Div, MouseButton, Pixels, ResizeEdge, Stateful, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowButton, WindowControlArea, WindowDecorations, WindowOptions, div,
    point, prelude::*, px, size,
};
use orbit_studio::look::{Material, Support};

use crate::icons::{Icon, icon};
use crate::theme::{FAIL, HOVER, MUTED, alpha, c};

pub const BAR_H: f32 = 48.;

/// Linux desktops find the window's icon through `orbit-desktop.desktop`.
pub const APP_ID: &str = "orbit-desktop";

/// The window icon for X11; Wayland uses [`APP_ID`], macOS the app bundle, Windows the exe's.
#[cfg(target_os = "linux")]
pub fn app_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let png = include_bytes!("../assets/orbit.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png).ok().map(|i| std::sync::Arc::new(i.into_rgba8()))
}

#[cfg(not(target_os = "linux"))]
pub fn app_icon<T>() -> Option<T> {
    None
}

/// Whether the press that is held began in the title bar.
#[derive(Default)]
struct Grab(std::cell::Cell<bool>);

impl Grab {
    fn press(&self) {
        self.0.set(true);
    }

    /// The pointer moved over the bar: whether the window starts to follow it.
    fn moved(&self, held: bool) -> bool {
        // Once per press: the system takes the pointer, and the release may never arrive.
        self.0.take() && held
    }

    fn release(&self) {
        self.0.set(false);
    }
}

/// The main window: Orbit's bar takes the place of the system's title bar.
pub fn options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Orbit".into()),
            appears_transparent: true,
            // The lights are 14 px high.
            traffic_light_position: Some(point(px(16.), px((BAR_H - 14.) / 2.))),
        }),
        app_owns_titlebar_drag: true,
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(760.), px(480.))),
        app_id: Some(APP_ID.into()),
        icon: app_icon(),
        ..Default::default()
    }
}

pub fn apply(window: &Window, material: Material, support: Support) {
    window.set_background_appearance(match (material, support) {
        (Material::Solid, _) | (_, Support::None) => WindowBackgroundAppearance::Opaque,
        (_, Support::Blur) => WindowBackgroundAppearance::Blurred,
        (_, Support::TransparentOnly) => WindowBackgroundAppearance::Transparent,
    });
}

/// What this system can show behind a window. May wait up to half a second for a Linux desktop.
#[cfg(not(target_os = "linux"))]
pub fn support() -> Support {
    Support::Blur
}

#[cfg(target_os = "linux")]
pub fn support() -> Support {
    use orbit_studio::look::{LinuxSession, linux_support};
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let session = if let Some(display) = set("WAYLAND_DISPLAY") {
        // An absolute WAYLAND_DISPLAY replaces the folder.
        let path = std::path::PathBuf::from(set("XDG_RUNTIME_DIR").unwrap_or_default()).join(display);
        let ask = || {
            let mut s = std::os::unix::net::UnixStream::connect(path)?;
            s.set_read_timeout(Some(std::time::Duration::from_millis(500)))?;
            s.set_write_timeout(Some(std::time::Duration::from_millis(500)))?;
            orbit_studio::wayland::can_blur(&mut s)
        };
        ask().map_or(LinuxSession::Unknown, |blur| LinuxSession::Wayland { blur })
    } else {
        x11_compositor().map_or(LinuxSession::Unknown, |compositor| LinuxSession::X11 { compositor })
    };
    linux_support(session)
}

/// Whether something draws transparent windows: it owns the selection `_NET_WM_CM_S<screen>`.
#[cfg(target_os = "linux")]
fn x11_compositor() -> Option<bool> {
    use x11rb::protocol::xproto::ConnectionExt;
    let (conn, screen) = x11rb::connect(None).ok()?;
    let atom = conn.intern_atom(false, format!("_NET_WM_CM_S{screen}").as_bytes()).ok()?.reply().ok()?.atom;
    Some(conn.get_selection_owner(atom).ok()?.reply().ok()?.owner != x11rb::NONE)
}

/// Orbit draws the window's buttons and edges, rather than the system.
fn own_frame(window: &Window) -> bool {
    !cfg!(target_os = "macos")
        && (cfg!(target_os = "windows") || matches!(window.window_decorations(), Decorations::Client { .. }))
}

/// Makes the empty space of `bar` move the window. What can be clicked in it must `occlude()`.
pub fn movable(bar: Div) -> Stateful<Div> {
    thread_local!(static GRAB: Grab = Grab::default());
    bar.id("title-bar")
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_up(MouseButton::Left, |_, _, _| GRAB.with(Grab::release))
        .on_mouse_down(MouseButton::Left, |ev, window, _| {
            GRAB.with(Grab::press);
            if ev.click_count == 2 {
                if cfg!(target_os = "macos") { window.titlebar_double_click() } else { window.zoom_window() }
            }
        })
        .on_mouse_move(|ev, window, _| {
            if GRAB.with(|g| g.moved(ev.pressed_button == Some(MouseButton::Left))) {
                window.start_window_move();
            }
        })
}

/// The room at the left of the bar: for the traffic lights, or for buttons a Linux desktop
/// puts there.
pub fn left_buttons(window: &Window, cx: &App) -> Div {
    if cfg!(target_os = "macos") {
        // In full screen the lights are away.
        return div().flex_none().w(px(if window.is_fullscreen() { 0. } else { 66. }));
    }
    buttons(window, cx.button_layout().map(|l| l.left.to_vec()).unwrap_or_default())
}

pub fn right_buttons(window: &Window, cx: &App) -> Div {
    if cfg!(target_os = "macos") {
        return div();
    }
    let usual = || vec![Some(WindowButton::Minimize), Some(WindowButton::Maximize), Some(WindowButton::Close)];
    buttons(window, cx.button_layout().map_or_else(usual, |l| l.right.to_vec()))
}

fn buttons(window: &Window, which: Vec<Option<WindowButton>>) -> Div {
    let row = div().flex().flex_none().gap_1();
    if !own_frame(window) {
        return row;
    }
    let can = window.window_controls();
    row.children(which.into_iter().flatten().filter_map(|b| {
        let (id, glyph, area, shown) = match b {
            WindowButton::Minimize => ("window-min", Icon::Minimize, WindowControlArea::Min, can.minimize),
            WindowButton::Maximize => ("window-max", Icon::Maximize, WindowControlArea::Max, can.maximize),
            WindowButton::Close => ("window-close", Icon::Close, WindowControlArea::Close, true),
        };
        let hover = if b == WindowButton::Close { alpha(FAIL, 0.3) } else { c(HOVER) };
        shown.then(|| {
            div()
                .id(id)
                .occlude()
                .window_control_area(area)
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .hover(move |s| s.bg(hover))
                .child(icon(glyph, 15.).text_color(c(MUTED)))
                .on_click(move |_, window, _| match b {
                    // Windows acts on the area itself.
                    _ if cfg!(target_os = "windows") => {}
                    WindowButton::Minimize => window.minimize_window(),
                    WindowButton::Maximize => window.zoom_window(),
                    WindowButton::Close => window.remove_window(),
                })
        })
    }))
}

/// A Linux desktop that leaves even a usual window without a title bar (GNOME on Wayland).
pub fn is_bare(window: &Window) -> bool {
    cfg!(target_os = "linux") && own_frame(window)
}

/// Edges to resize the window by, where the system has none (Linux, when Orbit draws the frame).
pub fn edges(window: &Window) -> Vec<Stateful<Div>> {
    const W: f32 = 5.;
    const CORNER: f32 = 12.;
    if !cfg!(target_os = "linux") || !own_frame(window) || window.is_maximized() || window.is_fullscreen() {
        return Vec::new();
    }
    let edge = |id: &'static str, e: ResizeEdge| {
        div().id(id).absolute().occlude().on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(e);
        })
    };
    let (w, corner) = (px(W), px(CORNER));
    vec![
        edge("edge-t", ResizeEdge::Top).top_0().left_0().right_0().h(w).cursor_ns_resize(),
        edge("edge-b", ResizeEdge::Bottom).bottom_0().left_0().right_0().h(w).cursor_ns_resize(),
        edge("edge-l", ResizeEdge::Left).top_0().bottom_0().left_0().w(w).cursor_ew_resize(),
        edge("edge-r", ResizeEdge::Right).top_0().bottom_0().right_0().w(w).cursor_ew_resize(),
        edge("edge-tl", ResizeEdge::TopLeft).top_0().left_0().size(corner).cursor_nwse_resize(),
        edge("edge-tr", ResizeEdge::TopRight).top_0().right_0().size(corner).cursor_nesw_resize(),
        edge("edge-bl", ResizeEdge::BottomLeft).bottom_0().left_0().size(corner).cursor_nesw_resize(),
        edge("edge-br", ResizeEdge::BottomRight).bottom_0().right_0().size(corner).cursor_nwse_resize(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_press_in_the_bar_moves_the_window() {
        let g = Grab::default();
        assert!(!g.moved(true), "a selection dragged up into the bar");
        g.press();
        assert!(g.moved(true));
        assert!(!g.moved(true), "a move starts once, its release may never arrive");
        g.press();
        g.release();
        assert!(!g.moved(true));
        g.press();
        assert!(!g.moved(false), "released outside the window");
        assert!(!g.moved(true));
    }
}
