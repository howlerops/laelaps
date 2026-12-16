//! Multi-agent flow definitions, CEL conditions and the step state machine.
//!
//! [`Flow::from_yaml`] loads a flow file (PLAN §4.9) and checks it: every step has one
//! kind, ids are unique, loops have a ceiling, and each CEL condition and `{{ }}`
//! template only reads inputs and step outputs that exist where it runs. [`engine::Engine`]
//! runs a flow: a pure state machine over a run's stored rows (M5C-002).

pub mod budget;
pub mod cel;
pub mod engine;
pub mod schema;
pub mod steps;

pub use schema::{Flow, FlowError, Problem, Step, StepKind, json_schema};
