//! The Settings page: a list of sections, and cards that change the look at once.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Window, canvas, deferred, div, prelude::*, px,
};
use orbit_studio::look::{Accent, EditorTheme, Look, Material, Support, ThemeChoice, WASH_DEFAULT};

use super::Studio;
use super::editor::highlight;
use super::sidebar::nav_row;
use crate::controls::{caution, dropdown, setting_row, slider, step_button, toggle};
use crate::icons::Icon;
use crate::theme::{
    ACCENT_FILL, FAINT, LINE, MENU, MUTED, ON_ACCENT, PASS, TEXT, WARN, c, card, editor_background, editor_colors,
    fixed, mono, tip,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Editor,
    Runs,
    Keyboard,
    CommandLine,
    About,
}

/// The settings that are chosen from a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Theme,
    Material,
    EditorTheme,
}

/// What the page itself remembers.
pub(super) struct Page {
    section: Section,
    /// The open list, and the row the arrow keys are on.
    open: Option<(Pick, usize)>,
    pub(super) focus: FocusHandle,
    /// Where the button of the open list is.
    button: Rc<Cell<Bounds<Pixels>>>,
    /// The wash slider: where it is, and whether it is held.
    track: Rc<Cell<Bounds<Pixels>>>,
    sliding: bool,
    /// The switch changed last, which slides.
    flipped: &'static str,
    /// The `orbit` command on this computer.
    pub(super) cli: CliState,
    /// The author's photo on the About page, once downloaded.
    pub(super) photo: Option<std::sync::Arc<gpui::Image>>,
    pub(super) photo_asked: bool,
}

/// What is known about the `orbit` command here.
#[derive(Debug, Default)]
pub(super) struct CliState {
    pub checked: bool,
    pub busy: bool,
    /// Where it is and its version (or why it did not say).
    pub found: Option<(std::path::PathBuf, Result<String, String>)>,
    /// What the last install did.
    pub message: Option<Result<String, String>>,
}

impl Page {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            section: Section::Appearance,
            open: None,
            focus,
            button: Rc::default(),
            track: Rc::default(),
            sliding: false,
            cli: CliState::default(),
            photo: None,
            photo_asked: false,
            flipped: "",
        }
    }
}

struct Choice {
    label: &'static str,
    enabled: bool,
}

const TRACK_W: f32 = 186.;
const NO_BLUR: &str = "This desktop does not support blur behind windows.";
const NO_CLEAR: &str = "This desktop does not support see-through windows.";

impl Studio {
    fn choices(&self, pick: Pick) -> (Vec<Choice>, usize) {
        fn list<T: Copy + PartialEq>(all: &[T], now: T, label: fn(T) -> &'static str) -> (Vec<Choice>, usize) {
            let at = all.iter().position(|v| *v == now).unwrap_or(0);
            (all.iter().map(|v| Choice { label: label(*v), enabled: true }).collect(), at)
        }
        match pick {
            Pick::Theme => list(ThemeChoice::ALL, self.look().theme, ThemeChoice::label),
            Pick::EditorTheme => list(EditorTheme::ALL, self.look().editor_theme, EditorTheme::label),
            Pick::Material => {
                let (mut l, at) = list(Material::ALL, self.look().shown(self.support()), Material::label);
                for (row, m) in l.iter_mut().zip(Material::ALL) {
                    row.enabled = Look { material: Some(*m), ..Look::default() }.shown(self.support()) == *m;
                }
                (l, at)
            }
        }
    }

    /// Choose row `i` of a list. Rows that this computer cannot do change nothing.
    pub fn choose(&mut self, pick: Pick, i: usize, cx: &mut Context<Self>) {
        if !self.choices(pick).0.get(i).is_some_and(|c| c.enabled) {
            return;
        }
        let mut look = self.look().clone();
        match pick {
            Pick::Theme => look.theme = ThemeChoice::ALL[i],
            Pick::Material => look.material = Some(Material::ALL[i]),
            Pick::EditorTheme => look.editor_theme = EditorTheme::ALL[i],
        }
        self.settings.open = None;
        self.set_look(look, cx);
        cx.notify();
    }

    pub fn open_list(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.settings.open = Some((pick, 0));
        cx.notify();
    }

