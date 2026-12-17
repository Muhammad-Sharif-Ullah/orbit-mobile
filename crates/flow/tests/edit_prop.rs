#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Property test for in-place flow editing: any sequence of edits keeps the file valid, agrees
//! with a simple list model, and never touches comments or keys outside the edited steps.

use std::path::Path;

use orbit_flow::{FlowDoc, parse_flow};
use proptest::prelude::*;

const BASE: &str = "# Login flow, maintained by hand.
name: Login   # shown in reports
app: com.example.login
steps:
  # open the app fresh
  - launch: { clear: true }
  - tap: { id: username }
  # submit
  - tap: \"Sign in\"
    timeout: 5s
teardown:
  - stop   # always
";

const SNIPPETS: &[&str] = &[
    "back",
    "tap: { id: login }",
    "tap: \"Network & internet\"\ntimeout: 3s",
    "type: { text: hello, into: { id: q } }",
    "assert: { visible: Home }",
    "swipe: up",
    "if: { visible: Allow }\nthen:\n  - tap: Allow",
];

#[derive(Debug, Clone)]
enum Op {
    Insert(usize, usize),
    Remove(usize),
    Move(usize, usize),
    Replace(usize, usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..8usize, 0..SNIPPETS.len()).prop_map(|(i, s)| Op::Insert(i, s)),
        (0..8usize).prop_map(Op::Remove),
        (0..8usize, 0..8usize).prop_map(|(a, b)| Op::Move(a, b)),
        (0..8usize, 0..SNIPPETS.len()).prop_map(|(i, s)| Op::Replace(i, s)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn edits_match_a_list_model(ops in prop::collection::vec(op(), 1..25)) {
        let mut doc = FlowDoc::new(BASE, "flow.yaml");
        let mut model: Vec<String> = (0..3).map(|i| doc.step_text(i).unwrap()).collect();
        for op in ops {
            let n = model.len();
            match op {
                Op::Insert(i, s) => {
                    let i = i.min(n);
                    doc.insert(i, SNIPPETS[s]).unwrap();
                    model.insert(i, SNIPPETS[s].to_string());
                }
                Op::Remove(i) if i < n => {
                    doc.remove(i).unwrap();
                    model.remove(i);
                }
                Op::Move(a, b) if a < n && b < n => {
                    doc.move_step(a, b).unwrap();
                    let x = model.remove(a);
                    model.insert(b, x);
                }
                Op::Replace(i, s) if i < n => {
                    doc.replace(i, SNIPPETS[s]).unwrap();
                    model[i] = SNIPPETS[s].to_string();
                }
                _ => {}
            }
            let text = doc.text();
            let parsed = parse_flow(&text, Path::new("flow.yaml"));
            prop_assert!(parsed.diagnostics.iter().all(|d| !d.is_error()), "{text}");
            prop_assert_eq!(parsed.flow.unwrap().steps.len(), model.len());
            prop_assert_eq!(doc.step_count().unwrap(), model.len());
            for (i, m) in model.iter().enumerate() {
                prop_assert_eq!(&doc.step_text(i).unwrap(), m);
            }
            for keep in ["# Login flow, maintained by hand.\n", "name: Login   # shown in reports\n",
                         "  # open the app fresh\n", "  # submit\n", "teardown:\n  - stop   # always\n"] {
                prop_assert!(text.contains(keep), "lost {keep:?}:\n{text}");
            }
        }
    }
}
