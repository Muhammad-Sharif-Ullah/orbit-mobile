#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The JSON Schema must describe exactly the keys the parser accepts.

use std::collections::BTreeSet;

use orbit_flow::parse::{CONDITION_KEYS, FLOW_KEYS, OPTION_KEYS, STEP_KEYS};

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

#[test]
fn condition_keys_match_parser() {
    let s = schema();
    let long = s["$defs"]["condition"]["oneOf"].as_array().unwrap().iter().find(|c| !c["properties"]["expr"].is_null());
    let keys: BTreeSet<String> = long.unwrap()["properties"].as_object().unwrap().keys().cloned().collect();
    let parser: BTreeSet<String> = CONDITION_KEYS.iter().map(|s| s.to_string()).collect();
    assert_eq!(keys, parser);
}

/// The skill is copied into other projects, so it carries its own copy of the references.
#[test]
fn skill_references_match_docs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for name in ["FLOW_FORMAT.md", "SELECTORS.md", "NETWORK_LINES.md"] {
        let read = |dir: &str| std::fs::read_to_string(root.join(dir).join(name)).unwrap();
        assert!(read("docs") == read("skills/orbit"), "copy docs/{name} to skills/orbit/{name}");
    }
}

#[test]
fn run_on_keys_match_parser() {
    let s = schema();
    let long = &s["properties"]["run_on"]["oneOf"][2];
    let keys: BTreeSet<String> = long["properties"].as_object().unwrap().keys().cloned().collect();
    let parser: BTreeSet<String> = orbit_flow::parse::RUN_ON_KEYS.iter().map(|s| s.to_string()).collect();
    assert_eq!(keys, parser);
    assert_eq!(long["additionalProperties"], false);
}
