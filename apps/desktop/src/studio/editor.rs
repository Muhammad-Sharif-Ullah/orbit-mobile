//! The flow editor: tabs for open files, a step toolbar, and the YAML text itself, edited
//! like in any code editor (cursor, selection, undo, clipboard, comment toggle, line moves).
//! Each step's last result shows in the gutter; problems are checked as you type and marked
//! on their line. The editing rules live in `orbit_studio::text`; this file draws them and
//! turns keys and clicks into calls.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    ClickEvent, ClipboardItem, Context, Div, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, Point as GPoint, Stateful, Window, canvas, deferred, div, point, prelude::*, px,
};
use orbit_core::StepStatus;
use orbit_studio::beside::Column;
use orbit_studio::complete::{Known, complete};
use orbit_studio::look::{EditorColors, Rgba8};
use orbit_studio::text::{Move, Pos};
use orbit_studio::timing;

use super::Studio;
use super::beside_view::{Times, columns};
use crate::icons::{Icon, icon};
use crate::theme::{
    ACCENT, CARD, FAIL, FAINT, HOVER, Kind, LINE, MENU, MUTED, PASS, SELECTED, TEXT, WARN, alpha, button_icon, c,
    editor_background, editor_colors, fixed, fixed_alpha, icon_button, mono, on_editor, step_mark,
};

const PAD_TOP: f32 = 6.;
/// Room at the end of the longest line for the times of one device, which are drawn over the text's area.
const TIMES_W: f32 = 72.;
/// The gap after the last column of times.
const COLUMNS_END: f32 = 12.;

/// How wide the code of a line with a step time may be, in an editor `width` wide that is
/// scrolled to `x` (0 or less): it stops where the times begin, which take `times`.
fn room_beside_time(width: f32, times: f32, text_x: f32, x: f32) -> f32 {
    (width - times - text_x - x).max(0.)
}

impl Studio {
    fn font(&self) -> f32 {
        f32::from(self.look.editor_font)
    }

    /// Height of a line.
    fn line_h(&self) -> f32 {
        (self.font() * 20. / 13.).round()
    }

    /// `beside`: a column of times per device instead of the selected one's.
    pub(super) fn editor(
        &self,
        beside: Option<&Times>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let head = beside.map(|t| self.column_heads(t));
        div()
            .flex_1()
            .min_w(px(200.))
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(c(LINE))
            .bg(c(CARD))
            .child(div().relative().flex_none().child(self.room("tabs")).child(self.tab_strip(cx)))
            .child(self.editor_toolbar(cx))
            .children(head)
            .child(self.code(beside, window, cx))
            .children(self.problem_bar())
    }

    fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut strip = div()
            .id("tabs")
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(super::layout::HEADER_H))
            .flex_none()
            .border_b_1()
            .border_color(c(LINE))
            .overflow_x_scroll()
            .track_scroll(&self.tabs_scroll);
        let current = (!self.untitled).then(|| self.doc.path().to_path_buf());
        let mut tabs: Vec<Option<PathBuf>> = self.tabs.iter().cloned().map(Some).collect();
        if self.untitled {
            tabs.push(None);
        }
        // Another file or another width: the open file's tab comes into view. Otherwise the
        // row stays where the person scrolled it.
        let seen = (current.clone(), self.tabs_scroll.bounds().size.width);
        if *self.tab_seen.borrow() != seen {
            if let Some(i) = tabs.iter().position(|t| *t == current) {
                self.tabs_scroll.scroll_to_item(i);
            }
            self.tab_seen.replace(seen);
        }
        for (i, tab) in tabs.into_iter().enumerate() {
            let active = tab == current;
            let name = tab
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled flow".into());
            let dirty = active && self.dirty;
            let open = tab.clone();
            let close = tab.clone();
            strip = strip.child(
                div()
                    .id(("tab", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .rounded(px(7.))
                    .pl_3()
                    .pr_1()
                    .flex_none()
                    .cursor_pointer()
                    .when(active, |d| d.bg(c(SELECTED)))
                    .when(!active, |d| d.hover(|s| s.bg(c(HOVER))))
                    .when(active, |d| d.relative().child(self.part_of("tabs", "open")))
                    .text_color(c(if active { TEXT } else { MUTED }))
                    .child(icon(Icon::File, 14.).text_color(c(if active { ACCENT } else { MUTED })))
                    .child(div().text_sm().child(name))
                    .child(
                        div()
                            .id(("tab-close", i))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .text_xs()
                            .text_color(c(FAINT))
                            .hover(|s| s.bg(c(HOVER)).text_color(c(TEXT)))
                            .child(if dirty {
                                div().size(px(8.)).rounded_full().bg(c(MUTED)).into_any_element()
                            } else {
                                icon(Icon::Close, 12.).text_color(c(MUTED)).into_any_element()
                            })
                            .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                s.close_tab(close.clone(), cx);
                            })),
                    )
                    .on_click(cx.listener(move |s, _: &ClickEvent, _, cx| {
                        if let Some(p) = &open {
                            s.open_path(p.clone(), cx);
                        }
                    })),
            );
        }
        strip
    }

    /// How many lines of code there is room for (self-test).
    pub fn code_lines_in_sight(&self) -> f32 {
        f32::from(self.editor_area.get().size.height) / self.line_h()
    }

    fn editor_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let has = self.selected_step.is_some();
        let idle = self.run_cancel.is_none();
        let steps = self.step_status.len();
        let passed = self.step_status.iter().filter(|s| **s == Some(StepStatus::Passed)).count();
        let total = timing::text(self.times.total(Instant::now()));
        let small = |b: Stateful<Div>| b.h(px(24.)).text_xs();
        let errors = self.diagnostics.iter().filter(|d| d.2).count();
        let warnings = self.diagnostics.len() - errors;
        let check = if errors > 0 {
            (format!("✗ {errors} problem{}", if errors == 1 { "" } else { "s" }), FAIL)
        } else if warnings > 0 {
            (format!("⚠ {warnings} warning{}", if warnings == 1 { "" } else { "s" }), WARN)
        } else {
            ("✓ Valid flow".to_string(), PASS)
        };
        // Little room: first the words of the check go, then those of the button.
        let room = match f32::from(self.editor_area.get().size.width) {
            w if w > 0. => w,
            _ => f32::MAX,
        };
        let short = room < 330.;
        // The mark and the number.
        let few = check.0.split(' ').take(if errors + warnings > 0 { 2 } else { 1 }).collect::<Vec<_>>().join(" ");
        let run_step = cx.listener(|s, _: &ClickEvent, _, cx| {
            if let Some(i) = s.selected_step {
                s.run_step(i, cx);
            }
        });
        let can_run = has && self.device().is_some() && idle && errors == 0;
        div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(32.))
            .px_2()
            .flex_none()
            .border_b_1()
            .border_color(c(LINE))
            .relative()
            .child(self.room("steps"))
            .child(if room < 270. {
                small(icon_button("step-run", "Run this step", Icon::Play, can_run, run_step))
            } else {
                small(button_icon("step-run", Some(Icon::Play), "Run Step", Kind::Secondary, can_run, run_step))
            })
            .child(small(icon_button(
                "run-from",
                "Run from here: go on from this step, on the screen as it is (⇧⌘R)",
                Icon::RunFrom,
                has && self.device().is_some() && idle && errors == 0,
                cx.listener(|s, _: &ClickEvent, _, cx| {
                    if let Some(i) = s.selected_step {
                        s.run_from(i, cx);
                    }
                }),
            )))
            .child(small(icon_button(
                "step-up",
                "Move step up",
                Icon::ArrowUp,
                has && idle,
                cx.listener(|s, _: &ClickEvent, _, cx| s.move_step(-1, cx)),
            )))
            .child(small(icon_button(
                "step-down",
                "Move step down",
                Icon::ArrowDown,
                has && idle,
                cx.listener(|s, _: &ClickEvent, _, cx| s.move_step(1, cx)),
            )))
            .child(small(icon_button(
                "step-del",
                "Delete step",
                Icon::Close,
                has && idle,
                cx.listener(|s, _: &ClickEvent, _, cx| s.remove_step(cx)),
            )))
            .child(div().flex_1())
            .child(
                div()
                    .id("check")
                    .relative()
                    .flex_none()
                    .min_w(px(14.))
                    .child(self.part_of("steps", "check"))
                    .text_xs()
                    .text_color(c(check.1))
                    .whitespace_nowrap()
                    .when(short, |d| d.tooltip(crate::theme::tip_text(check.0.clone().into())))
                    .child(if short { few } else { check.0 }),
            )
            .when(steps > 0 && f32::from(self.editor_area.get().size.width) >= 440., |d| {
                d.child(div().w(px(1.)).h(px(14.)).mx_2().bg(c(LINE))).child(
                    div().text_xs().text_color(c(MUTED)).whitespace_nowrap().child(match self.times.running() {
                        Some(i) => format!("Step {} of {steps}, {total}", i + 1),
                        None if self.step_status.iter().any(Option::is_some) => {
                            format!("{passed}/{steps} passed, {total}")
                        }
                        None => format!("{steps} steps"),
                    }),
                )
            })
    }

    /// The first problem, under the text.
    fn problem_bar(&self) -> Option<impl IntoElement + use<>> {
        let (line, msg, error) = self.diagnostics.first()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .flex_none()
                .bg(alpha(if *error { FAIL } else { WARN }, 0.1))
                .border_t_1()
                .border_color(c(LINE))
                .text_xs()
                .text_color(c(if *error { FAIL } else { WARN }))
                .child(format!("Line {}: {msg}", line + 1)),
        )
    }

    /// Width of one character of the editor font.
    fn char_width(&self, window: &mut Window) -> f32 {
        if self.char_w.get() <= 0. {
            let ts = window.text_system();
            let id = ts.resolve_font(&gpui::font(mono()));
            let w = ts.advance(id, px(self.font()), 'm').map(|s| f32::from(s.width)).unwrap_or(self.font() * 0.6);
            self.char_w.set(w);
        }
        self.char_w.get()
    }

    fn code(&self, beside: Option<&Times>, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let cw = self.char_width(window);
        let e = editor_colors();
        let tint = |r: Rgba8| fixed_alpha(r.0, r.1);
        let selection = tint(e.selection);
        let lines = self.buf.lines();
        let digits = lines.len().to_string().len().max(2) as f32;
        let gutter = digits * cw + 16.;
        let text_x = gutter + 22.;
        self.text_x.set(text_x);
        let area_w = f32::from(self.editor_area.get().size.width);
        let times_w = beside.map_or(TIMES_W, |t| {
            let (shown, w) = columns(area_w - text_x, t.beside.devices.len());
            shown as f32 * w + COLUMNS_END
        });
        let room = room_beside_time(area_w, times_w, text_x, f32::from(self.editor_scroll.offset().x));
        let focused = self.editor_focus.is_focused(window);
        let sel = self.buf.selection();
        let cursor = self.buf.cursor();
        let ranges = self.doc.step_lines().unwrap_or_default();
        let step_of = |line: usize| ranges.iter().position(|r| r.contains(&line));
        let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
        let mut content =
            div().flex().flex_col().pt(px(PAD_TOP)).pb(px(120.)).min_w(px(text_x + longest * cw + times_w)).w_full();
        for (n, line) in lines.iter().enumerate() {
            let step = step_of(n);
            let first = step.is_some_and(|k| ranges[k].start == n);
            let in_step = step.is_some() && step == self.selected_step;
            // With a column per device, the columns say how each one is doing.
            let running = beside.is_none() && step.is_some() && step == self.times.running();
            let failed = beside.zip(step).is_some_and(|(t, k)| t.failed(k));
            let problem = self.diagnostics.iter().find(|d| d.0 == n);
            let mark = if let Some(p) = problem {
                div().text_color(on_editor(if p.2 { FAIL } else { WARN })).child("●")
            } else if first {
                let status = step.filter(|_| beside.is_none());
                let status = status.and_then(|k| self.step_status.get(k).copied().flatten());
                let (glyph, color) = step_mark(status);
                match status {
                    _ if running => div().text_color(on_editor(ACCENT)).child("▸"),
                    Some(_) => div().text_color(on_editor(color)).font_weight(FontWeight::BOLD).child(glyph),
                    None if beside.is_some() => div(),
                    None => div().text_color(on_editor(LINE)).child("○"),
                }
            } else {
                div()
            };
            let current = focused && n == cursor.line && sel.is_none();
            let mut row = div()
                .relative()
                .flex()
                .items_center()
                .h(px(self.line_h()))
                .w_full()
                .bg(if running {
                    alpha(ACCENT, 0.18)
                } else if failed {
                    alpha(FAIL, 0.16)
                } else if in_step {
                    alpha(ACCENT, 0.08)
                } else if current {
                    tint(e.current_line)
                } else {
                    alpha(TEXT, 0.0)
                })
                .child(
                    div()
                        .w(px(gutter))
                        .flex_none()
                        .pr_2()
                        .flex()
                        .justify_end()
                        .text_color(fixed(if problem.is_some_and(|p| p.2) {
                            e.error
                        } else if n == cursor.line {
                            e.text
                        } else {
                            e.line_number
                        }))
                        .child(format!("{}", n + 1)),
                )
                .child(div().w(px(22.)).flex_none().flex().justify_center().child(mark));
            // Selection behind the text.
            if let Some((s, e)) = sel
                && s.line <= n
                && n <= e.line
            {
                let len = line.chars().count();
                let from = if n == s.line { s.col } else { 0 };
                let to = if n == e.line { e.col } else { len };
                let extra = if n < e.line { cw * 0.6 } else { 0. };
                row = row.child(
                    div()
                        .absolute()
                        .top_0()
                        .left(px(text_x + from as f32 * cw))
                        .w(px((to.saturating_sub(from)) as f32 * cw + extra))
                        .h(px(self.line_h()))
                        .bg(selection),
                );
            }
            let timed = ranges
                .iter()
                .position(|r| r.start == n)
                .is_some_and(|i| beside.is_some() || self.times.get(i).is_some());
            row = row.child(
                div().overflow_hidden().when(timed && area_w > 0., |d| d.max_w(px(room))).child(highlight(line, &e)),
            );
            if focused && n == cursor.line {
                row = row.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .left(px(text_x + cursor.col as f32 * cw - 1.))
                        .w(px(2.))
                        .h(px(self.line_h() - 4.))
                        .bg(fixed(e.cursor)),
                );
            }
            content = content.child(row);
        }
        if self.step_status.is_empty() && lines.len() <= 4 {
            content = content.child(
                div()
                    .mx_4()
                    .mt_4()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_dashed()
                    .border_color(on_editor(LINE))
                    .font_family(".SystemUIFont")
                    .text_sm()
                    .text_color(on_editor(MUTED))
                    .child("Type steps here, or switch to Record and use the phone: taps, swipes and typing become steps and run right away."),
            );
        }
        let area = std::rc::Rc::clone(&self.editor_area);
        let measure = canvas(
            move |bounds, window, _| {
                if area.replace(bounds).size != bounds.size {
                    // This frame was laid out for the size before.
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            // The card's corners, unless a problem is shown below.
            .when(self.diagnostics.is_empty(), |d| d.rounded_b(px(9.)))
            .bg(editor_background())
            .child(measure)
            .child(
                div()
                    .id("code")
                    .track_focus(&self.editor_focus)
                    .track_scroll(&self.editor_scroll)
                    .overflow_scroll()
                    .size_full()
                    .cursor_text()
                    .font_family(mono())
                    .text_size(px(self.font()))
                    .line_height(px(self.line_h()))
                    .on_key_down(cx.listener(Self::on_editor_key))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_editor_down))
                    .on_mouse_move(cx.listener(Self::on_editor_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, _| s.selecting = false))
                    .child(content),
            )
            .children(match beside {
                Some(t) => self.times_per_device(t, &ranges, area_w - text_x),
                None => self.step_times(&ranges),
            })
            .children(self.suggestion_list(cx))
    }

    /// How long each step took, at the right edge of its line; the running one counts up.
    fn step_times(&self, ranges: &[std::ops::Range<usize>]) -> Vec<Div> {
        let now = Instant::now();
        let (top, height) = (f32::from(self.editor_scroll.offset().y), f32::from(self.editor_area.get().size.height));
        let mut out = Vec::new();
        for (i, r) in ranges.iter().enumerate() {
            let Some(t) = self.times.get(i) else { continue };
            let y = PAD_TOP + r.start as f32 * self.line_h() + top;
            if y < -self.line_h() || y > height {
                continue;
            }
            let took = t.elapsed(now);

            let color = if t.is_running() {
                ACCENT
            } else if timing::is_slow(took) {
                WARN
            } else {
                MUTED
            };
            out.push(
                div()
                    .absolute()
                    .top(px(y))
                    .right(px(0.))
                    .h(px(self.line_h()))
                    .pl_2()
                    .pr_3()
                    .flex()
                    .items_center()
                    .font_family(mono())
                    .text_size(px(11.))
                    .text_color(on_editor(color))
                    .child(timing::text(took)),
            );
        }
        out
    }

    /// The file and, over their columns, the devices.
    fn column_heads(&self, times: &Times) -> Div {
        let devices = &times.beside.devices;
        let (shown, w) = columns(f32::from(self.editor_area.get().size.width) - self.text_x.get(), devices.len());
        let path = self.doc.path();
        let mut file = path.strip_prefix(&self.root).unwrap_or(path).display().to_string();
        if shown < devices.len() {
            file = format!("{file} (+{} more devices)", devices.len() - shown);
        }
        let head = |d: &Column| {
            div()
                .w(px(w))
                .flex_none()
                .pl_2()
                .flex()
                .justify_end()
                .child(div().min_w_0().truncate().child(d.short.clone()))
        };
        div()
            .flex()
            .items_center()
            .h(px(30.))
            .flex_none()
            .pl(px(self.text_x.get()))
            .pr(px(COLUMNS_END))
            .border_b_1()
            .border_color(c(LINE))
            .text_xs()
            .text_color(c(MUTED))
            .child(div().flex_1().min_w_0().truncate().child(file))
            .children(devices.iter().take(shown).map(head))
    }

    /// Each step's time on each device, in a column per device.
    fn times_per_device(&self, times: &Times, ranges: &[std::ops::Range<usize>], room: f32) -> Vec<Div> {
        let (shown, w) = columns(room, times.beside.devices.len());
        let (top, height) = (f32::from(self.editor_scroll.offset().y), f32::from(self.editor_area.get().size.height));
        let mut out = Vec::new();
        for (step, r) in ranges.iter().enumerate() {
            let y = PAD_TOP + r.start as f32 * self.line_h() + top;
            if y < -self.line_h() || y > height {
                continue;
            }
            let cells = (0..shown).map(|d| {
                let (text, role) = self.beat(times, step, d).unwrap_or((String::new(), MUTED));
                div().w(px(w)).flex_none().flex().justify_end().text_color(on_editor(role)).child(text)
            });
            out.push(
                div()
                    .absolute()
                    .top(px(y))
                    .right(px(COLUMNS_END))
                    .h(px(self.line_h()))
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .font_family(mono())
                    .text_size(px(11.))
                    .children(cells),
            );
        }
        out
    }

    /// The suggestions under the cursor.
    fn suggestion_list(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        const SHOWN: usize = 8;
        const ITEM: f32 = 24.;
        let (list, at) = self.suggestions.as_ref()?;
        let (cw, area, off) = (self.char_w.get(), self.editor_area.get(), self.editor_scroll.offset());
        let cursor = self.buf.cursor();
        let first = at.saturating_sub(SHOWN - 1);
        let shown = list.items.len().min(SHOWN);
        let height = shown as f32 * ITEM + 10.;
        let below = PAD_TOP + (cursor.line + 1) as f32 * self.line_h() + f32::from(off.y) + 2.;
        // Above the line when there is no room under it.
        let fits = below + height <= f32::from(area.size.height);
        let y = if fits { below } else { (below - self.line_h() - height - 4.).max(0.) };
        let x = self.text_x.get() + list.from as f32 * cw + f32::from(off.x);
        let width = 320_f32.min(f32::from(area.size.width) - 16.).max(160.);
        let x = x.min(f32::from(area.size.width) - width - 8.).max(0.);
        let mut body = div()
            .id("suggestions")
            .occlude()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .p_1()
            .rounded_lg()
            .bg(c(MENU))
            .border_1()
            .border_color(c(LINE))
            .shadow_lg()
            .text_xs();
        for (i, item) in list.items.iter().enumerate().skip(first).take(SHOWN) {
            let active = i == *at;
            body = body.child(
                div()
                    .id(("suggestion", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(ITEM))
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if active { alpha(ACCENT, 0.3) } else { alpha(ACCENT, 0.0) })
                    .hover(|s| s.bg(alpha(ACCENT, 0.18)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono())
                            .text_color(c(TEXT))
                            .child(item.label.clone()),
                    )
                    .child(div().flex_none().text_color(c(MUTED)).child(item.detail.clone()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            s.accept_suggestion(i, cx);
                        }),
                    ),
            );
        }
        Some(deferred(body).with_priority(1))
    }

    /// What can be typed at the cursor (`asked`: Ctrl+Space).
    fn suggest(&mut self, asked: bool) {
        let dir = self.doc.path().parent().unwrap_or(&self.root);
        let flows: Vec<String> = self
            .files
            .iter()
            .filter(|f| *f != self.doc.path())
            .filter_map(|f| f.strip_prefix(dir).ok().map(|p| p.display().to_string()))
            .collect();
        let vars: Vec<String> = self.secrets.keys().cloned().collect();
        let known = Known { screen: self.hierarchy(), flows: &flows, vars: &vars };
        self.suggestions = complete(self.buf.lines(), self.buf.cursor(), known, asked).map(|c| (c, 0));
    }

    /// Put suggestion `i` in, and offer what can follow it.
    pub fn accept_suggestion(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some((list, _)) = self.suggestions.take() else { return };
        let Some(item) = list.items.get(i) else { return };
        self.buf.replace_before_cursor(list.from, &item.insert);
        self.buffer_edited(cx);
        self.cursor_moved();
        self.reveal_cursor();
        if item.insert.ends_with(": ") {
            self.suggest(false);
        }
        cx.notify();
    }

    /// Keys for the open list of suggestions; false when the key is not for it.
    fn suggestion_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some((list, at)) = &mut self.suggestions else { return false };
        let n = list.items.len();
        match key {
            "down" => *at = (*at + 1) % n.max(1),
            "up" => *at = at.checked_sub(1).unwrap_or(n.saturating_sub(1)),
            "enter" | "tab" => {
                let i = *at;
                self.accept_suggestion(i, cx);
            }
            "escape" => self.suggestions = None,
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Where the first character is in the window, and the cursor as (line, column) (self-test).
    pub fn text_origin(&self) -> GPoint<Pixels> {
        self.editor_area.get().origin + self.editor_scroll.offset() + point(px(self.text_x.get()), px(PAD_TOP))
    }

    pub fn cursor(&self) -> (usize, usize) {
        let at = self.buf.cursor();
        (at.line, at.col)
    }

    /// The labels offered now (self-test).
    pub fn offered(&self) -> Vec<String> {
        self.suggestions.iter().flat_map(|(c, _)| c.items.iter().map(|i| i.label.clone())).collect()
    }

    /// Put the cursor on step `i` and bring it into view.
    pub(super) fn go_to_step(&mut self, i: usize, cx: &mut Context<Self>) {
        self.selected_step = Some(i);
        if let Some(r) = self.doc.step_lines().unwrap_or_default().get(i) {
            self.buf.set_cursor(Pos::new(r.start, 0), false);
            self.reveal_cursor();
        }
        cx.notify();
    }

    fn editor_pos(&self, p: GPoint<Pixels>) -> Pos {
        let area = self.editor_area.get();
        let off = self.editor_scroll.offset();
        let y = f32::from(p.y - area.origin.y - off.y) - PAD_TOP;
        let x = f32::from(p.x - area.origin.x - off.x) - self.text_x.get();
        let cw = self.char_w.get().max(1.);
        let line = (y / self.line_h()).floor().max(0.) as usize;
        let col = (x / cw).round().max(0.) as usize;
        Pos::new(line.min(self.buf.line_count().saturating_sub(1)), col)
    }

    /// Keys go to the editor, as after a click in it.
    pub fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_focus.focus(window, cx);
    }

    fn on_editor_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_focus.focus(window, cx);
        self.suggestions = None;
        let p = self.editor_pos(ev.position);
        // ⌘-click (Ctrl-click on Windows and Linux) on a `run:` line opens that sub-flow.
        if ev.modifiers.platform || ev.modifiers.control {
            let line = self.buf.text().lines().nth(p.line).unwrap_or_default().to_string();
            if let Some(file) = orbit_studio::subflow::run_target(&line, self.doc.path()) {
                if file.is_file() {
                    self.open_path(file, cx);
                } else {
                    self.status = format!("{} does not exist: check the path after `run:`", file.display());
                }
                cx.notify();
                return;
            }
        }
        match ev.click_count {
            2 => self.buf.select_word(p),
            n if n >= 3 => self.buf.select_line(p.line),
            _ => self.buf.set_cursor(p, ev.modifiers.shift),
        }
        self.selecting = ev.click_count <= 1;
        self.cursor_moved();
        cx.notify();
    }

    fn on_editor_move(&mut self, ev: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        let p = self.editor_pos(ev.position);
        self.buf.set_cursor(p, true);
        self.reveal_cursor();
        cx.notify();
    }

    /// The step under the cursor becomes the selected step (for Run Step, ↑, ↓, ✕).
    fn cursor_moved(&mut self) {
        let line = self.buf.cursor().line;
        let ranges = self.doc.step_lines().unwrap_or_default();
        self.selected_step = ranges.iter().position(|r| r.contains(&line));
    }

    /// Scroll so that the cursor is in view.
    fn reveal_cursor(&self) {
        let area = self.editor_area.get();
        let (h, w) = (f32::from(area.size.height), f32::from(area.size.width));
        if h <= 0. {
            return;
        }
        let c = self.buf.cursor();
        let off = self.editor_scroll.offset();
        let (mut x, mut y) = (f32::from(off.x), f32::from(off.y));
        let top = PAD_TOP + c.line as f32 * self.line_h();
        if top + y < 0. {
            y = -top;
        } else if top + self.line_h() + y > h {
            y = -(top + self.line_h() - h);
        }
        let cw = self.char_w.get();
        let left = self.text_x.get() + c.col as f32 * cw;
        if left + x < self.text_x.get() {
            x = (self.text_x.get() - left).min(0.);
        } else if left + 2. * cw + x > w {
            x = -(left + 2. * cw - w);
        }
        self.editor_scroll.set_offset(point(px(x), px(y)));
    }

    fn on_editor_key(&mut self, ev: &KeyDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if self.editor_key(&k.key, k.key_char.as_deref(), k.modifiers, cx) {
            cx.stop_propagation();
        }
    }

    /// One key in the editor; false when the key is not the editor's (it goes on up).
    pub fn editor_key(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        m: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        // Steps recorded while the window was hidden are not in the buffer yet: typing must not
        // write the old text over them.
        self.sync_buffer();
        let cmd = m.platform || m.control;
        let (shift, alt) = (m.shift, m.alt);
        let page = ((f32::from(self.editor_area.get().size.height) / self.line_h()) as usize).saturating_sub(2).max(1);
        let mut edited = false;
        if !cmd && !shift && !alt && self.suggestion_key(key, cx) {
            return true;
        }
        if key == "space" && m.control {
            self.suggest(true);
            cx.notify();
            return true;
        }
        let typed = !cmd && (key == "backspace" || key_char.is_some()) && !matches!(key, "enter" | "tab" | "escape");
        let mv = |s: &mut Self, mv: Move| s.buf.move_cursor(mv, shift);
        match key {
            // The window's: ⇧⌘S is not ⌘S.
            _ if cmd && orbit_studio::shortcuts::find(key, shift, alt).is_some() => return false,
            "z" if cmd && shift => edited = self.buf.redo(),
            "z" | "y" if cmd => edited = if key == "y" { self.buf.redo() } else { self.buf.undo() },
            "a" if cmd => self.buf.select_all(),
            "c" if cmd => {
                let text = self.buf.selected_text().unwrap_or_else(|| {
                    format!("{}\n", self.buf.lines().get(self.buf.cursor().line).cloned().unwrap_or_default())
                });
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            "x" if cmd => {
                if let Some(t) = self.buf.cut() {
                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                    edited = true;
                }
            }
            "v" if cmd => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.buf.paste(&t);
                    edited = true;
                }
            }
            "/" if cmd => {
                self.buf.toggle_comment();
                edited = true;
            }
            "d" if cmd && shift => {
                self.buf.duplicate_line();
                edited = true;
            }
            "k" if cmd && shift => {
                self.buf.delete_lines();
                edited = true;
            }
            "up" if alt => {
                self.buf.move_lines(false);
                edited = true;
            }
            "down" if alt => {
                self.buf.move_lines(true);
                edited = true;
            }
            "left" => mv(
                self,
                if cmd {
                    Move::LineStart
                } else if alt {
                    Move::WordLeft
                } else {
                    Move::Left
                },
            ),
            "right" => mv(
                self,
                if cmd {
                    Move::LineEnd
                } else if alt {
                    Move::WordRight
                } else {
                    Move::Right
                },
            ),
            "up" => mv(self, if cmd { Move::DocStart } else { Move::Up }),
            "down" => mv(self, if cmd { Move::DocEnd } else { Move::Down }),
            "home" => mv(self, Move::LineStart),
            "end" => mv(self, Move::LineEnd),
            "pageup" => mv(self, Move::PageUp(page)),
            "pagedown" => mv(self, Move::PageDown(page)),
            "backspace" => {
                if alt {
                    self.buf.delete_word_left();
                } else if cmd && self.buf.selection().is_none() {
                    self.buf.move_cursor(Move::LineStart, true);
                    self.buf.backspace();
                } else {
                    self.buf.backspace();
                }
                edited = true;
            }
            "delete" => {
                self.buf.delete_forward();
                edited = true;
            }
            "enter" => {
                self.buf.newline();
                edited = true;
            }
            "tab" => {
                if shift {
                    self.buf.outdent();
                } else {
                    self.buf.indent();
                }
                edited = true;
            }
            "escape" => {
                let c = self.buf.cursor();
                self.buf.set_cursor(c, false);
            }
            _ if cmd => return false,
            _ => match key_char {
                Some(ch) if !ch.is_empty() && !ch.chars().any(char::is_control) => {
                    self.buf.type_text(ch);
                    edited = true;
                }
                _ => return false,
            },
        }
        if edited {
            self.buffer_edited(cx);
        }
        self.cursor_moved();
        self.reveal_cursor();
        if edited && typed {
            self.suggest(false);
        } else {
            self.suggestions = None;
        }
        cx.notify();
        true
    }

    /// The text changed by typing: update the flow, check it, save it a moment later.
    pub(super) fn buffer_edited(&mut self, cx: &mut Context<Self>) {
        self.doc = orbit_flow::FlowDoc::new(self.buf.text(), self.doc.path().to_path_buf());
        self.check_doc();
        self.dirty = true;
        self.typing = None;
        self.edit_gen += 1;
        let generation = self.edit_gen;
        if self.untitled {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(800)).await;
            let _ = this.update(cx, |s, cx| {
                if s.edit_gen == generation && s.dirty && !s.untitled {
                    s.save(cx);
                }
            });
        })
        .detach();
    }

    /// Problems in the flow (0-based line, message, error?) and one status slot per step.
    pub(super) fn check_doc(&mut self) {
        // An env file is plain text, not a flow: nothing to check.
        if orbit_studio::files::is_env_file(self.doc.path()) {
            self.diagnostics.clear();
            self.step_status.clear();
            self.times.reset(0);
            self.doc_run_on = Default::default();
            return;
        }
        let parsed = orbit_flow::parse_flow(&self.doc.text(), self.doc.path());
        self.diagnostics = parsed
            .diagnostics
            .iter()
            .map(|d| (d.line.saturating_sub(1), d.message.clone(), d.severity == orbit_flow::Severity::Error))
            .collect();
        self.diagnostics.sort_by_key(|d| (!d.2, d.0));
        self.doc_run_on = parsed.flow.and_then(|f| f.run_on).unwrap_or_default();
        for (path, says) in &mut self.side.says {
            if path == self.doc.path() {
                *says = self.doc_run_on.clone();
            }
        }
        let n = self.doc.step_count().unwrap_or(0);
        self.step_status.resize(n, None);
        self.times.resize(n);
    }

    /// The flow text changed outside the editor (recording, step buttons, opening a file).
    pub(super) fn sync_buffer(&mut self) {
        let text = self.doc.text().replace("\r\n", "\n");
        if self.buf.text() != text {
            self.buf.replace_all(&text);
            self.check_doc();
        }
    }
}

