//! Colour themes of the code editor. To add one, add it to the list and give its colours.
//!
//! One Dark (Atom, MIT), Dracula (MIT) and Solarized (MIT) keep their published colours.

use super::{Rgba8, choice};

choice!(EditorTheme {
    /// Orbit's own, dark or light like the window.
    Match = "match", "Match Orbit";
    OrbitDark = "orbit-dark", "Orbit Dark";
    OrbitLight = "orbit-light", "Orbit Light";
    OneDark = "one-dark", "One Dark";
    Dracula = "dracula", "Dracula";
    SolarizedDark = "solarized-dark", "Solarized Dark";
    SolarizedLight = "solarized-light", "Solarized Light";
    HighContrast = "high-contrast", "High Contrast";
});

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorColors {
    pub background: u32,
    pub text: u32,
    pub line_number: u32,
    pub current_line: Rgba8,
    pub selection: Rgba8,
    pub cursor: u32,
    pub key: u32,
    pub string: u32,
    pub number: u32,
    pub comment: u32,
    pub variable: u32,
    pub error: u32,
}

impl EditorTheme {
    /// `dark`: whether the window is dark now, for `Match`.
    pub fn colors(self, dark: bool) -> EditorColors {
        match self {
            EditorTheme::Match if dark => EditorTheme::OrbitDark.colors(dark),
            EditorTheme::Match => EditorTheme::OrbitLight.colors(dark),
            EditorTheme::OrbitDark => EditorColors {
                background: 0x1a1a1a,
                text: 0xf0f0f0,
                line_number: 0xa8a8a8,
                current_line: Rgba8(0xffffff, 0.05),
                selection: Rgba8(0x4c9aff, 0.35),
                cursor: 0x76b0ff,
                key: 0x8fc0ff,
                string: 0xa5d6a7,
                number: 0xf5b971,
                comment: 0xb0b0b0,
                variable: 0xd5b3ff,
                error: 0xff8a80,
            },
            EditorTheme::OrbitLight => EditorColors {
                background: 0xffffff,
                text: 0x1b1b1b,
                line_number: 0x5c5c5c,
                current_line: Rgba8(0x000000, 0.04),
                selection: Rgba8(0x0a66e8, 0.22),
                cursor: 0x0a66e8,
                key: 0x0550a0,
                string: 0x15602d,
                number: 0x8a4600,
                comment: 0x5c5c5c,
                variable: 0x6b2fb3,
                error: 0xb3261e,
            },
            EditorTheme::OneDark => EditorColors {
                background: 0x282c34,
                text: 0xabb2bf,
                line_number: 0x636d83,
                current_line: Rgba8(0x99bbff, 0.04),
                selection: Rgba8(0x3e4451, 1.),
                cursor: 0x528bff,
                key: 0xe06c75,
                string: 0x98c379,
                number: 0xd19a66,
                comment: 0x5c6370,
                variable: 0xc678dd,
                error: 0xe06c75,
            },
            EditorTheme::Dracula => EditorColors {
                background: 0x282a36,
                text: 0xf8f8f2,
                line_number: 0x6272a4,
                current_line: Rgba8(0x44475a, 0.45),
                selection: Rgba8(0x44475a, 1.),
                cursor: 0xf8f8f2,
                key: 0x8be9fd,
                string: 0xf1fa8c,
                number: 0xbd93f9,
                comment: 0x6272a4,
                variable: 0x50fa7b,
                error: 0xff5555,
            },
            EditorTheme::SolarizedDark => EditorColors {
                background: 0x002b36,
                text: 0x839496,
                line_number: 0x586e75,
                current_line: Rgba8(0x073642, 0.6),
                selection: Rgba8(0x073642, 1.),
                cursor: 0x839496,
                key: 0x268bd2,
                string: 0x2aa198,
                number: 0xd33682,
                comment: 0x586e75,
                variable: 0xcb4b16,
                error: 0xdc322f,
            },
            EditorTheme::SolarizedLight => EditorColors {
                background: 0xfdf6e3,
                text: 0x657b83,
                line_number: 0x93a1a1,
                current_line: Rgba8(0xeee8d5, 0.6),
                selection: Rgba8(0xeee8d5, 1.),
                cursor: 0x657b83,
                key: 0x268bd2,
                string: 0x2aa198,
                number: 0xd33682,
                comment: 0x93a1a1,
                variable: 0xcb4b16,
                error: 0xdc322f,
            },
            EditorTheme::HighContrast => EditorColors {
                background: 0x000000,
                text: 0xffffff,
                line_number: 0xd0d0d0,
                current_line: Rgba8(0xffffff, 0.12),
                selection: Rgba8(0x1f6feb, 0.8),
                cursor: 0xffff00,
                key: 0x7cd0ff,
                string: 0x8df58d,
                number: 0xffd24d,
                comment: 0xc8c8c8,
                variable: 0xe7b8ff,
                error: 0xff9a9a,
            },
        }
    }
}
