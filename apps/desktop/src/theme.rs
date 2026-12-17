//! Colours and small reusable pieces of UI.
//!
//! The colours come from `orbit_studio::look`; screens name what a colour is for ([`Role`]).

use std::cell::{Cell, RefCell};

use crate::icons::{Icon, icon};
use gpui::{
    App, ClickEvent, Div, ElementId, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Stateful, Styled,
    Window, div, prelude::*, px, rgb,
};
use orbit_core::{FlowStatus, StepStatus};
use orbit_studio::look::{EditorColors, Look, Palette, Rgba8, Support, ThemeChoice, is_dark, palette};

const MONO: &str = if cfg!(target_os = "windows") {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};

/// The first font that is installed, else any that calls itself monospaced.
fn pick_mono(installed: &[String]) -> String {
    const KNOWN: [&str; 8] = [
        "DejaVu Sans Mono",
        "Noto Sans Mono",
        "Liberation Mono",
        "Ubuntu Mono",
        "Adwaita Mono",
        "Source Code Pro",
        "JetBrains Mono",
        "FreeMono",
    ];
    let has = |name: &str| installed.iter().any(|f| f == name);
    KNOWN
        .iter()
        .find(|k| has(k))
        .map(|k| (*k).to_string())
        .or_else(|| installed.iter().find(|f| f.ends_with(" Mono")).cloned())
        .unwrap_or_else(|| MONO.to_string())
}

thread_local!(static CODE_FONT: RefCell<SharedString> = const { RefCell::new(SharedString::new_static(MONO)) });

/// The font of code. The editor counts on letters of one width.
pub fn mono() -> SharedString {
    CODE_FONT.with_borrow(Clone::clone)
}

/// Linux has no monospaced font that is always there. Call before the first window.
pub fn find_mono(cx: &App) {
    if cfg!(target_os = "linux") {
        CODE_FONT.set(pick_mono(&cx.text_system().all_font_names()).into());
    }
}

/// What a colour is for. The palette of the moment says what it looks like, when it is drawn:
/// a role that was kept (a line of the output, say) follows a change of theme.
#[derive(Debug, Clone, Copy)]
pub struct Role(fn(&Palette) -> Rgba8);

