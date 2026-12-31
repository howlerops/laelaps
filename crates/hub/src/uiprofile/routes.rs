//! The UI profile routes (wasm32 only); the logic is in `mod.rs`.

use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{AUTHORIZATION, CACHE_CONTROL, ETAG, IF_MATCH, IF_NONE_MATCH},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};

use super::{MAX_PROFILE_BYTES, Reply};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::routes::error_response;
use crate::auth::{authenticate, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::threads::ApiError;
use crate::worker::AppState;

/// Bodies up to twice the limit are read, so an oversized profile gets the `413` with its
/// size; beyond that the body is refused unread.
const READ_LIMIT: usize = 2 * MAX_PROFILE_BYTES;

/// The UI profile routes, served by the desk Worker (`worker::desk_router`; the hub forwards them,
/// `a2a::forward`, to keep its own bundle under budget). (The schemas at
/// `/v1/ui/schema/` are static assets and never reach the Worker.)
pub fn ui_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/ui/profile", get(run).put(run).delete(run))
        .route("/v1/ui/profile/check", post(run))
}

fn header(headers: &HeaderMap, name: impl axum::http::header::AsHeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let method = req.method().to_string();
        let path = req.uri().path().to_owned();
        let (parts, body) = req.into_parts();
        let database = env
            .d1("DB")
            .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))?;
        let db = D1::new(&database);
        // Served by the desk Worker: the hub forwards these requests and says whether its dev
        // fixtures are on (`a2a::forward`).
        let dev = dev_fixtures_enabled(header(&parts.headers, DEV_FIXTURES_HEADER).as_deref());
        let caller =
            authenticate(&db, header(&parts.headers, AUTHORIZATION).as_deref(), dev).await?;
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        if method == "GET" {
            return super::get(
                &db,
                &caller,
                header(&parts.headers, IF_NONE_MATCH).as_deref(),
            )
            .await;
        }
        if method == "DELETE" {
            return super::delete(&db, &caller).await;
        }
        // PUT and check are limited before this, in `worker::observe` (`RATE_LIMIT_UI_PROFILE`).
        let bytes = axum::body::to_bytes(body, READ_LIMIT).await.map_err(|_| {
            ApiError::new(
                413,
                "too_large",
                format!("the UI profile is over {MAX_PROFILE_BYTES} bytes (256 KB)"),
            )
        })?;
        if path.ends_with("/check") {
            Ok(super::check(&bytes))
        } else {
            super::put(
                &db,
                &caller,
                &bytes,
                header(&parts.headers, IF_MATCH).as_deref(),
                now,
            )
            .await
        }
    }
    .await;
    match result {
        Ok(reply) => respond(reply),
        Err(error) => error_response(&error),
    }
}

fn respond(reply: Reply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::OK);
    let mut response = match reply.body {
        Some(body) => (status, Json(body)).into_response(),
        None => (status, Body::empty()).into_response(),
    };
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    if let Some(etag) = reply.etag
        && let Ok(value) = HeaderValue::from_str(&format!("\"{etag}\""))
    {
        headers.insert(ETAG, value);
    }
    response
}
