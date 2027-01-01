//! Workers glue for the hub (wasm32 only, M2-001): the axum `Router`, the `fetch` and `queue`
//! entries, the request-id and access-log middleware and the JSON 404.
//!
//! Patterns from `spikes/cf` (docs/spikes/cloudflare.md): `Env` is `!Send`, so it sits in a
//! `SendWrapper` as router state and every handler that awaits a JS future is marked
//! `#[worker::send]`. The router is rebuilt per request, which is cheap.
//!
//! Routes:
//!
//! - `GET /healthz`: build info (`{"name","version"}`).
//! - `GET /app`, `/app/...`: 308 to `/`, where the nsh app now is (static assets, M7-009b7); the
//!   app was under `/app/` before (M7-009a), so old bookmarks and installs still land on it.
//! - `/v1/threads/...` and `/v1/dev/threads/...`: the Thread DO routes (M2-008, `threads/routes.rs`).
//! - `/v1/machines/...` and `/v1/dev/machines/...`: the machine admin API and the runner tunnel to
//!   the Machine DO (M2B-002, `machines/routes.rs`).
//! - `/v1/attachments...`: the attachment create (session token) and the signed upload and content
//!   URLs (M2-009, `attachments/routes.rs`).
//! - `/v1/push/...`: Web Push subscriptions, prefs and the VAPID public key (M2-011,
//!   `notify/routes.rs`).
//! - `/v1/ui/profile...`: the person's UI profile, handed to the desk Worker
//!   (`a2a/forward.rs`, served by `uiprofile/routes.rs` there).
//! - `/v1/workspaces/{id}/runner...`: the workspace runner routes, handed on the same way (served by
//!   `workspace_do/routes.rs` there).
//! - anything else: `404` with the client-api.md §4 error body.
//!
//! Every response carries `x-request-id` and one JSON access-log line goes to the Workers console.

use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
#[cfg(feature = "worker")]
use tower_service::Service;
#[cfg(feature = "worker")]
use worker::{Context, HttpRequest, MessageBatch, ScheduleContext, ScheduledEvent, event};
use worker::{Env, send::SendWrapper};

use crate::router::{self, REQUEST_ID_HEADER};

/// Router state: the Worker bindings.
pub type AppState = SendWrapper<Env>;

/// Builds the request router. The middleware wraps every route and the fallback, so even a 404 gets a request id and an access-log line.
pub fn router(env: Env) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/app", get(app_redirect))
        .route("/app/", get(app_redirect))
        .route("/app/{*rest}", get(app_redirect))
        .merge(crate::auth::routes::auth_routes())
        .merge(crate::members::routes::member_routes())
        .merge(crate::presets::routes::preset_routes())
        .merge(crate::images::routes::image_routes())
        .merge(crate::backups::routes::backup_routes())
        .merge(crate::secrets::routes::secret_routes())
        .merge(crate::retention::routes::retention_routes())
        .merge(crate::threads::routes::thread_routes())
        .merge(crate::machines::routes::machine_routes())
        .merge(crate::devices::routes::device_routes())
        .merge(crate::attachments::routes::attachment_routes())
        .merge(crate::notify::routes::push_routes())
        .merge(crate::links::routes::link_routes())
        .merge(crate::workspace_do::dev::routes())
        .merge(crate::dev_fixtures::routes::routes())
        .merge(crate::fleet::routes::routes())
        .merge(crate::flows::routes::routes())
        .merge(crate::triggers::routes::trigger_routes())
        .merge(crate::a2a::forward::routes())
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(
            SendWrapper::new(env.clone()),
            observe,
        ))
        .with_state(SendWrapper::new(env))
}

/// The desk Worker's router (crates/desk-worker, APP-003): the apps that tasks built, the
/// UI profile, which needs nothing but the database, and the JSON 404. Like the A2A Worker's, it has no `observe` layer: the hub's already did that.
pub fn desk_router(env: Env) -> Router {
    Router::new()
        .merge(crate::apps::routes::app_routes())
        .merge(crate::uiprofile::routes::ui_routes())
        .fallback(not_found)
        .with_state(SendWrapper::new(env))
}

