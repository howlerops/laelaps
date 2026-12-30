//! The hub Cloudflare Worker (wasm32, no tokio): routes and Durable Objects (thread, machine, flow), D1, R2, queues.
//!
//! Platform-neutral code (`router`, the thread and machine cores) builds and tests natively. The
//! Worker glue (`worker` and the Durable Objects) is wasm32 only, so `cargo test -p hub` runs on the host.

pub mod a2a;
pub mod agents;
pub mod agui;
pub mod apps;
pub mod attachments;
pub mod audit;
pub mod auth;
pub mod backups;
pub mod checkpoints;
pub mod context;
pub mod cors;
pub mod credentials;
pub mod db;
pub mod delegation;
pub mod dev_fixtures;
pub mod devices;
pub mod dispatch;
pub mod fleet;
pub mod flows;
pub mod github;
pub mod ideas;
pub mod images;
pub mod links;
pub mod machines;
pub mod members;
pub mod notify;
pub mod presets;
pub mod ratelimit;
pub mod retention;
pub mod router;
pub mod secrets;
pub mod tasks;
pub mod telemetry;
pub mod threads;
pub mod triggers;
pub mod uiprofile;
pub mod workspace_do;
pub mod workspaces;

/// The Worker entries: axum router, `fetch` and `queue`.
#[cfg(target_arch = "wasm32")]
pub mod worker;

/// The NOTIFY Queue producer and consumer (M2-011).
#[cfg(target_arch = "wasm32")]
#[path = "queues/notify.rs"]
pub mod queues_notify;

/// The A2A push Queue consumer (M2-006), run by the A2A Worker (crates/a2a-worker).
#[cfg(target_arch = "wasm32")]
#[path = "queues/a2a_push_in.rs"]
pub mod queues_a2a_push_in;

/// Push notifications to A2A clients (M1A-008): the producer the Thread DO calls, and the
/// consumer the A2A Worker runs.
#[cfg(target_arch = "wasm32")]
#[path = "queues/a2a_push_out.rs"]
pub mod queues_a2a_push_out;

/// Durable Object skeletons (THREAD, MACHINE). Exported by the hub Worker only (feature
/// `worker`): the A2A Worker (crates/a2a-worker) builds this crate without them.
#[cfg(all(target_arch = "wasm32", feature = "worker"))]
#[path = "do/mod.rs"]
pub mod durable_objects;

/// Crate name, used by the skeleton smoke test.
pub const CRATE: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "hub");
    }
}
