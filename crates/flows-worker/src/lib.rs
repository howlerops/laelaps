//! The `sm-hub-flows` Worker (M5C-002): it hosts the Flow Durable Object, one per flow run, and
//! nothing else. The hub binds the class by `script_name` (crates/hub/wrangler.toml, binding
//! `FLOW`) and reaches it only through DO stubs; this Worker's own fetch handler answers 404.
//!
//! The DO is in its own Worker so the flow engine, its YAML parser and its CEL interpreter (about
//! 370 KB gzip'd) stay out of the hub's bundle, which has a 1 MiB gzip budget (the tracer checks
//! both bundles against it). The layout follows the Workspace DO Worker (workers/workspace).
//!
//! - [`builtin`]: the leaf steps this Worker finishes itself and the route bodies (native-tested).
//! - `store`: [`flow::engine::FlowStore`] over the DO's SQLite (wasm32).
//! - `durable`: the Flow DO, its internal routes and alarms (wasm32).

pub mod agent;
pub mod builtin;
#[cfg(target_arch = "wasm32")]
mod durable;
#[cfg(target_arch = "wasm32")]
mod store;

#[cfg(target_arch = "wasm32")]
pub use durable::Flow;

#[cfg(target_arch = "wasm32")]
mod entry {
    use worker::{Context, Env, Request, Response, Result, event};

    /// This Worker has no public routes: everything goes through the Flow DO's stubs.
    #[event(fetch)]
    pub async fn main(_req: Request, _env: Env, _ctx: Context) -> Result<Response> {
        Ok(Response::from_json(&serde_json::json!({
            "error": "not_found",
            "message": "sm-hub-flows only hosts the Flow Durable Object"
        }))?
        .with_status(404))
    }
}
