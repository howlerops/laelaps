//! The hub's side of the A2A Worker (M2-004a, wasm32 only): the A2A routes are served by
//! `sm-hub-a2a` (crates/a2a-worker), and the hub hands every request on through the service
//! binding `A2A`, untouched but for one header.
//!
//! The A2A Worker has no public URL (no workers.dev, no routes), so the hub is its only caller.
//! It cannot read the hub's vars, so the hub says in [`DEV_FIXTURES_HEADER`] whether dev fixtures
//! are on; a client's own copy of that header is always dropped first.

use axum::{
    Router,
    extract::{Request, State},
    http::HeaderValue,
    response::{IntoResponse, Response},
    routing::any,
};

use crate::auth::dev_fixtures_enabled;
use crate::auth::routes::error_response;
use crate::threads::ApiError;
use crate::worker::AppState;

/// The service binding to the A2A Worker.
pub const A2A_BINDING: &str = "A2A";
/// Set by the hub (to `1`) when its dev fixtures are on; read by the A2A Worker only.
pub const DEV_FIXTURES_HEADER: &str = "x-sm-dev-fixtures";

/// The A2A and agent registry paths, handed to the A2A Worker.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/a2a/{*rest}", any(forward))
        .route("/a2a/{*rest}", any(forward))
        // The registry of agents (M2-004).
        .route("/v1/agents", any(forward))
        .route("/v1/agents/{*rest}", any(forward))
}

#[worker::send]
async fn forward(State(env): State<AppState>, mut req: Request) -> Response {
    req.headers_mut().remove(DEV_FIXTURES_HEADER);
    let dev = dev_fixtures_enabled(
        env.var("DEV_FIXTURES")
            .ok()
            .map(|v| v.to_string())
            .as_deref(),
    );
    if dev {
        req.headers_mut()
            .insert(DEV_FIXTURES_HEADER, HeaderValue::from_static("1"));
    }
    let answer = async {
        let fetcher = env.service(A2A_BINDING)?;
        let req = worker::Request::try_from(req)?;
        fetcher.fetch_request(req).await
    }
    .await;
    match answer {
        Ok(response) => response.map(axum::body::Body::new).into_response(),
        Err(error) => error_response(&ApiError::new(
            502,
            "a2a_unavailable",
            format!("the A2A Worker did not answer: {error}"),
        )),
    }
}
