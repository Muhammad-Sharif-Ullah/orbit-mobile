//! How the desktop app looks: what the user chose, what their system can do, and the colours
//! that follow from both. Plain data, so that all of it is tested without a window.

use std::ffi::OsString;
use std::path::PathBuf;

mod editor;
#[cfg(test)]
mod tests;

pub use editor::{EditorColors, EditorTheme};

/// A choice that is saved by name and offered in a list.
macro_rules! choice {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $v:ident = $key:literal, $label:literal;)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($(#[$vdoc])* $v,)* }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$v,)*];
            /// The name in the settings file.
            pub fn key(self) -> &'static str { match self { $(Self::$v => $key,)* } }
            /// The name in the window.
            pub fn label(self) -> &'static str { match self { $(Self::$v => $label,)* } }
            pub fn from_key(key: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|c| c.key() == key)
            }
        }
    };
}
pub(crate) use choice;

choice!(ThemeChoice {
    System = "system", "System";
    Dark = "dark", "Dark";
    Light = "light", "Light";
});

choice!(
    /// What the window is made of.
    Material {
        Glass = "glass", "Liquid Glass";
        Translucent = "translucent", "Translucent";
        Solid = "solid", "Solid";
    }
);

choice!(Accent {
    Blue = "blue", "Blue";
    Purple = "purple", "Purple";
    Pink = "pink", "Pink";
    Orange = "orange", "Red-orange";
    Amber = "amber", "Amber";
    Green = "green", "Green";
    Teal = "teal", "Teal";
});

impl Accent {
    /// The colour of its swatch.
    pub fn color(self) -> u32 {
        match self {
            Accent::Blue => 0x0a66e8,
            Accent::Purple => 0x8058b0,
            Accent::Pink => 0xd6006f,
            Accent::Orange => 0xf0532d,
            Accent::Amber => 0xffad33,
            Accent::Green => 0x0b7a24,
            Accent::Teal => 0x00adb5,
        }
    }
}

/// What the system can show behind a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Support {
    Blur,
    /// See-through, but sharp: only a strong wash keeps text readable.
    TransparentOnly,
    #[default]
    None,
}

/// What a Linux desktop answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxSession {
    Wayland {
        blur: bool,
    },
    X11 {
        compositor: bool,
    },
    /// It could not be asked, or did not answer in time.
    Unknown,
}

pub fn linux_support(s: LinuxSession) -> Support {
    match s {
        LinuxSession::Wayland { blur: true } => Support::Blur,
        LinuxSession::Wayland { blur: false } | LinuxSession::X11 { compositor: true } => Support::TransparentOnly,
        LinuxSession::X11 { compositor: false } | LinuxSession::Unknown => Support::None,
    }
}

/// How strongly the window, and the panel in it, cover what is behind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wash {
    pub window: f32,
    pub content: f32,
}

const CLEAREST: Wash = Wash { window: 0.50, content: 0.30 };
const STRONGEST: Wash = Wash { window: 0.98, content: 0.95 };
/// The slider position of a material's own wash.
pub const WASH_DEFAULT: f32 = 0.5;

/// Everything the user can choose.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub theme: ThemeChoice,
    /// `None` until the user chooses: glass where it works, otherwise solid.
    pub material: Option<Material>,
    /// Slider positions, 0 (clearest) to 1.
    pub glass_wash: f32,
    pub translucent_wash: f32,
    pub accent: Accent,
    pub animations: bool,
    pub editor_theme: EditorTheme,
    /// The editor paints its theme's background instead of letting the material through.
    pub editor_solid: bool,
    pub editor_font: u8,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            material: None,
            glass_wash: WASH_DEFAULT,
            translucent_wash: WASH_DEFAULT,
            accent: Accent::Blue,
            animations: true,
            editor_theme: EditorTheme::Match,
            editor_solid: false,
            editor_font: 13,
        }
    }
}

impl Look {
    pub const FONTS: std::ops::RangeInclusive<u8> = 11..=20;