macro_rules! roles {
    ($($(#[$doc:meta])* $name:ident = $field:ident;)*) => {
        $($(#[$doc])* pub const $name: Role = Role(|p| p.$field);)*
    };
}

roles! {
    /// The window itself.
    WINDOW = window;
    /// The large panel next to the sidebar.
    CONTENT = content;
    CARD = card;
    /// Menus, tooltips, suggestions: never see-through.
    MENU = menu;
    /// Boxes to type in, and quiet buttons.
    FIELD = field;
    HOVER = hover;
    SELECTED = selected;
    LINE = line;
    TEXT = text;
    MUTED = secondary;
    FAINT = faint;
    ACCENT = accent;
    ACCENT_FILL = accent_fill;
    ACCENT_HOVER = accent_hover;
    ON_ACCENT = on_accent;
    PASS = pass;
    FAIL = fail;
    WARN = warn;
    INFRA = infra;
}

/// What is drawn now, worked out once per change of settings.
#[derive(Clone, Copy)]
struct Shown {
    palette: Palette,
    editor: EditorColors,
    /// How much the editor's background covers.
    editor_wash: f32,
    /// For marks on the editor, whose theme may be dark in a light window.
    on_editor: Palette,
    animations: bool,
}

impl Shown {
    fn of(look: &Look, support: Support, system_dark: bool) -> Self {
        let dark = match look.theme {
            ThemeChoice::System => system_dark,
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
        };
        let wash = look.wash(support);
        Self {
            palette: palette(dark, look.accent, wash),
            editor: look.editor_theme.colors(dark),
            editor_wash: look.editor_wash(support, dark),
            on_editor: palette(is_dark(look.editor_theme.colors(dark).background), look.accent, wash),
            animations: look.animations,
        }
    }
}

thread_local! {
    /// Only the window's own thread draws, so only it needs the colours.
    static SHOWN: Cell<Shown> = Cell::new(Shown::of(&Look::default(), Support::None, true));
}

/// Draw with these settings from the next frame on.
pub fn set_look(look: &Look, support: Support, system_dark: bool) {
    SHOWN.set(Shown::of(look, support, system_dark));
}

/// The colours of the code editor.
pub fn editor_colors() -> EditorColors {
    SHOWN.get().editor
}

pub fn editor_background() -> Hsla {
    let s = SHOWN.get();
    fixed_alpha(s.editor.background, s.editor_wash)
}

/// The role's colour on the editor's background.
pub fn on_editor(role: Role) -> Hsla {
    let Rgba8(hex, a) = (role.0)(&SHOWN.get().on_editor);
    fixed_alpha(hex, a)
}

pub fn animations() -> bool {
    SHOWN.get().animations
}

/// A rounded box on the content panel.
pub fn card() -> Div {
    div().rounded(px(10.)).border_1().border_color(c(LINE)).bg(c(CARD))
}

pub fn c(role: Role) -> Hsla {
    let Rgba8(hex, a) = (role.0)(&SHOWN.get().palette);
    fixed_alpha(hex, a)
}

/// The role's colour, covering `a` of what is under it.
pub fn alpha(role: Role, a: f32) -> Hsla {
    fixed_alpha((role.0)(&SHOWN.get().palette).0, a)
}

/// A colour that is the same in every theme: the phone and what is drawn on it, editor themes.
pub fn fixed(hex: u32) -> Hsla {
    fixed_alpha(hex, 1.)
}

pub fn fixed_alpha(hex: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(hex).into();
    h.a = a;
    h
}

pub fn flow_color(s: Option<FlowStatus>) -> Role {
    match s {
        None => ACCENT,
        Some(FlowStatus::Passed) => PASS,
        Some(FlowStatus::Failed) => FAIL,
        Some(FlowStatus::Flaky) => WARN,
        Some(FlowStatus::Error) => INFRA,
        Some(FlowStatus::Skipped | FlowStatus::Cancelled) => MUTED,
    }
}

pub fn step_mark(s: Option<StepStatus>) -> (&'static str, Role) {
    match s {
        None => ("", FAINT),
        Some(StepStatus::Passed) => ("✓", PASS),
        Some(StepStatus::Failed) => ("✕", FAIL),
        Some(StepStatus::Error) => ("✕", INFRA),
        Some(StepStatus::Warned) => ("!", WARN),
        Some(StepStatus::Skipped | StepStatus::Cancelled) => ("–", MUTED),
    }
}

/// How a button looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Filled accent: the one main action on screen.
    Primary,
    /// Subtle fill: secondary actions.
    Secondary,
    /// No fill until hovered: toolbars and icon buttons.
    Ghost,
    /// Red outline: stopping things.
    Danger,
}

/// A button. Disabled buttons are dimmed and ignore clicks.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button_icon(id, None, label, kind, enabled, on_click)
}

/// A button with an icon before its label.
pub fn button_icon(
    id: impl Into<ElementId>,
    glyph: Option<Icon>,
    label: impl Into<SharedString>,
    kind: Kind,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let clear = alpha(TEXT, 0.);
    let (bg, fg, border) = match kind {
        Kind::Primary => (c(ACCENT_FILL), ON_ACCENT, clear),
        Kind::Secondary => (c(FIELD), TEXT, c(LINE)),
        Kind::Ghost => (clear, TEXT, clear),
        Kind::Danger => (clear, FAIL, c(FAIL)),
    };
    let base = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(30.))
        .px_3()
        .rounded(px(7.))
        .text_sm()
        .font_weight(if kind == Kind::Primary { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(c(fg))
        .children(glyph.map(|g| icon(g, 14.).text_color(c(fg))))
        .child(label.into());
    if !enabled {
        return base.opacity(0.35);
    }
    let hover = match kind {
        Kind::Primary => c(ACCENT_HOVER),
        Kind::Danger => alpha(FAIL, 0.15),
        _ => c(HOVER),
    };
    base.cursor_pointer().hover(move |s| s.bg(hover)).on_click(on_click)
}

/// A square icon-only button.
pub fn icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    glyph: Icon,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let group = SharedString::from(format!("{id:?}"));
    let base = div()
        .id(id)
        .group(group.clone())
        .size(px(26.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded_md()
        .child(icon(glyph, 16.).text_color(c(MUTED)).group_hover(group, |s| s.text_color(c(TEXT))))
        .tooltip(tip(label));
    if !enabled {
        return base.opacity(0.35);
    }
    base.cursor_pointer().hover(|s| s.bg(c(HOVER))).on_click(on_click)
}

/// A hover label for a button.
pub struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(c(MENU))
            .border_1()
            .border_color(c(LINE))
            .text_xs()
            .text_color(c(TEXT))
            .child(self.0.clone())
    }
}

/// For `.tooltip(...)`: shows `text` when the pointer rests on the element.
pub fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| cx.new(|_| Tip(text.into())).into()
}

/// Like [`tip`], for text made while running.
pub fn tip_text(text: SharedString) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

/// Small uppercase heading above a group.
pub fn section_title(t: impl Into<SharedString>) -> impl IntoElement {
    div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(c(FAINT)).child(t.into())
}

pub fn dot(color: Role) -> impl IntoElement {
    div().size(px(8.)).rounded_full().bg(c(color)).flex_none()
}

/// A small rounded label, e.g. a platform or a count.
pub fn pill(text: impl Into<SharedString>, color: Role) -> impl IntoElement {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded_md()
        .text_xs()
        .bg(alpha(color, 0.14))
        .text_color(c(color))
        .flex_none()
        .child(text.into())
}

/// A centred icon, title and one line of help, for empty panels.
pub fn empty_state(glyph: Icon, title: &'static str, hint: &'static str) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .py_6()
        .px_4()
        .rounded_xl()
        .border_1()
        .border_dashed()
        .border_color(c(LINE))
        .child(div().text_color(c(FAINT)).child(icon(glyph, 26.)))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(div().text_xs().text_color(c(MUTED)).text_center().child(hint))
}

