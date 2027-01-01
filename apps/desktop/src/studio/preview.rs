//! The live device preview: the phone (picture, outlines, setup guide), its header and the
//! control bar under it (text, Back, Home, Enter).

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    ClickEvent, Context, Div, ImageSource, MouseButton, SharedString, Window, canvas, div, img, prelude::*, px,
};
use orbit_core::Bounds as DBounds;
use orbit_driver::Key;

use super::{Mode, Studio};
use crate::controls::{segment, segmented};
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, CARD, FAIL, FAINT, FIELD, LINE, MUTED, PASS, TEXT, WARN, alpha, c, fixed, fixed_alpha, icon_button, mono,
    tip,
};
use orbit_studio::live::{self, Tone};
use orbit_studio::typed::typed_text;

/// Panel width (pixels) from which the buttons show their labels next to the icons.
const LABELS_FROM: f32 = 440.;

impl Studio {
    pub(super) fn preview(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.preview_width(window);
        self.device_view(width, window, cx).w(px(width)).flex_none()
    }

    /// The device with its header and buttons: in the main window, or in a window of its own.
    pub(super) fn device_view(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .child(self.preview_header(width, cx))
            .child(
                div().flex().flex_1().min_h_0().child(self.screen(window, cx)).child(self.device_buttons(window, cx)),
            )
            .when(self.type_open, |d| d.child(self.type_field(window, cx)))
            .when(self.perf_open, |d| d.child(self.perf_strip(width, cx)))
    }

