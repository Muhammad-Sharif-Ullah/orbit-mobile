//! The screen tree as rows for the Inspector: folding of nameless containers (Flutter puts
//! many above every screen), a filter, revealing a picked element, and the list of elements
//! a person can see or tap that have neither an ID nor a label.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use orbit_core::{Bounds, Element, Hierarchy, Platform};

/// How an element can be found by a flow; the colour of its dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Findable {
    /// Has an ID: the best selector.
    Id,
    /// Has text, a label or a hint, but no ID.
    Named,
    /// Nothing to find it by.
    Nameless,
}

pub fn findable(e: &Element) -> Findable {
    if !e.id.is_empty() {
        Findable::Id
    } else if !e.text.is_empty() || !e.desc.is_empty() || !e.hint.is_empty() {
        Findable::Named
    } else {
        Findable::Nameless
    }
}

/// A node's key that stays the same in the next read of the same screen: its classes and
/// places among its siblings from the root, hashed.
pub type NodeKey = u64;

/// Rows deeper than this start closed.
const OPEN_DEPTH: u16 = 8;
/// Longest name shown in a row.
const NAME_CHARS: usize = 40;

/// One line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The element of the row; for folded containers, the first of them.
    pub node: usize,
    /// Indent after folding.
    pub depth: u16,
    pub label: String,
    pub findable: Findable,
    /// 1, or how many containers this row folds.
    pub run: usize,
    pub has_children: bool,
    pub open: bool,
    /// Matches the filter (rows kept only to show where a match is are false).
    pub matched: bool,
}

/// What is open, folded and filtered. Survives new reads of the screen.
#[derive(Debug, Clone, Default)]
pub struct TreeState {
    pub filter: String,
    /// Show every element: off-screen ones and folded containers too.
    pub show_all: bool,
    opened: HashSet<NodeKey>,
    closed: HashSet<NodeKey>,
    /// Folded containers shown one by one.
    unfolded: HashSet<NodeKey>,
}

/// The tree's shape, worked out once per call.
struct Shape {
    children: Vec<Vec<usize>>,
    keys: Vec<NodeKey>,
    /// Visible, or has a visible descendant (or everything, with `show_all`).
    kept: Vec<bool>,
}

impl Shape {
    fn new(h: &Hierarchy, show_all: bool) -> Shape {
        let n = h.nodes.len();
        let mut children = vec![Vec::new(); n];
        let mut keys = vec![0; n];
        for (i, e) in h.nodes.iter().enumerate() {
            let (parent_key, place) = match e.parent.filter(|p| *p < i) {
                Some(p) => {
                    let place = children[p].len();
                    children[p].push(i);
                    (keys[p], place)
                }
                None => (0, i),
            };
            let mut hasher = DefaultHasher::new();
            (parent_key, e.class.as_str(), place).hash(&mut hasher);
            keys[i] = hasher.finish();
        }
        let mut kept: Vec<bool> = (0..n)
            .map(|i| show_all || (h.is_visible(i) && !empty_leaf(&h.nodes[i], !children[i].is_empty())))
            .collect();
        // Nodes come parents first, so walking back carries a kept child up to its parent.
        for i in (0..n).rev() {
            if kept[i]
                && let Some(p) = h.nodes[i].parent.filter(|p| *p < i)
            {
                kept[p] = true;
            }
        }
        Shape { children, keys, kept }
    }

    fn kept_children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        self.children[i].iter().copied().filter(|c| self.kept[*c])
    }

    fn roots(&self, h: &Hierarchy) -> Vec<usize> {
        (0..h.nodes.len()).filter(|i| h.nodes[*i].parent.is_none_or(|p| p >= *i) && self.kept[*i]).collect()
    }
}

/// A plain container: nothing to find it by, and nothing to do on it. Windows stay rows of
/// their own: people look for them.
fn container(e: &Element) -> bool {
    findable(e) == Findable::Nameless && !e.clickable && !e.scrollable && !e.short_class().ends_with("Window")
}

/// Classes that only group or space other elements; an image or a text is not one of them.
const GENERIC: [&str; 8] =
    ["Other", "View", "ViewGroup", "FrameLayout", "LinearLayout", "RelativeLayout", "ConstraintLayout", "Group"];

fn generic(e: &Element) -> bool {
    GENERIC.contains(&e.short_class())
}

/// A container with nothing inside: Flutter puts one next to the content at many levels.
/// It says nothing, so it is left out unless every element is asked for.
fn empty_leaf(e: &Element, has_children: bool) -> bool {
    !has_children && container(e) && generic(e)
}