    pub fn to_text(&self) -> String {
        let material = self.material.map(|m| format!("material={}\n", m.key())).unwrap_or_default();
        format!(
            "theme={}\n{material}glass_wash={}\ntranslucent_wash={}\naccent={}\nanimations={}\neditor_theme={}\neditor_solid={}\neditor_font={}\n",
            self.theme.key(),
            self.glass_wash,
            self.translucent_wash,
            self.accent.key(),
            self.animations,
            self.editor_theme.key(),
            self.editor_solid,
            self.editor_font
        )
    }

    /// Lines that cannot be read keep their default; lines from a newer Orbit are passed over.
    pub fn from_text(text: &str) -> Self {
        fn set<T>(to: &mut T, v: Option<T>) {
            if let Some(v) = v {
                *to = v;
            }
        }
        let wash = |v: &str| v.parse::<f32>().ok().filter(|n| n.is_finite()).map(|n| n.clamp(0., 1.));
        let mut l = Self::default();
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let v = v.trim();
            match k.trim() {
                "theme" => set(&mut l.theme, ThemeChoice::from_key(v)),
                "material" => l.material = Material::from_key(v),
                "glass_wash" => set(&mut l.glass_wash, wash(v)),
                "translucent_wash" => set(&mut l.translucent_wash, wash(v)),
                "accent" => set(&mut l.accent, Accent::from_key(v)),
                "animations" => set(&mut l.animations, v.parse().ok()),
                "editor_theme" => set(&mut l.editor_theme, EditorTheme::from_key(v)),
                "editor_solid" => set(&mut l.editor_solid, v.parse().ok()),
                "editor_font" => set(
                    &mut l.editor_font,
                    v.parse::<u8>().ok().map(|n| n.clamp(*Self::FONTS.start(), *Self::FONTS.end())),
                ),
                _ => {}
            }
        }
        l
    }

    /// The material that is drawn, which is solid when the system cannot do the chosen one.
    pub fn shown(&self, s: Support) -> Material {
        match (self.material.unwrap_or(Material::Glass), s) {
            (m, Support::Blur) => m,
            (Material::Translucent, Support::TransparentOnly) if self.material.is_some() => Material::Translucent,
            _ => Material::Solid,
        }
    }

    pub fn wash(&self, s: Support) -> Wash {
        let (own, at) = match (self.shown(s), s) {
            (Material::Solid, _) => return Wash { window: 1., content: 1. },
            (Material::Glass, _) => (Wash { window: 0.65, content: 0.40 }, self.glass_wash),
            (Material::Translucent, Support::Blur) => (Wash { window: 0.85, content: 0.65 }, self.translucent_wash),
            (Material::Translucent, _) => (Wash { window: 0.92, content: 0.80 }, self.translucent_wash),
        };
        // The material's own wash sits in the middle of the slider.
        let mix = |a: Wash, b: Wash, t: f32| Wash {
            window: a.window + (b.window - a.window) * t,
            content: a.content + (b.content - a.content) * t,
        };
        if at < WASH_DEFAULT {
            mix(CLEAREST, own, at / WASH_DEFAULT)
        } else {
            mix(own, STRONGEST, (at - WASH_DEFAULT) / (1. - WASH_DEFAULT))
        }
    }
}

impl Look {
    /// How much the editor's background covers, in a window that is `dark` or not.
    pub fn editor_wash(&self, s: Support, dark: bool) -> f32 {
        let content = self.wash(s).content;
        if self.editor_solid {
            return 1.;
        }
        let theme = self.editor_theme.colors(dark);
        if is_dark(theme.background) != dark {
            // Its letters are as dark (or light) as the window around it.
            content.max(0.95)
        } else if matches!(self.editor_theme, EditorTheme::Match | EditorTheme::OrbitDark | EditorTheme::OrbitLight) {
            content
        } else {
            // Made for their own background, with softer letters than Orbit's.
            content.max(0.80)
        }
    }
}

/// Whether light text is the one to read on `color`.
pub fn is_dark(color: u32) -> bool {
    contrast(0xffffff, color) > contrast(0x000000, color)
}

/// A colour (`0xRRGGBB`) and how much it covers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba8(pub u32, pub f32);

