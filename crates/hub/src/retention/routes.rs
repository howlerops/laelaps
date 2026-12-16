//! The retention routes and the cron step (wasm32 only); the logic is in `mod.rs`.

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use worker::{Env, Method, RequestInit};

use super::Pruner;
use crate::auth::dev_fixtures_enabled;
use crate::auth::routes::error_response;
use crate::auth::service::parse_body;
use crate::db::d1::D1;
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 4 * 1024;
const THREAD_BINDING: &str = "THREAD";

/// The retention routes; merged into the Worker router by `worker.rs`.
pub fn retention_routes() -> Router<AppState> {
    Router::new().route("/v1/retention", get(run).put(run))
}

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
        let (caller, _policy) = super::gate(&db, authorization, dev, &method, &path).await?;
        super::handle(&db, &caller, &method, &body, &request_id_of(&parts.headers)).await
    }
    .await;
    match result {
        Ok((status, body)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
            Json(body),
        )
            .into_response(),
        Err(error) => error_response(&error),
    }
}

fn request_id_of(headers: &HeaderMap) -> String {
    let incoming = headers
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok());
    request_id(incoming, worker::Date::now().as_millis())
}

/// The Thread DOs' internal prune route.
struct DoPruner<'a>(&'a Env);

impl Pruner for DoPruner<'_> {
    async fn prune(
        &self,
        thread_id: &str,
        events_ttl_ms: u64,
        terminal_ttl_ms: u64,
    ) -> Result<(u16, Value), ApiError> {
        let internal = |error: worker::Error| ApiError::internal(format!("Thread DO: {error}"));
        let namespace = self.0.durable_object(THREAD_BINDING).map_err(internal)?;
        let stub = namespace
            .id_from_name(thread_id)
            .and_then(|id| id.get_stub())
            .map_err(internal)?;
        let body = json!({ "events_ttl_ms": events_ttl_ms, "terminal_ttl_ms": terminal_ttl_ms });
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_body(Some(body.to_string().into()));
        let request = worker::Request::new_with_init(
            &format!("https://thread/internal/threads/{thread_id}/prune"),
            &init,
        )
        .map_err(internal)?;
        let mut response = stub.fetch_with_request(request).await.map_err(internal)?;
        let status = response.status_code();
        let answer = response.json().await.unwrap_or(Value::Null);
        Ok((status, answer))
    }
}

/// The hourly cron step: one page of the retention sweep.
pub async fn sweep_scheduled(env: &Env) {
    let result = async {
        let database = env
            .d1("DB")
            .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))?;
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        super::sweep_page(&D1::new(&database), &DoPruner(env), now).await
    }
    .await;
    match result {
        Ok(report) => worker::console_log!(
            "retention sweep: {} threads, {} events pruned, {} terminal outputs cleared, {} failed{}",
            report.threads,
            report.pruned_events,
            report.cleared_terminal,
            report.failed,
            if report.wrapped { ", lap done" } else { "" }
        ),
        Err(error) => worker::console_log!("retention sweep failed: {}", error.message),
    }
}
