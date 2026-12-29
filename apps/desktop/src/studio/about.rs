//! The About page: a banner, what Orbit is, its author, the license and a closing band. The
//! words and links come from `assets/about.md` (one `##` section each), so they change without
//! touching this file.

use gpui::{AnyElement, ClickEvent, Context, Div, FontWeight, Hsla, Window, div, prelude::*, px, rgb};
use orbit_studio::about::{Block, PictureKind, Site, parse, site};

use super::Studio;
use crate::icons::{Icon, icon};
use crate::theme::{ACCENT, FAINT, LINE, MUTED, TEXT, alpha, c, card};

/// The app's own icon, read once.
static ICON: std::sync::LazyLock<std::sync::Arc<gpui::Image>> = std::sync::LazyLock::new(|| {
    std::sync::Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        include_bytes!("../../assets/orbit-192.png").to_vec(),
    ))
});

// The banner and the footer are dark pictures in every theme, so their colours are fixed.
const PALE: u32 = 0xc7d2fe;
const INDIGO: u32 = 0x6366f1;
const NIGHT: u32 = 0x1e1b4b;
const BANNER_FROM: u32 = 0x0b1430;
const BANNER_TO: u32 = 0x1e1b5a;
const WHITE: u32 = 0xffffff;
const PALEST: u32 = 0xe0e7ff;
const BLUE: u32 = 0x3b82f6;
const CYAN: u32 = 0x06b6d4;
const EMERALD: u32 = 0x10b981;
const GREEN: u32 = 0x22c55e;
const FOOT_FROM: u32 = 0x2e1065;
const FOOT_TO: u32 = 0x1e3a8a;
const PINK: u32 = 0xf472b6;

fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

fn gradient(angle: f32, from: u32, to: u32) -> gpui::Background {
    gpui::linear_gradient(angle, gpui::linear_color_stop(hex(from), 0.), gpui::linear_color_stop(hex(to), 1.))
}

/// The `##` sections of the file: name and blocks; what comes before the first is "".
fn sections(md: &str) -> Vec<(String, Vec<Block>)> {
    let mut out = vec![(String::new(), Vec::new())];
    for b in parse(md, env!("CARGO_PKG_VERSION")) {
        match b {
            Block::Heading(2, t) => out.push((t, Vec::new())),
            b => {
                if let Some((_, blocks)) = out.last_mut() {
                    blocks.push(b);
                }
            }
        }
    }
    out
}

fn texts(blocks: &[Block]) -> Vec<String> {
    blocks.iter().filter_map(|b| if let Block::Text(t) = b { Some(t.clone()) } else { None }).collect()
}

fn links(blocks: &[Block]) -> Vec<(String, String)> {
    blocks
        .iter()
        .filter_map(|b| if let Block::Link { label, url } = b { Some((label.clone(), url.clone())) } else { None })
        .collect()
}

fn site_icon(url: &str) -> Icon {
    match site(url) {
        Site::GitHub => Icon::GitHub,
        Site::LinkedIn => Icon::LinkedIn,
        Site::Web => Icon::Globe,
    }
}

fn heading(glyph: Icon, title: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(icon(glyph, 18.).text_color(c(TEXT)))
        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
}

/// A planet with a ring and a few stars, for the banner.
fn planet() -> Div {
    let star =
        |x: f32, y: f32, s: f32| div().absolute().left(px(x)).top(px(y)).size(px(s)).rounded_full().bg(hex(PALE));
    div()
        .absolute()
        .right(px(24.))
        .top(px(0.))
        .w(px(320.))
        .h_full()
        .child(star(20., 40., 2.))
        .child(star(90., 150., 1.5))
        .child(star(160., 24., 2.5))
        .child(star(280., 170., 2.))
        .child(star(300., 30., 1.5))
        .child(
            div()
                .absolute()
                .left(px(50.))
                .top(px(83.))
                .w(px(250.))
                .h(px(40.))
                .rounded_full()
                .border_1()
                .border_color(gpui::hsla(0.62, 0.9, 0.7, 0.55)),
        )
        .child(
            div()
                .absolute()
                .left(px(120.))
                .top(px(48.))
                .size(px(110.))
                .rounded_full()
                .bg(gradient(160., INDIGO, NIGHT))
                .border_1()
                .border_color(gpui::hsla(0.7, 0.8, 0.75, 0.35)),
        )
}

