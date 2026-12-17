//! Selectors: how a flow names an element, and how one is found in a [`Hierarchy`].
//!
//! Matching rules (documented in `docs/SELECTORS.md`):
//! - Every field set on a selector must match (logical AND).
//! - Only visible elements match (on screen, non-zero area).
//! - Without a relation, matches are ordered top-to-bottom then left-to-right; with a relation
//!   they are ordered by distance from the anchor, so `index: 0` is the nearest.
//! - `index` picks the n-th match (0-based) from that order.

use std::fmt;

use crate::element::{Element, Hierarchy};
use crate::geometry::PercentPoint;

/// How a string field is compared.
#[derive(Clone)]
pub enum TextMatch {
    Exact(String),
    Contains(String),
    Regex { source: String, re: regex_lite::Regex },
}

impl TextMatch {
    /// Build a regex matcher, reporting a readable error for a bad pattern.
    pub fn regex(source: &str) -> Result<TextMatch, String> {
        regex_lite::Regex::new(source)
            .map(|re| TextMatch::Regex { source: source.to_string(), re })
            .map_err(|e| e.to_string())
    }

    pub fn is_match(&self, value: &str) -> bool {
        match self {
            TextMatch::Exact(s) => value == s,
            TextMatch::Contains(s) => value.contains(s.as_str()),
            TextMatch::Regex { re, .. } => re.is_match(value),
        }
    }

    /// The bare-string rule: an exact match also accepts one whole line of a multi-line value.
    /// Flutter merges a field's name with its helper or error text (`"Password\nRequired"`)
    /// and a card's lines into one label; the name stays stable while the rest changes.
    pub fn is_label_match(&self, value: &str) -> bool {
        match self {
            TextMatch::Exact(s) if value.contains('\n') => value == s || value.lines().any(|l| l.trim() == s),
            other => other.is_match(value),
        }
    }

    /// The string the user wrote, for messages.
    pub fn needle(&self) -> &str {
        match self {
            TextMatch::Exact(s) | TextMatch::Contains(s) => s,
            TextMatch::Regex { source, .. } => source,
        }
    }
}

impl PartialEq for TextMatch {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (TextMatch::Exact(a), TextMatch::Exact(b)) | (TextMatch::Contains(a), TextMatch::Contains(b)) => a == b,
            (TextMatch::Regex { source: a, .. }, TextMatch::Regex { source: b, .. }) => a == b,
            _ => false,
        }
    }
}

impl fmt::Debug for TextMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for TextMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextMatch::Exact(s) => write!(f, "{}", crate::quote(s)),
            TextMatch::Contains(s) => write!(f, "{{ contains: {} }}", crate::quote(s)),
            TextMatch::Regex { source, .. } => write!(f, "{{ regex: {} }}", crate::quote(source)),
        }
    }
}

/// A spatial or structural relation to another element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Below,
    Above,
    LeftOf,
    RightOf,
    /// The element is a descendant of the anchor.
    Inside,
    /// The element has a descendant matching the anchor.
    Contains,
}

impl Relation {
    pub const ALL: [(&'static str, Relation); 6] = [
        ("below", Relation::Below),
        ("above", Relation::Above),
        ("left_of", Relation::LeftOf),
        ("right_of", Relation::RightOf),
        ("inside", Relation::Inside),
        ("contains", Relation::Contains),
    ];

    pub fn key(&self) -> &'static str {
        Relation::ALL.iter().find(|(_, r)| r == self).map_or("?", |(k, _)| k)
    }
}

/// A description of one element on screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Selector {
    pub id: Option<TextMatch>,
    pub text: Option<TextMatch>,
    pub desc: Option<TextMatch>,
    pub class: Option<TextMatch>,
    /// The string shorthand (`tap: "Sign in"`): matches `text`, `desc` or an input's `hint`.
    pub label: Option<TextMatch>,
    pub index: Option<usize>,
    pub enabled: Option<bool>,
    pub checked: Option<bool>,
    pub focused: Option<bool>,
    pub selected: Option<bool>,
    pub clickable: Option<bool>,
    pub relations: Vec<(Relation, Selector)>,
    /// Last resort: a screen position. When set, all other fields are ignored.
    pub point: Option<PercentPoint>,
}

