//! Pop-up menus: the device dropdown, the project switcher and the explorer's right-click
//! menu. One menu is open at a time; a click anywhere else closes it.

use std::path::PathBuf;

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, FontWeight, MouseButton, Pixels, Point as GPoint, PromptLevel,
    Window, anchored, deferred, div, prelude::*, px,
};

use super::{Page, Studio};
use crate::theme::{ACCENT, FAIL, FAINT, HOVER, LINE, MENU, MUTED, Role, TEXT, c, dot};

/// Which menu is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Menu {
    Device,
    /// Next to Run Test.
    Run,
    Project,
    /// The tests of the shown run, and the attempts of the shown test.
    RunTests,
    Attempts,
    /// The camera button next to the device.
    Shot,
    /// The device actions button: links, location, appearance, apps.
    Controls,
    /// A file or folder in the explorer (`true` for a folder).
    Entry(PathBuf, bool),
    /// Empty space in the explorer: the project folder itself.
    Explorer,
    /// An element on the device screen: steps for it.
    Element(usize),
}

/// What a menu item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SelectDevice(usize),
    RescanDevices,
    ShowDevices,
    PickTest(usize),
    PickAttempt(usize),
    OpenProject(PathBuf),
    ChooseProject,
    OpenFile(PathBuf),
    RunFile(PathBuf),
    NewFlow(PathBuf),
    NewFolder(PathBuf),
    NewEnv(PathBuf),
    Rename(PathBuf),
    Duplicate(PathBuf),
    Trash(PathBuf),
    CopyPath(PathBuf),
    Reveal(PathBuf),
    CollapseAll,
    RunAll,
    RunFrom(usize),
    RunSelected,
    Open,
    Save,
    /// Show taps and scrolls while the open flow runs, or not.
    Touches(bool),
    Screenshot(orbit_studio::shot::Extent),
    /// Film each run from now on, or not.
    FilmRuns(bool),
    Control(Control),
    /// Add a step to the flow and run it now.
    StepRun(String),
    /// Add a step to the flow without running it.
    StepAdd(String),
    /// Put text on the clipboard.
    Copy(String),
}

/// A device action from the Controls menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    AskLink,
    AskLocation,
    RealLocation,
    Appearance(bool),
    Background,
    Install,
    Uninstall,
}

enum Row {
    Title(String),
    Item { label: String, hint: String, icon: Option<Role>, check: bool, danger: bool, enabled: bool, action: Action },
    Separator,
}

fn item(label: impl Into<String>, action: Action) -> Row {
    Row::Item {
        label: label.into(),
        hint: String::new(),
        icon: None,
        check: false,
        danger: false,
        enabled: true,
        action,
    }
}

impl Studio {
    pub(super) fn open_menu(&mut self, menu: Menu, at: GPoint<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some((menu, at));
        cx.notify();
    }

    /// The two kinds of screenshot.
    pub fn show_shot_menu(&mut self, at: GPoint<Pixels>, cx: &mut Context<Self>) {
        self.open_menu(Menu::Shot, at, cx);
    }

    pub fn show_controls_menu(&mut self, at: GPoint<Pixels>, cx: &mut Context<Self>) {
        self.open_menu(Menu::Controls, at, cx);
    }

    /// The menu next to Run Test, for a picture.
    #[cfg(feature = "pictures")]
    pub fn show_run_menu(&mut self, cx: &mut Context<Self>) {
        self.open_menu(Menu::Run, gpui::point(px(900.), px(50.)), cx);
    }

    /// An element with its tag and right-click menu, for a picture.
    #[cfg(feature = "pictures")]
    pub fn show_element_menu(&mut self, node: usize, cx: &mut Context<Self>) {
        self.hover = Some(node);
        self.open_menu(Menu::Element(node), gpui::point(px(760.), px(420.)), cx);
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
    }

