//! Controls drawn once and used on every page: switches, choices, sliders and setting rows.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Div, ElementId, SharedString, Stateful, Window, div, ease_in_out,
    prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, ACCENT_FILL, FIELD, HOVER, LINE, MUTED, SELECTED, TEXT, WARN, alpha, animations, c, card, fixed,
};

/// The box around the choices of [`segment`].
pub fn segmented() -> Div {
    div().flex().flex_none().gap(px(2.)).p(px(2.)).rounded(px(8.)).bg(c(FIELD)).border_1().border_color(c(LINE))
}

/// One choice of a few that are always shown.
pub fn segment(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(10.))
        .h(px(24.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(6.))
        .text_xs()
        .cursor_pointer()
        .text_color(c(if active { TEXT } else { MUTED }))
        .when(active, |d| d.bg(c(SELECTED)))
        .when(!active, |d| d.hover(|s| s.text_color(c(TEXT))))
}

/// An on/off switch. `slide`: it was just changed, so its knob glides to the new side.
pub fn toggle(
    id: &'static str,
    on: bool,
    slide: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    const TRAVEL: f32 = 18.;
    let knob = div().absolute().top(px(2.)).w(px(20.)).h(px(18.)).rounded_full().bg(fixed(0xffffff)).shadow_sm();
    let at = move |t: f32| px(2. + TRAVEL * if on { t } else { 1. - t });
    let knob: AnyElement = if slide && animations() {
        knob.with_animation(
            SharedString::from(format!("{id}-{on}")),
            Animation::new(Duration::from_millis(140)).with_easing(ease_in_out),
            move |k, t| k.left(at(t)),
        )
        .into_any_element()
    } else {
        knob.left(at(1.)).into_any_element()
    };
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(42.))
        .h(px(22.))
        .rounded_full()
        .cursor_pointer()
        .bg(if on { c(ACCENT_FILL) } else { alpha(MUTED, 0.3) })
        .child(knob)
        .on_click(click)
}

/// The closed part of a dropdown: what is chosen now.
pub fn dropdown(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .w(px(178.))
        .h(px(30.))
        .px_3()
        .rounded_full()
        .bg(c(SELECTED))
        .cursor_pointer()
        .hover(|s| s.bg(alpha(TEXT, 0.14)))
        .child(div().flex_1().child(label))
        .child(icon(Icon::ChevronDown, 14.).text_color(c(MUTED)))
}

/// A slider's line and knob, `at` 0 to 1 of `width`.
pub fn slider(id: &'static str, at: f32, width: f32) -> Stateful<Div> {
    const KNOB: f32 = 20.;
    let x = at * (width - KNOB);
    let line = || div().absolute().top(px(9.)).h(px(4.)).rounded_full();
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(22.))
        .cursor_pointer()
        .child(line().left_0().w_full().bg(alpha(MUTED, 0.3)))
        .child(line().left_0().w(px(x + KNOB / 2.)).bg(c(ACCENT)))
        .child(
            div()
                .absolute()
                .left(px(x))
                .top(px(4.))
                .w(px(KNOB))
                .h(px(14.))
                .rounded_full()
                .bg(fixed(0xffffff))
                .shadow_sm(),
        )
}

/// A card with an icon, what it sets, a line of help, and the control at the right.
pub fn setting_row(glyph: Icon, title: &'static str, help: impl Into<SharedString>, control: impl IntoElement) -> Div {
    let help = help.into();
    card()
        .flex()
        .items_center()
        .gap_4()
        .min_h(px(62.))
        .px_4()
        .py(px(10.))
        .child(icon(glyph, 18.).text_color(c(MUTED)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(title)
                .when(!help.is_empty(), |d| d.child(div().text_xs().text_color(c(MUTED)).child(help))),
        )
        .child(control)
}

/// A small line under a setting that needs attention.
pub fn caution(text: &'static str) -> Div {
    div().px_4().text_xs().text_color(c(WARN)).child(text)
}

/// A square button with a sign, for stepping a number.
pub fn step_button(
    id: &'static str,
    sign: &'static str,
    enabled: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let b = div().id(id).size(px(28.)).flex().items_center().justify_center().rounded(px(7.)).bg(c(FIELD)).child(sign);
    if enabled { b.cursor_pointer().hover(|s| s.bg(c(HOVER))).on_click(click) } else { b.opacity(0.35) }
}
