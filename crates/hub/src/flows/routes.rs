//! DEV_FIXTURES routes onto the Flow DO (wasm32 only), for the live suite: start a run,
//! read it, post a step's result, cancel, pause and resume. A start's body may name the run's
//! `org_id` (whose agents its agent steps ask, M5C-003b). Public flow routes (an org's
//! runs, triggers) come with M5C-010 and M5C-013.

use std::collections::HashMap;

use axum::{
    Router,
    extract::{Path, Request, State},
    response::Response,
    routing::{get, post},
};
use worker::Method;

use super::{FLOW_BINDING, is_valid_run_id};
use crate::auth::routes::error_response;
use crate::machines::routes::{forward_json, read_body, require_dev};
use crate::threads::ApiError;
use crate::worker::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/dev/flows/{run_id}", get(forward))
        .route("/v1/dev/flows/{run_id}/{action}", post(forward))
        .route(
            "/v1/dev/flows/{run_id}/steps/{step_id}/complete",
            post(forward),
        )
}

#[worker::send]
async fn forward(
    State(env): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    req: Request,
) -> Response {
    let method = if req.method() == axum::http::Method::GET {
        Method::Get
    } else {
        Method::Post
    };
    if let Err(error) = require_dev(&env, req.headers()) {
        return error_response(&error);
    }
    let Some(run_id) = params.get("run_id").filter(|id| is_valid_run_id(id)) else {
        return error_response(&ApiError::invalid_request(
            "run_id must be 1-128 letters, digits, _ or -",
        ));
    };
    let path = match (params.get("action"), params.get("step_id")) {
        (_, Some(step)) => format!("/internal/flows/{run_id}/steps/{step}/complete"),
        (Some(action), None) => format!("/internal/flows/{run_id}/{action}"),
        (None, None) => format!("/internal/flows/{run_id}"),
    };
    let body = if method == Method::Post {
        match read_body(req).await {
            // A run this route starts is a dev run: the A2A Worker may reach its agent steps'
            // loopback agents (M5C-003b).
            Ok((_, mut body)) => {
                if params.get("action").map(String::as_str) == Some("start")
                    && let Some(fields) = body.as_object_mut()
                {
                    fields.insert("dev".to_owned(), serde_json::Value::Bool(true));
                }
                Some(body)
            }
            Err(error) => return error_response(&error),
        }
    } else {
        None
    };
    forward_json(&env, FLOW_BINDING, run_id, method, &path, body.as_ref()).await
}
