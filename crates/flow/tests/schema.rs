#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The JSON Schema must describe exactly the keys the parser accepts.

use std::collections::BTreeSet;

use orbit_flow::parse::{FLOW_KEYS, OPTION_KEYS, STEP_KEYS};

fn schema() -> serde_json::Value {
    serde_json::from_str(orbit_flow::SCHEMA_V1).expect("schema is valid JSON")
}

#[test]
fn step_keys_match_parser() {
    let s = schema();
    let step = &s["$defs"]["step"]["oneOf"][1]["properties"];
    let mut keys: BTreeSet<String> = step.as_object().unwrap().keys().cloned().collect();
    for k in OPTION_KEYS.iter().chain(["then", "else"].iter()) {
        assert!(keys.remove(*k), "schema lacks option {k}");
    }
    let parser: BTreeSet<String> = STEP_KEYS.iter().map(|s| s.to_string()).collect();
    assert_eq!(keys, parser);
}

#[test]
fn flow_keys_match_parser() {
    let s = schema();
    let keys: BTreeSet<String> = s["properties"].as_object().unwrap().keys().cloned().collect();
    let parser: BTreeSet<String> = FLOW_KEYS.iter().map(|s| s.to_string()).collect();
    assert_eq!(keys, parser);
}
