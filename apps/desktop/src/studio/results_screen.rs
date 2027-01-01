//! The screen at the shown moment of a saved run: its picture, where it was touched, and its
//! elements.

use gpui::{
    ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, PathBuilder, canvas, div, img, point, prelude::*, px,
    uniform_list,
};
use orbit_core::{Bounds, Element, Point, Size};

use super::Studio;
use super::devices_page::note_box;
use super::results_page::time;
use super::screen_tree::{ROW_H, findable_color};
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, FAIL, FAINT, FIELD, HOVER, Kind, LINE, MUTED, SELECTED, TEXT, alpha, button, c, card, dot, fixed, mono,
};

/// The picture is never higher than this.
const MOST_H: f32 = 400.;
const RING: f32 = 26.;

impl Studio {
    pub(super) fn run_screen(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut out = card().flex_none().flex().flex_col().gap_2().p_3().text_sm().w(px(width)).self_start();
        let Some(o) = &self.results.open else { return out };
        let Some(j) = o.job() else { return out };
        let name = j.device.as_ref().map_or(j.name.clone(), |d| d.name.clone());
        out = out
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{name} at {}", time(o.at_ms()))))
            .children(o.step().map(|s| div().text_color(c(MUTED)).child(format!("Step {}: {}", s.path, s.label))));
        let shot = o.picture().cloned();
        let touch = shot.as_ref().and_then(|s| s.touch).and_then(|i| j.touches.get(i)).copied();
        let failure = o.failure().map(str::to_string);
        let (at, all) = (o.shot(), j.shots.len());
        let videos = j.videos.clone();
        let Some(shot) = shot else {
            let why = if j.started() { None } else { failure };
            let why = why.unwrap_or("No picture was taken up to this moment.".into());
            return out.child(div().py_4().text_color(c(MUTED)).child(why));
        };
        let screen = shot.screen.filter(|s| s.width > 0 && s.height > 0).unwrap_or(Size { width: 9, height: 19 });
        let room = width - 26.;
        let scale = (room / screen.width as f32).min(MOST_H / screen.height as f32);
        let (w, h) = (screen.width as f32 * scale, screen.height as f32 * scale);
        let whole = shot.picture.as_ref().and_then(|p| self.run_picture(p, false, cx));
        // The small one until the whole one is read.
        let shown = match (&shot.picture, whole) {
            (Some(p), None) => self.run_picture(p, true, cx).map(|p| (p, false)),
            (_, whole) => whole.map(|p| (p, true)),
        };
        let mut view = div()
            .id("run-screen")
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(c(FIELD))
            .child(self.mark("run-screen".into()));
        let nothing = |text: String| {
            div()
                .size_full()
                .p_3()
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_xs()
                .text_color(c(MUTED))
                .child(text)
        };
        view = match shown {
            Some((Some(p), _)) => view.child(img(p).size_full().rounded(px(10.))),
            Some((None, true)) => view.child(nothing("The picture cannot be read; its file may be gone.".into())),
            Some((None, false)) => view,
            None if shot.picture.is_some() => view,
            None => view.child(nothing(shot.missing.clone().unwrap_or_else(|| "No picture".into()))),
        };
        if let Some(t) = touch {
            let size = t.screen.filter(|s| s.width > 0 && s.height > 0).unwrap_or(screen);
            let on = move |p: Point| (p.x as f32 / size.width as f32 * w, p.y as f32 / size.height as f32 * h);
            if let Some(to) = t.to {
                let (a, b) = (on(t.at), on(to));
                let line = canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let mut path = PathBuilder::stroke(px(4.));
                        path.move_to(bounds.origin + point(px(a.0), px(a.1)));
                        path.line_to(bounds.origin + point(px(b.0), px(b.1)));
                        if let Ok(p) = path.build() {
                            window.paint_path(p, alpha(ACCENT, 0.6));
                        }
                    },
                );
                view = view.child(line.absolute().top_0().left_0().size_full());
            }
            // Where the finger ended up, or where it was.
            let (x, y) = on(t.at);
            view = view.child(
                div()
                    .absolute()
                    .left(px(x - RING / 2.))
                    .top(px(y - RING / 2.))
                    .size(px(RING))
                    .rounded_full()
                    .border_2()
                    .border_color(c(ACCENT))
                    .bg(alpha(ACCENT, 0.25)),
            );
        }
        if self.results.inspect
            && let Some(h_all) = self.results.hierarchy()
        {
            let size = h_all.screen;
            let place = |b: Bounds| {
                let (sw, sh) = (size.width.max(1) as f32, size.height.max(1) as f32);
                div()
                    .absolute()
                    .left(px(b.left as f32 / sw * w))
                    .top(px(b.top as f32 / sh * h))
                    .w(px(b.width() as f32 / sw * w))
                    .h(px(b.height() as f32 / sh * h))
            };
            for (i, strong) in [(self.results.hover, false), (self.results.picked, true)] {
                if let Some(e) = i.and_then(|i| h_all.nodes.get(i)) {
                    let el = place(e.bounds).border_color(c(ACCENT)).bg(alpha(ACCENT, 0.15));
                    view = view.child(if strong { el.border_2() } else { el.border_1() });
                }
            }
            view = view.cursor_crosshair().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                    let Some(b) = s.control("run-screen") else { return };
                    let part = |a: gpui::Pixels, from: gpui::Pixels, all: f32| f32::from(a - from) / all;
                    let p = Point {
                        x: (part(ev.position.x, b.left(), w) * size.width as f32) as i32,
                        y: (part(ev.position.y, b.top(), h) * size.height as f32) as i32,
                    };
                    let node = s.results.hierarchy().and_then(|h| orbit_studio::element_at(h, p));
                    s.pick_run_element(node, cx);
                }),
            );
        }
        out = out.child(div().flex().justify_center().child(view));
        let turn = |id: &'static str, label: &'static str, by: i64, can: bool| {
            let go = cx.listener(move |s: &mut Studio, _: &ClickEvent, _, cx| s.on_open(cx, |o| o.turn(by)));
            self.spot(id.into(), button(id, label, Kind::Secondary, can, go))
        };
        let back = turn("shot-back", "‹", -1, at.is_some_and(|i| i > 0));
        let next = turn("shot-next", "›", 1, at.is_some_and(|i| i + 1 < all));
        let middle = match (&failure, at) {
            (Some(why), _) if why.contains(" not found") => "Not found here".to_string(),
            (Some(_), _) => "Failed here".into(),
            (_, Some(i)) => format!("{} of {all}", i + 1),
            _ => String::new(),
        };
        out = out.child(
            div()
                .flex()
                .items_center()
                .child(back)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .child(self.play_button("shot-play", cx))
                        .child(middle),
                )
                .child(next),
        );
        if let Some(why) = failure {
            out = out.child(note_box(why, FAIL).p_2().text_xs());
        }
        let inspect = self.results.inspect;
        let mut more = div().flex().flex_wrap().gap_2();
        let el = button(
            "run-inspect",
            if inspect { "Close elements" } else { "Inspect elements" },
            Kind::Secondary,
            inspect || shot.elements.is_some(),
            cx.listener(|s, _: &ClickEvent, _, cx| {
                s.results.inspect = !s.results.inspect;
                s.results.picked = None;
                s.results.hover = None;
                cx.notify();
            }),
        );
        more = more.child(self.spot("run-inspect".into(), el));
        for (i, v) in videos.into_iter().enumerate() {
            more = more.child(button(
                ("run-video", i),
                "Play video",
                Kind::Secondary,
                true,
                cx.listener(move |s, _: &ClickEvent, _, cx| s.open_saved(&v, cx)),
            ));
        }
        out.child(more)
    }

    fn pick_run_element(&mut self, node: Option<usize>, cx: &mut Context<Self>) {
        let r = &mut self.results;
        r.picked = node;
        if let (Some(n), Some((_, Ok(h)))) = (node, &r.elements) {
            r.tree.reveal(h, n);
            r.rows = r.tree.rows(h);
        }
        cx.notify();
    }

    /// The elements of the shown picture, in the place of the tab.
    pub(super) fn run_elements(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut out = div().flex().flex_col().gap_2().text_sm();
        let Some(o) = &self.results.open else { return out };
        let shot = o.picture();
        let at = shot.map_or(o.at_ms(), |s| s.at_ms);
        out = out.child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Elements at {}", time(at))));
        let say = |t: String| div().text_color(c(MUTED)).child(t);
        let Some(path) = shot.and_then(|s| s.elements.clone()) else {
            return out.child(say("The elements were not read for this picture.".into()));
        };
        let picked = match &self.results.elements {
            Some((p, Ok(h))) if *p == path => self.results.picked.and_then(|i| h.nodes.get(i)).cloned(),
            Some((p, Err(e))) if *p == path => return out.child(say(e.clone())),
            _ => return out.child(say("Reading…".into())),
        };
        let n = self.results.rows.len();
        let list = uniform_list(
            "run-elements",
            n,
            cx.processor(|s, range: std::ops::Range<usize>, _window, cx| {
                range.filter_map(|i| s.run_element_row(i, cx)).collect::<Vec<_>>()
            }),
        );
        out = out.child(
            card()
                .relative()
                .p_1()
                .child(self.mark("run-elements".into()))
                .child(list.h(px((n as f32 * ROW_H).min(420.)))),
        );
        match picked {
            None => out.child(say("Click an element here or on the picture to see what it says.".into())),
            Some(e) => out.child(details(&e)),
        }
    }

    fn run_element_row(&mut self, i: usize, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let r = self.results.rows.get(i)?.clone();
        let node = r.node;
        let picked = self.results.picked == Some(node);
        let glyph = if r.open { Icon::ChevronDown } else { Icon::ChevronRight };
        let fold = r.clone();
        let arrow = div().id(("run-fold", i)).size(px(14.)).flex_none().when(r.has_children, |d| {
            d.child(icon(glyph, 12.).text_color(c(MUTED))).on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                let r = &mut s.results;
                if let Some((_, Ok(h))) = &r.elements {
                    r.tree.toggle(h, &fold);
                    r.rows = r.tree.rows(h);
                }
                cx.stop_propagation();
                cx.notify();
            }))
        });
        Some(
            div()
                .id(("run-element", i))
                .w_full()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .gap_1()
                .pl(px(6. + f32::from(r.depth) * 12.))
                .pr_2()
                .rounded(px(4.))
                .cursor_pointer()
                .when(picked, |d| d.bg(c(SELECTED)))
                .when(!picked, |d| d.hover(|s| s.bg(c(HOVER))))
                .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                    let r = &mut s.results;
                    r.hover = if *over { Some(node) } else { r.hover.filter(|n| *n != node) };
                    cx.notify();
                }))
                .on_click(
                    cx.listener(move |s, _: &ClickEvent, _, cx| s.pick_run_element((!picked).then_some(node), cx)),
                )
                .child(arrow)
                .child(dot(findable_color(r.findable)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono())
                        .text_xs()
                        .text_color(c(if r.run > 1 { FAINT } else { TEXT }))
                        .child(r.label),
                ),
        )
    }
}

