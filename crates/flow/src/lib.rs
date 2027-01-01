//! The Orbit flow format: parsing, validation, variables, expressions and data tables.
//!
//! Format reference: `docs/FLOW_FORMAT.md`. JSON Schema: `schema/flow.v1.json`.

pub mod ast;
pub mod data;
pub mod diag;
pub mod edit;
pub mod eval;
pub mod load;
pub mod parse;
pub mod resolve;
pub mod run_on;
pub mod suggest;
pub mod template;

pub use ast::{FORMAT_VERSION, Flow, Step, StepKind};
pub use diag::{Diagnostic, Severity};
pub use edit::{EditError, FlowDoc};
pub use eval::{Scope, Value};
pub use load::{FlowSet, load};
pub use parse::{STEP_KEYS, parse_file, parse_flow};
pub use run_on::{Order, RunOn, Window, parse_devices_file};
pub use template::Template;

/// The JSON Schema for flow files, for editors.
pub const SCHEMA_V1: &str = include_str!("../../../schema/flow.v1.json");