pub fn key_of(h: &Hierarchy, idx: usize) -> NodeKey {
    Shape::new(h, true).keys.get(idx).copied().unwrap_or_default()
}

/// The same element in another read of the screen, if it is still there.
pub fn find_key(h: &Hierarchy, key: NodeKey) -> Option<usize> {
    Shape::new(h, true).keys.iter().position(|k| *k == key)
}

fn matches(e: &Element, filter: &str) -> bool {
    [&e.id, &e.text, &e.desc, &e.hint, &e.class].iter().any(|f| f.to_lowercase().contains(filter))
}

/// `Button "Back"`, `Button #login`, `Other`.
pub fn row_label(e: &Element) -> String {
    let cut = |s: &str| {
        let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.chars().count() > NAME_CHARS {
            format!("{}…", flat.chars().take(NAME_CHARS).collect::<String>())
        } else {
            flat
        }
    };
    let class = e.short_class();
    if !e.id.is_empty() {
        format!("{class} #{}", cut(e.short_id()))
    } else if !e.text.is_empty() {
        if e.password { format!("{class} \"•••\"") } else { format!("{class} \"{}\"", cut(&e.text)) }
    } else if !e.desc.is_empty() {
        format!("{class} \"{}\"", cut(&e.desc))
    } else if !e.hint.is_empty() {
        format!("{class} \"{}\"", cut(&e.hint))
    } else {
        class.to_string()
    }
}

impl TreeState {
    /// The rows to show, top to bottom.
    pub fn rows(&self, h: &Hierarchy) -> Vec<Row> {
        let shape = Shape::new(h, self.show_all);
        let filter = self.filter.trim().to_lowercase();
        // With a filter, only matches and the nodes above them stay.
        let wanted: Option<Vec<bool>> = (!filter.is_empty()).then(|| {
            let mut w: Vec<bool> =
                h.nodes.iter().enumerate().map(|(i, e)| shape.kept[i] && matches(e, &filter)).collect();
            for i in (0..w.len()).rev() {
                if w[i]
                    && let Some(p) = h.nodes[i].parent.filter(|p| *p < i)
                {
                    w[p] = true;
                }
            }
            w
        });
        let mut out = Vec::new();
        let mut stack: Vec<(usize, u16)> = shape.roots(h).into_iter().rev().map(|r| (r, 0)).collect();
        while let Some((first, depth)) = stack.pop() {
            if wanted.as_ref().is_some_and(|w| !w[first]) {
                continue;
            }
            // Fold a chain of containers into one row, unless asked not to.
            let mut last = first;
            let mut members = vec![first];
            let foldable = !self.show_all && !self.unfolded.contains(&shape.keys[first]);
            if foldable && container(&h.nodes[first]) {
                loop {
                    let kids: Vec<usize> = shape.kept_children(last).collect();
                    match kids.as_slice() {
                        [only] if container(&h.nodes[*only]) => {
                            last = *only;
                            members.push(last);
                        }
                        _ => break,
                    }
                }
            }
            if members.len() < 2 {
                last = first;
                members.truncate(1);
            }
            let e = &h.nodes[first];
            let key = shape.keys[first];
            let kids: Vec<usize> =
                shape.kept_children(last).filter(|c| wanted.as_ref().is_none_or(|w| w[*c])).collect();
            let open = wanted.is_some()
                || self.opened.contains(&key)
                || (!self.closed.contains(&key) && (self.show_all || depth < OPEN_DEPTH));
            let label = if members.len() > 1 {
                format!("{} ×{} (empty containers)", e.short_class(), members.len())
            } else {
                row_label(e)
            };
            out.push(Row {
                node: first,
                depth,
                label,
                findable: findable(e),
                run: members.len(),
                has_children: !kids.is_empty(),
                open,
                matched: !filter.is_empty() && members.iter().any(|m| matches(&h.nodes[*m], &filter)),
            });
            if open {
                for c in kids.into_iter().rev() {
                    stack.push((c, depth + 1));
                }
            }
        }
        out
    }

    /// Open or close a row's children.
    pub fn toggle(&mut self, h: &Hierarchy, row: &Row) {
        let key = key_of(h, row.node);
        if row.open {
            self.opened.remove(&key);
            self.closed.insert(key);
        } else {
            self.closed.remove(&key);
            self.opened.insert(key);
        }
    }

