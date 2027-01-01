//! Starting devices and turning them off: `orbit devices start|stop`, and what `orbit run` says
//! about the devices it starts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use orbit_core::format_duration;
use orbit_flow::Window;
use orbit_ios::IosHost;
use orbit_studio::power::{Kind, Known, Machine, Note, Power, PowerError, choose};
use tokio_util::sync::CancellationToken;

use crate::ui::Ui;
use crate::{EXIT_INFRA, EXIT_PASS};

/// The devices Orbit has started and not turned off again.
#[derive(Debug, Default)]
pub struct StillOn(Vec<String>);

impl StillOn {
    pub fn note(&mut self, note: &Note) {
        match note {
            Note::Starting(name) | Note::Ready(name, _) if !self.0.contains(name) => self.0.push(name.clone()),
            Note::TurnedOff(name) | Note::NotStarted(name, _) => self.0.retain(|n| n != name),
            _ => {}
        }
    }
}

/// `a "b c"`: names as they are typed in a shell.
fn typed(names: &[String]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-.:".contains(c);
    let quoted = |n: &String| match n.chars().all(plain) {
        true => n.clone(),
        false => format!("'{}'", n.replace('\'', r"'\''")),
    };
    names.iter().map(quoted).collect::<Vec<_>>().join(" ")
}

fn stays_on(names: &[String]) -> String {
    format!("still on, using memory: {}. Turn off with: orbit devices stop {}", names.join(", "), typed(names))
}

/// The first Ctrl-C cancels, the second ends Orbit at once and says which devices stay on.
pub fn cancel_on_ctrl_c(first: &'static str, on: Arc<Mutex<StillOn>>) -> CancellationToken {
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\n{first} Press Ctrl-C again to stop immediately.");
            token.cancel();
            if tokio::signal::ctrl_c().await.is_ok() {
                let on = on.lock().unwrap_or_else(|p| p.into_inner());
                if !on.0.is_empty() {
                    eprintln!("\n{}", stays_on(&on.0));
                }
                std::process::exit(i32::from(EXIT_INFRA));
            }
        }
    });
    cancel
}

pub fn print(note: &Note, ui: Ui) {
    let (name, text) = match note {
        Note::Starting(n) => (n, "starting".to_string()),
        Note::Ready(n, took) => (n, format!("ready after {}", format_duration(*took))),
        Note::NotStarted(_, why) => return eprintln!("{} {why}", ui.red("device:")),
        Note::NoTest(n) => (n, "not used: no test is for its platform".to_string()),
        Note::TurnedOff(n) => (n, "turned off".to_string()),
        Note::StaysOn(names) => return eprintln!("{} {}", ui.yellow("note:"), stays_on(names)),
        Note::Problem(p) => return eprintln!("{} {p}", ui.yellow("warning:")),
    };
    eprintln!("{} {name} {text}", ui.dim("device:"));
}

/// Simulators and emulators that are off, for `orbit devices --all`.
pub fn off(known: &[Known]) -> impl Iterator<Item = &Known> {
    known.iter().filter(|k| k.on.is_none() && k.kind != Kind::Phone)
}

async fn named(machine: &Machine, names: &[String], start: bool, ui: Ui) -> Result<Vec<Known>, PowerError> {
    let (known, problems) = machine.known().await;
    let chosen = choose(&known, names, start);
    if chosen.is_err() {
        problems.into_iter().for_each(|p| print(&Note::Problem(p), ui));
    }
    chosen
}

fn failed(e: &PowerError, ui: Ui) -> u8 {
    eprintln!("{} {e}", ui.red("error:"));
    EXIT_INFRA
}

pub async fn start(names: &[String], window: bool, ui: Ui) -> u8 {
    let machine = Machine::new(Arc::new(IosHost::new()));
    let devices = match named(&machine, names, true, ui).await {
        Ok(d) => d,
        Err(e) => return failed(&e, ui),
    };
    let on = Arc::new(Mutex::new(StillOn::default()));
    let cancel = cancel_on_ctrl_c("Stopping: the device that is starting is turned off again.", Arc::clone(&on));
    let window = if window { Window::Shown } else { Window::Hidden };
    let mut code = EXIT_PASS;
    for d in &devices {
        if d.on.is_none() && d.kind != Kind::Phone {
            let note = Note::Starting(d.name.clone());
            print(&note, ui);
            on.lock().unwrap_or_else(|p| p.into_inner()).note(&note);
        }
        let from = std::time::Instant::now();
        match machine.start(d, window, &cancel).await {
            Ok(s) => {
                // Orbit's helper is for this command only; the device stays on.
                let _ = tokio::time::timeout(Duration::from_secs(10), s.slot.driver.close()).await;
                if s.by_orbit {
                    print(&Note::Ready(d.name.clone(), from.elapsed()), ui);
                } else {
                    eprintln!("{} {} was on already", ui.dim("device:"), d.name);
                }
                if let Some(n) = s.note {
                    print(&Note::Problem(n), ui);
                }
            }
            Err(e) => {
                on.lock().unwrap_or_else(|p| p.into_inner()).note(&Note::NotStarted(d.name.clone(), String::new()));
                code = failed(&e, ui);
            }
        }
        if cancel.is_cancelled() {
            return EXIT_INFRA;
        }
    }
    code
}

pub async fn stop(names: &[String], ui: Ui) -> u8 {
    let machine = Machine::new(Arc::new(IosHost::new()));
    let devices = match named(&machine, names, false, ui).await {
        Ok(d) => d,
        Err(e) => return failed(&e, ui),
    };
    let mut code = EXIT_PASS;
    for d in &devices {
        if d.on.is_none() && d.kind != Kind::Phone {
            eprintln!("{} {} was off already", ui.dim("device:"), d.name);
            continue;
        }
        match machine.stop(d).await {
            Ok(()) => print(&Note::TurnedOff(d.name.clone()), ui),
            Err(e) => code = failed(&e, ui),
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_on_is_what_was_started_and_not_turned_off() {
        let mut on = StillOn::default();
        for n in ["iPhone 18 Pro", "Pixel_9a", "iPad"] {
            on.note(&Note::Starting(n.into()));
        }
        on.note(&Note::Ready("Pixel_9a".into(), Duration::from_secs(6)));
        on.note(&Note::NotStarted("iPad".into(), "no disk space".into()));
        assert_eq!(on.0, ["iPhone 18 Pro", "Pixel_9a"]);
        on.note(&Note::TurnedOff("Pixel_9a".into()));
        assert_eq!(on.0, ["iPhone 18 Pro"]);
        // It was listed as on, and had to be started after all.
        on.note(&Note::Ready("iPad".into(), Duration::from_secs(6)));
        on.note(&Note::Ready("iPhone 18 Pro".into(), Duration::from_secs(6)));
        assert_eq!(on.0, ["iPhone 18 Pro", "iPad"]);
    }

    #[test]
    fn the_command_to_turn_off_can_be_pasted() {
        let names = ["iPhone 18 Pro", "Pixel_9a", "Sam's iPad", "iPad (A16)"].map(String::from);
        assert_eq!(typed(&names), r"'iPhone 18 Pro' Pixel_9a 'Sam'\''s iPad' 'iPad (A16)'");
    }
}
