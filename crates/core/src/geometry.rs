//! Screen geometry: points, sizes, rectangles and resolution-independent points.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A point in device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

/// A screen size in device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

/// An axis-aligned rectangle, edges inclusive on the left/top and exclusive on the right/bottom,
/// which is how Android reports `bounds="[l,t][r,b]"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn is_empty(&self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    pub fn center(&self) -> Point {
        Point::new(self.left + self.width() / 2, self.top + self.height() / 2)
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }

    /// The overlapping part of two rectangles, or an empty rectangle.
    pub fn intersect(&self, other: &Bounds) -> Bounds {
        let b = Bounds::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        if b.right <= b.left || b.bottom <= b.top { Bounds::default() } else { b }
    }

    /// Parse Android's `[l,t][r,b]` form.
    pub fn parse_android(s: &str) -> Option<Bounds> {
        let s = s.trim().strip_prefix('[')?.strip_suffix(']')?;
        let (a, b) = s.split_once("][")?;
        let (l, t) = a.split_once(',')?;
        let (r, bo) = b.split_once(',')?;
        Some(Bounds::new(
            l.trim().parse().ok()?,
            t.trim().parse().ok()?,
            r.trim().parse().ok()?,
            bo.trim().parse().ok()?,
        ))
    }
}

impl fmt::Display for Bounds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{},{}][{},{}]", self.left, self.top, self.right, self.bottom)
    }
}

/// A point as a fraction of the screen, so a flow recorded on one resolution replays on another.
/// Stored as percentages (0–100).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PercentPoint {
    pub x: f64,
    pub y: f64,
}

impl PercentPoint {
    /// Parse `"50%, 82%"` or `"50%,82%"`. Both values must be within 0–100.
    pub fn parse(s: &str) -> Option<PercentPoint> {
        let (a, b) = s.split_once(',')?;
        let x: f64 = a.trim().strip_suffix('%')?.trim().parse().ok()?;
        let y: f64 = b.trim().strip_suffix('%')?.trim().parse().ok()?;
        let ok = |v: f64| v.is_finite() && (0.0..=100.0).contains(&v);
        (ok(x) && ok(y)).then_some(PercentPoint { x, y })
    }

    /// Convert to pixels on a screen of `size`, clamped inside the screen.
    pub fn to_pixels(&self, size: Size) -> Point {
        let px = |pct: f64, len: i32| -> i32 {
            let max = (len - 1).max(0);
            // f64 → i32 `as` saturates, so no overflow is possible here.
            ((pct / 100.0 * f64::from(len)).round() as i32).clamp(0, max)
        };
        Point::new(px(self.x, size.width), px(self.y, size.height))
    }

    /// The inverse of [`Self::to_pixels`], rounded to one decimal place.
    pub fn from_pixels(p: Point, size: Size) -> PercentPoint {
        let pct = |v: i32, len: i32| -> f64 {
            if len <= 0 { 0.0 } else { (f64::from(v) / f64::from(len) * 1000.0).round() / 10.0 }
        };
        PercentPoint { x: pct(p.x, size.width), y: pct(p.y, size.height) }
    }
}

impl fmt::Display for PercentPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%, {}%", self.x, self.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_android_bounds() {
        assert_eq!(Bounds::parse_android("[0,63][1080,210]"), Some(Bounds::new(0, 63, 1080, 210)));
        assert_eq!(Bounds::parse_android("[0,63]"), None);
        assert_eq!(Bounds::parse_android("garbage"), None);
    }

    #[test]
    fn center_and_contains() {
        let b = Bounds::new(10, 10, 30, 50);
        assert_eq!(b.center(), Point::new(20, 30));
        assert!(b.contains(Point::new(10, 10)));
        assert!(!b.contains(Point::new(30, 10)));
    }

    #[test]
    fn intersect_disjoint_is_empty() {
        let a = Bounds::new(0, 0, 10, 10);
        assert!(a.intersect(&Bounds::new(20, 20, 30, 30)).is_empty());
        assert_eq!(a.intersect(&Bounds::new(5, 5, 20, 20)), Bounds::new(5, 5, 10, 10));
    }

    #[test]
    fn percent_points_round_trip_and_clamp() {
        let p = PercentPoint::parse("50%, 82%").unwrap();
        let size = Size::new(1080, 2400);
        assert_eq!(p.to_pixels(size), Point::new(540, 1968));
        assert_eq!(PercentPoint::parse("100%,100%").unwrap().to_pixels(size), Point::new(1079, 2399));
        assert_eq!(PercentPoint::from_pixels(Point::new(540, 1968), size), p);
        assert!(PercentPoint::parse("120%, 5%").is_none());
        assert!(PercentPoint::parse("50, 5%").is_none());
    }
}
