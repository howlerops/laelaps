//! What the engine knows about the leaf kinds it hands to the runner: an agent step's choice of
//! agent, child task and checked output ([`agent`], M5C-003), a human gate's
//! `Interrupt`, deadline and timeout answer ([`human`]), the built-in action registry
//! ([`action`]), a subflow's inputs and budget slice ([`subflow`]), a `run` command through
//! a workspace ([`run`]) and a judge's verdict ([`judge`], M5C-006). Each is pure, so the
//! Flow DO, the runner and the tests share it.

pub mod action;
pub mod agent;
pub mod human;
pub mod judge;
pub mod run;
pub mod subflow;
