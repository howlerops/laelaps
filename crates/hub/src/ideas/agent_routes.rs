//! The two ends of the idea tools (wasm32 only), between the hub's fleet MCP server and the A2A
//! Worker that has the ideas. The path is not one the hub forwards, and the header that opens it is
//! one the hub takes off every request it does forward (`a2a::forward`).

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    response::Response,
    routing::post,
};
use serde_json::{Value, json};
use worker::{Env, Headers, Method, RequestInit};

use super::{SWITCH_VAR, agent, enabled, live};
use crate::a2a::forward::{A2A_BINDING, DEV_FIXTURES_HEADER, FLEET_HEADER};
use crate::auth::dev_fixtures_enabled;
use crate::db::d1::D1;
use crate::machines::routes::{database, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

const PATH: &str = "/internal/ideas/tools";

/// Most bytes of an answer: a whole page (`BODY_MAX_BYTES`), escaped, and more.
const ANSWER_LIMIT: usize = 4 << 20;

fn failed(error: impl std::fmt::Display) -> worker::Error {
    worker::Error::RustError(format!("the idea tools: {error}"))
}

/// The hub's end: `{org_id, thread_id}` answers `{tools}`, and with `name` and `arguments` the MCP
/// result of the call. `None` when the task is about no idea, or this hub has ideas off.
pub async fn ask(env: &Env, ask: &Value) -> worker::Result<Option<Value>> {
    let database = env.d1("DB")?;
    let thread_id = ask["thread_id"].as_str().unwrap_or_default();
    let has = agent::has_idea(&D1::new(&database), thread_id).await;
    if !has.map_err(failed)? {
        return Ok(None);
    }
    tools_of(env, A2A_BINDING, PATH, ask).await
}

/// Asks the Worker behind `binding`, which has the tools the hub's own server lacks.
pub(crate) async fn tools_of(
    env: &Env,
    binding: &str,
    path: &str,
    ask: &Value,
) -> worker::Result<Option<Value>> {
    let headers = Headers::new();
    headers.set("content-type", "application/json")?;
    headers.set(FLEET_HEADER, "1")?;
    if let Ok(dev) = env.var("DEV_FIXTURES") {
        headers.set(DEV_FIXTURES_HEADER, &dev.to_string())?;
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(ask.to_string().into()));
    let response = env
        .service(binding)?
        .fetch(format!("https://worker.internal{path}"), Some(init))
        .await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if status != StatusCode::OK {
        return Err(failed(format!("they answered {status}")));
    }
    let body = axum::body::Body::new(response.into_body());
    let bytes = axum::body::to_bytes(body, ANSWER_LIMIT)
        .await
        .map_err(failed)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// The A2A Worker's end.
pub fn agent_routes() -> Router<AppState> {
    Router::new().route(PATH, post(run))
}

#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let is = |name: &str| {
            dev_fixtures_enabled(
                req.headers()
                    .get(name)
                    .and_then(|v: &HeaderValue| v.to_str().ok()),
            )
        };
        let var = env.var(SWITCH_VAR).ok().map(|var| var.to_string());
        if !is(FLEET_HEADER) || !enabled(var.as_deref(), is(DEV_FIXTURES_HEADER)) {
            return Err(ApiError::not_found("no such route"));
        }
        let bytes = axum::body::to_bytes(req.into_body(), fleet_mcp::server::MAX_BODY_BYTES)
            .await
            .map_err(|_| ApiError::invalid_request("the call is too large"))?;
        let ask: Value = serde_json::from_slice(&bytes)
            .map_err(|error| ApiError::invalid_request(format!("not JSON: {error}")))?;
        let field = |name: &str| ask[name].as_str().unwrap_or_default();
        let database = database(&env)?;
        let db = D1::new(&database);
        let grant = agent::grant(&db, field("org_id"), field("thread_id")).await;
        let Some(name) = ask["name"].as_str() else {
            // The tools of an idea that is gone are gone too.
            return grant.map(|_| json!({ "tools": agent::definitions() }));
        };
        let answer = match &grant {
            Ok(grant) => {
                let call = agent::Call {
                    name,
                    args: &ask["arguments"],
                    agent: field("agent"),
                    now_ms: i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX),
                };
                // What people are typing there is part of the page an agent reads and writes over.
                let live = live::needs_the_page(name);
                if live {
                    live::ask_room(&env, &grant.idea_id, live::FLUSH).await;
                }
                let answer = agent::call(&db, grant, call).await;
                if live && name != "idea_read" && answer.is_ok() {
                    live::ask_room(&env, &grant.idea_id, live::LOOK).await;
                }
                answer
            }
            Err(error) => Err(error.clone()),
        };
        // What went wrong is for the agent to read, like a tool's answer.
        let (words, is_error) = match answer {
            Ok(Some(words)) => (words, false),
            Ok(None) => return Err(ApiError::not_found(format!("no tool named {name}"))),
            Err(error) => (format!("{}: {}", error.code, error.message), true),
        };
        Ok(json!({ "content": [{ "type": "text", "text": words }], "isError": is_error }))
    }
    .await;
    respond(result, StatusCode::OK)
}
