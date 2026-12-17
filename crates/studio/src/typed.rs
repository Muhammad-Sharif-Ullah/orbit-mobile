//! What was typed into a simulated phone whose screen is a fixed picture: the picture cannot
//! change, so the desktop app writes the text over its fields.

use orbit_core::{Bounds, Hierarchy};

/// Each filled text field and what it shows; a password shows as dots.
pub fn typed_text(h: &Hierarchy) -> Vec<(Bounds, String)> {
    let shown =
        |e: &orbit_core::Element| if e.password { "•".repeat(e.text.chars().count()) } else { e.text.clone() };
    h.nodes
        .iter()
        .filter(|e| e.class.ends_with("EditText") && !e.text.is_empty())
        .map(|e| (e.bounds, shown(e)))
        .collect()
}

#[cfg(test)]
mod tests {
    use orbit_core::{Element, Size};

    use super::*;

    #[test]
    fn filled_fields_show_their_text_and_passwords_show_dots() {
        let b = Bounds::new(0, 0, 100, 40);
        let el = |class: &str, text: &str, password| Element {
            class: format!("android.widget.{class}"),
            text: text.into(),
            password,
            bounds: b,
            enabled: true,
            ..Default::default()
        };
        let nodes = vec![
            el("TextView", "Email", false),
            el("EditText", "a@b.c", false),
            el("EditText", "pässw", true),
            el("EditText", "", false),
        ];
        let h = Hierarchy::new(nodes, Size::new(100, 200));
        assert_eq!(typed_text(&h), vec![(b, "a@b.c".to_string()), (b, "•••••".to_string())]);
    }
}