impl Selector {
    /// The string shorthand: exact text or content description.
    pub fn label(s: impl Into<String>) -> Self {
        Self { label: Some(TextMatch::Exact(s.into())), ..Default::default() }
    }

    pub fn id(s: impl Into<String>) -> Self {
        Self { id: Some(TextMatch::Exact(s.into())), ..Default::default() }
    }

    pub fn text(s: impl Into<String>) -> Self {
        Self { text: Some(TextMatch::Exact(s.into())), ..Default::default() }
    }

    /// Whether nothing would constrain a match (an empty `{}` selector).
    pub fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.text.is_none()
            && self.desc.is_none()
            && self.class.is_none()
            && self.label.is_none()
            && self.enabled.is_none()
            && self.checked.is_none()
            && self.focused.is_none()
            && self.selected.is_none()
            && self.clickable.is_none()
            && self.relations.is_empty()
            && self.point.is_none()
    }

    /// Whether one element satisfies the selector's own fields (relations excluded).
    pub fn matches_element(&self, e: &Element) -> bool {
        let opt = |m: &Option<TextMatch>, v: &str| m.as_ref().is_none_or(|m| m.is_match(v));
        let flag = |want: Option<bool>, have: bool| want.is_none_or(|w| w == have);
        let id_ok = self.id.as_ref().is_none_or(|m| match m {
            TextMatch::Exact(s) => e.id == *s || e.short_id() == s,
            other => other.is_match(&e.id),
        });
        let class_ok = self.class.as_ref().is_none_or(|m| match m {
            TextMatch::Exact(s) => e.class == *s || e.short_class() == s,
            other => other.is_match(&e.class),
        });
        let label_ok = self
            .label
            .as_ref()
            .is_none_or(|m| m.is_label_match(&e.text) || m.is_label_match(&e.desc) || m.is_label_match(&e.hint));
        id_ok
            && class_ok
            && label_ok
            && opt(&self.text, &e.text)
            && opt(&self.desc, &e.desc)
            && flag(self.enabled, e.enabled)
            && flag(self.checked, e.checked)
            && flag(self.focused, e.focused)
            && flag(self.selected, e.selected)
            && flag(self.clickable, e.clickable)
    }

    /// All matching element indices, in the documented order, before `index` is applied.
    pub fn find_all(&self, h: &Hierarchy) -> Vec<usize> {
        let mut found: Vec<usize> = (0..h.nodes.len())
            .filter(|&i| h.is_visible(i) && h.nodes.get(i).is_some_and(|e| self.matches_element(e)))
            .collect();

        let mut anchor_center = None;
        for (rel, anchor_sel) in &self.relations {
            let anchors = anchor_sel.find_all(h);
            let Some(&first) = anchors.first() else {
                return Vec::new();
            };
            if anchor_center.is_none() {
                anchor_center = h.nodes.get(first).map(|e| e.bounds.center());
            }
            found.retain(|&i| anchors.iter().any(|&a| relates(h, i, *rel, a)));
        }

        match anchor_center {
            Some(c) => found.sort_by_key(|&i| {
                h.nodes.get(i).map_or(i64::MAX, |e| {
                    let p = e.bounds.center();
                    let (dx, dy) = (i64::from(p.x - c.x), i64::from(p.y - c.y));
                    dx * dx + dy * dy
                })
            }),
            None => found.sort_by_key(|&i| h.nodes.get(i).map(|e| (e.bounds.top, e.bounds.left))),
        }
        found
    }

    /// The element this selector picks, after `index` is applied.
    pub fn find(&self, h: &Hierarchy) -> Option<usize> {
        self.find_all(h).get(self.index.unwrap_or(0)).copied()
    }

    /// Elements that look like what the user meant, for "not found" messages.
    ///
    /// Considers text, desc and id; case-insensitive containment or a small edit distance.
    pub fn near_misses<'h>(&self, h: &'h Hierarchy, limit: usize) -> Vec<&'h Element> {
        let needles: Vec<String> = [&self.label, &self.text, &self.desc, &self.id]
            .into_iter()
            .flatten()
            .map(|m| m.needle().to_lowercase())
            .filter(|n| !n.is_empty())
            .collect();
        if needles.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, &Element)> = h
            .nodes
            .iter()
            .filter_map(|e| {
                let hay =
                    [e.text.to_lowercase(), e.desc.to_lowercase(), e.hint.to_lowercase(), e.short_id().to_lowercase()];
                needles
                    .iter()
                    .flat_map(|n| hay.iter().filter(|v| !v.is_empty()).map(move |v| similarity(n, v)))
                    .min()
                    .filter(|&s| s <= 2)
                    .map(|s| (s, e))
            })
            .collect();
        scored.sort_by_key(|(s, _)| *s);
        scored.into_iter().take(limit).map(|(_, e)| e).collect()
    }
}