    fn menu_rows(&self, menu: &Menu) -> Vec<Row> {
        let idle = self.run_cancel.is_none();
        match menu {
            Menu::Device => {
                let mut rows = vec![Row::Title(format!("DEVICES · {}", self.devices.len()))];
                for (i, d) in self.devices.iter().enumerate() {
                    let (kind, _) = super::explorer::device_kind(&d.info);
                    let name = if d.info.name.is_empty() { d.info.id.to_string() } else { d.info.name.clone() };
                    let os =
                        if d.info.os_version.is_empty() { String::new() } else { format!(" {}", d.info.os_version) };
                    rows.push(Row::Item {
                        label: name,
                        hint: if d.info.status.is_online() {
                            format!("{kind}{os}")
                        } else {
                            format!("{kind} · {}", orbit_studio::setup::status_label(&d.info))
                        },
                        icon: Some(super::setup_view::status_color(&d.info)),
                        check: self.selected == Some(i),
                        danger: false,
                        enabled: true,
                        action: Action::SelectDevice(i),
                    });
                }
                if self.devices.is_empty() {
                    rows.push(Row::Title("No devices found".into()));
                }
                rows.push(Row::Separator);
                rows.push(item("Rescan devices", Action::RescanDevices));
                rows.push(item("Start or choose devices…", Action::ShowDevices));
                rows
            }
            Menu::Run => {
                let steps = self.doc.step_count().unwrap_or(0);
                let ready = self.devices.iter().filter(|d| d.info.status.is_online()).count();
                let row = |label: String, hint: &str, check: bool, enabled: bool, action: Action| Row::Item {
                    label,
                    hint: hint.into(),
                    icon: None,
                    check,
                    danger: false,
                    enabled,
                    action,
                };
                let can_run = idle && steps > 0 && ready > 0;
                let mut rows =
                    vec![row(format!("Run on all {ready} devices"), "", false, can_run && ready > 1, Action::RunAll)];
                if self.named_devices().is_some() {
                    let here = self.device().is_some_and(|d| d.info.status.is_online());
                    let enabled = can_run && here;
                    rows.push(row("Run only on the selected device".into(), "", false, enabled, Action::RunSelected));
                }
                if let Some(i) = self.selected_step.filter(|i| *i < steps) {
                    rows.push(row(format!("Run from step {}", i + 1), "⇧⌘R", false, can_run, Action::RunFrom(i)));
                }
                let shown = orbit_studio::pointer::shown_in(&self.doc.text());
                rows.extend([
                    Row::Separator,
                    row("Show taps and scrolls".into(), "in this file", shown, idle, Action::Touches(!shown)),
                    row("Record video".into(), "one per flow", self.film_runs, idle, Action::FilmRuns(!self.film_runs)),
                    Row::Separator,
                    row("Open…".into(), "", false, idle, Action::Open),
                    row("Save".into(), "⌘S", false, true, Action::Save),
                ]);
                rows
            }
            Menu::RunTests | Menu::Attempts => {
                let Some(o) = &self.results.open else { return Vec::new() };
                let row = |label: String, check: bool, action: Action| Row::Item {
                    label,
                    hint: String::new(),
                    icon: None,
                    check,
                    danger: false,
                    enabled: true,
                    action,
                };
                if *menu == Menu::RunTests {
                    let tests = o.tests.iter().enumerate();
                    tests.map(|(i, t)| row(t.name(), i == o.test(), Action::PickTest(i))).collect()
                } else {
                    let (shown, all) = o.attempts();
                    (1..=all).map(|n| row(format!("Attempt {n}"), n == shown, Action::PickAttempt(n))).collect()
                }
            }
            Menu::Shot => {
                use orbit_studio::shot::Extent;
                let row = |label: &str, hint: &str, extent| Row::Item {
                    label: label.into(),
                    hint: hint.into(),
                    icon: None,
                    check: false,
                    danger: false,
                    enabled: !self.shooting,
                    action: Action::Screenshot(extent),
                };
                vec![
                    Row::Title("SCREENSHOT".into()),
                    row("Visible screen", "as it is now", Extent::Screen),
                    row("Full page", "scrolls down to the end", Extent::Page),
                ]
            }
            Menu::Controls => {
                let on = self.device().is_some();
                let app = self.front_app();
                let row = |label: String, hint: &str, enabled: bool, c: Control| Row::Item {
                    label,
                    hint: hint.into(),
                    icon: None,
                    check: false,
                    danger: false,
                    enabled,
                    action: Action::Control(c),
                };
                let what = if self.mode == super::Mode::Record { "DEVICE · added as steps" } else { "DEVICE" };
                vec![
                    Row::Title(what.into()),
                    row("Open link…".into(), "web or deep link", on, Control::AskLink),
                    row("Set location…".into(), "latitude, longitude", on, Control::AskLocation),
                    row("Real location".into(), "stop pretending", on, Control::RealLocation),
                    Row::Separator,
                    row("Dark mode".into(), "", on, Control::Appearance(true)),
                    row("Light mode".into(), "", on, Control::Appearance(false)),
                    row("Background 5 s".into(), "leave the app, come back", on && app.is_some(), Control::Background),
                    Row::Separator,
                    row("Install app…".into(), ".apk, .app or .ipa", on, Control::Install),
                    row(
                        format!("Uninstall {}", app.as_deref().unwrap_or("app")),
                        "the app in front",
                        on && app.is_some(),
                        Control::Uninstall,
                    ),
                ]
            }
            Menu::Project => {
                let mut rows = vec![Row::Title("RECENT PROJECTS".into())];
                for p in self.recent.iter().take(8) {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    rows.push(Row::Item {
                        label: name,
                        hint: p.display().to_string(),
                        icon: None,
                        check: *p == self.root,
                        danger: false,
                        enabled: true,
                        action: Action::OpenProject(p.clone()),
                    });
                }
                rows.push(Row::Separator);
                rows.push(item("Open Folder…", Action::ChooseProject));
                rows
            }
            Menu::Entry(path, true) => vec![
                item("New Flow", Action::NewFlow(path.clone())),
                item("New Folder", Action::NewFolder(path.clone())),
                item("New Env File", Action::NewEnv(path.clone())),
                Row::Separator,
                item("Rename", Action::Rename(path.clone())),
                item("Copy Path", Action::CopyPath(path.clone())),
                item("Show in Finder", Action::Reveal(path.clone())),
                Row::Separator,
                Row::Item {
                    label: "Move to Trash".into(),
                    hint: String::new(),
                    icon: None,
                    check: false,
                    danger: true,
                    enabled: idle,
                    action: Action::Trash(path.clone()),
                },
            ],
            Menu::Entry(path, false) => vec![
                Row::Item {
                    label: "Run Test".into(),
                    hint: "⌘R".into(),
                    icon: None,
                    check: false,
                    danger: false,
                    enabled: idle && self.device().is_some(),
                    action: Action::RunFile(path.clone()),
                },
                item("Open", Action::OpenFile(path.clone())),
                Row::Separator,
                item("New Flow", Action::NewFlow(path.parent().map(PathBuf::from).unwrap_or_default())),
                item("Duplicate", Action::Duplicate(path.clone())),
                item("Rename", Action::Rename(path.clone())),
                Row::Separator,
                item("Copy Path", Action::CopyPath(path.clone())),
                item("Show in Finder", Action::Reveal(path.clone())),
                Row::Separator,
                Row::Item {
                    label: "Move to Trash".into(),
                    hint: String::new(),
                    icon: None,
                    check: false,
                    danger: true,
                    enabled: idle,
                    action: Action::Trash(path.clone()),
                },
            ],
            Menu::Element(i) => {
                let Some(h) = self.hierarchy() else { return vec![Row::Title("The screen is being read".into())] };
                let Some(e) = h.nodes.get(*i) else { return Vec::new() };
                let Some(sel) = orbit_flow::suggest::selector_for(h, *i) else {
                    return vec![Row::Title(format!("{}: nothing stable to find it by", e.short_class()))];
                };
                let can = idle && self.device().is_some();
                let run = |step: String| Row::Item {
                    label: step.clone(),
                    hint: "insert & run".into(),
                    icon: None,
                    check: false,
                    danger: false,
                    enabled: can,
                    action: Action::StepRun(step),
                };
                let mut rows = vec![Row::Title(format!("{} · {sel}", e.short_class()))];
                if e.clickable || !e.text.is_empty() || !e.id.is_empty() {
                    rows.push(run(format!("tap: {sel}")));
                }
                rows.push(run(format!("assert: {{ visible: {sel} }}")));
                rows.push(run(format!("scroll_until: {{ visible: {sel} }}")));
                rows.push(run(format!("long_press: {sel}")));
                rows.extend([
                    Row::Separator,
                    Row::Item {
                        label: format!("Insert tap: {sel}"),
                        hint: "without running".into(),
                        icon: None,
                        check: false,
                        danger: false,
                        enabled: idle,
                        action: Action::StepAdd(format!("tap: {sel}")),
                    },
                    item("Copy selector", Action::Copy(sel.clone())),
                    item("Copy as tap step", Action::Copy(format!("- tap: {sel}"))),
                ]);
                rows
            }
            Menu::Explorer => vec![
                item("New Flow", Action::NewFlow(self.root.clone())),
                item("New Folder", Action::NewFolder(self.root.clone())),
                item("New Env File", Action::NewEnv(self.root.clone())),
                Row::Separator,
                item("Collapse All", Action::CollapseAll),
                item("Show in Finder", Action::Reveal(self.root.clone())),
            ],
        }
    }

