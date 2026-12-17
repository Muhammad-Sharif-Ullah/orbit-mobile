#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Property tests: the parser must never panic and must stay consistent, whatever it is fed.

use std::path::Path;

use orbit_flow::{Template, parse_flow};
use proptest::prelude::*;

/// Fragments that look like flow YAML, so random combinations reach deep into the parser.
fn yamlish() -> impl Strategy<Value = String> {
    let frag = prop::sample::select(vec![
        "steps:\n",
        "  - ",
        "tap: ",
        "{ id: x }",
        "\"Sign in\"",
        "launch",
        "\n",
        "if: ",
        "then: [",
        "]",
        "{",
        "}",
        "repeat: { times: 3, steps: [] }",
        "wait: ",
        "10s",
        "${a}",
        "${",
        "assert: ",
        "visible: ",
        "below: ",
        "text: { regex: \"(\" }",
        "- run: x.yaml",
        "  ",
        ": ",
        ",",
        "[",
        "key: back",
        "swipe: up",
        "version: 2\n",
        "data: [ {a: 1} ]\n",
        "env: { A: b }\n",
        "~",
        "&a ",
        "*a",
        "!!str ",
        "'",
        "#c\n",
        "\t",
    ]);
    prop::collection::vec(frag, 0..40).prop_map(|v| v.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn parser_never_panics_on_arbitrary_text(src in "\\PC{0,200}") {
        let _ = parse_flow(&src, Path::new("fuzz.yaml"));
    }

    #[test]
    fn parser_never_panics_on_yamlish_text(src in yamlish()) {
        let p = parse_flow(&src, Path::new("fuzz.yaml"));
        // Every diagnostic must point inside the file (or at the whole file).
        let lines = src.lines().count().max(1);
        for d in &p.diagnostics {
            prop_assert!(d.line <= lines + 1, "line {} of {}", d.line, lines);
        }
    }

    #[test]
    fn templates_round_trip(src in "[a-z ${}.$]{0,30}") {
        if let Ok(t) = Template::parse(&src) {
            let again = Template::parse(&t.to_string()).unwrap();
            prop_assert_eq!(again, t);
        }
    }
}
