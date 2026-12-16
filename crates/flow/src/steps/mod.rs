//! What the engine knows about the leaf kinds it hands to the runner: an agent step's choice of
//! agent, child task and checked output ([`agent`], M5C-003), a human gate's
//! `Interrupt`, deadline and timeout answer ([`human`]), the built-in action registry
//! ([`action`]), and a subflow's inputs and budget slice ([`subflow`]). Each is pure, so the
//! Flow DO, the runner and the tests share it.

pub mod action;
pub mod agent;
pub mod human;
pub mod subflow;
