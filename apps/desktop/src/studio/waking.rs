//! Shown in place of the phone's picture while there is none yet: a phone with a glowing Orbit
//! mark and satellites circling it; and the small version next to short waiting texts.
//! The system's "reduce motion" keeps both still (GPUI does that for every animation).

use std::time::{Duration, Instant};

use gpui::{Animation, AnimationExt, Div, ElementId, FontWeight, IntoElement, div, prelude::*, px};
use orbit_core::DeviceInfo;
use orbit_studio::orbiting::{self, ROUND, Satellite};

use super::Studio;
use crate::theme::{ACCENT, FAINT, MUTED, TEXT, alpha, c, fixed, fixed_alpha};

/// The satellites' colours: the Orbit blue, and the colours of a tap and of a passed step.
const COLORS: [u32; 3] = [0x60a5fa, 0xffc53d, 0x34d399];
/// Smooth enough, without drawing the window 120 times a second while only waiting.
const FPS: f32 = 30.;

/// A circle of radius `r` around (`x`, `y`).
fn circle(x: f32, y: f32, r: f32) -> Div {
    div().absolute().left(px(x - r)).top(px(y - r)).size(px(2. * r)).rounded_full()
}

/// A beating dot: this goes on now.
pub(super) fn running_dot(id: impl Into<ElementId>) -> impl IntoElement {
    let beat = Animation::new(Duration::from_millis(1400)).repeat().with_max_fps(FPS);
    div().relative().flex_none().size(px(10.)).with_animation(id, beat, |dot, t| {
        let glow = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
        dot.child(circle(5., 5., 3. + 2. * glow).bg(alpha(ACCENT, 0.35 * (1. - glow) + 0.1)))
            .child(circle(5., 5., 3.).bg(alpha(ACCENT, 0.55 + 0.45 * glow)))
    })
}

/// The animated phone, `h` pixels high.
pub(super) fn waking_phone(id: impl Into<ElementId>, h: f32) -> impl IntoElement {
    let w = h * 1.15;
    div().relative().flex_none().w(px(w)).h(px(h)).with_animation(
        id,
        Animation::new(ROUND).repeat().with_max_fps(FPS),
        move |stage, t| {
            let (cx, cy) = (w / 2., h / 2.);
            let glow = orbiting::breath(t);
            let bodies = orbiting::satellites(t);
            // Each satellite with a short tail of where it just was.
            let draw = |front: bool| {
                let mut out: Vec<Div> = Vec::new();
                for step in (0..12u8).rev() {
                    let back = f32::from(step);
                    let past = orbiting::satellites(t - back * 0.006);
                    for (i, s) in past.iter().enumerate() {
                        if bodies[i].in_front() != front {
                            continue;
                        }
                        out.push(satellite(s, back, COLORS[i], cx, cy, w, h));
                    }
                }
                out
            };
            let (pw, ph) = (h * 0.4, h * 0.78);
            let phone = div()
                .absolute()
                .left(px(cx - pw / 2.))
                .top(px(cy - ph / 2.))
                .w(px(pw))
                .h(px(ph))
                .rounded(px(h * 0.07))
                .bg(fixed(0x05070b))
                .border_2()
                .border_color(alpha(ACCENT, 0.35 + 0.4 * glow))
                .shadow_lg();
            let mark = [
                circle(cx, cy, h * (0.13 + 0.03 * glow)).bg(alpha(ACCENT, 0.05 + 0.12 * glow)),
                circle(cx, cy, h * 0.085).border_2().border_color(alpha(ACCENT, 0.5 + 0.5 * glow)),
                circle(cx, cy, h * 0.035).bg(alpha(ACCENT, 0.6 + 0.4 * glow)),
            ];
            stage.children(draw(false)).child(phone).children(mark).children(draw(true))
        },
    )
}

fn satellite(s: &Satellite, back: f32, color: u32, cx: f32, cy: f32, w: f32, h: f32) -> Div {
    let fade = 1. - back / 12.;
    let r = h * (0.012 + 0.014 * s.near) * (0.4 + 0.6 * fade);
    let strength = (0.35 + 0.65 * s.near) * if back < 1. { 1. } else { 0.35 * fade };
    circle(cx + s.x * w * 0.46, cy + s.y * h * 0.46, r).bg(fixed_alpha(color, strength))
}

/// The small version, as high as a line of text.
pub(super) fn small_orbit(id: impl Into<ElementId>) -> impl IntoElement {
    const SIZE: f32 = 14.;
    div().relative().flex_none().size(px(SIZE)).with_animation(
        id,
        Animation::new(Duration::from_millis(1100)).repeat().with_max_fps(FPS),
        |stage, t| {
            let mid = SIZE / 2.;
            let dots = (0..6u8).rev().map(move |i| {
                let a = (t - f32::from(i) * 0.06) * std::f32::consts::TAU;
                let fade = 1. - f32::from(i) / 6.;
                circle(mid + a.cos() * 5.5, mid + a.sin() * 5.5, 0.8 + 0.8 * fade).bg(alpha(ACCENT, fade))
            });
            stage.child(circle(mid, mid, 1.8).bg(alpha(ACCENT, 0.8))).children(dots)
        },
    )
}

impl Studio {
    /// How long the selected device has had no picture. Asked on every draw while that is so.
    pub(super) fn waited_for(&self, info: &DeviceInfo) -> Duration {
        let since = self.waking.take().filter(|(id, _)| *id == info.id).map_or_else(Instant::now, |(_, t)| t);
        self.waking.set(Some((info.id.clone(), since)));
        since.elapsed()
    }

    /// The animation with its words, for a device whose first picture is on its way.
    pub(super) fn waking(&self, info: &DeviceInfo) -> impl IntoElement {
        let (title, hint) = orbiting::words(&info.name, info.platform, self.waited_for(info));
        let room = f32::from(self.screen_area.get().size.height);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(waking_phone("waking", (room * 0.42).clamp(120., 300.)))
            .child(
                div().mt_4().text_sm().text_center().font_weight(FontWeight::MEDIUM).text_color(c(TEXT)).child(title),
            )
            // Always there, so that the phone does not jump when the hint appears.
            .child(
                div()
                    .w_full()
                    .min_h(px(18.))
                    .text_xs()
                    .text_center()
                    .text_color(c(if hint.is_empty() { FAINT } else { MUTED }))
                    .child(hint),
            )
    }
}
