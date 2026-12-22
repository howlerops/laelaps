//! Checkpoints.
//!
//! - Local checkpoints as shadow git commits (PLAN-v2 §4.10, `docs/specs/turn-event.md` §4.8).
//!   The code lives in `sidecar::checkpoint::shadow` since M1A-012, so the sandbox runner's
//!   per-turn checkpoint takes the same commits; it is re-exported here, so the runner's paths
//!   keep working.
//! - [`sandbox`]: the sandbox runner's per-turn backups (M1A-012).

pub mod sandbox;

pub use sidecar::checkpoint::shadow::*;
