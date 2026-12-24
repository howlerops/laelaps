//! The shared context routes (wasm32 only), served by the A2A Worker and forwarded by the hub
//! (`a2a::forward`); the logic is in `mod.rs`. All of them take a person's session: an agent's
//! thread token and a machine's credential are `401`.

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::any,
};
use serde_json::{Map, Value};

use super::{Change, on};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::{authenticate, dev_fixtures_enabled, github::parse_query};
use crate::db::d1::D1;
use crate::machines::routes::{database, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 64 * 1024;

pub fn context_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/context", any(run))
        .route("/v1/context/{*rest}", any(run))
        .route("/v1/threads/{thread_id}/context", any(run))
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn body(req: Request) -> Result<Map<String, Value>, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|_| ApiError::invalid_request("request body is too large or unreadable"))?;
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice(&bytes) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(ApiError::invalid_request("the body must be a JSON object")),
    }
}

/// One handler for every route (one axum handler keeps the bundle small).
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let query = parse_query(req.uri().query().unwrap_or(""));
    let headers = req.headers().clone();
    let mut ok = StatusCode::OK;
    let result = async {
        let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
        if !on(&env, dev) {
            return Err(ApiError::not_found("no such route"));
        }
        let database = database(&env)?;
        let db = D1::new(&database);
        let auth = header(&headers, AUTHORIZATION.as_str());
        let caller = authenticate(&db, auth.as_deref(), dev).await?;
        let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        let request_id = request_id_of(&headers);
        let change = Change {
            db: &db,
            caller: &caller,
            request_id: &request_id,
            now_ms,
        };
        let parts: Vec<&str> = path.trim_start_matches("/v1/").split('/').collect();
        match (method.as_str(), parts.as_slice()) {
            ("GET", ["context"]) => {
                let project = query.iter().find(|(k, _)| k == "project");
                super::list(&db, &caller, project.map(|(_, v)| v.as_str()), now_ms).await
            }
            ("POST", ["context"]) => {
                ok = StatusCode::CREATED;
                change.create(&body(req).await?).await
            }
            ("PATCH", ["context", id]) => change.edit(id, &body(req).await?).await,
            ("POST", ["context", id, "keep"]) => change.keep(id, &body(req).await?).await,
            ("POST", ["context", id, "dismiss"]) => change.put_away(id, true).await,
            ("POST", ["context", id, "retire"]) => change.put_away(id, false).await,
            ("GET", ["threads", id, "context"]) => super::of_thread(&db, &caller, id, now_ms).await,
            _ => Err(ApiError::new(
                405,
                "method_not_allowed",
                format!("{path} does not take {method}"),
            )),
        }
    }
    .await;
    respond(result, ok)
}