/// The A2A Worker's router (crates/a2a-worker, M2-004a): the A2A, agent registry,
/// workspace and GitHub sign-in (M2-003i) routes the hub forwards, and the JSON 404. No `observe` layer: the hub's already rate-limited, logged and counted the
/// request, and sets `x-request-id` on the answer.
pub fn a2a_router(env: Env) -> Router {
    Router::new()
        .merge(crate::a2a::routes::a2a_routes())
        .merge(crate::workspace_do::routes::workspace_routes())
        .merge(crate::checkpoints::routes::checkpoint_routes())
        .merge(crate::github::routes::link_routes())
        .merge(crate::auth::github_routes::github_routes())
        .merge(crate::github::accounts_routes::account_routes())
        .merge(crate::context::routes::context_routes())
        .merge(crate::ideas::routes::idea_routes())
        .merge(crate::ideas::agent_routes::agent_routes())
        .merge(crate::ideas::sketch_routes::sketch_routes())
        .fallback(not_found)
        .with_state(SendWrapper::new(env))
}

/// The HTTP entry point: every request goes through [`router`].
#[cfg(feature = "worker")]
#[event(fetch)]
async fn fetch(mut req: HttpRequest, env: Env, ctx: Context) -> worker::Result<Response<Body>> {
    // A handler that has work to finish after its answer (`waitUntil`) takes the context from here.
    req.extensions_mut().insert(std::sync::Arc::new(ctx));
    Ok(router(env).call(req).await?)
}

/// The Queue consumer for `sm-notify`: Web Push delivery (M2-011, `queues/notify.rs`).
#[cfg(feature = "worker")]
#[event(queue)]
async fn queue(
    batch: MessageBatch<serde_json::Value>,
    env: Env,
    _ctx: Context,
) -> worker::Result<()> {
    crate::queues_notify::consume(batch, &env).await
}

/// The Cron Trigger (wrangler.toml `[triggers]`): purges expired device pairings, email sign-in
/// tokens, invites and old attempt counters, old NOTIFY retry records (M2-011b) and attachments never uploaded (M2-009a), re-wraps org credentials during a master key rotation
/// (M2-002), prunes old thread events and terminal output (M2-012c), and reconciles the task index (M2-010a).
/// Every run also sweeps due flow schedules (M5C-013); the five-minute cron does only that, and
/// has the desk bring the list of who opens live apps in step (APP-010).
#[cfg(feature = "worker")]
#[event(scheduled)]
async fn scheduled(event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    crate::triggers::routes::sweep_scheduled(&env).await;
    // Somebody who joined opens live apps too (APP-010).
    crate::apps::routes::people_changed(&env).await;
    if event.cron() == crate::triggers::SWEEP_CRON {
        return;
    }
    crate::devices::routes::purge_scheduled(&env).await;
    purge_invites(&env).await;
    purge_subscribe_tickets(&env).await;
    purge_notify_settled(&env).await;
    crate::attachments::routes::sweep_scheduled(&env).await;
    crate::secrets::routes::rewrap_scheduled(&env).await;
    crate::retention::routes::sweep_scheduled(&env).await;
    crate::tasks::reconcile::run(&env).await;
}

#[cfg(feature = "worker")]
/// The cron trigger's purge of expired org invites (`members`).
async fn purge_invites(env: &Env) {
    let Ok(database) = env.d1("DB") else {
        worker::console_log!("invite purge failed: no D1 binding DB");
        return;
    };
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    let db = crate::db::d1::D1::new(&database);
    match crate::members::purge_expired_invites(&db, now_ms).await {
        Ok(deleted) => worker::console_log!("invite purge: {deleted} invites"),
        Err(error) => worker::console_log!("invite purge failed: {error}"),
    }
}

#[cfg(feature = "worker")]
/// The cron trigger's ticket purge (M2-008j): expired subscribe tickets and spent ones past their
/// grace (`auth/ticket.rs`).
async fn purge_subscribe_tickets(env: &Env) {
    let Ok(database) = env.d1("DB") else {
        worker::console_log!("subscribe ticket purge failed: no D1 binding DB");
        return;
    };
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    match crate::auth::ticket::purge(&crate::db::d1::D1::new(&database), now_ms).await {
        Ok(deleted) => worker::console_log!("subscribe ticket purge: {deleted} tickets"),
        Err(error) => worker::console_log!("subscribe ticket purge failed: {}", error.message),
    }
}