/// 0 when one contains the other, otherwise the edit distance (capped at 3).
fn similarity(needle: &str, value: &str) -> usize {
    if value.contains(needle) || needle.contains(value) {
        return 0;
    }
    edit_distance(needle, value).min(3)
}

fn relates(h: &Hierarchy, i: usize, rel: Relation, anchor: usize) -> bool {
    if i == anchor {
        return false;
    }
    let (Some(e), Some(a)) = (h.nodes.get(i), h.nodes.get(anchor)) else {
        return false;
    };
    let (eb, ab) = (e.bounds, a.bounds);
    let ec = eb.center();
    match rel {
        Relation::Below => eb.top >= ab.bottom || ec.y > ab.bottom,
        Relation::Above => eb.bottom <= ab.top || ec.y < ab.top,
        Relation::RightOf => eb.left >= ab.right || ec.x > ab.right,
        Relation::LeftOf => eb.right <= ab.left || ec.x < ab.left,
        Relation::Inside => h.is_descendant(i, anchor),
        Relation::Contains => h.is_descendant(anchor, i),
    }
}

/// Levenshtein distance on chars. Used for "did you mean" hints.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            let best = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
            cur[j + 1] = best;
        }
        prev = cur;
    }
    prev.last().copied().unwrap_or(0)
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(p) = &self.point {
            return write!(f, "{{ point: \"{p}\" }}");
        }
        if let Some(l) = &self.label
            && self.id.is_none()
            && self.text.is_none()
            && self.desc.is_none()
            && self.class.is_none()
            && self.relations.is_empty()
            && self.index.is_none()
        {
            return write!(f, "{l}");
        }
        let mut parts = Vec::new();
        for (k, v) in [
            ("label", &self.label),
            ("id", &self.id),
            ("text", &self.text),
            ("desc", &self.desc),
            ("class", &self.class),
        ] {
            if let Some(v) = v {
                parts.push(format!("{k}: {v}"));
            }
        }
        for (k, v) in [
            ("enabled", self.enabled),
            ("checked", self.checked),
            ("focused", self.focused),
            ("selected", self.selected),
            ("clickable", self.clickable),
        ] {
            if let Some(v) = v {
                parts.push(format!("{k}: {v}"));
            }
        }
        for (rel, s) in &self.relations {
            parts.push(format!("{}: {s}", rel.key()));
        }
        if let Some(i) = self.index {
            parts.push(format!("index: {i}"));
        }
        write!(f, "{{ {} }}", parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Bounds, Size};

    fn node(id: &str, text: &str, desc: &str, class: &str, b: Bounds, parent: Option<usize>) -> Element {
        Element {
            id: id.into(),
            text: text.into(),
            desc: desc.into(),
            class: class.into(),
            bounds: b,
            parent,
            enabled: true,
            ..Default::default()
        }
    }

    /// A login form: Email label, its field, Password label, its field, a button, and a
    /// "Sign in" title at the top; plus one off-screen element.
    fn form() -> Hierarchy {
        Hierarchy::new(
            vec![
                node("", "", "", "android.widget.FrameLayout", Bounds::new(0, 0, 1000, 2000), None),
                node("app:id/title", "Sign in", "", "android.widget.TextView", Bounds::new(0, 50, 1000, 150), Some(0)),
                node("", "Email", "", "android.widget.TextView", Bounds::new(0, 300, 1000, 350), Some(0)),
                node("app:id/email", "", "", "android.widget.EditText", Bounds::new(0, 360, 1000, 460), Some(0)),
                node("", "Password", "", "android.widget.TextView", Bounds::new(0, 500, 1000, 550), Some(0)),
                node("app:id/password", "", "", "android.widget.EditText", Bounds::new(0, 560, 1000, 660), Some(0)),
                node(
                    "app:id/login",
                    "Sign in",
                    "Log in button",
                    "android.widget.Button",
                    Bounds::new(0, 800, 1000, 900),
                    Some(0),
                ),
                node(
                    "app:id/hidden",
                    "Sign in",
                    "",
                    "android.widget.Button",
                    Bounds::new(0, 2100, 1000, 2200),
                    Some(0),
                ),
            ],
            Size::new(1000, 2000),
        )
    }

    #[test]
    fn id_matches_full_and_short() {
        let h = form();
        assert_eq!(Selector::id("login").find(&h), Some(6));
        assert_eq!(Selector::id("app:id/login").find(&h), Some(6));
        assert_eq!(Selector::id("nope").find(&h), None);
    }

    #[test]
    fn label_matches_text_or_desc_and_orders_top_down() {
        let h = form();
        assert_eq!(Selector::label("Sign in").find_all(&h), vec![1, 6], "off-screen one excluded");
        assert_eq!(Selector::label("Log in button").find(&h), Some(6));
        let second = Selector { index: Some(1), ..Selector::label("Sign in") };
        assert_eq!(second.find(&h), Some(6));
    }

    #[test]
    fn class_short_and_combined_fields() {
        let h = form();
        let s = Selector {
            class: Some(TextMatch::Exact("Button".into())),
            text: Some(TextMatch::Exact("Sign in".into())),
            ..Default::default()
        };
        assert_eq!(s.find(&h), Some(6));
    }

    #[test]
    fn regex_and_contains() {
        let h = form();
        let s = Selector { text: Some(TextMatch::regex("^Pass").unwrap()), ..Default::default() };
        assert_eq!(s.find(&h), Some(4));
        let s = Selector { text: Some(TextMatch::Contains("mai".into())), ..Default::default() };
        assert_eq!(s.find(&h), Some(2));
        assert!(TextMatch::regex("(").is_err());
    }

    #[test]
    fn relative_below_picks_nearest() {
        let h = form();
        let field_below_email = Selector {
            class: Some(TextMatch::Exact("EditText".into())),
            relations: vec![(Relation::Below, Selector::text("Email"))],
            ..Default::default()
        };
        assert_eq!(field_below_email.find(&h), Some(3));
        let field_below_password = Selector {
            class: Some(TextMatch::Exact("EditText".into())),
            relations: vec![(Relation::Below, Selector::text("Password"))],
            ..Default::default()
        };
        assert_eq!(field_below_password.find(&h), Some(5));
    }

    #[test]
    fn missing_anchor_matches_nothing() {
        let h = form();
        let s = Selector { relations: vec![(Relation::Below, Selector::text("Nope"))], ..Selector::id("email") };
        assert_eq!(s.find(&h), None);
    }

    #[test]
    fn inside_and_contains() {
        let h = form();
        let inside = Selector {
            relations: vec![(
                Relation::Inside,
                Selector { class: Some(TextMatch::Exact("FrameLayout".into())), ..Default::default() },
            )],
            ..Selector::id("login")
        };
        assert_eq!(inside.find(&h), Some(6));
        let container = Selector { relations: vec![(Relation::Contains, Selector::id("login"))], ..Default::default() };
        assert_eq!(container.find(&h), Some(0));
    }

    #[test]
    fn state_filters() {
        let mut h = form();
        h.nodes[6].enabled = false;
        let s = Selector { enabled: Some(true), ..Selector::id("login") };
        assert_eq!(s.find(&h), None);
    }

    #[test]
    fn near_misses_suggest_typos() {
        let h = form();
        let misses = Selector::label("Sing in").near_misses(&h, 3);
        assert!(misses.iter().any(|e| e.text == "Sign in"));
        assert!(Selector::label("zzzzzzzz").near_misses(&h, 3).is_empty());
    }

    #[test]
    fn edit_distance_basics() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("tap", "tap"), 0);
    }

    #[test]
    fn display_is_flow_syntax() {
        assert_eq!(Selector::label("OK").to_string(), "\"OK\"");
        assert_eq!(Selector::id("login").to_string(), "{ id: \"login\" }");
    }
}

