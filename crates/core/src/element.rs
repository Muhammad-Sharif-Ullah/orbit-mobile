//! The UI element tree, stored flat.
//!
//! A screen is a tree, but almost every operation (find by selector, compare two snapshots, pick
//! the n-th match) walks all of it. A flat `Vec` in document order with parent indices makes those
//! walks cache-friendly and lets elements refer to each other by index without lifetimes.

use std::hash::{DefaultHasher, Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::geometry::{Bounds, Point, Size};
use crate::secrets::{MASK, Secrets};

/// One on-screen element. Field names follow the cross-platform meaning, not Android's.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Element {
    /// Android `resource-id` (`com.app:id/login`), iOS accessibility identifier.
    pub id: String,
    pub text: String,
    /// Android `content-desc`, iOS accessibility label.
    pub desc: String,
    /// Placeholder of an input field: Android `hint` (Flutter and Compose name fields only this
    /// way), iOS `placeholderValue`.
    #[serde(default)]
    pub hint: String,
    /// Widget class (`android.widget.Button`, `XCUIElementTypeButton`).
    pub class: String,
    pub package: String,
    pub bounds: Bounds,
    pub enabled: bool,
    pub checked: bool,
    pub focused: bool,
    pub selected: bool,
    pub clickable: bool,
    pub scrollable: bool,
    pub password: bool,
    /// Index of the parent in [`Hierarchy::nodes`]; `None` for roots.
    pub parent: Option<usize>,
    pub depth: u16,
}

impl Element {
    /// A ring that turns, or the word for it.
    fn is_loading_sign(&self) -> bool {
        let says = |s: &str| {
            let s = s.trim().trim_end_matches(['.', '…']).to_lowercase();
            matches!(s.as_str(), "loading" | "please wait" | "loading, please wait")
        };
        self.class.ends_with("ProgressBar")
            || self.class.ends_with("ActivityIndicator")
            || says(&self.text)
            || says(&self.desc)
    }

    /// The part of `id` after `:id/`, which is what people write in flows.
    pub fn short_id(&self) -> &str {
        self.id.rsplit_once(":id/").map_or(self.id.as_str(), |(_, s)| s)
    }

    /// The class name without its package (`android.widget.Button` → `Button`).
    pub fn short_class(&self) -> &str {
        self.class.rsplit_once('.').map_or(self.class.as_str(), |(_, s)| s)
    }

    /// A one-line description for logs and error messages.
    pub fn describe(&self) -> String {
        let mut parts = vec![self.short_class().to_string()];
        if !self.id.is_empty() {
            parts.push(format!("id={}", self.short_id()));
        }
        if !self.text.is_empty() {
            parts.push(format!("text={:?}", self.text));
        }
        if !self.desc.is_empty() {
            parts.push(format!("desc={:?}", self.desc));
        }
        if !self.hint.is_empty() {
            parts.push(format!("hint={:?}", self.hint));
        }
        parts.push(self.bounds.to_string());
        parts.join(" ")
    }
}

/// A snapshot of the screen.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Hierarchy {
    /// All elements in document (pre-order) order.
    pub nodes: Vec<Element>,
    pub screen: Size,
}

impl Hierarchy {
    /// Hide what the elements say of these secrets, and whatever is in a password field.
    pub fn hide_secrets(&mut self, secrets: &Secrets) {
        for e in &mut self.nodes {
            if e.password && !e.text.is_empty() {
                e.text = MASK.into();
            }
            for text in [&mut e.id, &mut e.text, &mut e.desc, &mut e.hint] {
                *text = secrets.hide(text);
            }
        }
    }

    pub fn new(nodes: Vec<Element>, screen: Size) -> Self {
        Self { nodes, screen }
    }

    /// Whether the element at `idx` is on screen with a non-zero area.
    pub fn is_visible(&self, idx: usize) -> bool {
        let screen = Bounds::new(0, 0, self.screen.width, self.screen.height);
        self.nodes.get(idx).is_some_and(|e| !e.bounds.intersect(&screen).is_empty())
    }