    /// Show the containers a row folds, one by one.
    pub fn unfold(&mut self, h: &Hierarchy, row: &Row) {
        if row.run > 1 {
            self.unfolded.insert(key_of(h, row.node));
        }
    }

    /// Make element `idx` a row of its own: open everything above it and unfold the containers
    /// it is folded into.
    pub fn reveal(&mut self, h: &Hierarchy, idx: usize) {
        let shape = Shape::new(h, true);
        let mut cur = h.nodes.get(idx).and_then(|e| e.parent);
        let mut guard = 0;
        while let Some(p) = cur.filter(|_| guard < h.nodes.len()) {
            self.closed.remove(&shape.keys[p]);
            self.opened.insert(shape.keys[p]);
            // Unfolding every container above is harmless: only one that folds `idx` changes.
            if container(&h.nodes[p]) {
                self.unfolded.insert(shape.keys[p]);
            }
            cur = h.nodes[p].parent;
            guard += 1;
        }
    }
}

/// An element a person can see or tap that a flow cannot find by ID or label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub node: usize,
    pub class: String,
    pub bounds: Bounds,
    /// Named elements around it: `in Settings › Profile`, or empty.
    pub path: String,
}

pub fn missing_labels(h: &Hierarchy) -> Vec<Missing> {
    let has_children: HashSet<usize> = h.nodes.iter().filter_map(|e| e.parent).collect();
    h.nodes
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            h.is_visible(*i)
                && findable(e) == Findable::Nameless
                && !e.scrollable
                && (e.clickable || (!has_children.contains(i) && !generic(e)))
        })
        .map(|(i, e)| Missing { node: i, class: e.short_class().to_string(), bounds: e.bounds, path: path_of(h, i) })
        .collect()
}

fn path_of(h: &Hierarchy, idx: usize) -> String {
    let mut names = Vec::new();
    let mut cur = h.nodes.get(idx).and_then(|e| e.parent);
    let mut guard = 0;
    while let Some(p) = cur.filter(|_| names.len() < 3 && guard < h.nodes.len()) {
        let e = &h.nodes[p];
        let name = if !e.id.is_empty() {
            e.short_id().to_string()
        } else if !e.text.is_empty() && !e.password {
            e.text.clone()
        } else {
            e.desc.clone()
        };
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if !name.is_empty() {
            names.push(name.chars().take(NAME_CHARS).collect::<String>());
        }
        cur = e.parent;
        guard += 1;
    }
    if names.is_empty() {
        return String::new();
    }
    names.reverse();
    format!("in {}", names.join(" › "))
}

/// The list as text for the app's developers.
pub fn missing_report(h: &Hierarchy, list: &[Missing], platform: Platform) -> String {
    let app = h.foreground_package().unwrap_or("app");
    let n = list.len();
    let mut out = format!("{app}: {n} element{} without an ID or label\n", if n == 1 { "" } else { "s" });
    for m in list {
        let b = m.bounds;
        let path = if m.path.is_empty() { String::new() } else { format!(" {}", m.path) };
        out.push_str(&format!("- {} at [{},{} – {},{}]{path}\n", m.class, b.left, b.top, b.right, b.bottom));
    }
    out.push('\n');
    out.push_str(match platform {
        Platform::Android => {
            "Android: set android:contentDescription or a resource id (Flutter: Semantics(identifier: …, label: …))"
        }
        Platform::Ios => {
            "iOS: set accessibilityIdentifier or accessibilityLabel (Flutter: Semantics(identifier: …, label: …))"
        }
    });
    out.push('\n');
    out
}

