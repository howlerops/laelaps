//! The idea routes (wasm32 only), served by the A2A Worker and forwarded by the hub
//! (`a2a::forward`); the logic is in `mod.rs`. All of them take a person's session: an agent's
//! task token and a machine's credential are `401`.

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::any,
};
use serde_json::{Map, Value};

use super::{
    BODY_MAX_BYTES, SWITCH_VAR, Saved, Writer, ask, enabled, sketches, talks, thoughts, too_large,
};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::a2a::routes::ThreadDo;
use crate::auth::{authenticate, dev_fixtures_enabled, github::parse_query};
use crate::db::d1::D1;
use crate::machines::routes::{database, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

/// A page grows in JSON (`\n`, `\"`), so more than its limit is read before it is refused.
const READ_LIMIT: usize = 2 * BODY_MAX_BYTES + 16 * 1024;
const TALK_READ_LIMIT: usize = 2 * talks::TALK_MAX_BYTES + 16 * 1024;

pub fn idea_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/ideas", any(run))
        .route("/v1/ideas/{*rest}", any(run))
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn body(
    req: Request,
    limit: usize,
    over: fn() -> ApiError,
) -> Result<Map<String, Value>, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), limit)
        .await
        .map_err(|_| over())?;
    match serde_json::from_slice(&bytes) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(ApiError::invalid_request("the body must be a JSON object")),
    }
}

/// `?before=<next>` of the lists.
fn cursor(query: &str) -> Result<Option<i64>, ApiError> {
    let query = parse_query(query);
    let Some((_, before)) = query.iter().find(|(name, _)| name == "before") else {
        return Ok(None);
    };
    before
        .parse()
        .map(Some)
        .map_err(|_| ApiError::invalid_request("before must be the next of an earlier answer"))
}

/// One handler for every route (one axum handler keeps the bundle small).
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let headers = req.headers().clone();
    let mut ok = StatusCode::OK;
    let result = async {
        let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
        let var = env.var(SWITCH_VAR).ok().map(|var| var.to_string());
        if !enabled(var.as_deref(), dev) {
            return Err(ApiError::not_found("no such route"));
        }
        let database = database(&env)?;
        let db = D1::new(&database);
        let auth = header(&headers, AUTHORIZATION.as_str());
        let caller = authenticate(&db, auth.as_deref(), dev).await?;
        let request_id = request_id_of(&headers);
        let writer = Writer {
            db: &db,
            caller: &caller,
            request_id: &request_id,
            now_ms: i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX),
        };
        // Where sketches open; without it no link can be turned on.
        let address = || {
            env.var(sketches::ADDRESS_VAR)
                .map(|var| var.to_string())
                .unwrap_or_default()
        };
        let parts: Vec<&str> = path
            .strip_prefix("/v1/ideas")
            .unwrap_or(&path)
            .split('/')
            .collect();
        match (method.as_str(), parts.as_slice()) {
            ("GET", [""]) => super::list(&db, &caller, cursor(&query)?).await,
            ("POST", [""]) => {
                ok = StatusCode::CREATED;
                let key = header(&headers, "idempotency-key");
                let page = body(req, READ_LIMIT, too_large).await?;
                writer.create(key.as_deref(), &page).await
            }
            ("GET", ["", id]) => super::get(&db, &caller, id).await,
            ("GET", ["", id, "versions"]) => {
                super::versions(&db, &caller, id, cursor(&query)?).await
            }
            ("POST", ["", id, "versions"]) => {
                let page = body(req, READ_LIMIT, too_large).await?;
                match writer.save(id, &page).await? {
                    Saved::Kept(idea) => Ok(idea),
                    Saved::Refused(answer) => {
                        ok = StatusCode::CONFLICT;
                        Ok(answer)
                    }
                }
            }
            ("GET", ["", id, "ask"]) => ask::state(&db, &caller, id).await,
            ("POST", ["", id, "ask"]) => {
                ok = StatusCode::ACCEPTED;
                let key = header(&headers, "idempotency-key");
                let question = body(req, READ_LIMIT, too_large).await?;
                let threads = ThreadDo(&env);
                writer.ask(&threads, id, key.as_deref(), &question).await
            }
            ("GET", ["", id, "talks"]) => talks::list(&db, &caller, id).await,
            ("POST", ["", id, "talks"]) => {
                ok = StatusCode::CREATED;
                let key = header(&headers, "idempotency-key");
                let talk = body(req, TALK_READ_LIMIT, talks::too_large).await?;
                writer.add_talk(id, key.as_deref(), &talk).await
            }
            ("GET", ["", id, "talks", talk_id]) => talks::talk(&db, &caller, id, talk_id).await,
            ("DELETE", ["", id, "talks", talk_id]) => writer.delete_talk(id, talk_id).await,
            ("GET", ["", id, "thoughts"]) => thoughts::list(&db, &caller, id).await,
            ("DELETE", ["", id, "thoughts", thought_id]) => {
                writer.delete_thought(id, thought_id).await
            }
            ("DELETE", ["", id, "talks", talk_id, "thoughts"]) => {
                writer.clear_thoughts(id, talk_id).await
            }
            ("GET", ["", id, "sketches"]) => sketches::list(&db, &caller, id, &address()).await,
            ("DELETE", ["", id, "sketches", sketch_id]) => {
                writer.delete_sketch(id, sketch_id).await
            }
            (on @ ("POST" | "DELETE"), ["", id, "sketches", sketch_id, "link"]) => {
                writer
                    .sketch_link(id, sketch_id, on == "POST", &address())
                    .await
            }
            ("DELETE", ["", id]) => writer.delete(id).await,
            ("DELETE", ["", id, "versions", version_id]) => {
                writer.delete_version(id, version_id).await
            }
            ("GET", ["", id, "versions", version_id]) => {
                super::version(&db, &caller, id, version_id).await
            }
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
