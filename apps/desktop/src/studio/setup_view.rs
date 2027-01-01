//! Setting up a real device: reads its checklist while it is not ready, and draws it in place of
//! the phone. Also the short guide for a device that is set up but cannot be read.

use std::time::Duration;

use gpui::{ClickEvent, Context, FontWeight, SharedString, div, prelude::*, px};
use orbit_core::DeviceId;
use orbit_studio::setup::{self, SetupGuide, SetupStep, StepAction, StepState};

use super::Studio;
use crate::theme::{ACCENT, CARD, FAINT, Kind, LINE, MUTED, PASS, Role, SELECTED, TEXT, WARN, button, c};

impl Studio {
    /// Whether the selected device shows its checklist instead of its screen.
    pub fn showing_setup(&self) -> bool {
        self.device().is_some_and(|d| setup::needs_checklist(&d.info, self.setup.answered(&d.info.id)))
    }

    /// Whether reading the selected device's screen can work now. Until its checklist has been
    /// read once a connected device is simply tried, so one that is set up opens without delay.
    pub(super) fn can_read_screen(&self) -> bool {
        self.device().is_some_and(|d| {
            d.info.status.is_online()
                && (!self.showing_setup()
                    || self.setup.steps(&d.info.id).is_none_or(|s| setup::can_read_screen(&d.info, s)))
        })
    }

    /// Whether a checklist was ever read for `id` (self-test).
    pub fn had_checklist(&self, id: &str) -> bool {
        self.setup.steps(&DeviceId::new(id)).is_some()
    }