    /// The open menu and the invisible layer that closes it, drawn above everything.
    pub(super) fn menu_layer(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((menu, at)) = &self.menu else { return Vec::new() };
        let shield = div()
            .id("menu-shield")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(move |s, _, _, cx| s.close_menu(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |s, _, _, cx| s.close_menu(cx)));
        let mut list = div()
            .id("menu")
            .occlude()
            .min_w(px(230.))
            .max_w(px(420.))
            .py_1()
            .flex()
            .flex_col()
            .rounded_lg()
            // A little see-through, like the panels; enough cover to stay readable.
            .bg(crate::theme::alpha(MENU, 0.9))
            .border_1()
            .border_color(c(LINE))
            .shadow_lg()
            .text_sm();
        for (i, row) in self.menu_rows(menu).into_iter().enumerate() {
            list = list.child(match row {
                Row::Title(t) => div()
                    .px_3()
                    .pt_1()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(FAINT))
                    .child(t)
                    .into_any_element(),
                Row::Separator => div().my_1().h(px(1.)).bg(c(LINE)).into_any_element(),
                Row::Item { label, hint, icon, check, danger, enabled, action } => div()
                    .id(("menu-item", i))
                    .mx_1()
                    .px_2()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .text_color(c(if !enabled {
                        FAINT
                    } else if danger {
                        FAIL
                    } else {
                        TEXT
                    }))
                    .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c(HOVER))))
                    .child(div().w(px(12.)).text_color(c(ACCENT)).child(if check { "✓" } else { "" }))
                    .children(icon.map(dot))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(div().max_w(px(180.)).truncate().text_xs().text_color(c(MUTED)).child(hint))
                    .when(enabled, |d| {
                        d.on_click(cx.listener(move |s, _: &ClickEvent, window, cx| {
                            s.menu = None;
                            s.menu_action(action.clone(), window, cx);
                            cx.notify();
                        }))
                    })
                    .into_any_element(),
            });
        }
        vec![
            shield.into_any_element(),
            deferred(anchored().position(*at).snap_to_window_with_margin(px(8.)).child(list))
                .with_priority(2)
                .into_any_element(),
        ]
    }

    pub(super) fn menu_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        use orbit_studio::files;
        match action {
            Action::SelectDevice(i) => self.select_device(i, cx),
            Action::FilmRuns(on) => self.film_runs = on,
            Action::Screenshot(extent) => self.take_screenshot(extent, cx),
            Action::Control(c) => self.device_control(c, window, cx),
            Action::RescanDevices => self.rescan(cx),
            Action::PickTest(i) => self.on_open(cx, |o| o.pick_test(i)),
            Action::PickAttempt(n) => self.on_open(cx, |o| o.pick_attempt(n)),
            Action::ShowDevices => self.go(Page::Devices, cx),
            Action::OpenProject(dir) => self.open_project(dir, cx),
            Action::ChooseProject => self.choose_project(cx),
            Action::OpenFile(p) => {
                self.page = Page::Explorer;
                self.open_path(p, cx);
            }
            Action::RunFile(p) => {
                self.page = Page::Explorer;
                self.open_path(p.clone(), cx);
                if self.doc.path() == p {
                    self.run_flow(false, cx);
                }
            }
            Action::NewFlow(dir) => {
                let text = orbit_flow::FlowDoc::template("New flow", self.default_app().as_deref());
                match files::create_flow(&dir, &text) {
                    Ok(p) => {
                        self.collapsed.remove(&dir);
                        self.page = Page::Explorer;
                        self.open_path(p.clone(), cx);
                        self.start_rename(p, window, cx);
                        self.scan_files(cx);
                    }
                    Err(e) => self.status = e,
                }
            }
            Action::NewEnv(dir) => match files::create_env(&dir) {
                Ok(p) => {
                    self.collapsed.remove(&dir);
                    self.page = Page::Explorer;
                    self.open_path(p.clone(), cx);
                    self.start_rename(p, window, cx);
                    self.scan_files(cx);
                }
                Err(e) => self.status = e,
            },
            Action::NewFolder(dir) => match files::create_folder(&dir) {
                Ok(p) => {
                    self.collapsed.remove(&dir);
                    self.start_rename(p, window, cx);
                    self.scan_files(cx);
                }
                Err(e) => self.status = e,
            },
            Action::Rename(p) => self.start_rename(p, window, cx),
            Action::Duplicate(p) => match files::duplicate(&p) {
                Ok(copy) => {
                    self.status = format!("copied to {}", copy.display());
                    self.scan_files(cx);
                }
                Err(e) => self.status = e,
            },
            Action::Trash(p) => self.confirm_trash(p, window, cx),
            Action::CopyPath(p) => {
                cx.write_to_clipboard(ClipboardItem::new_string(p.display().to_string()));
                self.status = format!("copied {}", p.display());
            }
            Action::Reveal(p) => cx.reveal_path(&p),
            Action::StepRun(step) => self.add_and_run(&step, cx),
            Action::StepAdd(step) => self.add_step_only(&step, cx),
            Action::Copy(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                self.status = format!("copied {text}");
            }
            Action::RunAll => self.run_flow(true, cx),
            Action::RunFrom(i) => self.run_from(i, cx),
            Action::RunSelected => self.run_selected(cx),
            Action::Open => self.open(cx),
            Action::Save => self.save(cx),
            Action::Touches(on) => {
                let text = orbit_studio::pointer::set_in(&self.doc.text(), on);
                self.doc = orbit_flow::FlowDoc::new(text, self.doc.path().to_path_buf());
                self.after_edit(cx);
            }
            Action::CollapseAll => {
                self.collapsed = self.tree.iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
            }
        }
        cx.notify();
    }

    /// Ask, then move a file or folder to the Trash.
    fn confirm_trash(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Move “{name}” to the Trash?"),
            Some("You can put it back from the Trash."),
            &["Move to Trash", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                match orbit_studio::files::move_to_trash(&path) {
                    Ok(_) => {
                        s.status = format!("moved {} to the Trash", path.display());
                        s.forget_path(&path, cx);
                    }
                    Err(e) => s.status = e,
                }
                s.scan_files(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The app of the open flow, for new flows next to it.
    fn default_app(&self) -> Option<String> {
        self.doc
            .text()
            .lines()
            .find_map(|l| l.strip_prefix("app:").map(|v| v.trim().trim_matches('"').to_string()))
            .filter(|a| !a.is_empty() && !a.starts_with('{'))
    }
}