    /// What a click on the device does.
    pub(super) fn mode_buttons(&self, labels: bool, cx: &mut Context<Self>) -> Div {
        let mode = |m: Mode, glyph: Icon, label: &'static str, id: &'static str, what: &'static str| {
            let active = self.mode == m;
            let fg = if active { TEXT } else { MUTED };
            let el = segment(id, active)
                .child(icon(glyph, 12.).text_color(c(if active && m == Mode::Record { FAIL } else { fg })))
                .when(labels, |d| d.child(label))
                .tooltip(tip(what))
                .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                    s.set_mode(m, cx);
                    // Beside several devices, the details have no other way to open.
                    s.sizes.props_open |= s.side.open && m == Mode::Inspect;
                }));
            self.spot(id.into(), el)
        };
        segmented()
            .child(mode(
                Mode::Interact,
                Icon::Hand,
                "Interact",
                "mode-interact",
                "Interact: use the device; nothing is recorded",
            ))
            .child(mode(
                Mode::Inspect,
                Icon::Inspect,
                "Inspect",
                "mode-inspect",
                "Inspect: click an element to see its details",
            ))
            .child(mode(
                Mode::Record,
                Icon::Record,
                "Record",
                "mode-record",
                "Record: use the device; every action becomes a step",
            ))
    }

    fn preview_header(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        // Always shown, never squeezed: frames per second while live, else how old the
        // picture is.
        let fps = self.fps();
        let (badge, tone) = live::badge(live::Seen {
            gone: self.gone(),
            fps,
            picture: self.last_frame.is_some(),
            age: self.snapshot_at.map(|t| t.elapsed().as_secs()),
        });
        let color = match tone {
            Tone::Good => PASS,
            Tone::Slow => WARN,
            Tone::Waiting => FAINT,
        };
        let own = self.own_window.is_some();
        let title = self.device().map(|d| d.info.name.clone()).unwrap_or_else(|| "No device".into());
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(super::layout::HEADER_H))
            .px_2()
            .flex_none()
            .relative()
            .child(self.room("preview"))
            .child(
                // Labels go when the panel is narrow, so the header still fits.
                self.mode_buttons(width >= LABELS_FROM, cx),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(c(MUTED))
                    .truncate()
                    .when(width >= 340., |d| d.child(title)),
            )
            .when(self.mode == Mode::Inspect, |d| {
                d.child(
                    icon_button(
                        "outline-all",
                        "Outline every element: green has an ID, blue only text, grey nothing",
                        Icon::Inspect,
                        true,
                        cx.listener(|s, _: &ClickEvent, _, cx| {
                            s.outline_all = !s.outline_all;
                            s.sizes.props_open |= s.outline_all;
                            cx.notify();
                        }),
                    )
                    .when(self.outline_all, |b| b.bg(alpha(ACCENT, 0.18))),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h(px(20.))
                    .rounded_full()
                    .bg(alpha(color, 0.14))
                    .text_xs()
                    .font_family(mono())
                    .text_color(c(color))
                    .map(|d| match self.snapshot_at {
                        None => d.child(super::waking::small_orbit("connecting")),
                        Some(_) => d.child(div().size(px(6.)).rounded_full().bg(c(color))),
                    })
                    // At the smallest width the colour says it.
                    .when(width >= 290., |d| d.child(badge)),
            )
            .when(!own, |d| {
                d.child(icon_button(
                    "side-by-side",
                    "Show all devices side by side",
                    Icon::SideBySide,
                    true,
                    cx.listener(|s, _: &ClickEvent, _, cx| s.show_side_by_side(true, cx)),
                ))
                .child(
                    icon_button(
                        "own-window",
                        "Show the device in its own window",
                        Icon::PopOut,
                        true,
                        cx.listener(|s, _: &ClickEvent, _, cx| s.open_own_window(cx)),
                    )
                    .relative()
                    .child(self.part_of("preview", "own-window")),
                )
            })
            .when(own, |d| {
                d.child(
                    icon_button(
                        "pin-window",
                        "Keep on top of the main window",
                        Icon::Pin,
                        true,
                        cx.listener(|s, _: &ClickEvent, _, cx| s.toggle_pin(cx)),
                    )
                    .when(self.pinned, |d| d.bg(alpha(ACCENT, 0.3))),
                )
            })
    }

    /// The device's keys, in a column next to its picture. Typing straight on the phone (after
    /// clicking a field in Record) works too.
    pub(super) fn device_buttons(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.device().is_some() && !self.gone();
        let key = |id: &'static str, glyph: Icon, label: &'static str, k: Key| {
            icon_button(id, label, glyph, on, cx.listener(move |s, _: &ClickEvent, _, cx| s.add_key(k, cx)))
                .size(px(34.))
        };
        let line = || div().h(px(1.)).w_full().bg(c(LINE));
        // Scrolls when the device is short (the Performance strip open, a small window).
        div()
            .id("device-tools")
            .flex_none()
            .min_h_0()
            .overflow_y_scroll()
            .w(px(super::layout::TOOLS_W))
            .pt(px(12.))
            .pb_2()
            .child(
                div()
                    .w(px(42.))
                    .p(px(3.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .rounded_lg()
                    .bg(c(CARD))
                    .border_1()
                    .border_color(c(LINE))
                    .child(key("key-back", Icon::Back, "Back", Key::Back))
                    .child(key("key-home", Icon::Home, "Home", Key::Home))
                    .child(key("key-enter", Icon::Enter, "Enter", Key::Enter))
                    .child(line())
                    .child(
                        icon_button(
                            "type-text",
                            "Type text on the device",
                            Icon::Keyboard,
                            on,
                            cx.listener(|s, _: &ClickEvent, window, cx| {
                                s.type_open = !s.type_open;
                                if s.type_open {
                                    s.text_focus.focus(window, cx);
                                }
                                cx.notify();
                            }),
                        )
                        .size(px(34.))
                        .when(self.type_open, |d| d.bg(alpha(ACCENT, 0.3))),
                    )
                    .child(
                        icon_button(
                            "hide-kb",
                            "Hide keyboard",
                            Icon::HideKeyboard,
                            on,
                            cx.listener(|s, _: &ClickEvent, _, cx| s.hide_keyboard(cx)),
                        )
                        .size(px(34.)),
                    )
                    .child(line())
                    .child(
                        icon_button(
                            "tool-refresh",
                            "Read the screen again",
                            Icon::Refresh,
                            on,
                            cx.listener(|s, _: &ClickEvent, _, cx| {
                                s.snapshot_at = None;
                                s.refresh(cx);
                            }),
                        )
                        .size(px(34.)),
                    )
                    .child(line())
                    .child(
                        icon_button(
                            "tool-rotate",
                            "Turn the screen",
                            Icon::Rotate,
                            on,
                            cx.listener(|s, _: &ClickEvent, _, cx| s.rotate(cx)),
                        )
                        .size(px(34.)),
                    )
                    .child(
                        icon_button(
                            "tool-screenshot",
                            "Take a screenshot",
                            Icon::Camera,
                            on && !self.shooting,
                            cx.listener(|s, ev: &ClickEvent, _, cx| {
                                let at = ev.position() + gpui::point(px(-250.), px(18.));
                                s.show_shot_menu(at, cx);
                            }),
                        )
                        .size(px(34.)),
                    )
                    .child(self.film_button(cx))
                    .child(line())
                    // The inspector opens beside the phone, from here.
                    .child(
                        icon_button(
                            "tool-inspector",
                            "Inspector: the screen's elements (⌥⌘B)",
                            Icon::Inspect,
                            true,
                            cx.listener(|s, _: &ClickEvent, _, cx| {
                                s.toggle_panel(orbit_studio::panels::Split::Props, cx)
                            }),
                        )
                        .size(px(34.))
                        .when(self.sizes.props_open, |d| d.bg(alpha(ACCENT, 0.3))),
                    )
                    .child(
                        icon_button(
                            "tool-perf",
                            "Performance: CPU, memory, data and frames of the app",
                            Icon::Pulse,
                            on,
                            cx.listener(|s, _: &ClickEvent, _, cx| s.toggle_perf(cx)),
                        )
                        .size(px(34.))
                        .when(self.perf_open, |d| d.bg(alpha(ACCENT, 0.3))),
                    )
                    .child(
                        icon_button(
                            "tool-controls",
                            "Device actions: link, location, dark mode, background, apps",
                            Icon::Settings,
                            on,
                            cx.listener(|s, ev: &ClickEvent, _, cx| {
                                let at = ev.position() + gpui::point(px(-260.), px(18.));
                                s.show_controls_menu(at, cx);
                            }),
                        )
                        .size(px(34.)),
                    ),
            )
    }

    /// Starts a video of the device; while it records, stops it and shows how long it is.
    fn film_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let since = self.filming.as_ref().map(|f| f.since.elapsed().as_secs());
        let (glyph, label) = match since {
            Some(_) => (Icon::StopVideo, "Stop and save the video"),
            None => (Icon::Video, "Record a video"),
        };
        let can = since.is_some() || (self.device().is_some() && !self.film_busy);
        div()
            .flex()
            .flex_col()
            .items_center()
            .child(
                icon_button("tool-video", label, glyph, can, cx.listener(|s, _: &ClickEvent, _, cx| s.toggle_film(cx)))
                    .size(px(34.))
                    .when(since.is_some(), |d| d.bg(alpha(FAIL, 0.3))),
            )
            .children(since.map(|t| {
                div().pb(px(3.)).text_size(px(10.)).text_color(c(FAIL)).child(format!("{}:{:02}", t / 60, t % 60))
            }))
    }

    pub(super) fn type_field(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.text_focus.is_focused(window);
        let field = div()
            .id("type-field")
            .track_focus(&self.text_focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_click(cx.listener(|s, _: &ClickEvent, window, cx| s.text_focus.focus(window, cx)))
            .h(px(30.))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded_md()
            .bg(c(FIELD))
            .border_1()
            .border_color(c(if focused { ACCENT } else { LINE }))
            .cursor_text()
            .child(icon(Icon::Keyboard, 14.).text_color(c(FAINT)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono())
                    .text_xs()
                    .truncate()
                    .text_color(c(if self.text.is_empty() && !focused { FAINT } else { TEXT }))
                    .child(if self.text.is_empty() && !focused {
                        SharedString::from(match self.ask {
                            Some(super::Ask::Link) => "Link to open (https://… or myapp://…), then Enter",
                            Some(super::Ask::Location) => "Latitude, longitude (23.8103, 90.4125), then Enter",
                            None => "Type on the device, then Enter",
                        })
                    } else {
                        SharedString::from(format!("{}{}", self.text, if focused { "▏" } else { "" }))
                    }),
            );
        div().flex_none().px_3().pb_3().child(field)
    }

    /// The finger of the running flow, over the picture.
    fn pointer(&self, window: &mut Window) -> Vec<Div> {
        let Some(id) = self.device().map(|d| &d.info.id) else { return Vec::new() };
        let (Some((p, _)), Some((origin, scale, _, _))) = (self.pointers.get(id), self.fit()) else {
            return Vec::new();
        };
        let Some(f) = p.frame(std::time::Instant::now()) else { return Vec::new() };
        window.request_animation_frame();
        pointer_marks(f, |x, y| (f32::from(origin.x) + x * scale, f32::from(origin.y) + y * scale))
    }

    /// The selected device was there and is no longer connected. A picture newer than that
    /// answer means it is back.
    pub(super) fn gone(&self) -> bool {
        let error = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().err());
        error.is_some_and(|e| orbit_studio::setup::gone(e)) && self.last_frame <= self.snapshot_at
    }

    /// The room around a card in the place of the picture: little when the view is narrow.
    pub(super) fn around_card(&self) -> f32 {
        if f32::from(self.screen_area.get().size.width) < 400. { 8. } else { 24. }
    }

    pub(super) fn screen(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let area = Rc::clone(&self.screen_area);
        let measure = canvas(
            move |bounds, window, _| {
                if area.get() != bounds {
                    area.set(bounds);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let mut view = div()
            .id("screen")
            .track_focus(&self.screen_focus)
            .on_key_down(cx.listener(Self::on_screen_key))
            .relative()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(measure)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, ev: &gpui::MouseUpEvent, _, _| s.lift_finger(ev.position)),
            )
            .on_mouse_move(cx.listener(Self::on_move))
            // Right-click an element: steps for it, like a context menu.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|s, ev: &gpui::MouseDownEvent, _, cx| {
                    let hit = match (s.device_point(ev.position), s.hierarchy()) {
                        (Some(p), Some(h)) => orbit_studio::element_at(h, p),
                        _ => None,
                    };
                    if let Some(i) = hit {
                        s.hover = Some(i);
                        s.open_menu(super::menu::Menu::Element(i), ev.position, cx);
                    }
                }),
            )
            .on_scroll(cx.listener(Self::on_wheel));
        if self.showing_setup() {
            return view.child(
                div()
                    .id("setup")
                    .size_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p(px(self.around_card()))
                    .child(self.setup_checklist(cx)),
            );
        }
        let error = self.snapshot.as_ref().and_then(|s| s.hierarchy.as_ref().err());
        // The last picture of a device that left would look as if it could still be used.
        if (self.image.is_none() || self.gone())
            && let Some(guide) = error.and_then(|e| orbit_studio::setup::guide(e))
        {
            return view.child(
                div()
                    .id("setup")
                    .size_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p(px(self.around_card()))
                    .child(self.setup_card(guide, cx)),
            );
        }
        let Some((origin, scale, w, h)) = self.fit() else {
            if let (None, Some(d)) = (&self.snapshot, self.device()) {
                return view.child(self.waking(&d.info));
            }
            let msg = match (&self.snapshot, self.device()) {
                (_, None) => "Select a device".to_string(),
                (None, Some(_)) => String::new(),
                (Some(s), Some(_)) => match &s.hierarchy {
                    Err(e) => format!("The screen cannot be read: {e}"),
                    Ok(_) => String::new(),
                },
            };
            return view.child(
                div().size_full().flex().flex_col().items_center().justify_center().p(px(self.around_card())).child(
                    div()
                        .relative()
                        .w_full()
                        .max_w(px(520.))
                        .text_sm()
                        .text_center()
                        .text_color(c(MUTED))
                        .child(self.mark("screen-says".into()))
                        .child(msg),
                ),
            );
        };
        let (ox, oy) = (f32::from(origin.x), f32::from(origin.y));
        let place = |b: DBounds| {
            div()
                .absolute()
                .left(px(ox + b.left as f32 * scale))
                .top(px(oy + b.top as f32 * scale))
                .w(px(b.width().max(1) as f32 * scale))
                .h(px(b.height().max(1) as f32 * scale))
        };
        // The picture, or a wireframe when there is no real screenshot (simulated devices).
        // A thin phone bezel around the picture.
        let bezel = 7.0;
        let frame = div()
            .absolute()
            .left(px(ox - bezel))
            .top(px(oy - bezel))
            .w(px(w + 2.0 * bezel))
            .h(px(h + 2.0 * bezel))
            .bg(fixed(0x05070b))
            .rounded(px(22.))
            .border_1()
            .border_color(fixed(0x3a3a3c))
            .shadow_lg();
        view = view.child(frame);
        if let Some((image, _)) = &self.image {
            view = view.child(
                img(ImageSource::Render(Arc::clone(image)))
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(16.)),
            );
            let simulated = self.device().is_some_and(|d| d.info.tags.iter().any(|t| t == "mock"));
            for (b, text) in self.hierarchy().filter(|_| simulated).map(typed_text).unwrap_or_default() {
                view = view.child(
                    place(b)
                        .text_size(px((b.height() as f32 * scale * 0.34).clamp(7.0, 16.0)))
                        .text_color(fixed(0x1d1b19))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .px(px(b.height() as f32 * scale * 0.28))
                        .child(div().truncate().child(text)),
                );
            }
        } else if let Some(hier) = self.hierarchy() {
            for (i, e) in hier.nodes.iter().enumerate() {
                if !hier.is_visible(i) || (e.text.is_empty() && e.desc.is_empty() && e.hint.is_empty() && !e.clickable)
                {
                    continue;
                }
                let label =
                    [&e.text, &e.desc, &e.hint].into_iter().find(|t| !t.is_empty()).cloned().unwrap_or_default();
                view = view.child(
                    place(e.bounds)
                        .border_1()
                        .border_color(fixed(0x3a3a3c))
                        .rounded_sm()
                        .bg(fixed(if e.clickable { 0x2c2c2e } else { 0x1c1c1e }))
                        // Fit the label to the box: short boxes (a 60 px label row) get
                        // smaller text and no vertical padding, so nothing is clipped.
                        .text_size(px((e.bounds.height() as f32 * scale * 0.5).clamp(7.0, 13.0)))
                        .text_color(fixed(0xf2f2f7))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .px_1()
                        .child(div().truncate().child(label)),
                );
            }
        }
        if self.outline_all {
            for (b, f) in &self.outlines {
                let role = super::screen_tree::findable_color(*f);
                view = view.child(place(*b).border_1().border_color(alpha(role, 0.75)));
            }
        }
        if let Some(hier) = self.hierarchy() {
            let shown = self.tree_hover.or(self.hover);
            if let Some((i, e)) = shown.and_then(|i| hier.nodes.get(i).map(|e| (i, e))) {
                let b = e.bounds;
                view = view.child(place(b).border_2().border_color(c(ACCENT)).bg(alpha(ACCENT, 0.12)));
                // Its name on a tag above it (below, at the top edge): what it is and how a
                // flow finds it.
                let how = orbit_flow::suggest::selector_for(hier, i).unwrap_or_else(|| {
                    [&e.text, &e.desc].into_iter().find(|t| !t.is_empty()).cloned().unwrap_or_default()
                });
                let how: String = how.chars().take(60).collect();
                let tag_h = 20.;
                let above = oy + b.top as f32 * scale - tag_h - 2.;
                let top = if above < oy { oy + b.bottom as f32 * scale + 2. } else { above };
                view = view.child(
                    div()
                        .absolute()
                        .left(px(ox + b.left as f32 * scale))
                        .top(px(top))
                        .h(px(tag_h))
                        .px_2()
                        .rounded_sm()
                        .bg(c(ACCENT))
                        .text_color(gpui::white())
                        .text_xs()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .child(if how.is_empty() {
                            e.short_class().to_string()
                        } else {
                            format!("{} · {how}", e.short_class())
                        }),
                );
            }
            if let Some(b) = self.picked.and_then(|i| hier.nodes.get(i)).map(|e| e.bounds) {
                view = view.child(place(b).border_2().border_color(c(WARN)));
            }
        }
        if let Some(mark) = self.tap_mark.filter(|m| m.visible(std::time::Instant::now())) {
            view = view.child(place(mark.bounds).border_2().border_color(c(PASS)));
        }
        view.children(self.pointer(window))
    }
}