/// One YAML line in colour: list marks, `key:`, strings, numbers and comments.
pub(super) fn highlight(line: &str, e: &EditorColors) -> impl IntoElement {
    let mut row = div().flex().min_w_0().overflow_hidden().whitespace_nowrap().text_color(fixed(e.text));
    let indent = line.len() - line.trim_start().len();
    let mut rest = line.trim_start();
    if indent > 0 {
        row = row.child(" ".repeat(indent));
    }
    if rest.starts_with('#') {
        return row.child(div().text_color(fixed(e.comment)).child(rest.to_string()));
    }
    if let Some(r) = rest.strip_prefix("- ") {
        row = row.child(div().text_color(fixed(e.comment)).child("- "));
        rest = r;
    }
    // `key:` at the start (not inside a string).
    if let Some(colon) = rest.find(':')
        && rest[..colon].chars().all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
        && !rest[..colon].is_empty()
    {
        row = row.child(div().text_color(fixed(e.key)).child(rest[..=colon].to_string()));
        rest = &rest[colon + 1..];
    }
    let (value, comment) = match rest.find(" #") {
        Some(i) if !rest[..i].contains('"') => (&rest[..i], Some(&rest[i..])),
        _ => (rest, None),
    };
    let v = value.trim();
    let color = if v.contains("${") {
        e.variable
    } else if v.starts_with('"') || v.starts_with('\'') {
        e.string
    } else if is_number_or_duration(v) || matches!(v, "true" | "false" | "null") {
        e.number
    } else {
        e.string
    };
    if !value.is_empty() {
        row = row.child(
            div()
                .text_color(fixed(if v.starts_with('{') || v.starts_with('[') { e.text } else { color }))
                .child(value.to_string()),
        );
    }
    if let Some(cm) = comment {
        row = row.child(div().text_color(fixed(e.comment)).child(cm.to_string()));
    }
    row
}

/// `3`, `2.5`, `500ms`, `10s`.
fn is_number_or_duration(v: &str) -> bool {
    let n = v.strip_suffix("ms").or_else(|| v.strip_suffix('s')).unwrap_or(v);
    !n.is_empty() && n.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_stops_where_the_step_time_begins() {
        assert_eq!(room_beside_time(700., 72., 60., 0.), 568.);
        assert_eq!(room_beside_time(700., 72., 60., -100.), 668., "scrolled to the right");
        assert_eq!(room_beside_time(100., 72., 60., 0.), 0.);
        assert_eq!(room_beside_time(700., 270., 60., 0.), 370., "three devices");
    }
}