    /// The middle of the open list's button (self-test).
    pub fn list_button(&self) -> Option<gpui::Point<Pixels>> {
        self.settings.open.map(|_| self.settings.button.get().center())
    }

    pub fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.settings.section = section;
        self.settings.open = None;
        if section == Section::CommandLine {
            self.check_cli(cx);
        }
        if section == Section::About {
            self.fetch_photo(cx);
        }
        cx.notify();
    }

    fn on_settings_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((pick, at)) = self.settings.open else { return };
        let n = self.choices(pick).0.len();
        match ev.keystroke.key.as_str() {
            "down" => self.settings.open = Some((pick, (at + 1) % n)),
            "up" => self.settings.open = Some((pick, (at + n - 1) % n)),
            "enter" | "space" => self.choose(pick, at, cx),
            "escape" => self.settings.open = None,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn picker(&self, pick: Pick, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, now) = self.choices(pick);
        let id = match pick {
            Pick::Theme => "pick-theme",
            Pick::Material => "pick-material",
            Pick::EditorTheme => "pick-editor-theme",
        };
        let label = rows.get(now).map_or("", |r| r.label);
        let button = dropdown(id, label).on_click(cx.listener(move |s, _: &ClickEvent, window, cx| {
            s.settings.open = if s.settings.open.is_some_and(|(p, _)| p == pick) { None } else { Some((pick, now)) };
            s.settings.focus.focus(window, cx);
            cx.notify();
        }));
        let list = self.settings.open.filter(|(p, _)| *p == pick).map(|(_, at)| {
            let mut list = div()
                .id("choices")
                .occlude()
                .absolute()
                .top(px(34.))
                .right_0()
                .w(px(190.))
                .p(px(5.))
                .rounded(px(12.))
                .bg(c(MENU))
                .border_1()
                .border_color(c(LINE))
                .shadow_lg()
                .on_mouse_down_out(cx.listener(|s, ev: &MouseDownEvent, _, cx| {
                    // Its own button closes it when the click is done.
                    if s.settings.button.get().contains(&ev.position) {
                        return;
                    }
                    s.settings.open = None;
                    cx.notify();
                }));
            for (i, r) in rows.into_iter().enumerate() {
                let lit = i == at && r.enabled;
                list = list.child(
                    div()
                        .id(("choice", i))
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(26.))
                        .px_2()
                        .rounded(px(7.))
                        .when(lit, |d| d.bg(c(ACCENT_FILL)).text_color(c(ON_ACCENT)))
                        .when(!r.enabled, |d| d.text_color(c(FAINT)).opacity(0.6))
                        .child(div().w(px(12.)).child(if i == now { "✓" } else { "" }))
                        .child(r.label)
                        .when(r.enabled, |d| {
                            d.cursor_pointer()
                                .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                                    if *over && s.settings.open.is_some() {
                                        s.settings.open = Some((pick, i));
                                        cx.notify();
                                    }
                                }))
                                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| s.choose(pick, i, cx)))
                        }),
                );
            }
            deferred(list).with_priority(1)
        });
        let place = list.is_some().then(|| {
            let place = Rc::clone(&self.settings.button);
            canvas(move |b, _, _| place.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
        });
        div().relative().flex_none().child(button).children(place).children(list)
    }

    fn switch(
        &self,
        id: &'static str,
        on: bool,
        change: fn(&mut Look, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        toggle(
            id,
            on,
            self.settings.flipped == id,
            cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.settings.flipped = id;
                let mut look = s.look().clone();
                change(&mut look, !on);
                s.set_look(look, cx);
            }),
        )
    }

    fn slide_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let track = self.settings.track.get();
        // The knob's middle follows the pointer.
        let at = ((f32::from(x - track.left()) - 10.) / (TRACK_W - 20.)).clamp(0., 1.);
        let mut look = self.look().clone();
        match look.shown(self.support()) {
            Material::Glass => look.glass_wash = at,
            Material::Translucent => look.translucent_wash = at,
            Material::Solid => return,
        }
        self.try_look(look, cx);
    }

    fn wash_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = match self.look().shown(self.support()) {
            Material::Glass => self.look().glass_wash,
            Material::Translucent => self.look().translucent_wash,
            Material::Solid => return None,
        };
        let track = Rc::clone(&self.settings.track);
        let measure = canvas(move |b, _, _| track.set(b), |_, _, _, _| {}).absolute().size_full();
        let control = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .child(slider("wash", at, TRACK_W).child(measure).on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, ev: &MouseDownEvent, _, cx| {
                    s.settings.sliding = true;
                    s.slide_to(ev.position.x, cx);
                }),
            ))
            .child(div().w(px(26.)).text_color(c(MUTED)).child(format!("{:.0}", at * 100.)));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(setting_row(
                    Icon::Project,
                    "Surface wash",
                    "How strongly Orbit's own surfaces cover what is behind the window.",
                    control,
                ))
                .when(at < WASH_DEFAULT, |d| d.child(caution("Text can be hard to read over bright windows.")))
                .into_any_element(),
        )
    }

    fn appearance(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let look = self.look();
        let mut swatches = div().flex().flex_none().gap_2();
        for (i, a) in Accent::ALL.iter().copied().enumerate() {
            let chosen = look.accent == a;
            swatches = swatches.child(
                div()
                    .id(("accent", i))
                    .size(px(26.))
                    .p(px(2.))
                    .rounded_full()
                    .border_2()
                    .border_color(if chosen { c(TEXT) } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .child(div().size_full().rounded_full().bg(fixed(a.color())))
                    .tooltip(tip(a.label()))
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                        let look = Look { accent: a, ..s.look().clone() };
                        s.set_look(look, cx);
                    })),
            );
        }
        let mut out = vec![
            setting_row(Icon::Theme, "Theme", "", self.picker(Pick::Theme, cx)).into_any_element(),
            setting_row(
                Icon::Window,
                "Window material",
                "Liquid Glass: the screen behind shows through. Translucent: a softer tint. Solid: no transparency.",
                self.picker(Pick::Material, cx),
            )
            .into_any_element(),
        ];
        match self.support() {
            Support::Blur => {}
            Support::TransparentOnly => out.push(caution(NO_BLUR).into_any_element()),
            Support::None => out.push(caution(NO_CLEAR).into_any_element()),
        }
        out.extend(self.wash_row(cx));
        out.push(setting_row(Icon::Drop, "Accent colour", "", swatches).into_any_element());
        out.push(
            setting_row(
                Icon::Spark,
                "Animations",
                "Switches slide. Nothing waits for them.",
                self.switch("animations", look.animations, |l, on| l.animations = on, cx),
            )
            .into_any_element(),
        );
        out
    }

    fn editor_settings(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let look = self.look();
        let size = look.editor_font;
        let step = |by: i8| {
            cx.listener(move |s, _: &ClickEvent, _, cx| {
                let mut look = s.look().clone();
                look.editor_font =
                    look.editor_font.saturating_add_signed(by).clamp(*Look::FONTS.start(), *Look::FONTS.end());
                s.set_look(look, cx);
            })
        };
        let (less, more) = (step(-1), step(1));
        let steps = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(step_button("font-less", "−", size > *Look::FONTS.start(), less))
            .child(div().w(px(44.)).text_center().child(format!("{size} px")))
            .child(step_button("font-more", "+", size < *Look::FONTS.end(), more));
        let colors = editor_colors();
        let font = f32::from(size);
        const SAMPLE: [&str; 9] = [
            "# A sample test",
            "app: com.example.shop",
            "steps:",
            "  - launch",
            "  - tap: \"Sign in\"",
            "  - type: ${PASSWORD}",
            "  - tap: { id: login }",
            "  - wait: 500ms",
            "  - assert: { visible: Welcome }",
        ];
        let sample = card()
            .bg(editor_background())
            .p_4()
            .font_family(mono())
            .text_size(px(font))
            .line_height(px((font * 20. / 13.).round()))
            .children(SAMPLE.iter().map(|l| highlight(l, &colors)));
        vec![
            setting_row(
                Icon::Code,
                "Editor theme",
                "The colours of your tests. Match Orbit follows the window between dark and light.",
                self.picker(Pick::EditorTheme, cx),
            )
            .into_any_element(),
            setting_row(
                Icon::Window,
                "Solid background",
                "The editor covers what is behind the window, with the theme's own background.",
                self.switch("editor-solid", look.editor_solid, |l, on| l.editor_solid = on, cx),
            )
            .into_any_element(),
            setting_row(Icon::TextSize, "Font size", "", steps).into_any_element(),
            sample.into_any_element(),
        ]
    }

    fn run_settings(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let on = self.saves_logs();
        let id = "save-logs";
        let control = toggle(
            id,
            on,
            self.settings.flipped == id,
            cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.settings.flipped = id;
                s.set_save_logs(!on, cx);
            }),
        );
        let help = if on {
            "Every run of this project stays in orbit-artifacts/runs until you delete it."
        } else {
            "Only the last run of this project is there; the next one replaces it."
        };
        let row = setting_row(Icon::Pulse, "Save logs of each run", help, control);
        let pictures = div().px_4().text_sm().text_color(c(MUTED)).child(
            "A saved run has pictures of the screen: whatever the app showed during the test is on them. Passwords \
             are taken out of the text, not out of the pictures.",
        );
        vec![row.into_any_element(), pictures.into_any_element()]
    }

    fn keyboard() -> Vec<AnyElement> {
        let mac = cfg!(target_os = "macos");
        let keys = |m: &str, other: &str| if mac { m.to_string() } else { other.to_string() };
        let mut groups: Vec<(&'static str, Vec<(&'static str, String)>)> = orbit_studio::shortcuts::Group::ALL
            .into_iter()
            .map(|g| {
                let rows = orbit_studio::shortcuts::ALL.iter().filter(|s| s.group == g);
                (g.title(), rows.map(|s| (s.what, s.keys(mac))).collect())
            })
            .collect();
        if let Some((_, rows)) = groups.first_mut() {
            rows.push(("Quit", keys("⌘Q", "Ctrl+Q")));
        }
        groups.push((
            "Editor",
            vec![
                ("Suggestions", "Ctrl+Space".into()),
                ("Undo, redo", keys("⌘Z, ⇧⌘Z", "Ctrl+Z, Ctrl+Shift+Z")),
                ("Comment lines", keys("⌘/", "Ctrl+/")),
                ("Indent, outdent", keys("⇥, ⇧⇥", "Tab, Shift+Tab")),
                ("Move lines", keys("⌥↑, ⌥↓", "Alt+↑, Alt+↓")),
                ("Duplicate line", keys("⇧⌘D", "Ctrl+Shift+D")),
                ("Delete line", keys("⇧⌘K", "Ctrl+Shift+K")),
            ],
        ));
        groups
            .into_iter()
            .map(|(title, rows)| {
                let mut box_ = card().px_4().py_3().child(div().font_weight(FontWeight::SEMIBOLD).pb_1().child(title));
                for (what, keys) in rows {
                    box_ = box_.child(
                        div()
                            .flex()
                            .h(px(26.))
                            .items_center()
                            .child(div().flex_1().min_w_0().truncate().child(what))
                            .child(div().text_color(c(MUTED)).child(keys)),
                    );
                }
                box_.into_any_element()
            })
            .collect()
    }

    /// The `orbit` that comes with this app: next to it (in the Mac app, inside it).
    fn bundled_cli() -> Option<std::path::PathBuf> {
        let name = if cfg!(windows) { "orbit.exe" } else { "orbit" };
        std::env::current_exe().ok()?.parent().map(|d| d.join(name)).filter(|p| p.is_file())
    }

    fn cli_places() -> (std::path::PathBuf, Option<std::path::PathBuf>) {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
        (home.into(), std::env::var_os("LOCALAPPDATA").map(Into::into))
    }

    /// Look for `orbit` and ask its version.
    pub fn check_cli(&mut self, cx: &mut Context<Self>) {
        let os = std::env::consts::OS;
        let (home, local) = Self::cli_places();
        let dirs =
            orbit_studio::cli_setup::search_dirs(os, &home, local.as_deref(), std::env::var_os("PATH").as_deref());
        let found = orbit_studio::cli_setup::find(dirs, os);
        let task = self.rt.spawn(async move {
            match found {
                Some(p) => Some((p.clone(), orbit_studio::cli_setup::version_of(&p).await)),
                None => None,
            }
        });
        cx.spawn(async move |this, cx| {
            let found = task.await.ok().flatten();
            let _ = this.update(cx, |s, cx| {
                s.settings.cli.found = found;
                s.settings.cli.checked = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// How many things in Settings want the person's attention (the badge on Settings): for
    /// now, an orbit command that is missing or older than this app.
    pub(super) fn settings_alerts(&self) -> usize {
        let cli = &self.settings.cli;
        let behind = match &cli.found {
            None => true,
            Some((_, Ok(v))) => orbit_studio::cli_setup::is_older(v, env!("CARGO_PKG_VERSION")),
            Some((_, Err(_))) => false,
        };
        usize::from(cli.checked && behind)
    }

    pub fn cli_checked(&self) -> bool {
        self.settings.cli.checked
    }

    #[cfg(feature = "pictures")]
    pub fn cli_busy(&self) -> bool {
        self.settings.cli.busy
    }

    #[cfg(feature = "pictures")]
    pub fn install_cli_now(&mut self, cx: &mut Context<Self>) {
        self.settings.cli.checked = false;
        self.install_cli(cx);
    }

    fn install_cli(&mut self, cx: &mut Context<Self>) {
        let Some(bundled) = Self::bundled_cli() else { return };
        if self.settings.cli.busy {
            return;
        }
        self.settings.cli.busy = true;
        let found = self.settings.cli.found.as_ref().map(|(p, _)| p.clone());
        let (home, local) = Self::cli_places();
        let shell = std::env::var("SHELL").unwrap_or_default();
        let task = self.rt.spawn(async move {
            let os = std::env::consts::OS;
            orbit_studio::cli_setup::install(&bundled, found.as_deref(), os, &home, local.as_deref(), &shell).await
        });
        cx.spawn(async move |this, cx| {
            let r = task.await.unwrap_or_else(|e| Err(format!("the install stopped: {e}; try again")));
            let _ = this.update(cx, |s, cx| {
                s.settings.cli.busy = false;
                s.status = match &r {
                    Ok(m) => m.clone(),
                    Err(e) => format!("orbit was not installed: {e}"),
                };
                s.settings.cli.message = Some(r);
                s.check_cli(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn uninstall_cli(&mut self, cx: &mut Context<Self>) {
        let Some((program, _)) = self.settings.cli.found.clone() else { return };
        if self.settings.cli.busy {
            return;
        }
        self.settings.cli.busy = true;
        let (home, _) = Self::cli_places();
        let task = self
            .rt
            .spawn(async move { orbit_studio::cli_setup::uninstall(&program, std::env::consts::OS, &home).await });
        cx.spawn(async move |this, cx| {
            let r = task.await.unwrap_or_else(|e| Err(format!("it stopped: {e}; try again")));
            let _ = this.update(cx, |s, cx| {
                s.settings.cli.busy = false;
                s.status = match &r {
                    Ok(m) => m.clone(),
                    Err(e) => format!("orbit was not removed: {e}"),
                };
                s.settings.cli.message = Some(r);
                s.check_cli(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn command_line(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use orbit_studio::cli_setup::{install_command, is_older};
        let app = env!("CARGO_PKG_VERSION");
        let cli = &self.settings.cli;
        let bundled = Self::bundled_cli().is_some();
        let (state, color, action) = match &cli.found {
            _ if !cli.checked => ("Looking for orbit…".to_string(), MUTED, None),
            None => ("Not installed".to_string(), MUTED, Some("Install")),
            Some((p, Ok(v))) if is_older(v, app) => {
                (format!("orbit {v} is installed at {}; {app} comes with this app", p.display()), WARN, Some("Update"))
            }
            Some((p, Ok(v))) => (format!("orbit {v} is installed at {} and up to date", p.display()), PASS, None),
            Some((p, Err(e))) => (format!("{} is there but {e}", p.display()), WARN, Some("Install again")),
        };
        let mut status = card()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("The orbit command"))
            .child(
                div()
                    .text_sm()
                    .text_color(c(MUTED))
                    .child("Runs flows from a terminal, in CI and on servers: orbit run, orbit devices, orbit doctor."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(8.)).rounded_full().bg(c(color)))
                    .child(div().flex_1().min_w_0().text_sm().text_color(c(TEXT)).child(state)),
            );
        if let Some(label) = action {
            let label = if cli.busy { "Installing…" } else { label };
            status = status.child(div().flex().gap_2().child(crate::theme::button(
                "cli-install",
                label,
                crate::theme::Kind::Primary,
                bundled && !cli.busy,
                cx.listener(|s, _: &ClickEvent, _, cx| s.install_cli(cx)),
            )));
            if !bundled {
                status = status.child(
                    div()
                        .text_xs()
                        .text_color(c(FAINT))
                        .child("This copy of the app has no orbit inside: use the line below."),
                );
            }
        }
        if cli.found.is_some() {
            status = status.child(div().flex().child(crate::theme::button(
                "cli-uninstall",
                "Uninstall",
                crate::theme::Kind::Secondary,
                !cli.busy,
                cx.listener(|s, _: &ClickEvent, _, cx| s.uninstall_cli(cx)),
            )));
        }
        if let Some(m) = &cli.message {
            let (text, color) = match m {
                Ok(t) => (t.clone(), PASS),
                Err(e) => (e.clone(), WARN),
            };
            status = status.child(div().text_sm().text_color(c(color)).child(text));
        }
        let line = install_command(std::env::consts::OS);
        let terminal = card()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("From a terminal"))
            .child(div().text_sm().text_color(c(MUTED)).child(if cfg!(windows) {
                "Install or update the newest version, in PowerShell:"
            } else {
                "Install or update the newest version:"
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .bg(c(crate::theme::FIELD))
                    .child(div().flex_1().min_w_0().font_family(mono()).text_xs().child(line))
                    .child(crate::theme::icon_button(
                        "cli-copy",
                        "Copy",
                        Icon::Copy,
                        true,
                        cx.listener(move |s, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(line.to_string()));
                            s.status = "copied the install command".into();
                            cx.notify();
                        }),
                    )),
            )
            .child(div().text_sm().text_color(c(MUTED)).child("Later, orbit update does the same."));
        vec![status.into_any_element(), terminal.into_any_element()]
    }

    pub(super) fn settings(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = self.page_room(window) < 620.;
        let mut nav = div()
            .w(px(if narrow { 60. } else { 208. }))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p_3()
            .when(!narrow, |d| {
                d.child(div().px_2().pb_2().text_xl().font_weight(FontWeight::SEMIBOLD).child("Settings"))
            });
        let here = self.settings.section;
        for (s, glyph, id, label) in [
            (Section::Appearance, Icon::Theme, "set-appearance", "Appearance"),
            (Section::Editor, Icon::Code, "set-editor", "Editor"),
            (Section::Runs, Icon::Pulse, "set-runs", "Runs"),
            (Section::Keyboard, Icon::Keyboard, "set-keyboard", "Keyboard shortcuts"),
            (Section::CommandLine, Icon::Code, "set-cli", "Command line"),
            (Section::About, Icon::Info, "set-about", "About"),
        ] {
            nav = nav.child(
                nav_row(id, glyph, label, s == here, narrow)
                    .on_click(cx.listener(move |st, _: &ClickEvent, _, cx| st.show_section(s, cx))),
            );
        }
        let (title, rows) = match here {
            Section::Appearance => ("Appearance", self.appearance(cx)),
            Section::Editor => ("Editor", self.editor_settings(cx)),
            Section::Runs => ("Runs", self.run_settings(cx)),
            Section::Keyboard => ("Keyboard shortcuts", Self::keyboard()),
            Section::CommandLine => ("Command line", self.command_line(cx)),
            Section::About => ("About", self.about_page(window, cx)),
        };
        div()
            .id("settings")
            .track_focus(&self.settings.focus)
            .on_key_down(cx.listener(Self::on_settings_key))
            .on_mouse_move(cx.listener(|s, ev: &MouseMoveEvent, _, cx| {
                if s.settings.sliding && ev.pressed_button == Some(MouseButton::Left) {
                    s.slide_to(ev.position.x, cx);
                } else if s.settings.sliding {
                    s.keep_look(cx);
                    s.settings.sliding = false;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    if std::mem::take(&mut s.settings.sliding) {
                        s.keep_look(cx);
                    }
                }),
            )
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(nav)
            .child(
                div().id("settings-body").flex_1().min_w_0().overflow_y_scroll().child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_4()
                        .max_w(px(860.))
                        .child(div().pb_1().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
                        .children(rows),
                ),
            )
    }
}
