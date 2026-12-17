//! The UI element tree, stored flat.
//!
//! A screen is a tree, but almost every operation (find by selector, compare two snapshots, pick
//! the n-th match) walks all of it. A flat `Vec` in document order with parent indices makes those
//! walks cache-friendly and lets elements refer to each other by index without lifetimes.

use std::hash::{DefaultHasher, Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::geometry::{Bounds, Size};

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
    pub fn new(nodes: Vec<Element>, screen: Size) -> Self {
        Self { nodes, screen }
    }

    /// Whether the element at `idx` is on screen with a non-zero area.
    pub fn is_visible(&self, idx: usize) -> bool {
        let screen = Bounds::new(0, 0, self.screen.width, self.screen.height);
        self.nodes.get(idx).is_some_and(|e| !e.bounds.intersect(&screen).is_empty())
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
