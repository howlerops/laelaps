//! What the sketch Worker (crates/sketch-worker) asks the A2A Worker (wasm32 only): the page that a
//! link opens, and what a signed-in person's pass opens (`sketch_passes`). The hub forwards none of
//! these paths, and the secret in them is all they answer to.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};

use super::{SWITCH_VAR, enabled, sketch_passes, sketches};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::dev_fixtures_enabled;
use crate::db::d1::D1;
use crate::machines::routes::{database, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

pub fn sketch_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/internal/ideas/sketches/{secret}/{number}/{proof}",
            get(open),
        )
        .route("/internal/ideas/sketch-enter/{ticket}", post(enter))
        .route(
            "/internal/ideas/sketch-visit/{sketch_id}/{visit}/{number}",
            post(visit),
        )
}

fn on(env: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let dev = headers
        .get(DEV_FIXTURES_HEADER)
        .and_then(|value| value.to_str().ok());
    let var = env.var(SWITCH_VAR).ok().map(|var| var.to_string());
    match enabled(var.as_deref(), dev_fixtures_enabled(dev)) {
        true => Ok(()),
        false => Err(closed()),
    }
}

fn closed() -> ApiError {
    ApiError::not_found("this opens nothing")
}

fn now_ms() -> i64 {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

/// `{sketch, visit, seconds}` for a ticket, or `404`.
#[worker::send]
async fn enter(
    State(env): State<AppState>,
    Path(ticket): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        on(&env, &headers)?;
        let database = database(&env)?;
        sketch_passes::enter(&D1::new(&database), &ticket, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `{number, title, html, newest}` for a visit, or `404`. Number 0 is the newest version.
#[worker::send]
async fn visit(
    State(env): State<AppState>,
    Path((sketch_id, visit, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        on(&env, &headers)?;
        let database = database(&env)?;
        sketch_passes::visit(&D1::new(&database), &sketch_id, &visit, number, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `{number, title, html, newest}`, or `404`. Number 0 is the version on the link, whatever the proof.
#[worker::send]
async fn open(
    State(env): State<AppState>,
    Path((secret, number, proof)): Path<(String, i64, String)>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        on(&env, &headers)?;
        let database = database(&env)?;
        let version = (number > 0).then_some((number, proof.as_str()));
        sketches::opened(&D1::new(&database), &secret, version)
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}