/// Every colour of the window, by what it is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub window: Rgba8,
    pub content: Rgba8,
    pub card: Rgba8,
    /// Menus, tooltips and suggestions: never see-through.
    pub menu: Rgba8,
    pub field: Rgba8,
    pub hover: Rgba8,
    pub selected: Rgba8,
    pub line: Rgba8,
    pub text: Rgba8,
    pub secondary: Rgba8,
    pub faint: Rgba8,
    /// For marks, icons and links.
    pub accent: Rgba8,
    /// For the main button, and its text.
    pub accent_fill: Rgba8,
    pub accent_hover: Rgba8,
    pub on_accent: Rgba8,
    pub pass: Rgba8,
    pub fail: Rgba8,
    pub warn: Rgba8,
    pub infra: Rgba8,
}

pub fn palette(dark: bool, accent: Accent, wash: Wash) -> Palette {
    let base = accent.color();
    let on = if contrast(0xffffff, base) >= 4.5 { 0xffffff } else { 0x000000 };
    // Away from the text on it, so that hovering never makes it harder to read.
    let hover = over(Rgba8(if on == 0 { 0xffffff } else { 0x000000 }, 0.12), base);
    let shared = |text: Palette| Palette {
        accent_fill: Rgba8(base, 1.),
        accent_hover: Rgba8(hover, 1.),
        on_accent: Rgba8(on, 1.),
        ..text
    };
    let none = Rgba8(0, 0.);
    if dark {
        let white = |a| Rgba8(0xffffff, a);
        shared(Palette {
            window: Rgba8(0x202020, wash.window),
            content: Rgba8(0x141414, wash.content),
            card: white(0.055),
            menu: Rgba8(0x2c2c2c, 1.),
            field: white(0.055),
            hover: white(0.06),
            selected: white(0.10),
            line: white(0.09),
            text: white(0.94),
            secondary: white(0.80),
            faint: white(0.66),
            accent: Rgba8(over(Rgba8(0xffffff, 0.45), base), 1.),
            pass: Rgba8(0x4cc97f, 1.),
            fail: Rgba8(0xff8a80, 1.),
            warn: Rgba8(0xf5b547, 1.),
            infra: Rgba8(0xbfa2ff, 1.),
            accent_fill: none,
            accent_hover: none,
            on_accent: none,
        })
    } else {
        let black = |a| Rgba8(0x000000, a);
        shared(Palette {
            window: Rgba8(0xf3f3f3, wash.window),
            content: Rgba8(0xffffff, wash.content),
            card: Rgba8(0xffffff, 0.70),
            menu: Rgba8(0xfbfbfb, 1.),
            field: Rgba8(0xffffff, 0.70),
            hover: black(0.04),
            selected: black(0.08),
            line: black(0.11),
            text: black(0.90),
            secondary: black(0.74),
            faint: black(0.62),
            accent: Rgba8(over(Rgba8(0x000000, 0.25), base), 1.),
            pass: Rgba8(0x13693f, 1.),
            fail: Rgba8(0xb3261e, 1.),
            warn: Rgba8(0x7a4f00, 1.),
            infra: Rgba8(0x5f35b5, 1.),
            accent_fill: none,
            accent_hover: none,
            on_accent: none,
        })
    }
}

fn channels(c: u32) -> [f32; 3] {
    [16, 8, 0].map(|s| (c >> s & 0xff) as f32)
}

/// `top` painted on an opaque colour.
pub fn over(top: Rgba8, under: u32) -> u32 {
    let (t, u) = (channels(top.0), channels(under));
    (0..3).fold(0, |out, i| out << 8 | (t[i] * top.1 + u[i] * (1. - top.1)).round() as u32)
}

/// How well two colours can be told apart, 1 to 21 (WCAG 2).
pub fn contrast(a: u32, b: u32) -> f32 {
    let light = |c: u32| {
        let [r, g, b] = channels(c).map(|v| {
            let v = v / 255.;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// Orbit's settings folder. `os` is `std::env::consts::OS`.
pub fn config_dir(var: impl Fn(&str) -> Option<OsString>, os: &str) -> Option<PathBuf> {
    let dir = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = match os {
        "windows" => dir("APPDATA")?,
        "macos" => dir("HOME")?.join("Library/Application Support"),
        _ => dir("HOME")?.join(".config"),
    };
    Some(base.join("orbit"))
}
