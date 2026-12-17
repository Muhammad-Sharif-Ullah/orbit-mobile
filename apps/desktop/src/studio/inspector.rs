//! The properties column next to the phone: the element under the pointer (or the picked one),
//! its selector, and actions on it.

use gpui::{ClickEvent, ClipboardItem, Context, FontWeight, div, prelude::*, px};
use orbit_studio::Gesture;

use super::{Mode, Studio};
use crate::theme::{
    ACCENT, FAINT, FIELD, Kind, LINE, MUTED, PASS, TEXT, button, c, empty_state, icon_button, mono, panel_header, pill,
};

impl Studio {
    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().id("props").flex().flex_col().gap_3().p_3().overflow_y_scroll().flex_1();
        let target = self.picked.or(self.hover);
        let found = self.hierarchy().zip(target).and_then(|(h, i)| h.nodes.get(i).map(|e| (h, i, e)));
        match found {
            Some((h, i, e)) => {
                let selector = orbit_flow::suggest::selector_for(h, i);
                body = body.child(
                    div().flex().items_center().gap_2().child(pill(e.short_class().to_string(), ACCENT)).child(
                        div().text_xs().text_color(c(MUTED)).child(if self.picked.is_some() {
                            "picked"
                        } else {
                            "under the pointer"
                        }),
                    ),
                );
                body =
                    body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .rounded_lg()
                            .bg(c(FIELD))
                            .border_1()
                            .border_color(c(LINE))
                            .child(div().text_xs().text_color(c(FAINT)).child("SELECTOR"))
                            .child(div().font_family(mono()).text_xs().text_color(c(PASS)).child(
                                selector.clone().unwrap_or_else(|| "(no stable selector: tap by position)".into()),
                            )),
                    );
                let yes = |b: bool| if b { "yes" } else { "no" }.to_string();
                let rows: [(&str, String); 10] = [
                    ("ID", e.short_id().to_string()),
                    ("Accessibility ID", e.desc.clone()),
                    ("Hint", e.hint.clone()),
                    ("Text", if e.password && !e.text.is_empty() { "••••••".into() } else { e.text.clone() }),
                    ("Class", e.class.clone()),
                    (
                        "Bounds",
                        format!("[{}, {}] – [{}, {}]", e.bounds.left, e.bounds.top, e.bounds.right, e.bounds.bottom),
                    ),
                    ("Size", format!("{} × {}", e.bounds.width(), e.bounds.height())),
                    ("Clickable", yes(e.clickable)),
                    ("Enabled", yes(e.enabled)),
                    ("State", state_words(e)),
                ];
                let mut table = div().flex().flex_col().rounded_lg().border_1().border_color(c(LINE)).overflow_hidden();
                for (k, v) in rows.into_iter().filter(|(_, v)| !v.is_empty()) {
                    table = table.child(
                        div()
                            .flex()
                            .gap_2()
                            .px_2()
                            .py(px(5.))
                            .border_b_1()
                            .border_color(c(LINE))
                            .child(div().w(px(92.)).flex_none().text_xs().text_color(c(MUTED)).child(k))
                            .child(div().flex_1().min_w_0().font_family(mono()).text_xs().text_color(c(TEXT)).child(v)),
                    );
                }
                body = body.child(table);
                let center = e.bounds.center();
                let has_device = self.device().is_some();
                let mut actions = div().flex().flex_wrap().gap_1();
                actions = actions.child(
                    button(
                        "el-tap",
                        "Tap",
                        Kind::Primary,
                        has_device && self.run_cancel.is_none(),
                        cx.listener(move |s, _: &ClickEvent, _, cx| s.record_gesture(Gesture::Tap(center), cx)),
                    )
                    .h(px(26.))
                    .text_xs(),
                );
                if let Some(sel) = selector {
                    actions = actions.child(
                        button(
                            "el-copy",
                            "Copy selector",
                            Kind::Secondary,
                            true,
                            cx.listener(move |s, _: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(sel.clone()));
                                s.status = format!("copied {sel}");
                                cx.notify();
                            }),
                        )
                        .h(px(26.))
                        .text_xs(),
                    );
                }
                actions = actions.child(
                    button(
                        "el-assert",
                        "Assert visible",
                        Kind::Secondary,
                        has_device && self.run_cancel.is_none(),
                        cx.listener(move |s, _: &ClickEvent, _, cx| {
                            if let Some(h) = s.hierarchy() {
                                let rec = orbit_studio::record_assert(h, center);
                                s.add_and_run(&rec.snippet, cx);
                            }
                        }),
                    )
                    .h(px(26.))
                    .text_xs(),
                );
                body = body.child(actions).child(
                    div()
                        .text_xs()
                        .text_color(c(FAINT))
                        .child("Tap and Assert add a step to the flow and run it on the device."),
                );
            }
            None => {
                let hint = match self.mode {
                    Mode::Inspect => "Hover over the phone to see an element; click to pick it.",
                    Mode::Interact => "Clicks use the phone. Switch to Inspect to look at an element.",
                    Mode::Record => {
                        "Hover over the phone to see an element. Switch to Inspect to pick one without tapping."
                    }
                };
                body = body.child(empty_state(crate::icons::Icon::Inspect, "No element", hint));
            }
        }
        let count = self.hierarchy().map(|h| h.nodes.len()).unwrap_or(0);
        crate::theme::card()
            .overflow_hidden()
            .w(px(self.sizes.props))
            .flex_none()
            .flex()
            .flex_col()
            .child(
                panel_header("PROPERTIES")
                    .child(div().text_xs().text_color(c(FAINT)).child(format!("{count} elements")))
                    .child(icon_button(
                        "fold-props",
                        "Hide properties",
                        crate::icons::Icon::Close,
                        true,
                        cx.listener(|s, _: &ClickEvent, _, cx| s.toggle_panel(orbit_studio::panels::Split::Props, cx)),
                    )),
            )
            .child(body)
            .child(div().h(px(1.)).bg(c(LINE)))
            .child(div().px_3().py_2().text_xs().text_color(c(FAINT)).font_weight(FontWeight::NORMAL).child(
                match self.mode {
                    Mode::Interact => "Interacting: you use the phone, nothing is recorded.",
                    Mode::Record => "Recording: every action becomes a step.",
                    Mode::Inspect => "Inspecting: clicks pick elements, nothing is recorded.",
                },
            ))
    }
}

fn state_words(e: &orbit_core::Element) -> String {
    let mut w = Vec::new();
    for (on, word) in [
        (e.focused, "focused"),
        (e.checked, "checked"),
        (e.selected, "selected"),
        (e.scrollable, "scrollable"),
        (e.password, "password"),
    ] {
        if on {
            w.push(word);
        }
    }
    w.join(", ")
}
