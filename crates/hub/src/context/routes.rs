//! The shared context routes (wasm32 only), served by the A2A Worker and forwarded by the hub
//! (`a2a::forward`); the logic is in `mod.rs`. All of them take a person's session: an agent's
//! thread token and a machine's credential are `401`.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::{any, post},
};
use futures_util::future::{Either, select};
use serde_json::{Map, Value, json};
use worker::wasm_bindgen::JsValue;
use worker::{AbortController, Context, Delay, Env, Fetch, Headers, Method, RequestInit};

use super::home::{self, Call, HomeHttp, Sync};
use super::suggest::{self, LastMessage};
use super::{Change, note, on};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::{authenticate, dev_fixtures_enabled, github::parse_query};
use crate::db::d1::D1;
use crate::machines::routes::{database, request_id_of, respond};
use crate::secrets::routes::keyring;
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 64 * 1024;
/// How long knowledge-ops may take to answer: after a person's change, while the runtime still
/// lets the Worker finish (30 seconds), and from the cron, where it may wake first (2 minutes).
const SOON_MS: u64 = 20_000;
const WAKE_MS: u64 = 150_000;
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

fn home_url(env: &Env) -> Option<String> {
    let url = env.var(home::URL_VAR).ok()?.to_string();
    Some(url.trim().to_owned()).filter(|url| !url.is_empty())
}

/// One handler for every route (one axum handler keeps the bundle small).
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let query = parse_query(req.uri().query().unwrap_or(""));
    let headers = req.headers().clone();
    let ctx = req.extensions().get::<Arc<Context>>().cloned();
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
        let answer = match (method.as_str(), parts.as_slice()) {
            ("GET", ["context", "home"]) => {
                let keys = keyring(&env).await.ok().flatten();
                home::status(&db, &caller, keys.is_some() && home_url(&env).is_some()).await
            }
            ("PUT", ["context", "home"]) => {
                if home_url(&env).is_none() {
                    let why = "this Laelaps is not set up for knowledge-ops yet";
                    return Err(ApiError::new(503, "not_configured", why));
                }
                let keys = keyring(&env).await?;
                home::connect(&change, keys.as_ref(), &body(req).await?).await?;
                home::status(&db, &caller, true).await
            }
            ("DELETE", ["context", "home"]) => {
                home::disconnect(&change).await?;
                return home::status(&db, &caller, true).await;
            }
            ("POST", ["context", id, "resolve"]) => {
                home::resolve(&change, id, &body(req).await?).await
            }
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
        }?;
        // A change goes to knowledge-ops after the answer; opening the page (`fresh`) reads what
        // changed there, when the last look is a while ago. Other reads leave it asleep.
        if method != "GET"
            || (query.iter().any(|(k, _)| k == "fresh")
                && home::stale(&db, &caller.org_id, now_ms).await?)
        {
            soon(&env, ctx, caller.org_id.clone());
        }
        Ok(answer)
    }
    .await;
    respond(result, ok)
}

// ---- the sync with knowledge-ops ----------------------------------------------------------------

/// Starts a sync of the org after the answer. Without a context (a test) the cron does it.
fn soon(env: &AppState, ctx: Option<Arc<Context>>, org_id: String) {
    if let Some(ctx) = ctx {
        let env = env.clone();
        ctx.wait_until(async move { sync(&env, &org_id, SOON_MS).await });
    }
}

/// Reads the org's changes after a new task started, when the last look is a while ago.
pub async fn sync_if_stale(env: &AppState, ctx: Option<Arc<Context>>, org_id: &str) {
    let Ok(database) = database(env) else { return };
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    if let Ok(true) = home::stale(&D1::new(&database), org_id, now_ms).await {
        soon(env, ctx, org_id.to_owned());
    }
}

async fn sync(env: &Env, org_id: &str, timeout_ms: u64) {
    let result = async {
        let Some(base) = home_url(env) else {
            return Ok(false);
        };
        let Some(keys) = keyring(env).await? else {
            return Ok(false);
        };
        let database = database(env)?;
        let var = |name: &str| {
            env.var(name)
                .ok()
                .map(|v| v.to_string().trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let public_url = var("HUB_PUBLIC_URL");
        Sync {
            db: &D1::new(&database),
            http: &FetchHome { base, timeout_ms },
            keys: &keys,
            org_id,
            public_url: public_url.as_deref(),
            now_ms: i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX),
        }
        .run()
        .await
    }
    .await;
    if let Err(error) = result {
        worker::console_error!("context sync of {org_id}: {}", error.message);
    }
}

/// Sends what still waits in every org.
async fn sync_due(env: &AppState, db: &D1<'_>, now_ms: i64) -> Result<Value, ApiError> {
    let orgs = home::due(db, now_ms).await?;
    for org_id in &orgs {
        sync(env, org_id, WAKE_MS).await;
    }
    Ok(json!({ "orgs": orgs.len() }))
}

/// The hub's five-minute cron. This Worker looks whether anything waits; mostly nothing does.
pub async fn sync_scheduled(env: &Env) {
    let dev = env.var("DEV_FIXTURES").ok().map(|v| v.to_string());
    if !on(env, dev_fixtures_enabled(dev.as_deref())) {
        return;
    }
    if let Err(error) = ask(env, &json!({ "op": "sync" })).await {
        worker::console_log!("context sync: {}", error.message);
    }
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
/// - `search` (`org_id`, `thread_id`, `query`): the `context_search` tool's answer;
/// - `sync`: sends what still waits for knowledge-ops.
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
            "sync" => sync_due(&env, &db, now_ms).await,
            _ => Err(ApiError::invalid_request("no such op")),
        }
    }
    .await;
    respond(result, StatusCode::OK)
}

/// knowledge-ops over `fetch`. Tokens and answers are never logged.
struct FetchHome {
    base: String,
    timeout_ms: u64,
}

impl HomeHttp for FetchHome {
    async fn send(&self, token: &str, call: &Call) -> Result<(u16, Value), String> {
        let other = |error: worker::Error| error.to_string();
        let headers = Headers::new();
        headers
            .set("authorization", &format!("Bearer {token}"))
            .map_err(other)?;
        headers.set("accept", "application/json").map_err(other)?;
        headers.set("user-agent", "laelaps-hub").map_err(other)?;
        let mut init = RequestInit::new();
        init.with_method(match call.method {
            "POST" => Method::Post,
            "PATCH" => Method::Patch,
            _ => Method::Get,
        })
        // The token goes to this address and nowhere else.
        .with_redirect(worker::RequestRedirect::Manual);
        if let Some(body) = &call.body {
            headers
                .set("content-type", "application/json")
                .map_err(other)?;
            init.with_body(Some(JsValue::from_str(&body.to_string())));
        }
        init.with_headers(headers);
        let url = format!("{}{}", self.base.trim_end_matches('/'), call.path);
        let request = worker::Request::new_with_init(&url, &init).map_err(other)?;
        let abort = AbortController::default();
        let signal = abort.signal();
        let fetch = async {
            let mut response = Fetch::Request(request)
                .send_with_signal(&signal)
                .await
                .map_err(other)?;
            let status = response.status_code();
            let text = response.text().await.unwrap_or_default();
            Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
        };
        let timer = Delay::from(Duration::from_millis(self.timeout_ms));
        match select(pin!(fetch), pin!(timer)).await {
            Either::Left((answer, _)) => answer,
            Either::Right(_) => {
                abort.abort();
                Err("no answer in time".to_owned())
            }
        }
    }
}
