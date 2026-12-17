//! The selector a person would write for an element: the shortest one that finds exactly that
//! element, in order of stability (unique id, unique text, unique description, text + index).
//! Used by `orbit inspect` and by the desktop recorder, so both suggest the same thing.

use orbit_core::{Element, Hierarchy, PercentPoint, Point};

use crate::edit::yaml_scalar;

/// Selector YAML for element `idx`, or `None` if it has nothing stable to match on.
pub fn selector_for(h: &Hierarchy, idx: usize) -> Option<String> {
    let e = h.nodes.get(idx)?;
    let count = |pick: &dyn Fn(&Element) -> &str, value: &str| {
        h.nodes.iter().enumerate().filter(|(i, n)| h.is_visible(*i) && pick(n) == value).count()
    };
    let id = e.short_id();
    if !id.is_empty() && count(&|n: &Element| n.short_id(), id) == 1 {
        return Some(format!("{{ id: {} }}", yaml_scalar(id)));
    }
    // A bare string matches text, description or hint (or one line of them), so it must be
    // unique across all of them.
    let label_count = |v: &str| {
        let m = orbit_core::TextMatch::Exact(v.to_string());
        h.nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| {
                h.is_visible(*i)
                    && (m.is_label_match(&n.text) || m.is_label_match(&n.desc) || m.is_label_match(&n.hint))
            })
            .count()
    };
    if !e.text.is_empty() && !e.text.contains('\n') && label_count(&e.text) == 1 {
        return Some(yaml_scalar(&e.text));
    }
    // An input field named only by its placeholder (Flutter, Compose): the bare string also
    // matches the iOS accessibility label, so the same step works on both platforms.
    if e.text.is_empty() && !e.hint.is_empty() && label_count(&e.hint) == 1 {
        return Some(yaml_scalar(&e.hint));
    }
    // Android's content-desc is often iOS's visible label (Flutter, React Native): the bare
    // string matches both, so prefer it when it is unique.
    if e.text.is_empty() && !e.desc.is_empty() && !e.desc.contains('\n') && label_count(&e.desc) == 1 {
        return Some(yaml_scalar(&e.desc));
    }
    // A multi-line label (`"Password\nRequired"`): its first line, when that names only this
    // element. The other lines are usually helper or error text that changes.
    if let Some(first) = [&e.text, &e.desc].into_iter().find(|v| v.contains('\n')).and_then(|v| v.lines().next())
        && !first.trim().is_empty()
        && label_count(first.trim()) == 1
    {
        return Some(yaml_scalar(first.trim()));
    }
    if !e.desc.is_empty() && count(&|n: &Element| n.desc.as_str(), &e.desc) == 1 {
        return Some(format!("{{ desc: {} }}", yaml_scalar(&e.desc)));
    }
    if !e.text.is_empty() {
        let same: Vec<usize> =
            h.nodes.iter().enumerate().filter(|(i, n)| h.is_visible(*i) && n.text == e.text).map(|(i, _)| i).collect();
        if let Some(pos) = same.iter().position(|&i| i == idx) {
            return Some(format!("{{ text: {}, index: {pos} }}", yaml_scalar(&e.text)));
        }
    }
    None
}

/// The last-resort selector: a screen position in percent.
pub fn point_selector(h: &Hierarchy, p: Point) -> String {
    let pp = PercentPoint::from_pixels(p, h.screen);
    format!("{{ point: \"{:.0}%, {:.0}%\" }}", pp.x, pp.y)
}

#[cfg(test)]
mod tests {
    use orbit_core::{Bounds, Size};

    use super::*;

    fn el(text: &str, desc: &str, hint: &str, b: Bounds) -> Element {
        Element {
            text: text.into(),
            desc: desc.into(),
            hint: hint.into(),
            class: "android.widget.EditText".into(),
            bounds: b,
            enabled: true,
            ..Default::default()
        }
    }

    /// A Flutter login screen on Android: fields are named only by their hints.
    #[test]
    fn fields_named_by_hint_get_the_bare_label() {
        let nodes = vec![
            el("", "", "Username", Bounds::new(0, 100, 1000, 200)),
            el("", "", "required", Bounds::new(0, 110, 1000, 190)),
            el("", "", "Password", Bounds::new(0, 300, 1000, 400)),
            el("", "", "required", Bounds::new(0, 310, 1000, 390)),
            el("", "LOGIN", "", Bounds::new(0, 500, 1000, 600)),
            el("", "Shop logo\nSign in", "", Bounds::new(0, 0, 1000, 1000)),
        ];
        let mut nodes = nodes;
        nodes[1].parent = Some(0);
        nodes[3].parent = Some(2);
        let h = Hierarchy::new(nodes, Size::new(1000, 1000));
        assert_eq!(selector_for(&h, 0).as_deref(), Some("Username"));
        assert_eq!(selector_for(&h, 1), None, "two fields share the hint `required`");
        assert_eq!(selector_for(&h, 2).as_deref(), Some("Password"));
        assert_eq!(selector_for(&h, 4).as_deref(), Some("LOGIN"));
        // A multi-line description is named by its first line.
        assert_eq!(selector_for(&h, 5).as_deref(), Some("Shop logo"));
        let mut h2 = h.clone();
        h2.nodes[2].hint.clear();
        h2.nodes[2].desc = "Password\nRequired".into();
        assert_eq!(selector_for(&h2, 2).as_deref(), Some("Password"));
        assert_eq!(orbit_core::Selector::label("Password").find(&h2), Some(2));
        assert_eq!(orbit_core::Selector::label("Pass").find(&h2), None, "whole lines only");
        // Multi-line text (a greeting with today's date) is named by its first line too.
        h2.nodes[4].desc.clear();
        h2.nodes[4].text = "Good Afternoon\n11 December".into();
        assert_eq!(selector_for(&h2, 4).as_deref(), Some("Good Afternoon"));
        assert!(orbit_core::Selector::label("Username").find(&h).is_some_and(|i| i == 0));
    }
}
