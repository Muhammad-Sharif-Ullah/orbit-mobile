use std::path::PathBuf;

use super::*;

const GROUNDS: [u32; 2] = [0xffffff, 0x000000];

/// What the eye gets for `text` on `layers` (lowest first) over `ground`.
fn seen(text: Rgba8, layers: &[Rgba8], ground: u32) -> f32 {
    let back = layers.iter().fold(ground, |under, l| over(*l, under));
    contrast(over(text, back), back)
}

fn materials() -> Vec<(Material, Support)> {
    vec![
        (Material::Glass, Support::Blur),
        (Material::Translucent, Support::Blur),
        (Material::Translucent, Support::TransparentOnly),
        (Material::Solid, Support::None),
    ]
}

#[test]
fn settings_come_back_after_a_restart() {
    let look = Look {
        theme: ThemeChoice::Light,
        material: Some(Material::Translucent),
        glass_wash: 0.2,
        translucent_wash: 0.8,
        accent: Accent::Teal,
        animations: false,
        editor_theme: EditorTheme::Dracula,
        editor_solid: true,
        editor_font: 16,
    };
    assert_eq!(Look::from_text(&look.to_text()), look);
    assert_eq!(Look::from_text(&Look::default().to_text()), Look::default());
}

#[test]
fn a_damaged_line_costs_only_itself() {
    let look = Look::from_text(
        "theme=purple\naccent=green\n\u{0}garbage\nglass_wash=NaN\nfrom_the_future=1\neditor_font=x\nanimations=false",
    );
    assert_eq!(look, Look { accent: Accent::Green, animations: false, ..Look::default() });
    assert_eq!(Look::from_text(""), Look::default());
}

#[test]
fn glass_without_blur_shows_solid_and_stays_saved() {
    let look = Look { material: Some(Material::Glass), ..Look::default() };
    assert_eq!(look.shown(Support::Blur), Material::Glass);
    assert_eq!(look.shown(Support::TransparentOnly), Material::Solid);
    assert_eq!(look.shown(Support::None), Material::Solid);
    assert!(look.to_text().contains("material=glass"));
}

#[test]
fn a_new_user_gets_glass_where_it_works() {
    assert_eq!(Look::default().shown(Support::Blur), Material::Glass);
    assert_eq!(Look::default().shown(Support::TransparentOnly), Material::Solid);
}

#[test]
fn washes_match_the_design() {
    let wash = |m, s| Look { material: Some(m), ..Look::default() }.wash(s);
    assert_eq!(wash(Material::Glass, Support::Blur), Wash { window: 0.65, content: 0.40 });
    assert_eq!(wash(Material::Translucent, Support::Blur), Wash { window: 0.85, content: 0.65 });
    assert_eq!(wash(Material::Translucent, Support::TransparentOnly), Wash { window: 0.92, content: 0.80 });
    assert_eq!(wash(Material::Solid, Support::Blur), Wash { window: 1., content: 1. });
    let clear = Look { glass_wash: 0., ..Look::default() }.wash(Support::Blur);
    assert_eq!(clear, Wash { window: 0.50, content: 0.30 });
}

#[test]
fn text_is_readable_over_white_and_black() {
    for (material, support) in materials() {
        let look = Look { material: Some(material), ..Look::default() };
        for dark in [true, false] {
            let p = palette(dark, Accent::Blue, look.wash(support));
            for ground in GROUNDS {
                for layers in [&[p.window][..], &[p.window, p.content], &[p.window, p.content, p.card]] {
                    let second = if material == Material::Solid { 4.5 } else { 3.0 };
                    for (name, text, least) in
                        [("text", p.text, 4.5), ("secondary", p.secondary, second), ("faint", p.faint, 3.0)]
                    {
                        let got = seen(text, layers, ground);
                        let at = layers.len();
                        assert!(got >= least, "{material:?} dark={dark} {name} on {at} layers: {got:.2}");
                    }
                }
            }
        }
    }
}

#[test]
fn button_text_is_readable_in_every_accent() {
    for accent in Accent::ALL.iter().copied() {
        for dark in [true, false] {
            let p = palette(dark, accent, Wash { window: 1., content: 1. });
            assert!(contrast(p.on_accent.0, p.accent_fill.0) >= 4.5, "{accent:?}");
        }
    }
}

