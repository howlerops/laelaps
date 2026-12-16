//! The backup routes (wasm32 only): D1, the `BACKUPS` bucket and the Thread DOs behind the logic
//! in `mod.rs`.

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::Value;
use worker::{Env, Method, RequestInit};

use super::{BACKUPS_BINDING, Ctx, Threads};
use crate::attachments::routes::R2;
use crate::auth::dev_fixtures_enabled;
use crate::auth::routes::error_response;
use crate::auth::service::parse_body;
use crate::db::d1::D1;
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 16 * 1024;

/// The Thread DO binding (wrangler.toml `[[durable_objects.bindings]]`).
const THREAD_BINDING: &str = "THREAD";

/// The backup routes; merged into the Worker router by `worker.rs`.
pub fn backup_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/backups", get(run).post(run))
        .route("/v1/backups/{backup_id}", get(run))
        .route("/v1/backups/{backup_id}/continue", post(run))
        .route("/v1/backups/{backup_id}/restore", post(run))
}

/// One handler for all of them: [`super::gate`] picks the policy from the method and path.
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
        let (caller, policy) = super::gate(&db, authorization, dev, &method, &path).await?;
        let blobs = env.bucket(BACKUPS_BINDING).map(R2).map_err(|error| {
            ApiError::internal(format!("R2 binding {BACKUPS_BINDING}: {error}"))
        })?;
        let threads = DoThreads(&env);
        let request_id = request_id_of(&parts.headers);
        let ctx = Ctx {
            db: &db,
            blobs: &blobs,
            threads: &threads,
            now_ms: i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX),
            request_id: &request_id,
        };
        super::handle(&ctx, &caller, &policy, &method, &path, &body).await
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

/// The Thread DOs, called the way the Worker's thread routes forward to them (after the gate).
struct DoThreads<'a>(&'a Env);

impl DoThreads<'_> {
    async fn call(
        &self,
        thread_id: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<worker::Response, ApiError> {
        let internal = |error: worker::Error| ApiError::internal(format!("Thread DO: {error}"));
        let namespace = self.0.durable_object(THREAD_BINDING).map_err(internal)?;
        let stub = namespace
            .id_from_name(thread_id)
            .and_then(|id| id.get_stub())
            .map_err(internal)?;
        let mut init = RequestInit::new();
        init.with_method(method);
        if let Some(body) = body {
            init.with_body(Some(body.to_string().into()));
        }
        let request = worker::Request::new_with_init(&format!("https://thread{path}"), &init)
            .map_err(internal)?;
        stub.fetch_with_request(request).await.map_err(internal)
    }
}

impl Threads for DoThreads<'_> {
    async fn info(&self, thread_id: &str) -> Result<Option<Value>, ApiError> {
        let mut response = self
            .call(
                thread_id,
                Method::Get,
                &format!("/v1/threads/{thread_id}"),
                None,
            )
            .await?;
        match response.status_code() {
            200 => response
                .json()
                .await
                .map(Some)
                .map_err(|error| ApiError::internal(format!("thread info: {error}"))),
            404 => Ok(None),
            status => Err(ApiError::internal(format!(
                "thread info of {thread_id} answered {status}"
            ))),
        }
    }

    async fn export(&self, thread_id: &str) -> Result<Option<String>, ApiError> {
        let mut response = self
            .call(
                thread_id,
                Method::Get,
                &format!("/v1/threads/{thread_id}/export"),
                None,
            )
            .await?;
        match response.status_code() {
            200 => response
                .text()
                .await
                .map(Some)
                .map_err(|error| ApiError::internal(format!("thread export: {error}"))),
            404 => Ok(None),
            status => Err(ApiError::internal(format!(
                "thread export of {thread_id} answered {status}"
            ))),
        }
    }

    async fn floor(&self, thread_id: &str) -> Result<Option<Value>, ApiError> {
        let mut response = self
            .call(
                thread_id,
                Method::Get,
                &format!("/internal/threads/{thread_id}/floor"),
                None,
            )
            .await?;
        match response.status_code() {
            200 => response
                .json()
                .await
                .map(Some)
                .map_err(|error| ApiError::internal(format!("thread floor: {error}"))),
            404 => Ok(None),
            status => Err(ApiError::internal(format!(
                "thread floor answered {status}"
            ))),
        }
    }

    async fn import(&self, thread_id: &str, body: &Value) -> Result<(u16, Value), ApiError> {
        let mut response = self
            .call(
                thread_id,
                Method::Post,
                &format!("/internal/threads/{thread_id}/import"),
                Some(body),
            )
            .await?;
        let status = response.status_code();
        let answer = response.json().await.unwrap_or(Value::Null);
        Ok((status, answer))
    }
}