    /// The loading sign that keeps a touch at `at` from reaching the element at `idx`.
    ///
    /// Some phones (iOS with Flutter) list a page while a loading screen is in front of it, and
    /// only the sign on that screen tells so. It is in front when it was drawn later and is at
    /// the touched place, or stands in the middle of the screen over other content. Rows that are
    /// being loaded below a list, and a ring inside a button, are not in front of anything.
    pub fn loading_over(&self, idx: usize, at: Point) -> Option<usize> {
        let middle = Point::new(self.screen.width / 2, self.screen.height / 2);
        let drawn_later = self.nodes.iter().enumerate().skip(idx + 1);
        drawn_later
            .filter(|(i, e)| e.is_loading_sign() && self.is_visible(*i) && !self.is_descendant(*i, idx))
            .find(|(i, e)| {
                let c = e.bounds.center();
                let in_the_middle = (c.x - middle.x).abs() * 20 <= self.screen.width
                    && (c.y - middle.y).abs() * 20 <= self.screen.height;
                let beside = e.parent.is_none_or(|p| self.is_descendant(idx, p));
                e.bounds.contains(at) || (in_the_middle && beside && self.is_over_content(*i))
            })
            .map(|(i, _)| i)
    }

    /// Whether the element at `idx` was drawn over something that a person reads or taps.
    fn is_over_content(&self, idx: usize) -> bool {
        let Some(b) = self.nodes.get(idx).map(|e| e.bounds) else { return false };
        self.nodes.iter().take(idx).enumerate().any(|(i, e)| {
            (e.clickable || !e.text.is_empty() || !e.desc.is_empty() || !e.hint.is_empty())
                && !e.bounds.intersect(&b).is_empty()
                && !self.is_descendant(idx, i)
        })
    }

    /// Whether `idx` is a (strict) descendant of `ancestor`.
    pub fn is_descendant(&self, idx: usize, ancestor: usize) -> bool {
        let mut cur = self.nodes.get(idx).and_then(|e| e.parent);
        while let Some(p) = cur {
            if p == ancestor {
                return true;
            }
            cur = self.nodes.get(p).and_then(|e| e.parent);
        }
        false
    }

    /// The package of the foreground app, taken from the first element that has one.
    pub fn foreground_package(&self) -> Option<&str> {
        self.nodes.iter().map(|e| e.package.as_str()).find(|p| !p.is_empty())
    }

    /// A hash of everything a user could see change, skipping elements `skip` returns true for.
    ///
    /// Two snapshots with the same fingerprint are treated as "the screen did not move", which is
    /// how the runner decides the screen has settled.
    pub fn fingerprint(&self, skip: impl Fn(&Element) -> bool) -> u64 {
        let mut h = DefaultHasher::new();
        for e in self.nodes.iter().filter(|e| !skip(e)) {
            e.id.hash(&mut h);
            e.text.hash(&mut h);
            e.desc.hash(&mut h);
            e.class.hash(&mut h);
            e.bounds.hash(&mut h);
            (e.enabled, e.checked, e.focused, e.selected).hash(&mut h);
        }
        h.finish()
    }

