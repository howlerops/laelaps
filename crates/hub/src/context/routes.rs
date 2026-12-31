//! The shared context routes (wasm32 only), served by the A2A Worker and forwarded by the hub
//! (`a2a::forward`); the logic is in `mod.rs`. All of them take a person's session: an agent's
//! thread token and a machine's credential are `401`.

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::{any, post},
};
use serde_json::{Map, Value, json};
use worker::wasm_bindgen::JsValue;
use worker::{Env, Headers, Method, RequestInit};

use super::suggest::{self, LastMessage};
use super::{Change, note, on};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::{authenticate, dev_fixtures_enabled, github::parse_query};
use crate::db::d1::D1;
use crate::machines::routes::{database, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 64 * 1024;
/// What the hub asks this Worker ([`ask`]), over its service binding. Nothing else reaches it: this
/// Worker has no public URL and the hub forwards no `/internal` path.
const ASK_PATH: &str = "/internal/context";

pub fn context_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/context", any(run))
        .route("/v1/context/{*rest}", any(run))
        .route("/v1/threads/{thread_id}/context", any(run))
        .route(ASK_PATH, post(answer))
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
                let key = header(&headers, "idempotency-key");
                change.create(&body(req).await?, key.as_deref()).await
            }
            ("GET", ["context", id, "earlier"]) => super::earlier(&db, &caller, id).await,
            ("DELETE", ["context", id]) => change.erase(id).await,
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

// ---- what the hub asks --------------------------------------------------------------------------

/// The hub's side of [`answer`]. The note, the suggestions and the search run in the A2A Worker, so
/// they stay out of the hub's bundle (1 MiB gzip at most). `ask` is an `op` and its fields.
pub async fn ask(env: &Env, ask: &Value) -> Result<Value, ApiError> {
    let failed = |error: worker::Error| {
        ApiError::new(502, "a2a_unavailable", format!("shared context: {error}"))
    };
    let headers = Headers::new();
    headers
        .set("content-type", "application/json")
        .map_err(failed)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&ask.to_string())));
    let response = env
        .service(crate::a2a::forward::A2A_BINDING)
        .map_err(failed)?
        .fetch(format!("https://a2a.internal{ASK_PATH}"), Some(init))
        .await
        .map_err(failed)?;
    if response.status() != StatusCode::OK {
        return Err(ApiError::new(
            502,
            "a2a_unavailable",
            format!("shared context: status {}", response.status()),
        ));
    }
    let bytes = axum::body::to_bytes(axum::body::Body::new(response.into_body()), usize::MAX)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|error| ApiError::internal(error.to_string()))
}

/// `POST /internal/context`, by `op`:
///
/// - `note` (`org_id`, `thread_id`, `machine_id`): `{"context"?}`, the note a new thread starts
///   with, stored with it;
/// - `suggest` (`thread_id`, `task_id`, `message_id`, `agent`, `text`): stores the suggestions in
///   an agent's last message;
/// - `search` (`org_id`, `thread_id`, `query`): the `context_search` tool's answer.
#[worker::send]
async fn answer(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .map_err(|_| ApiError::invalid_request("the body is unreadable"))?;
        let ask: Value = serde_json::from_slice(&bytes)
            .map_err(|_| ApiError::invalid_request("the body is not JSON"))?;
        let field = |name: &str| ask[name].as_str().unwrap_or_default();
        let database = database(&env)?;
        let db = D1::new(&database);
        let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        let (org_id, thread_id) = (field("org_id"), field("thread_id"));
        match field("op") {
            "note" => {
                let mut body = json!({});
                let machine_id = field("machine_id");
                note::attach(&db, org_id, thread_id, machine_id, &mut body, true, now_ms).await?;
                Ok(body)
            }
            "suggest" => {
                let last = LastMessage {
                    task_id: field("task_id").to_owned(),
                    message_id: field("message_id").to_owned(),
                    agent: ask["agent"].as_str().map(str::to_owned),
                    text: field("text").to_owned(),
                };
                let stored = suggest::record(&db, thread_id, &last, now_ms).await?;
                Ok(json!({ "stored": stored }))
            }
            "search" => note::search(&db, org_id, thread_id, field("query")).await,
            _ => Err(ApiError::invalid_request("no such op")),
        }
    }
    .await;
    respond(result, StatusCode::OK)
}
