//! The org credential routes (wasm32 only) and the master key lookup; the logic is in `mod.rs`.

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde_json::Value;
use worker::Env;

use super::envelope::{Keyring, MasterKey};
use super::{MASTER_KEY_STORE_BINDING, MASTER_KEY_VAR, PREVIOUS_KEY_VAR};
use crate::auth::dev_fixtures_enabled;
use crate::auth::routes::error_response;
use crate::auth::service::parse_body;
use crate::db::d1::D1;
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 16 * 1024;

/// The credential routes; merged into the Worker router by `worker.rs`.
pub fn secret_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/secrets", get(run))
        .route("/v1/secrets/{name}", put(run).delete(run))
        .route("/v1/secrets/{name}/test", post(run))
}

/// One configured key: a Worker secret, or (local dev) a var. Never logged.
fn configured(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .map(|secret| secret.to_string())
        .or_else(|_| env.var(name).map(|var| var.to_string()))
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// The master keys: the Secrets Store binding `MASTER_KEY_STORE` when it is bound, else the
/// Worker secret `MASTER_KEY`; `MASTER_KEY_PREVIOUS` during a rotation. `Ok(None)` when no
/// current key is configured; a key that does not parse is an error (never silently skipped).
pub async fn keyring(env: &Env) -> Result<Option<Keyring>, ApiError> {
    let parse = |text: &str, which: &str| {
        MasterKey::parse(text)
            .map_err(|error| ApiError::new(503, "not_configured", format!("{which}: {error}")))
    };
    let from_store = match env.secret_store(MASTER_KEY_STORE_BINDING) {
        Ok(store) => store.get().await.map_err(|error| {
            ApiError::internal(format!("Secrets Store {MASTER_KEY_STORE_BINDING}: {error}"))
        })?,
        Err(_) => None,
    };
    let Some(current) = from_store.or_else(|| configured(env, MASTER_KEY_VAR)) else {
        return Ok(None);
    };
    let current = parse(&current, MASTER_KEY_VAR)?;
    let previous = configured(env, PREVIOUS_KEY_VAR)
        .map(|text| parse(&text, PREVIOUS_KEY_VAR))
        .transpose()?;
    Ok(Some(Keyring { current, previous }))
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
        let keys = keyring(&env).await?;
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        super::handle(
            &db,
            keys.as_ref(),
            &caller,
            &policy,
            &method,
            &body,
            now,
            &request_id_of(&parts.headers),
        )
        .await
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

/// The cron step of a master key rotation (docs/ops/secrets.md): while `MASTER_KEY_PREVIOUS` is
/// set, re-wraps a batch of rows under the current key and logs how many are left.
pub async fn rewrap_scheduled(env: &Env) {
    let result = async {
        let Some(keys) = keyring(env).await? else {
            return Ok(None);
        };
        if keys.previous.is_none() {
            return Ok(None);
        }
        let database = env
            .d1("DB")
            .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))?;
        super::rewrap_batch(&D1::new(&database), &keys)
            .await
            .map(Some)
    }
    .await;
    match result {
        Ok(Some((done, left))) => worker::console_log!(
            "org secret rewrap: {done} re-wrapped, {left} not openable with a configured key"
        ),
        Ok(None) => {}
        Err(error) => worker::console_log!("org secret rewrap failed: {}", error.message),
    }
}
