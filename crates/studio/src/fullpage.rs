//! One long picture of a page that scrolls: each new picture is matched to the one before, and
//! only what scrolled into view is added.

use image::{RgbaImage, imageops};

/// The screen is compared in this many columns.
const COLS: usize = 64;
/// Parts of the screen's height: bars that stay in place are above and below these.
const TOP: f32 = 0.2;
const CUT: f32 = 0.8;
/// Mean differences in brightness (0 to 255): below the first nothing moved, above the second
/// two pictures do not belong together.
const SAME: f32 = 0.4;
const DIFFERENT: f32 = 6.;
/// Longer than this is hard to open anywhere.
const MAX_HEIGHT: usize = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// This many new rows.
    Rows(usize),
    /// Nothing moved: the end of the page.
    End,
    /// The picture does not continue the last one (the page changed), or the result is as long
    /// as it may get.
    Stop,
}

/// Brightness of each row, in [`COLS`] columns.
type Rows = Vec<[f32; COLS]>;

pub struct Stitch {
    out: RgbaImage,
    last: RgbaImage,
    rows: Rows,
    /// The part that scrolls, in columns: the whole width, or one side of a split screen.
    part: Option<(usize, usize)>,
}

impl Stitch {
    pub fn new(first: RgbaImage) -> Self {
        let cut = part_of(first.height() as usize, CUT);
        let out = imageops::crop_imm(&first, 0, 0, first.width(), cut as u32).to_image();
        Self { out, rows: rows(&first), last: first, part: None }
    }

    /// Add the next picture, taken after scrolling down a little.
    pub fn add(&mut self, next: RgbaImage) -> Added {
        if next.dimensions() != self.last.dimensions() {
            return Added::Stop;
        }
        let now = rows(&next);
        let moved = moved_columns(&self.rows, &now);
        let Some(found) = moved else { return Added::End };
        let part = *self.part.get_or_insert(found);
        let Some(shift) = shift(&self.rows, &now, part) else { return Added::Stop };
        if self.out.height() as usize + shift > MAX_HEIGHT {
            return Added::Stop;
        }
        let cut = part_of(now.len(), CUT);
        self.append(&next, cut - shift, cut);
        self.last = next;
        self.rows = now;
        Added::Rows(shift)
    }

    /// The whole picture, with the bottom of the last screen.
    pub fn finish(mut self) -> RgbaImage {
        let last = std::mem::take(&mut self.last);
        self.append(&last, part_of(self.rows.len(), CUT), self.rows.len());
        match self.part {
            Some((l, r)) if (l, r) != (0, COLS) => {
                let w = self.out.width() as usize;
                let (x0, x1) = (l * w / COLS, r * w / COLS);
                imageops::crop_imm(&self.out, x0 as u32, 0, (x1 - x0) as u32, self.out.height()).to_image()
            }
            _ => self.out,
        }
    }

    fn append(&mut self, from: &RgbaImage, y0: usize, y1: usize) {
        let stride = from.width() as usize * 4;
        let (w, h) = self.out.dimensions();
        let mut raw = std::mem::take(&mut self.out).into_raw();
        raw.extend_from_slice(from.as_raw().get(y0 * stride..y1 * stride).unwrap_or_default());
        self.out = RgbaImage::from_raw(w, h + (y1 - y0) as u32, raw).unwrap_or_default();
    }
}

fn part_of(height: usize, part: f32) -> usize {
    (height as f32 * part) as usize
}

fn rows(img: &RgbaImage) -> Rows {
    let w = img.width() as usize;
    img.as_raw()
        .chunks_exact((w * 4).max(1))
        .map(|row| {
            let mut sums = [0f32; COLS];
            let mut counts = [0f32; COLS];
            for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
                let col = x * COLS / w;
                sums[col] += 0.3 * f32::from(p[0]) + 0.6 * f32::from(p[1]) + 0.1 * f32::from(p[2]);
                counts[col] += 1.;
            }
            for (s, n) in sums.iter_mut().zip(counts) {
                *s /= n.max(1.);
            }
            sums
        })
        .collect()
}

