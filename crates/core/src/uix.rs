//! Parser for Android's `uiautomator dump` XML.
//!
//! It lives in `core` (not in the Android driver) because the mock driver replays saved dumps
//! through the same parser, so fixtures and real devices cannot disagree about what a dump means.

use crate::element::{Element, Hierarchy};
use crate::geometry::{Bounds, Size};

/// Why a dump could not be read.
#[derive(Debug, thiserror::Error)]
pub enum UixError {
    #[error("the UI dump is not valid XML: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("the UI dump has no <hierarchy> root (got <{0}>)")]
    NoHierarchy(String),
}

/// Parse a dump. Text before `<?xml` or after `</hierarchy>` is ignored, because
/// `uiautomator dump /dev/tty` appends "UI hierchary dumped to: /dev/tty" to the XML.
///
/// `screen` is the display size when the caller knows it (from `wm size`); otherwise the union of
/// the top-level nodes' bounds is used.
pub fn parse(xml: &str, screen: Option<Size>) -> Result<Hierarchy, UixError> {
    let start = xml.find('<').unwrap_or(0);
    let end = xml.rfind("</hierarchy>").map_or(xml.len(), |i| i + "</hierarchy>".len());
    let body = xml.get(start..end).unwrap_or(xml);

    let doc = roxmltree::Document::parse(body)?;
    let root = doc.root_element();
    if root.tag_name().name() != "hierarchy" {
        return Err(UixError::NoHierarchy(root.tag_name().name().to_string()));
    }

    let mut nodes = Vec::new();
    for child in root.children().filter(|n| n.has_tag_name("node")) {
        push(child, None, 0, &mut nodes);
    }

    let screen = screen.unwrap_or_else(|| {
        let (w, h) = nodes
            .iter()
            .filter(|e| e.parent.is_none())
            .fold((0, 0), |(w, h), e| (w.max(e.bounds.right), h.max(e.bounds.bottom)));
        Size::new(w, h)
    });
    Ok(Hierarchy::new(nodes, screen))
}

fn push(node: roxmltree::Node<'_, '_>, parent: Option<usize>, depth: u16, out: &mut Vec<Element>) {
    let attr = |k: &str| node.attribute(k).unwrap_or("").to_string();
    let flag = |k: &str| node.attribute(k) == Some("true");
    let idx = out.len();
    out.push(Element {
        id: attr("resource-id"),
        text: attr("text"),
        desc: attr("content-desc"),
        hint: attr("hint"),
        class: attr("class"),
        package: attr("package"),
        bounds: node.attribute("bounds").and_then(Bounds::parse_android).unwrap_or_default(),
        enabled: flag("enabled"),
        checked: flag("checked"),
        focused: flag("focused"),
        selected: flag("selected"),
        clickable: flag("clickable"),
        scrollable: flag("scrollable"),
        password: flag("password"),
        parent,
        depth,
    });
    for child in node.children().filter(|n| n.has_tag_name("node")) {
        push(child, Some(idx), depth.saturating_add(1), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="com.example" content-desc="" checkable="false" checked="false" clickable="false" enabled="true" focusable="false" focused="false" scrollable="false" long-clickable="false" password="false" selected="false" bounds="[0,0][1080,2400]"><node index="0" text="Sign in" resource-id="com.example:id/login" class="android.widget.Button" package="com.example" content-desc="" checkable="false" checked="false" clickable="true" enabled="true" focusable="true" focused="false" scrollable="false" long-clickable="false" password="false" selected="false" bounds="[100,1000][980,1150]" /></node></hierarchy>UI hierchary dumped to: /dev/tty"#;

    #[test]
    fn parses_dump_with_trailing_noise() {
        let h = parse(DUMP, None).unwrap();
        assert_eq!(h.nodes.len(), 2);
        assert_eq!(h.screen, Size::new(1080, 2400));
        let b = &h.nodes[1];
        assert_eq!(b.short_id(), "login");
        assert_eq!(b.text, "Sign in");
        assert!(b.clickable && b.enabled);
        assert_eq!(b.parent, Some(0));
        assert_eq!(b.depth, 1);
    }

    #[test]
    fn rejects_non_hierarchy_and_bad_xml() {
        assert!(matches!(parse("<foo/>", None), Err(UixError::NoHierarchy(_))));
        assert!(matches!(parse("<hierarchy><node>", None), Err(UixError::Xml(_))));
    }

    #[test]
    fn non_ascii_text_survives() {
        let xml = r#"<hierarchy><node text="ভাষা 日本語 é" bounds="[0,0][10,10]"/></hierarchy>"#;
        assert_eq!(parse(xml, None).unwrap().nodes[0].text, "ভাষা 日本語 é");
    }
}