#[cfg(test)]
mod prop_tests {
    use proptest::prelude::*;

    use super::*;
    use crate::geometry::{Bounds, Size};

    fn element() -> impl Strategy<Value = Element> {
        (
            prop::sample::select(vec!["", "a", "b", "app:id/a"]),
            prop::sample::select(vec!["", "OK", "Cancel", "ok"]),
            prop::sample::select(vec!["Button", "android.widget.TextView"]),
            (-50i32..1200, -50i32..2500, 0i32..400, 0i32..400),
            any::<bool>(),
        )
            .prop_map(|(id, text, class, (x, y, w, h), enabled)| Element {
                id: id.into(),
                text: text.into(),
                class: class.into(),
                bounds: Bounds::new(x, y, x + w, y + h),
                enabled,
                ..Default::default()
            })
    }

    fn hierarchy() -> impl Strategy<Value = Hierarchy> {
        prop::collection::vec(element(), 0..30).prop_map(|mut nodes| {
            for (i, n) in nodes.iter_mut().enumerate() {
                n.parent = if i == 0 { None } else { Some(i / 2) };
            }
            Hierarchy::new(nodes, Size::new(1080, 2400))
        })
    }

    fn selector() -> impl Strategy<Value = Selector> {
        (
            prop::option::of(prop::sample::select(vec!["a", "b", "app:id/a"])),
            prop::option::of(prop::sample::select(vec!["OK", "Cancel", "nope"])),
            prop::option::of(0usize..4),
            prop::option::of(any::<bool>()),
            any::<bool>(),
        )
            .prop_map(|(id, label, index, enabled, below)| Selector {
                id: id.map(|s| TextMatch::Exact(s.into())),
                label: label.map(|s| TextMatch::Exact(s.into())),
                index,
                enabled,
                relations: if below { vec![(Relation::Below, Selector::label("OK"))] } else { vec![] },
                ..Default::default()
            })
    }

    proptest! {
        #[test]
        fn find_is_consistent_with_find_all(h in hierarchy(), s in selector()) {
            let all = s.find_all(&h);
            for &i in &all {
                prop_assert!(h.is_visible(i));
                prop_assert!(s.matches_element(&h.nodes[i]));
            }
            let mut dedup = all.clone();
            dedup.sort_unstable();
            dedup.dedup();
            prop_assert_eq!(dedup.len(), all.len(), "no duplicates");
            prop_assert_eq!(s.find(&h), all.get(s.index.unwrap_or(0)).copied());
        }
    }
}