/// The columns that differ between two pictures of the same screen, widened over empty space
/// beside them. None when nothing moved.
fn moved_columns(a: &Rows, b: &Rows) -> Option<(usize, usize)> {
    let (top, cut) = (part_of(a.len(), TOP), part_of(a.len(), CUT));
    let (a, b) = (a.get(top..cut)?, b.get(top..cut)?);
    let n = a.len().max(1) as f32;
    let diff = |col: usize| a.iter().zip(b).map(|(x, y)| (x[col] - y[col]).abs()).sum::<f32>() / n;
    let moved: Vec<bool> = (0..COLS).map(|col| diff(col) > SAME).collect();
    let mut l = moved.iter().position(|m| *m)?;
    let mut r = moved.iter().rposition(|m| *m)? + 1;
    // Nothing is in these columns, in either picture: margins of the part that scrolls.
    let empty = |col: usize| {
        let first = a.first().map_or(0., |row| row[col]);
        a.iter().chain(b).all(|row| (row[col] - first).abs() < 2.)
    };
    while l > 0 && empty(l - 1) {
        l -= 1;
    }
    while r < COLS && empty(r) {
        r += 1;
    }
    // A narrow rest is a scroll bar or the edge of a card, not another part of the screen.
    if l <= COLS / 10 {
        l = 0;
    }
    if r >= COLS - COLS / 10 {
        r = COLS;
    }
    Some((l, r))
}

/// How many rows the content moved up from `a` to `b`.
fn shift(a: &Rows, b: &Rows, (l, r): (usize, usize)) -> Option<usize> {
    let (top, cut) = (part_of(a.len(), TOP), part_of(a.len(), CUT));
    let least = part_of(a.len(), 0.1).max(1);
    let mean = |s: usize, step: usize| {
        let (mut sum, mut n) = (0f32, 0f32);
        for y in (top + s..cut).step_by(step) {
            let (x, z) = (&a[y][l..r], &b[y - s][l..r]);
            sum += x.iter().zip(z).map(|(p, q)| (p - q).abs()).sum::<f32>();
            n += (r - l) as f32;
        }
        sum / n.max(1.)
    };
    (1..=cut.checked_sub(top + least)?)
        .map(|s| (s, mean(s, 3)))
        .min_by(|x, y| x.1.total_cmp(&y.1))
        .filter(|(_, d)| *d < DIFFERENT)
        .map(|(s, _)| s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const W: u32 = 320;
    const H: u32 = 500;

    /// A colour that depends on the place in the page, in blocks like text and cards.
    fn page(x: u32, y: u32) -> Rgba<u8> {
        let v = (((x / 20 + 1) * (y / 7 + 3)).wrapping_mul(2_654_435) >> 9) as u8;
        if x % 20 < 4 { Rgba([250, 250, 250, 255]) } else { Rgba([v, v, v, 255]) }
    }

    /// The screen with the page scrolled to `at`, under a title bar and over a tab bar.
    fn screen(at: u32) -> RgbaImage {
        RgbaImage::from_fn(W, H, |x, y| match y {
            0..50 => Rgba([10, 20, (x % 200) as u8, 255]),
            460.. => Rgba([200, 10, (x % 200) as u8, 255]),
            _ => page(x, y - 50 + at),
        })
    }

    #[test]
    fn scrolled_pictures_become_one_page() {
        let mut s = Stitch::new(screen(0));
        assert_eq!(s.add(screen(120)), Added::Rows(120));
        assert_eq!(s.add(screen(263)), Added::Rows(143));
        // The last scroll is short: the page ends.
        assert_eq!(s.add(screen(270)), Added::Rows(7));
        assert_eq!(s.add(screen(270)), Added::End);
        let out = s.finish();
        assert_eq!(out.dimensions(), (W, H + 270));
        // One title bar, the whole page, one tab bar.
        for (x, y) in [(5, 50), (111, 399), (200, 430), (319, 600), (77, 729)] {
            assert_eq!(*out.get_pixel(x, y), page(x, y - 50), "at {x},{y}");
        }
        assert_eq!(*out.get_pixel(9, 0), Rgba([10, 20, 9, 255]));
        assert_eq!(*out.get_pixel(9, 769), Rgba([200, 10, 9, 255]));
    }

    #[test]
    fn only_the_side_that_scrolls_is_kept_of_a_split_screen() {
        let split = |at: u32| {
            let mut img = screen(at);
            for (x, y, p) in img.enumerate_pixels_mut() {
                if x < 100 {
                    *p = page(x + 900, y);
                }
            }
            img
        };
        let mut s = Stitch::new(split(0));
        assert_eq!(s.add(split(100)), Added::Rows(100));
        let out = s.finish();
        assert_eq!(out.height(), H + 100);
        assert!((215..=225).contains(&out.width()), "{}", out.width());
    }

    #[test]
    fn a_page_that_changed_is_not_joined() {
        let mut s = Stitch::new(screen(0));
        assert_eq!(s.add(screen(9_000)), Added::Stop);
        assert_eq!(s.add(RgbaImage::new(H, W)), Added::Stop);
        assert_eq!(s.finish(), screen(0));
    }
}
