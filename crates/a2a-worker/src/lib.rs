//! The `sm-hub-a2a` Worker (M2-004a): the A2A routes (client-api.md §5.15). The hub hands every
//! `/v1/a2a/...` and `/a2a/...` request on through its service binding `A2A`
//! (`hub::a2a::forward`); this Worker has no public URL of its own.
//!
//! The A2A edge is in its own Worker so it stays out of the hub's bundle, which has a 1 MiB gzip
//! budget (the tracer checks every bundle against it; docs/spikes/hub-size.md). The code is the
//! hub crate's (`hub::a2a`), built without the hub's entries and Durable Objects. This Worker
//! reaches the same D1 database and the hub's Thread DOs (by `script_name`). It also consumes the
//! A2A push Queues: outside agents' updates, checked by the webhook route (M2-006), and push
//! notifications to A2A clients (M1A-008). Its cron is the clock of the files that are arriving
//! (IDEA-017) and of the recordings that are being turned into text (TALK-003).

#[cfg(target_arch = "wasm32")]
mod entry {
    use axum::{body::Body, response::Response};
    use tower_service::Service;
    use worker::{Context, Env, HttpRequest, MessageBatch, ScheduleContext, ScheduledEvent, event};

    /// Every request goes through the hub's A2A router.
    #[event(fetch)]
    pub async fn main(
        mut req: HttpRequest,
        env: Env,
        ctx: Context,
    ) -> worker::Result<Response<Body>> {
        // A handler with work to finish after its answer (`waitUntil`) takes the context from here.
        req.extensions_mut().insert(std::sync::Arc::new(ctx));
        Ok(hub::worker::a2a_router(env).call(req).await?)
    }

    /// The Queue consumers, by queue name: `…-push-out` is push notifications to A2A clients
    /// (M1A-008); the other (`…-push-in`) is outside agents' pushes (M2-006).
    #[event(queue)]
    pub async fn queue(
        batch: MessageBatch<serde_json::Value>,
        env: Env,
        _ctx: Context,
    ) -> worker::Result<()> {
        if batch.queue().ends_with("-push-out") {
            hub::queues_a2a_push_out::consume(batch, &env).await
        } else {
            hub::queues_a2a_push_in::consume(batch, &env).await
        }
    }

    /// Every minute: archives the workspaces started ahead of a task that never came (M7-020), ends the
    /// files that stopped arriving (IDEA-017), and asks the reader for the recordings that are due
    /// (TALK-003).
    #[event(scheduled)]
    pub async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
        hub::workspace_do::routes::sweep_early(&env).await;
        hub::ideas::readings_net::clock(&env).await;
    }
}
