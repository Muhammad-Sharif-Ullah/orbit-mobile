//! The user's look: read at the start, applied to every window, saved when it changes.

use std::path::PathBuf;

use gpui::{App, AppContext, Context, Window, WindowAppearance};
use orbit_studio::look::{Look, Support, config_dir};

use super::Studio;

fn file(name: &str) -> Option<PathBuf> {
    Some(config_dir(|k| std::env::var_os(k), std::env::consts::OS)?.join(name))
}

/// Where the panel sizes are kept.
pub(super) fn layout_file() -> Option<PathBuf> {
    file("desktop-layout")
}

pub(super) fn load() -> Look {
    Look::from_text(&file("desktop-look").and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())
}

fn save(look: &Look) -> Result<(), String> {
    let Some(f) = file("desktop-look") else {
        return Err("could not save your settings: this computer names no home folder. Set HOME (APPDATA on Windows) and start Orbit again.".into());
    };
    let written = f.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&f, look.to_text()));
    written.map_err(|e| {
        format!("could not save your settings to {}: {e}. Check that the folder can be written to.", f.display())
    })
}

fn system_dark(cx: &App) -> bool {
    matches!(cx.window_appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

impl Studio {
    pub fn look(&self) -> &Look {
        &self.look
    }

    pub fn support(&self) -> Support {
        self.support
    }

    /// Take the look over: colours now, and the windows' material once nothing else uses them.
    pub(super) fn show_look(&self, cx: &mut Context<Self>) {
        crate::theme::set_look(&self.look, self.support, system_dark(cx));
        let (material, support) = (self.look.shown(self.support), self.support);
        cx.defer(move |cx| {
            for w in cx.windows() {
                let _ = cx.update_window(w, |_, window, _| {
                    crate::window::apply(window, material, support);
                    window.refresh();
                });
            }
        });
    }

    /// Show a look without saving it yet, while a slider is held.
    pub(super) fn try_look(&mut self, look: Look, cx: &mut Context<Self>) {
        if look == self.look {
            return;
        }
        self.look = look;
        // The width of a character belongs to the font size.
        self.char_w.set(0.);
        self.show_look(cx);
        cx.notify();
    }

    /// The user changed something: show it everywhere and keep it.
    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        if look != self.look {
            self.try_look(look, cx);
            self.keep_look(cx);
        }
    }

    pub(super) fn keep_look(&mut self, cx: &mut Context<Self>) {
        if !self.options.selftest
            && let Err(e) = save(&self.look)
        {
            self.status = e;
        }
        cx.notify();
    }

    /// Follow the system between light and dark.
    pub(super) fn follow_system(window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_appearance(window, |s, _, cx| s.show_look(cx)).detach();
    }
}
