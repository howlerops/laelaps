//! Durable Object skeletons (wasm32 only, M2-001). Each class is SQLite-backed (wrangler.toml
//! `new_sqlite_classes`) and answers `501` until its ledger item fills it in:
//!
//! - [`Thread`]: one per thread / flow run (M2-008, `thread.rs`, implemented).
//! - [`Machine`]: one per runner, the tunnel endpoint (M2B-002, `machine.rs`, implemented).
//!
//! The Flow DO (one per flow run, M5C-002) is in its own Worker, crates/flows-worker.

mod machine;
mod thread;

pub use machine::Machine;
pub use thread::Thread;
