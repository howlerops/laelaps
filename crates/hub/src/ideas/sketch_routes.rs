//! What the sketch Worker (crates/sketch-worker) asks the A2A Worker (wasm32 only): the page that a
//! link opens. The hub does not forward this path, and the secret of the link is all it answers to.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
};

use super::{SWITCH_VAR, enabled, sketches};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::dev_fixtures_enabled;
use crate::db::d1::D1;
use crate::machines::routes::{database, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

pub fn sketch_routes() -> Router<AppState> {
    Router::new().route(
        "/internal/ideas/sketches/{secret}/{number}/{proof}",
        get(open),
    )
}

/// `{number, title, html, newest}`, or `404`. Number 0 is the newest version, whatever the proof.
#[worker::send]
async fn open(
    State(env): State<AppState>,
    Path((secret, number, proof)): Path<(String, i64, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let dev = headers
            .get(DEV_FIXTURES_HEADER)
            .and_then(|value| value.to_str().ok());
        let var = env.var(SWITCH_VAR).ok().map(|var| var.to_string());
        let closed = || ApiError::not_found("this link opens nothing");
        if !enabled(var.as_deref(), dev_fixtures_enabled(dev)) {
            return Err(closed());
        }
        let database = database(&env)?;
        let version = (number > 0).then_some((number, proof.as_str()));
        sketches::opened(&D1::new(&database), &secret, version)
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}