impl Studio {
    /// Downloads the photo that `about.md` links to, when the page is opened. Without a connection
    /// the page shows an icon, and opening it again tries again.
    pub(super) fn fetch_photo(&mut self, cx: &mut Context<Self>) {
        if self.settings.photo.is_some() || self.settings.photo_asked {
            return;
        }
        let url = parse(include_str!("../../assets/about.md"), "").into_iter().find_map(|b| match b {
            Block::Picture(url) => Some(url),
            _ => None,
        });
        let Some(url) = url else { return };
        self.settings.photo_asked = true;
        let task = self.rt.spawn(async move { orbit_studio::about::fetch_picture(&url).await });
        cx.spawn(async move |this, cx| {
            let got = task.await.ok().flatten();
            let _ = this.update(cx, |s, cx| {
                s.settings.photo_asked = false;
                s.settings.photo = got.map(|(kind, bytes)| {
                    let format = match kind {
                        PictureKind::Png => gpui::ImageFormat::Png,
                        PictureKind::Jpeg => gpui::ImageFormat::Jpeg,
                    };
                    std::sync::Arc::new(gpui::Image::from_bytes(format, bytes))
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn about_page(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let all = sections(include_str!("../../assets/about.md"));
        let find = |name: &str| all.iter().find(|(n, _)| n == name).map(|(_, b)| b.as_slice()).unwrap_or(&[]);
        let wide = self.page_room(window) > 980.;
        let open = |url: String| {
            cx.listener(move |s: &mut Studio, _: &ClickEvent, _, cx| {
                cx.open_url(&url);
                s.status = format!("opened {url} in the browser");
                cx.notify();
            })
        };

        // The banner: dark in either theme, like the night sky it shows.
        let top = find("");
        let title = top.iter().find_map(|b| if let Block::Heading(1, t) = b { Some(t.clone()) } else { None });
        let lines = texts(top);
        let (version, rest) = lines
            .get(1)
            .and_then(|l| l.split_once(" · "))
            .map(|(v, r)| (v.to_string(), r.to_string()))
            .unwrap_or_default();
        let banner = div()
            .relative()
            .overflow_hidden()
            .rounded(px(14.))
            .border_1()
            .border_color(gpui::hsla(0.65, 0.6, 0.6, 0.35))
            .bg(gradient(110., BANNER_FROM, BANNER_TO))
            .h(px(190.))
            .px_8()
            .flex()
            .items_center()
            .gap_6()
            .when(wide, |d| d.child(planet()))
            .child(gpui::img(ICON.clone()).size(px(96.)).flex_none())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(44.))
                            .line_height(px(50.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(WHITE))
                            .child(title.unwrap_or_default()),
                    )
                    .child(div().text_lg().text_color(hex(PALE)).child(lines.first().cloned().unwrap_or_default()))
                    .child(
                        div()
                            .pt_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_3()
                                    .py(px(3.))
                                    .rounded_full()
                                    .bg(gpui::hsla(0.62, 0.7, 0.55, 0.3))
                                    .text_sm()
                                    .text_color(hex(PALEST))
                                    .child(version),
                            )
                            .child(div().text_sm().text_color(hex(PALE)).child(rest)),
                    ),
            );

        // What Orbit is, its strong points and the author's links.
        let about = find("About Orbit");
        let badges = [(Icon::Bolt, BLUE, INDIGO), (Icon::Code, CYAN, BLUE), (Icon::Heart, EMERALD, GREEN)];
        let mut what = card().p_5().flex().flex_col().gap_4().child(heading(Icon::File, "About Orbit".into()));
        for t in texts(about) {
            what = what.child(div().w_full().text_color(c(MUTED)).line_height(px(22.)).child(t));
        }
        let items = about.iter().filter_map(|b| if let Block::Item(t) = b { Some(t.clone()) } else { None });
        for (i, item) in items.enumerate() {
            let (name, says) = item.split_once(": ").map_or((item.as_str(), ""), |(a, b)| (a, b));
            let (glyph, from, to) = badges[i % badges.len()];
            what = what.child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .size(px(40.))
                            .flex_none()
                            .rounded_full()
                            .bg(gradient(135., from, to))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(glyph, 18.).text_color(hex(WHITE))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name.to_string()))
                            .child(div().text_sm().text_color(c(MUTED)).child(says.to_string())),
                    ),
            );
        }
        let author = find("Author");
        let people = links(author);
        let mut row = div().pt_3().border_t_1().border_color(c(LINE)).flex().flex_wrap().gap_6();
        for (n, (label, url)) in people.iter().cloned().enumerate() {
            let shown = url
                .split("://")
                .nth(1)
                .unwrap_or(&url)
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            row = row.child(
                div()
                    .id(("about-row", n))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(icon(site_icon(&url), 18.).text_color(c(ACCENT)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(c(ACCENT))
                                    .child(shown)
                                    .child(icon(Icon::External, 11.).text_color(c(ACCENT))),
                            ),
                    )
                    .on_click(open(url.clone())),
            );
        }
        what = what.child(row);

        // The author.
        let words = texts(author);
        let name = words.first().cloned().unwrap_or_default();
        let mut buttons = div().flex().gap_2().pt_1();
        for (n, (label, url)) in people.into_iter().enumerate() {
            buttons = buttons.child(
                div()
                    .id(("about-icon", n))
                    .size(px(38.))
                    .rounded_lg()
                    .border_1()
                    .border_color(c(LINE))
                    .bg(alpha(TEXT, 0.03))
                    .hover(|s| s.bg(alpha(ACCENT, 0.15)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(site_icon(&url), 18.).text_color(c(TEXT)))
                    .tooltip(crate::theme::tip_text(label.into()))
                    .on_click(open(url)),
            );
        }
        let photo = div()
            .size(px(96.))
            .flex_none()
            .rounded_full()
            .border_2()
            .border_color(gpui::hsla(0.7, 0.8, 0.7, 0.6))
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match &self.settings.photo {
                Some(p) => d.child(gpui::img(p.clone()).size_full().rounded_full()),
                None => d.child(icon(Icon::User, 40.).text_color(c(MUTED))),
            });
        let person = card().p_5().flex().flex_col().gap_4().child(heading(Icon::User, "Author".into())).child(
            div().flex().items_start().gap_5().child(photo).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(div().text_color(c(ACCENT)).child(words.get(1).cloned().unwrap_or_default()))
                    .child(div().pt_1().text_sm().text_color(c(MUTED)).child(words.get(2).cloned().unwrap_or_default()))
                    .child(buttons),
            ),
        );