/// A small panel heading row: title on the left, controls on the right.
pub fn panel_header(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(34.))
        .px_3()
        .flex_none()
        .border_b_1()
        .border_color(c(LINE))
        .child(section_title(title))
        .child(div().flex_1())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_font_is_one_that_is_installed() {
        let have = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_mono(&have(&["Cantarell", "Liberation Mono", "Noto Sans Mono"])), "Noto Sans Mono");
        assert_eq!(pick_mono(&have(&["Cantarell", "Iosevka Mono"])), "Iosevka Mono");
        assert_eq!(pick_mono(&have(&["Noto Sans Mono", "DejaVu Sans Mono"])), "DejaVu Sans Mono");
    }

    #[test]
    fn old_log_lines_follow_a_new_theme() {
        let kept = flow_color(Some(FlowStatus::Failed));
        set_look(&Look { theme: ThemeChoice::Dark, ..Look::default() }, Support::None, false);
        let dark = c(kept);
        set_look(&Look { theme: ThemeChoice::Light, ..Look::default() }, Support::None, true);
        assert_ne!(dark, c(kept));
    }

    #[test]
    fn the_system_theme_is_followed_only_when_asked() {
        let text = |theme, system_dark| {
            set_look(&Look { theme, ..Look::default() }, Support::None, system_dark);
            c(TEXT)
        };
        assert_ne!(text(ThemeChoice::System, true), text(ThemeChoice::System, false));
        assert_eq!(text(ThemeChoice::Dark, true), text(ThemeChoice::Dark, false));
    }

    /// A colour written into a screen would not follow the theme.
    #[test]
    fn screens_hold_no_colour_numbers() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/studio");
        for f in std::fs::read_dir(dir).expect("studio folder").flatten() {
            let text = std::fs::read_to_string(f.path()).expect("readable");
            for (n, line) in text.lines().enumerate() {
                let hex =
                    line.split("0x").skip(1).any(|r| r.len() >= 6 && r[..6].chars().all(|c| c.is_ascii_hexdigit()));
                let on_the_phone = line.contains("fixed(") || line.contains("fixed_alpha(") || line.contains("const ");
                assert!(!hex || on_the_phone, "{}:{}: {line}", f.path().display(), n + 1);
            }
        }
    }
}
