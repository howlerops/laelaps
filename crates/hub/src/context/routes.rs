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
use super::{Change, on};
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
/// The cron's call (`sync_scheduled`), over the hub's service binding.
const SYNC_PATH: &str = "/internal/context/sync";

pub fn context_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/context", any(run))
        .route("/v1/context/{*rest}", any(run))
        .route("/v1/threads/{thread_id}/context", any(run))
        .route(SYNC_PATH, post(sync_due))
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
                home::status(&db, &caller, keys.is_some()).await
            }
            ("PUT", ["context", "home"]) => {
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
            http: &FetchHome {
                base: var(home::URL_VAR).unwrap_or_else(|| home::DEFAULT_URL.to_owned()),
                timeout_ms,
            },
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

/// `POST /internal/context/sync`: sends what still waits in every org. Only the hub's cron
/// reaches it: this Worker has no public URL and the hub forwards no `/internal` path.
#[worker::send]
async fn sync_due(State(env): State<AppState>) -> Response {
    let result = async {
        let database = database(&env)?;
        let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        let orgs = home::due(&D1::new(&database), now_ms).await?;
        for org_id in &orgs {
            sync(&env, org_id, WAKE_MS).await;
        }
        Ok(json!({ "orgs": orgs.len() }))
    }
    .await;
    respond(result, StatusCode::OK)
}

/// The hub's five-minute cron: asks the A2A Worker to send what still waits, and only then.
pub async fn sync_scheduled(env: &Env) {
    let Ok(database) = database(env) else { return };
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    match home::due(&D1::new(&database), now_ms).await {
        Ok(orgs) if orgs.is_empty() => return,
        Ok(_) => {}
        Err(error) => return worker::console_log!("context sync: {}", error.message),
    }
    let asked = async {
        let mut init = RequestInit::new();
        init.with_method(Method::Post);
        env.service(crate::a2a::forward::A2A_BINDING)?
            .fetch(format!("https://a2a.internal{SYNC_PATH}"), Some(init))
            .await
    }
    .await;
    if let Err(error) = asked {
        worker::console_log!("context sync: {error}");
    }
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