    /// Read the checklist again while it is showing: one read at a time, every few seconds.
    pub(super) fn start_setup_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if this.update(cx, |s, cx| s.read_setup(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn read_setup(&mut self, cx: &mut Context<Self>) {
        if !self.showing_setup() {
            return;
        }
        let Some(info) = self.device().map(|d| d.info.clone()).filter(|i| self.setup.due(&i.id)) else { return };
        self.setup.read_started();
        let sources = self.options.sources.clone();
        let answered = self.setup.answered(&info.id);
        let error = self.setup.error(&info.id).map(str::to_string);
        let asked = info.clone();
        let task =
            self.rt.spawn(async move { orbit_studio::session::steps_for(&sources, &asked, answered, error).await });
        cx.spawn(async move |this, cx| {
            let steps = task.await;
            let _ = this.update(cx, |s, cx| {
                let Ok(steps) = steps else {
                    s.setup.read_failed();
                    return;
                };
                // The device list is older than the checklist: look again, which also makes a
                // fresh connection.
                let changed = setup::is_online_by(&info, &steps) != info.status.is_online();
                if s.setup.store(&info.id, steps) || changed {
                    s.rescan(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn setup_checklist(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(d) = self.device() else { return div() };
        let name = if d.info.name.is_empty() { d.info.id.to_string() } else { d.info.name.clone() };
        let mut rows = div().flex().flex_col().gap_3();
        match self.setup.steps(&d.info.id) {
            None => rows = rows.child(div().text_sm().text_color(c(MUTED)).child("Checking the device…")),
            Some(steps) => {
                for step in steps {
                    rows = rows.child(self.setup_step(step, d.info.id.clone(), cx));
                }
            }
        }
        self.card(format!("{name} · {}", setup::status_label(&d.info))).child(rows)
    }

    fn setup_step(&self, step: &SetupStep, id: DeviceId, cx: &mut Context<Self>) -> impl IntoElement {
        let (mark, mark_color, color) = match step.state {
            StepState::Done => ("✓", PASS, MUTED),
            StepState::Current => ("●", ACCENT, TEXT),
            StepState::Later => ("○", FAINT, FAINT),
        };
        let now = step.state == StepState::Current;
        let mut body = div().flex_1().min_w_0().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .text_color(c(color))
                .when(now, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(step.title.clone()),
        );
        if now {
            for line in &step.help {
                body = body.child(div().text_sm().text_color(c(MUTED)).child(line.clone()));
            }
            if let Some(e) = &step.error {
                body = body.child(div().text_xs().text_color(c(WARN)).child(e.clone()));
            }
            body = body.child(self.setup_actions(step, id, cx));
        }
        // Orbit is working on this step, with nothing for the person to do.
        let working = now && step.error.is_none() && matches!(step.action, Some(StepAction::Wait));
        let mark = div().flex_none().w(px(16.)).text_sm().text_color(c(mark_color)).map(|d| {
            if working { d.pt(px(3.)).child(super::waking::small_orbit("setup-working")) } else { d.child(mark) }
        });
        div().flex().gap_3().child(mark).child(body)
    }

    fn setup_actions(&self, step: &SetupStep, id: DeviceId, cx: &mut Context<Self>) -> impl IntoElement {
        let mut actions = div().flex().flex_wrap().gap_2();
        match &step.action {
            Some(StepAction::ChooseTeam(teams)) => {
                for t in teams {
                    let (team, id) = (t.id.clone(), id.clone());
                    actions = actions.child(button(
                        SharedString::from(format!("team-{team}")),
                        format!("Use {} · {team}", t.organization),
                        Kind::Secondary,
                        true,
                        cx.listener(move |s, _: &ClickEvent, _, cx| {
                            s.status = match setup::save_team(&team) {
                                Ok(file) => {
                                    s.setup.retry(&id);
                                    format!("signing with team {team} (remembered in {})", file.display())
                                }
                                Err(e) => e,
                            };
                            cx.notify();
                        }),
                    ));
                }
                if step.error.is_none() {
                    return actions;
                }
            }
            Some(StepAction::OpenSettings) => {
                let udid = id.to_string();
                actions = actions.child(button(
                    "setup-settings",
                    "Open its Settings",
                    Kind::Primary,
                    true,
                    cx.listener(move |s, _: &ClickEvent, _, cx| s.open_device_settings(udid.clone(), cx)),
                ));
            }
            Some(StepAction::Wait) if step.error.is_none() => return actions,
            _ => {}
        }
        actions.child(button(
            "setup-retry",
            "Retry",
            Kind::Secondary,
            true,
            cx.listener(move |s, _: &ClickEvent, _, cx| {
                s.setup.retry(&id);
                s.snapshot = None;
                s.refresh(cx);
                cx.notify();
            }),
        ))
    }

    fn open_device_settings(&mut self, udid: String, cx: &mut Context<Self>) {
        let task = self.rt.spawn(async move { setup::open_device_settings(&udid).await });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.status = match r {
                    Ok(Ok(())) => "Settings is open on the device: follow the steps shown here".into(),
                    Ok(Err(e)) => format!("could not open Settings on the device ({e}); open it by hand"),
                    Err(e) => format!("could not open Settings: {e}; open it by hand"),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// A titled card in the place of the phone.
    fn card(&self, title: String) -> gpui::Div {
        let room = self.around_card();
        div()
            .relative()
            .w_full()
            .max_w(px(520.))
            .flex()
            .flex_col()
            .gap_4()
            .p(px(room.max(14.)))
            .rounded_xl()
            .bg(c(CARD))
            .border_1()
            .border_color(c(LINE))
            .child(self.mark("screen-says".into()))
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
    }

    /// Steps that fix a device that is set up but cannot be read.
    pub(super) fn setup_card(&self, guide: SetupGuide, cx: &mut Context<Self>) -> impl IntoElement {
        let mut steps = div().flex().flex_col().gap_2();
        for (i, step) in guide.steps.iter().enumerate() {
            steps = steps.child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .size(px(20.))
                            .rounded_full()
                            .bg(c(SELECTED))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(c(MUTED))
                            .child(format!("{}", i + 1)),
                    )
                    .child(div().flex_1().min_w_0().text_sm().child(step.clone())),
            );
        }
        let retry = div().flex().child(button(
            "setup-retry",
            "Retry",
            Kind::Primary,
            self.busy == 0,
            cx.listener(|s, _: &ClickEvent, _, cx| {
                s.snapshot = None;
                s.refresh(cx);
                cx.notify();
            }),
        ));
        self.card(guide.title).child(steps).child(retry).child(div().text_xs().text_color(c(FAINT)).child(guide.detail))
    }
}

/// The dot of a device in lists: ready, needs a few steps, or not there.
pub(super) fn status_color(info: &orbit_core::DeviceInfo) -> Role {
    match info.status {
        orbit_core::DeviceStatus::Online => PASS,
        orbit_core::DeviceStatus::Offline => FAINT,
        _ => WARN,
    }
}