#[cfg(feature = "worker")]
/// The cron trigger's purge of retry records the NOTIFY queue left behind (M2-011b): a message
/// the queue gave up on keeps its `notify_settled` rows, so rows older than a day go.
async fn purge_notify_settled(env: &Env) {
    let Ok(database) = env.d1("DB") else {
        worker::console_log!("notify record purge failed: no D1 binding DB");
        return;
    };
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    let before = now_ms.saturating_sub(24 * 60 * 60 * 1000);
    let db = crate::db::d1::D1::new(&database);
    match crate::notify::store::purge_settled(&db, before).await {
        Ok(deleted) => worker::console_log!("notify record purge: {deleted} rows"),
        Err(error) => worker::console_log!("notify record purge failed: {error}"),
    }
}

/// The app was under `/app/` (M7-009a) and is at `/` now (M7-009b7): an old address, the page an
/// older install starts at included, lands on the app.
async fn app_redirect() -> axum::response::Response {
    axum::response::Response::builder()
        .status(308)
        .header("location", "/")
        .body(Body::empty())
        .unwrap_or_default()
}

async fn healthz() -> Json<serde_json::Value> {
    Json(router::health_body())
}

async fn not_found(method: Method, uri: Uri) -> Response {
    let message = format!("no route for {method} {}", uri.path());
    let body = router::api_error("not_found", &message);
    (StatusCode::NOT_FOUND, Json(body)).into_response()
}

/// Assigns the request id, times the request and writes the access-log line.
#[worker::send]
async fn observe(State(env): State<AppState>, req: Request, next: Next) -> Response {
    let started = worker::Date::now().as_millis();
    let method = req.method().to_string();
    // The whole path-and-query goes to `router::access_log`, which logs the path only.
    let path_and_query = req.uri().path_and_query().map_or_else(
        || req.uri().path().to_owned(),
        |value| value.as_str().to_owned(),
    );
    let path = req.uri().path().to_owned();
    let incoming = req
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let id = router::request_id(incoming.as_deref(), started);

    // M2-013: per-caller limits before any handler runs.
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let dev_fixtures = crate::auth::dev_fixtures_enabled(
        env.var("DEV_FIXTURES")
            .ok()
            .map(|var| var.to_string())
            .as_deref(),
    );
    let limited = crate::ratelimit::classify(
        &method,
        &path,
        header("authorization").as_deref(),
        header("cf-connecting-ip").as_deref(),
        dev_fixtures,
    );
    // M7-009b: with dev fixtures on, a page on a loopback origin may call the hub.
    let cors_origin =
        crate::cors::allowed_origin(header("origin").as_deref(), dev_fixtures).map(str::to_owned);
    if let Some(origin) = cors_origin.as_deref()
        && crate::cors::is_preflight(&method, header("access-control-request-method").as_deref())
    {
        let mut response = StatusCode::NO_CONTENT.into_response();
        let requested = header("access-control-request-headers");
        for (name, value) in crate::cors::preflight_headers(origin, requested.as_deref()) {
            if let Ok(value) = HeaderValue::from_str(&value) {
                response.headers_mut().insert(name, value);
            }
        }
        return response;
    }
    let mut refused = None;
    if let Some((limiter, key)) = limited
        && !crate::ratelimit::check(&env, limiter, key).await
    {
        refused = Some(limiter);
    }
    let mut response = match refused {
        Some(limiter) => {
            crate::telemetry::emit(&env, &crate::telemetry::rate_limited(limiter.name()));
            rate_limited()
        }
        None => next.run(req).await,
    };
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    if let Some(origin) = cors_origin.as_deref() {
        for (name, value) in crate::cors::response_headers(origin) {
            if let Ok(value) = HeaderValue::from_str(&value) {
                response.headers_mut().insert(name, value);
            }
        }
    }
    let status = response.status().as_u16();
    let elapsed = worker::Date::now().as_millis().saturating_sub(started);
    worker::console_log!(
        "{}",
        router::access_log(&id, &method, &path_and_query, status, elapsed)
    );
    crate::telemetry::emit(
        &env,
        &crate::telemetry::request(&method, &path, status, elapsed),
    );
    if let Some(point) = crate::telemetry::auth_failure(&path, status) {
        crate::telemetry::emit(&env, &point);
    }
    response
}

/// `429 rate_limited` (client-api.md §4) with `Retry-After`.
fn rate_limited() -> Response {
    let body = router::api_error("rate_limited", "too many requests; retry later");
    let mut response = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    if let Ok(value) = HeaderValue::from_str(&crate::ratelimit::RETRY_AFTER_SECONDS.to_string()) {
        response.headers_mut().insert("retry-after", value);
    }
    response
}