        // The license.
        let license = find("License");
        let mut law = card().p_5().flex().flex_col().gap_3().child(heading(Icon::Scale, "License".into()));
        for t in texts(license) {
            law = law.child(div().text_color(c(MUTED)).child(t));
        }
        let mut law_links = div().flex().flex_wrap().gap_4();
        for (n, (label, url)) in links(license).into_iter().enumerate() {
            law_links = law_links.child(
                div()
                    .id(("about-law", n))
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(c(ACCENT))
                    .child(label)
                    .child(icon(Icon::External, 12.).text_color(c(ACCENT)))
                    .on_click(open(url)),
            );
        }
        law = law.child(law_links);

        // The closing band.
        let foot = texts(find("Footer"));
        let band = div()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(gradient(100., FOOT_FROM, FOOT_TO))
            .py_5()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(hex(WHITE))
                    .child(icon(Icon::Heart, 14.).text_color(hex(PINK)))
                    .child(foot.first().cloned().unwrap_or_default()),
            )
            .child(div().text_sm().text_color(hex(PALE)).child(foot.get(1).cloned().unwrap_or_default()));

        let side = div().flex().flex_col().gap_4().child(person).child(law);
        let middle = if wide {
            // Fixed shares of the width, so wrapped text never makes the columns trade room.
            div()
                .w_full()
                .flex()
                .items_start()
                .child(what.w(gpui::relative(0.56)))
                .child(div().w(gpui::relative(0.44)).pl_4().child(side))
        } else {
            div().flex().flex_col().gap_4().child(what).child(side)
        };
        let notice = include_str!("../../../../NOTICE");
        vec![
            banner.into_any_element(),
            middle.into_any_element(),
            band.into_any_element(),
            card()
                .p_4()
                .child(div().font_weight(FontWeight::SEMIBOLD).pb_2().child("Third-party notices"))
                .child(div().text_xs().text_color(c(FAINT)).child(notice))
                .into_any_element(),
        ]
    }
}