#[test]
fn orbit_editor_themes_are_readable() {
    for (material, support) in materials() {
        let wash = Look { material: Some(material), ..Look::default() }.wash(support);
        for (theme, dark) in [(EditorTheme::OrbitDark, true), (EditorTheme::OrbitLight, false)] {
            let (p, e) = (palette(dark, Accent::Blue, wash), theme.colors(dark));
            for ground in GROUNDS {
                let layers = [p.window, p.content, Rgba8(e.background, wash.content)];
                assert!(seen(Rgba8(e.text, 1.), &layers, ground) >= 4.5, "{theme:?} {material:?}");
                for color in [e.key, e.string, e.number, e.comment, e.variable, e.line_number, e.error] {
                    let got = seen(Rgba8(color, 1.), &layers, ground);
                    assert!(got >= 3.0, "{theme:?} {material:?} {color:06x}: {got:.2}");
                }
            }
        }
    }
    let e = EditorTheme::HighContrast.colors(true);
    for color in [e.text, e.key, e.string, e.number, e.comment, e.variable, e.line_number, e.error] {
        assert!(contrast(color, e.background) >= 7.0, "{color:06x}");
    }
}

#[test]
fn every_editor_theme_is_its_own() {
    let own = &EditorTheme::ALL[1..];
    for (i, a) in own.iter().enumerate() {
        for b in &own[i + 1..] {
            assert_ne!(a.colors(true), b.colors(true), "{a:?} {b:?}");
        }
    }
    assert_eq!(EditorTheme::Match.colors(true), EditorTheme::OrbitDark.colors(true));
    assert_eq!(EditorTheme::Match.colors(false), EditorTheme::OrbitLight.colors(false));
}

#[test]
fn font_size_stays_between_11_and_20() {
    assert_eq!(Look::from_text("editor_font=4").editor_font, 11);
    assert_eq!(Look::from_text("editor_font=90").editor_font, 20);
    assert_eq!(Look::default().editor_font, 13);
}

#[test]
fn linux_is_asked_what_it_can_do() {
    assert_eq!(linux_support(LinuxSession::Wayland { blur: true }), Support::Blur);
    assert_eq!(linux_support(LinuxSession::Wayland { blur: false }), Support::TransparentOnly);
    assert_eq!(linux_support(LinuxSession::X11 { compositor: true }), Support::TransparentOnly);
    assert_eq!(linux_support(LinuxSession::X11 { compositor: false }), Support::None);
    assert_eq!(linux_support(LinuxSession::Unknown), Support::None);
}

#[test]
fn config_dir_works_without_home_on_windows() {
    let vars = |set: &'static [(&'static str, &'static str)]| {
        move |k: &str| set.iter().find(|(n, _)| *n == k).map(|(_, v)| OsString::from(v))
    };
    assert_eq!(config_dir(vars(&[("APPDATA", "/roaming")]), "windows"), Some(PathBuf::from("/roaming/orbit")));
    let home = &[("HOME", "/home/me")];
    assert_eq!(config_dir(vars(home), "macos"), Some("/home/me/Library/Application Support/orbit".into()));
    assert_eq!(config_dir(vars(home), "linux"), Some("/home/me/.config/orbit".into()));
    assert_eq!(config_dir(vars(&[]), "linux"), None);
}

/// Dark letters on a dark window behind glass (or light on light) would vanish.
#[test]
fn an_editor_theme_unlike_the_window_stays_readable() {
    for (material, support) in materials() {
        let look = |t| Look { material: Some(material), editor_theme: t, ..Look::default() };
        for theme in EditorTheme::ALL[1..].iter().copied() {
            for dark in [true, false] {
                let (l, e) = (look(theme), theme.colors(dark));
                let p = palette(dark, Accent::Blue, l.wash(support));
                // What the theme itself offers is the most that can be asked for.
                let own = contrast(e.text, e.background);
                let least = (own * 0.8).min(4.5);
                for ground in GROUNDS {
                    let layers = [p.window, p.content, p.card, Rgba8(e.background, l.editor_wash(support, dark))];
                    let got = seen(Rgba8(e.text, 1.), &layers, ground);
                    assert!(got >= least, "{theme:?} {material:?} dark={dark}: {got:.2} < {least:.2}");
                }
            }
        }
    }
    let mine = look_default_wash();
    assert_eq!(mine, 0.40, "Orbit's own theme lets the glass through as the content does");
}

fn look_default_wash() -> f32 {
    Look::default().editor_wash(Support::Blur, true)
}
