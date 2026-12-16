//! The flow trigger routes and the schedule sweep (wasm32 only); the logic is in `mod.rs`.

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde_json::{Value, json};
use worker::{Env, Method};

use super::{FlowRuns, gate, handle, sweep, webhook};
use crate::auth::dev_fixtures_enabled;
use crate::auth::routes::error_response;
use crate::auth::service::parse_body;
use crate::db::d1::D1;
use crate::flows::FLOW_BINDING;
use crate::machines::internal::call;
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::secrets::routes::keyring;
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 128 * 1024;
/// GitHub caps payloads at 25 MB; the events a trigger reads are far smaller.
const MAX_HOOK_BYTES: usize = 1024 * 1024;

/// The trigger routes and the GitHub webhook; merged into the Worker router by `worker.rs`.
pub fn trigger_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/triggers", get(run))
        .route("/v1/triggers/{name}", put(run).delete(run))
        .route("/v1/triggers/{name}/run", post(run))
        .route("/v1/hooks/github/{trigger_id}", post(hook))
}

/// Flow runs on the Flow Durable Object.
struct FlowDo<'a>(&'a Env);

impl FlowRuns for FlowDo<'_> {
    async fn start(
        &self,
        org_id: &str,
        run_id: &str,
        flow: &str,
        inputs: &Value,
    ) -> Result<(), ApiError> {
        let body = json!({ "flow": flow, "inputs": inputs, "org_id": org_id });
        let (status, text) = call(
            self.0,
            FLOW_BINDING,
            run_id,
            Method::Post,
            &format!("/internal/flows/{run_id}/start"),
            Some(&body),
        )
        .await
        .map_err(|error| ApiError::internal(format!("flow run: {error}")))?;
        match status {
            200..=299 => Ok(()),
            400..=499 => {
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|body| {
                        body.get("message")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or(text);
                Err(ApiError::invalid_request(format!(
                    "the flow did not start: {message}"
                )))
            }
            _ => Err(ApiError::internal(format!("flow run: status {status}"))),
        }
    }

    async fn is_active(&self, run_id: &str) -> Result<bool, ApiError> {
        if !crate::flows::is_valid_run_id(run_id) {
            return Ok(false);
        }
        let (status, text) = call(
            self.0,
            FLOW_BINDING,
            run_id,
            Method::Get,
            &format!("/internal/flows/{run_id}"),
            None,
        )
        .await
        .map_err(|error| ApiError::internal(format!("flow run: {error}")))?;
        if status == 404 {
            return Ok(false);
        }
        let state: Value = serde_json::from_str(&text)
            .map_err(|_| ApiError::internal("flow run: the state is not JSON"))?;
        Ok(matches!(
            state.get("status").and_then(Value::as_str),
            Some("running" | "paused")
        ))
    }
}

fn now_ms() -> i64 {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

fn reply(result: Result<(u16, Value), ApiError>) -> Response {
    match result {
        Ok((status, body)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
            Json(body),
        )
            .into_response(),
        Err(error) => error_response(&error),
    }
}

/// One handler for the trigger routes: [`super::gate`] picks the policy from the method and path.
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let method = req.method().to_string();
        let path = req.uri().path().to_owned();
        let (parts, body) = req.into_parts();
        let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
            .await
            .map_err(|_| ApiError::invalid_request("request body is too large or unreadable"))?;
        let body: Value = parse_body(&bytes)?;
        let database = env
            .d1("DB")
            .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))?;
        let db = D1::new(&database);
        let dev = dev_fixtures_enabled(
            env.var("DEV_FIXTURES")
                .ok()
                .map(|v| v.to_string())
                .as_deref(),
        );
        let authorization = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        let (caller, policy) = gate(&db, authorization, dev, &method, &path).await?;
        let keys = keyring(&env).await?;
        handle(
            &db,
            keys.as_ref(),
            &FlowDo(&env),
            &caller,
            &policy,
            &method,
            &body,
            now_ms(),
            &request_id_of(&parts.headers),
        )
        .await
    }
    .await;
    reply(result)
}

/// `POST /v1/hooks/github/{trigger_id}`: no session; the signature is the check.
#[worker::send]
async fn hook(
    State(env): State<AppState>,
    Path(trigger_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let (parts, body) = req.into_parts();
        let bytes = axum::body::to_bytes(body, MAX_HOOK_BYTES)
            .await
            .map_err(|_| ApiError::new(413, "too_large", "the delivery is over 1 MiB"))?;
        let header = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        };
        let database = env
            .d1("DB")
            .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))?;
        let keys = keyring(&env).await?;
        webhook(
            &D1::new(&database),
            keys.as_ref(),
            &FlowDo(&env),
            &trigger_id,
            header("x-github-event").as_deref(),
            header("x-github-delivery").as_deref(),
            header("x-hub-signature-256").as_deref(),
            &bytes,
            now_ms(),
        )
        .await
    }
    .await;
    reply(result)
}

/// The Cron Trigger's schedule sweep (every five minutes, [`super::SWEEP_CRON`]).
pub async fn sweep_scheduled(env: &Env) {
    let Ok(database) = env.d1("DB") else {
        worker::console_log!("flow trigger sweep failed: no D1 binding DB");
        return;
    };
    let keys = match keyring(env).await {
        Ok(keys) => keys,
        Err(error) => {
            worker::console_log!("flow trigger sweep: no master key: {}", error.message);
            None
        }
    };
    match sweep(&D1::new(&database), keys.as_ref(), &FlowDo(env), now_ms()).await {
        Ok(swept) => worker::console_log!(
            "flow trigger sweep: {} started, {} skipped, {} failed, {} rewrapped, {} fires purged",
            swept.started,
            swept.skipped,
            swept.failed,
            swept.rewrapped,
            swept.purged
        ),
        Err(error) => worker::console_log!("flow trigger sweep failed: {}", error.message),
    }
}

fn request_id_of(headers: &HeaderMap) -> String {
    let incoming = headers
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok());
    request_id(incoming, worker::Date::now().as_millis())
}