/// The whole tree as indented text, every element, for pasting into a bug report.
pub fn tree_text(h: &Hierarchy) -> String {
    let mut out = String::new();
    for (i, e) in h.nodes.iter().enumerate() {
        if !h.is_visible(i) {
            continue;
        }
        out.push_str(&"  ".repeat(usize::from(e.depth)));
        out.push_str(&row_label(e));
        out.push(' ');
        out.push_str(&e.bounds.to_string());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::Size;

    /// Builds a tree the way the drivers do: nodes in order, parents first.
    struct B(Vec<Element>);

    impl B {
        fn add(&mut self, parent: Option<usize>, class: &str, b: Bounds) -> usize {
            let depth = parent.map_or(0, |p| self.0[p].depth + 1);
            self.0.push(Element {
                class: class.into(),
                bounds: b,
                parent,
                depth,
                enabled: true,
                package: "com.example.app".into(),
                ..Default::default()
            });
            self.0.len() - 1
        }
        fn named(&mut self, parent: usize, class: &str, f: impl FnOnce(&mut Element), b: Bounds) -> usize {
            let i = self.add(Some(parent), class, b);
            f(&mut self.0[i]);
            i
        }
        fn done(self) -> Hierarchy {
            Hierarchy::new(self.0, Size { width: 744, height: 1133 })
        }
    }

    const FULL: Bounds = Bounds { left: 0, top: 0, right: 744, bottom: 1133 };

    /// The shape of a Flutter screen on an iPad: an app, a window, nine nameless full-screen
    /// containers, then the content; a banner drawn without any element.
    fn flutter() -> (Hierarchy, usize) {
        let mut b = B(Vec::new());
        let app = b.add(None, "Application", FULL);
        b.0[app].text = "Demo".into();
        let win = b.add(Some(app), "Window", FULL);
        let mut cur = win;
        for _ in 0..9 {
            let next = b.add(Some(cur), "Other", FULL);
            // Flutter's empty sibling next to the content.
            b.add(Some(cur), "Other", FULL);
            cur = next;
        }
        // A spacer between two parts, and a picture nobody named.
        b.add(Some(cur), "Other", Bounds::new(128, 169, 728, 185));
        b.add(Some(cur), "Image", Bounds::new(34, 92, 74, 132));
        let bar = b.add(Some(cur), "Other", Bounds::new(112, 64, 744, 120));
        let back = b.named(
            bar,
            "Button",
            |e| {
                e.desc = "Back".into();
                e.clickable = true;
            },
            Bounds::new(124, 64, 172, 120),
        );
        b.named(bar, "StaticText", |e| e.text = "Lessons".into(), Bounds::new(172, 79, 264, 105));
        let side = b.add(Some(cur), "Other", Bounds::new(0, 120, 100, 1133));
        b.named(
            side,
            "Other",
            |e| {
                e.id = "home_tab".into();
                e.text = "home_tab\nHome".into();
            },
            Bounds::new(24, 202, 84, 266),
        );
        // Tappable, but nothing to find it by.
        b.named(side, "Other", |e| e.clickable = true, Bounds::new(24, 300, 84, 360));
        let pw = b.named(
            cur,
            "SecureTextField",
            |e| {
                e.text = "hunter2".into();
                e.password = true;
            },
            Bounds::new(200, 400, 600, 440),
        );
        b.add(Some(cur), "Other", Bounds::new(0, 0, 0, 0));
        let _ = (back, pw);
        (b.done(), back)
    }

    #[test]
    fn flutter_chain_folds_into_one_row() {
        let (h, _) = flutter();
        let rows = TreeState::default().rows(&h);
        let run = rows.iter().find(|r| r.run > 1).map(|r| (r.label.clone(), r.run));
        assert_eq!(run, Some(("Other ×9 (empty containers)".to_string(), 9)));
        assert!(rows.iter().any(|r| r.label == "Button \"Back\""));
        // Folding keeps the content shallow.
        assert!(rows.iter().all(|r| r.depth <= 5), "{rows:#?}");
    }

    #[test]
    fn show_all_unfolds_runs_and_keeps_offscreen() {
        let (h, _) = flutter();
        let all = TreeState { show_all: true, ..Default::default() }.rows(&h);
        assert!(all.iter().all(|r| r.run == 1));
        assert_eq!(all.len(), h.nodes.len());
        let some = TreeState::default().rows(&h);
        assert!(!some.iter().any(|r| h.nodes[r.node].bounds.is_empty()));
        // Empty siblings are left out, so the chain still folds.
        assert!(some.len() < 15, "{some:#?}");
    }

    #[test]
    fn filter_keeps_ancestors_open() {
        let (h, back) = flutter();
        let rows = TreeState { filter: "BACK".into(), ..Default::default() }.rows(&h);
        assert_eq!(rows.last().map(|r| r.node), Some(back));
        assert_eq!(rows.iter().filter(|r| r.matched).count(), 1);
        for r in &rows[..rows.len() - 1] {
            assert!(h.is_descendant(back, r.node) || r.run > 1, "{} is not above Back", r.label);
            assert!(r.open);
        }
    }

    #[test]
    fn reveal_opens_a_folded_run() {
        let (h, _) = flutter();
        let mut t = TreeState::default();
        // Close the app row: nothing below shows.
        let rows = t.rows(&h);
        t.toggle(&h, &rows[0]);
        assert_eq!(t.rows(&h).len(), 1);
        // The fifth container sits inside the folded chain.
        let hidden = 6;
        t.reveal(&h, hidden);
        let rows = t.rows(&h);
        assert!(rows.iter().any(|r| r.node == hidden), "{rows:#?}");
    }

    #[test]
    fn expansion_survives_a_new_snapshot() {
        let (h, back) = flutter();
        let mut t = TreeState::default();
        let bar = h.nodes[back].parent.unwrap_or_default();
        let row = t.rows(&h).into_iter().find(|r| r.node == bar).unwrap_or_else(|| panic!("no bar row"));
        t.toggle(&h, &row);
        let mut next = h.clone();
        next.nodes[back + 1].text = "Lessons 2".into();
        let rows = t.rows(&next);
        assert!(!rows.iter().any(|r| r.node == back));
        assert!(rows.iter().any(|r| r.node == bar && !r.open));
        // A picked element is found again in the new read.
        assert_eq!(find_key(&next, key_of(&h, back)), Some(back));
    }

    #[test]
    fn password_text_never_shown() {
        let (h, _) = flutter();
        let rows = TreeState { show_all: true, ..Default::default() }.rows(&h);
        assert!(rows.iter().any(|r| r.label == "SecureTextField \"•••\""));
        assert!(!rows.iter().any(|r| r.label.contains("hunter2")));
        assert!(!tree_text(&h).contains("hunter2"));
        let list = missing_labels(&h);
        assert!(!missing_report(&h, &list, Platform::Ios).contains("hunter2"));
    }

    #[test]
    fn findable_colours() {
        let mut e = Element::default();
        assert_eq!(findable(&e), Findable::Nameless);
        e.text = "Hi".into();
        assert_eq!(findable(&e), Findable::Named);
        e.id = "hi".into();
        assert_eq!(findable(&e), Findable::Id);
    }

    #[test]
    fn rows_are_fast_on_a_big_tree() {
        let mut b = B(Vec::new());
        let mut parents = vec![b.add(None, "Application", FULL)];
        while b.0.len() < 5_000 {
            let p = parents[(b.0.len() * 7) % parents.len()];
            let i = b.named(p, "Cell", |e| e.text = "row".into(), Bounds::new(0, 0, 744, 40));
            if b.0[i].depth < 10 {
                parents.push(i);
            }
        }
        let h = b.done();
        let t = TreeState { show_all: true, ..Default::default() };
        let start = std::time::Instant::now();
        let rows = t.rows(&h);
        assert!(start.elapsed().as_millis() < 200, "{:?}", start.elapsed());
        assert!(!rows.is_empty());
    }

    #[test]
    fn missing_lists_nameless_tappables() {
        let (h, _) = flutter();
        let list = missing_labels(&h);
        // The tappable container and the picture; not the spacer, the empty containers or
        // anything named.
        let classes: Vec<&str> = list.iter().map(|m| m.class.as_str()).collect();
        assert_eq!(classes, ["Image", "Other"], "{list:#?}");
        assert!(list.iter().all(|m| m.path == "in Demo"));
    }

    #[test]
    fn named_and_offscreen_are_not_missing() {
        let (h, back) = flutter();
        let list = missing_labels(&h);
        assert!(list.iter().all(|m| m.node != back && !m.bounds.is_empty()));
    }

    #[test]
    fn report_has_count_lines_and_hint() {
        let (h, _) = flutter();
        let list = missing_labels(&h);
        let text = missing_report(&h, &list, Platform::Ios);
        let first = text.lines().next().unwrap_or_default();
        assert_eq!(first, format!("com.example.app: {} elements without an ID or label", list.len()));
        let one = missing_report(&h, &list[..1], Platform::Ios);
        assert!(one.starts_with("com.example.app: 1 element without"));
        assert_eq!(text.lines().filter(|l| l.starts_with("- ")).count(), list.len());
        assert!(text.contains("Semantics(identifier"));
        assert!(missing_report(&h, &list, Platform::Android).contains("contentDescription"));
    }

    #[test]
    fn labels_prefer_id_and_flatten_lines() {
        let (h, _) = flutter();
        let rows = TreeState::default().rows(&h);
        assert!(rows.iter().any(|r| r.label == "Other #home_tab"));
        let e = Element { class: "X".into(), text: "a\nb".into(), ..Default::default() };
        assert_eq!(row_label(&e), "X \"a b\"");
    }
}