/// The finger, its ring and the trail of a swipe; `place` maps device pixels to the view.
pub(super) fn pointer_marks(f: orbit_studio::pointer::Frame, place: impl Fn(f32, f32) -> (f32, f32)) -> Vec<Div> {
    const FINGER: u32 = 0xffc53d;
    let (x, y) = place(f.x, f.y);
    let circle =
        |x: f32, y: f32, r: f32| div().absolute().left(px(x - r)).top(px(y - r)).size(px(2. * r)).rounded_full();
    let mut out = Vec::new();
    if let Some(from) = f.trail {
        let (fx, fy) = place(from.x as f32, from.y as f32);
        const DOTS: u8 = 14;
        for i in 0..DOTS {
            let t = f32::from(i) / f32::from(DOTS);
            let dot = circle(fx + (x - fx) * t, fy + (y - fy) * t, 3. + 4. * t);
            out.push(dot.bg(fixed_alpha(FINGER, 0.55 * t * f.opacity + 0.05)));
        }
    }
    let ring = circle(x, y, 13. + 20. * f.ring);
    out.push(
        ring.border_2().border_color(fixed_alpha(FINGER, 0.9 * f.opacity)).bg(fixed_alpha(FINGER, 0.18 * f.opacity)),
    );
    out.push(
        circle(x, y, 8.)
            .bg(fixed_alpha(FINGER, 0.9 * f.opacity))
            .border_1()
            .border_color(fixed_alpha(0x000000, 0.4 * f.opacity)),
    );
    out
}