fn details(e: &Element) -> impl IntoElement + use<> {
    let b = e.bounds;
    let mut lines = vec![("id", e.id.clone()), ("text", e.text.clone()), ("label", e.desc.clone())];
    lines.push(("hint", e.hint.clone()));
    lines.push(("class", e.class.clone()));
    lines.push(("place", format!("{}, {}, {} × {}", b.left, b.top, b.width(), b.height())));
    let states = [
        (!e.enabled, "disabled"),
        (e.checked, "checked"),
        (e.focused, "focused"),
        (e.selected, "selected"),
        (e.clickable, "clickable"),
        (e.scrollable, "scrollable"),
    ];
    let states: Vec<&str> = states.iter().filter(|(on, _)| *on).map(|(_, t)| *t).collect();
    lines.push(("state", states.join(", ")));
    let line = |(name, value): (&'static str, String)| {
        div()
            .flex()
            .gap_2()
            .child(div().w(px(52.)).flex_none().text_color(c(MUTED)).child(name))
            .child(div().flex_1().min_w_0().font_family(mono()).child(value))
    };
    div()
        .p_2()
        .rounded(px(8.))
        .border_1()
        .border_color(c(LINE))
        .bg(fixed(0).opacity(0.12))
        .flex()
        .flex_col()
        .gap_1()
        .text_xs()
        .children(lines.into_iter().filter(|(_, v)| !v.is_empty()).map(line))
}
