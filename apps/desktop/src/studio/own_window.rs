//! The device in a window of its own, like the simulator's: next to the main window, on another
//! display, or kept on top of other apps.

use std::time::Duration;

use gpui::{
    AnyWindowHandle, Bounds, ClickEvent, Context, Entity, Pixels, Subscription, Window, WindowBounds, WindowKind,
    WindowOptions, div, prelude::*, px, size,
};

use super::{Studio, layout};
use crate::icons::Icon;
use crate::theme::{ACCENT, CARD, LINE, TEXT, WINDOW, c, icon_button};
use crate::window;

/// What the window shows: the main window's device view. All state stays in [`Studio`].
struct DeviceWindow {
    studio: Entity<Studio>,
    _redraw: Subscription,
}

impl Render for DeviceWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let view = self.studio.update(cx, |s, cx| s.device_view(width, window, cx).size_full().into_any_element());
        let bare = window::is_bare(window);
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(WINDOW))
            .text_color(c(TEXT))
            .text_sm()
            .on_key_down(cx.listener(|w, ev: &gpui::KeyDownEvent, window, cx| {
                w.studio.update(cx, |s, cx| s.on_window_key(ev, window, cx));
            }))
            .when(bare, |d| d.child(self.bar(cx)))
            .child(div().flex_1().min_h_0().child(view))
            .children(window::edges(window))
    }
}

impl DeviceWindow {
    /// A title bar, where the desktop gives none.
    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.studio.read(cx).device().map_or_else(|| "Device".to_string(), |d| d.info.name.clone());
        let bar = div().flex().flex_none().items_center().h(px(34.)).pl_3().pr_1();
        window::movable(bar).child(div().flex_1().min_w_0().truncate().child(name)).child(div().occlude().child(
            icon_button(
                "device-close",
                "Bring the device back to the main window",
                Icon::Close,
                true,
                cx.listener(|w, _: &ClickEvent, _, cx| w.studio.update(cx, |s, cx| s.close_own_window(cx))),
            ),
        ))
    }
}

impl Studio {
    pub fn has_own_window(&self) -> bool {
        self.own_window.is_some()
    }

    /// Move the device out of the main window.
    pub fn open_own_window(&mut self, cx: &mut Context<Self>) {
        let (w, h) = self.screen_size().unwrap_or((9., 19.5));
        let height = 820_f32;
        let width = ((height - 62.) * w / h + layout::TOOLS_W + 24.).max(340.);
        self.open_own_at(Bounds::centered(None, size(px(width), px(height)), cx), cx);
    }

    fn open_own_at(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.own_window.is_some() || self.own_opening {
            return;
        }
        self.own_opening = true;
        let title = self.device().map_or_else(|| "Device".to_string(), |d| d.info.name.clone());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: if self.pinned { WindowKind::Floating } else { WindowKind::Normal },
            app_id: Some(crate::window::APP_ID.into()),
            icon: crate::window::app_icon(),
            ..Default::default()
        };
        let studio = cx.entity();
        cx.spawn(async move |this, cx| {
            let opened = cx.update(|cx| {
                cx.open_window(options, move |window, cx| {
                    window.set_window_title(&title);
                    let closing = studio.downgrade();
                    window.on_window_should_close(cx, move |_, cx| {
                        let _ = closing.update(cx, |s, cx| {
                            s.own_window = None;
                            cx.notify();
                        });
                        true
                    });
                    cx.new(|cx| DeviceWindow { _redraw: cx.observe(&studio, |_, _, cx| cx.notify()), studio })
                })
            });
            let handle = opened.await;
            let _ = this.update(cx, |s, cx| {
                s.own_opening = false;
                match handle {
                    Ok(h) => {
                        s.own_window = Some(h.into());
                        s.show_look(cx);
                    }
                    Err(e) => s.status = format!("could not open a window for the device: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Bring the device back into the main window.
    pub fn close_own_window(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = self.own_window.take() {
            close(h, cx);
        }
        cx.notify();
    }

    /// Keep the window above other apps, or not. The kind of a window is fixed when it opens,
    /// so it opens again in the same place.
    pub fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.own_window.take() else { return };
        self.pinned = !self.pinned;
        cx.spawn(async move |this, cx| {
            // After the click that came from this window is done.
            cx.background_executor().timer(Duration::from_millis(1)).await;
            let bounds = handle.update(cx, |_, window, _| {
                let b = window.bounds();
                window.remove_window();
                b
            });
            if let Ok(bounds) = bounds {
                let _ = this.update(cx, |s, cx| s.open_own_at(bounds, cx));
            }
        })
        .detach();
    }

    /// Says in the main window where the device went.
    pub(super) fn own_window_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.device().map_or_else(|| "The device".to_string(), |d| d.info.name.clone());
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(36.))
            .px_3()
            .flex_none()
            .bg(c(CARD))
            .border_b_1()
            .border_color(c(LINE))
            .child(div().min_w_0().truncate().child(format!("{name} is in its own window.")))
            .child(
                div()
                    .id("bring-back")
                    .flex_none()
                    .cursor_pointer()
                    .text_color(c(ACCENT))
                    .child("Bring it back")
                    .on_click(cx.listener(|s, _: &ClickEvent, _, cx| s.close_own_window(cx))),
            )
    }
}

fn close(handle: AnyWindowHandle, cx: &mut Context<Studio>) {
    cx.spawn(async move |_, cx| {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    })
    .detach();
}