    /// Whether a soft keyboard looks visible and, if so, the area it covers.
    ///
    /// Android does not put the IME in the app's hierarchy; the driver reports it separately.
    /// This helper only covers the iOS-style case where keyboard elements appear in the tree.
    pub fn keyboard_bounds(&self) -> Option<Bounds> {
        self.nodes.iter().find(|e| e.class.ends_with("Keyboard") || e.package.contains("inputmethod")).map(|e| e.bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(id: &str, text: &str, parent: Option<usize>, b: Bounds) -> Element {
        Element {
            id: id.into(),
            text: text.into(),
            class: "android.widget.TextView".into(),
            bounds: b,
            parent,
            enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn short_forms() {
        let e = el("com.app:id/login", "", None, Bounds::default());
        assert_eq!(e.short_id(), "login");
        assert_eq!(e.short_class(), "TextView");
    }

    #[test]
    fn descendants_and_visibility() {
        let h = Hierarchy::new(
            vec![
                el("", "", None, Bounds::new(0, 0, 100, 100)),
                el("", "a", Some(0), Bounds::new(0, 0, 10, 10)),
                el("", "b", Some(1), Bounds::new(0, 200, 10, 210)),
            ],
            Size::new(100, 100),
        );
        assert!(h.is_descendant(2, 0));
        assert!(!h.is_descendant(0, 2));
        assert!(h.is_visible(1));
        assert!(!h.is_visible(2), "below the screen");
    }

    /// A page as a phone lists it: a branch with a field and a button, and then what is drawn last.
    fn page(last: Element) -> Hierarchy {
        let whole = Bounds::new(0, 0, 402, 874);
        Hierarchy::new(
            vec![
                el("", "", None, whole),
                el("", "", Some(0), whole),
                el("user", "Username", Some(1), Bounds::new(16, 361, 386, 436)),
                el("go", "LOGIN", Some(1), Bounds::new(16, 635, 386, 687)),
                last,
            ],
            Size::new(402, 874),
        )
    }

    fn loading_in_front(h: &Hierarchy, of: usize) -> bool {
        h.loading_over(of, h.nodes[of].bounds.center()).is_some()
    }

    #[test]
    fn a_loading_screen_in_the_middle_is_in_front_of_the_whole_page() {
        // The bounds that an iPhone gave for a real app.
        let h = page(el("", "Loading", Some(0), Bounds::new(131, 386, 271, 488)));
        assert!(loading_in_front(&h, 2), "the field under it");
        assert!(loading_in_front(&h, 3), "the button below it: the screen behind it takes no taps");
        let mut ring = el("", "", Some(0), Bounds::new(181, 417, 221, 457));
        ring.class = "android.widget.ProgressBar".into();
        assert!(loading_in_front(&page(ring), 3), "a ring without words");
    }

    #[test]
    fn loading_beside_or_inside_an_element_is_not_in_front_of_it() {
        // More rows are being loaded at the end of a list.
        let footer = el("", "Loading...", Some(1), Bounds::new(0, 800, 402, 860));
        assert!(!loading_in_front(&page(footer), 2));
        // A button that shows a ring in itself.
        let mut inside = el("", "", Some(3), Bounds::new(190, 650, 210, 670));
        inside.class = "XCUIElementTypeActivityIndicator".into();
        assert!(!loading_in_front(&page(inside), 3));
        // Words that only begin that way.
        let door = el("", "Loading dock", Some(0), Bounds::new(131, 386, 271, 488));
        assert!(!loading_in_front(&page(door), 2));
        // A page that is only a ring, with nothing behind it, and the sign itself.
        let h = page(el("", "Loading", Some(0), Bounds::new(131, 386, 271, 488)));
        assert!(!loading_in_front(&h, 4));
        // What is drawn after it is in front of it.
        let mut h = page(el("", "Loading", Some(0), Bounds::new(131, 386, 271, 488)));
        h.nodes.push(el("", "Cancel", Some(0), Bounds::new(150, 500, 250, 540)));
        assert!(!loading_in_front(&h, 5));
    }

    #[test]
    fn fingerprint_ignores_skipped_nodes() {
        let mut a = Hierarchy::new(vec![el("", "10:41", None, Bounds::new(0, 0, 5, 5))], Size::new(9, 9));
        let mut b = a.clone();
        b.nodes[0].text = "10:42".into();
        assert_ne!(a.fingerprint(|_| false), b.fingerprint(|_| false));
        assert_eq!(a.fingerprint(|_| true), b.fingerprint(|_| true));
        a.nodes[0].text = "10:42".into();
        assert_eq!(a.fingerprint(|_| false), b.fingerprint(|_| false));
    }
}
