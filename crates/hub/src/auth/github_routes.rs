//! The GitHub sign-in routes (wasm32 only, M2-003i; the logic is in `github.rs`), served by the
//! A2A Worker and forwarded by the hub one path at a time (`a2a::forward`):
//!
//! | Route                                   | Auth                                                  |
//! | --------------------------------------- | ----------------------------------------------------- |
//! | `GET /v1/auth/options`                  | none; `{email, github}`: the sign-ins to offer here   |
//! | `GET /v1/auth/github/authorize?...`     | none; per-IP limited; `302` to GitHub                 |
//! | `POST /v1/auth/github/link`             | a member's session; per-IP limited; `{url}`           |
//! | `GET /auth/github/callback?code&state`  | none; GitHub's redirect, `302` to the app             |
//! | `POST /v1/auth/github/token`            | none for a sign-in code; a link code needs the session |
//!
//! Config on the A2A Worker: [`CLIENT_ID_VAR`] and [`CLIENT_SECRET_VAR`] (secrets, or vars
//! locally) and `HUB_PUBLIC_URL` (the hub's origin; default: the request's `Host`). Without the
//! client id or secret the GitHub routes are `503 not_configured`. The hub's `SIGNIN_EMAIL`
//! comes in [`SIGNIN_EMAIL_HEADER`], set by the hub's forward.

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{
        HeaderMap, HeaderValue, Method as HttpMethod, StatusCode,
        header::{AUTHORIZATION, CACHE_CONTROL, LOCATION, RETRY_AFTER},
    },
    response::{IntoResponse, Response},
    routing::any,
};
use worker::wasm_bindgen::JsValue;
use worker::{Env, Fetch, Headers, Method, RequestInit, RequestRedirect};

use super::github::{
    self, CALLBACK_PATH, CLIENT_ID_VAR, CLIENT_SECRET_VAR, GithubConfig, SIGNIN_EMAIL_HEADER,
    SigninHttp, TokenExchange,
};
use super::routes::{error_response, hub_origin};
use super::{authenticate, dev_fixtures_enabled};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::db::d1::D1;
use crate::devices::limits;
use crate::github::app::GithubResponse;
use crate::machines::routes::{database, read_body};
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::threads::ApiError;
use crate::worker::AppState;

const USER_AGENT: &str = "laelaps-hub";

/// The routes; merged into the A2A Worker's router by `worker.rs`.
pub fn github_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/options", any(signin))
        .route("/v1/auth/github/authorize", any(signin))
        .route("/v1/auth/github/link", any(signin))
        .route(CALLBACK_PATH, any(signin))
        .route("/v1/auth/github/token", any(signin))
}

fn now_ms() -> i64 {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

/// A secret, or a var (local runs), trimmed; empty is none.
fn configured(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .map(|secret| secret.to_string())
        .or_else(|_| env.var(name).map(|var| var.to_string()))
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn config(env: &Env, headers: &HeaderMap) -> Result<GithubConfig, ApiError> {
    GithubConfig::new(
        configured(env, CLIENT_ID_VAR).as_deref(),
        configured(env, CLIENT_SECRET_VAR).as_deref(),
        &hub_origin(env, headers),
        header(headers, SIGNIN_EMAIL_HEADER).as_deref(),
    )
}

fn request_id_of(headers: &HeaderMap) -> String {
    request_id(
        header(headers, REQUEST_ID_HEADER).as_deref(),
        worker::Date::now().as_millis(),
    )
}

/// The caller's session, if the request carries a valid one.
async fn caller(db: &D1<'_>, headers: &HeaderMap) -> Result<super::Principal, ApiError> {
    let dev = dev_fixtures_enabled(header(headers, DEV_FIXTURES_HEADER).as_deref());
    authenticate(db, header(headers, AUTHORIZATION.as_str()).as_deref(), dev).await
}

fn client_ip(headers: &HeaderMap) -> Option<String> {
    header(headers, "cf-connecting-ip")
}

/// The request's own origin: its URL's (the hub forwards the URL it was asked for), else as
/// `hub_origin` builds it from `Host` without `HUB_PUBLIC_URL`.
fn request_origin(uri: &axum::http::Uri, headers: &HeaderMap) -> String {
    if let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) {
        return format!("{scheme}://{authority}");
    }
    let host = header(headers, "host").unwrap_or_else(|| "localhost".to_owned());
    let local =
        host.starts_with("127.0.0.1") || host.starts_with("localhost") || host.starts_with("[::1]");
    format!("{}://{host}", if local { "http" } else { "https" })
}

/// A `302` that no cache or referrer may keep: the URL can carry a one-time code.
fn redirect(location: &str) -> Response {
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(LOCATION, value);
    }
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}

/// An error answer, with `Retry-After` when it is a rate limit.
fn refused(error: &ApiError) -> Response {
    let mut response = error_response(error);
    if let Some(seconds) = limits::retry_after(error)
        && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
    {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    response
}

/// One handler for the five routes (one axum handler keeps the A2A Worker's bundle small).
#[worker::send]
async fn signin(State(env): State<AppState>, req: Request) -> Response {
    let get = req.method() == HttpMethod::GET;
    match (get, req.uri().path()) {
        (true, "/v1/auth/options") => options(&env, req.uri(), req.headers()),
        (true, "/v1/auth/github/authorize") => match authorize(&env, &req).await {
            Ok(location) => redirect(&location),
            Err(error) => refused(&error),
        },
        (true, CALLBACK_PATH) => match callback(&env, &req).await {
            Ok(location) => redirect(&location),
            Err(error) => error_response(&error),
        },
        (false, "/v1/auth/github/link") if req.method() == HttpMethod::POST => {
            match link(&env, req).await {
                Ok(body) => (StatusCode::OK, Json(body)).into_response(),
                Err(error) => refused(&error),
            }
        }
        (false, "/v1/auth/github/token") if req.method() == HttpMethod::POST => {
            match token(&env, req).await {
                Ok((status, body)) => (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                    Json(body),
                )
                    .into_response(),
                Err(error) => error_response(&error),
            }
        }
        (_, path) => error_response(&ApiError::new(
            405,
            "method_not_allowed",
            format!("{path} does not take this method"),
        )),
    }
}

fn options(env: &Env, uri: &axum::http::Uri, headers: &HeaderMap) -> Response {
    let config = config(env, headers);
    // A name that is saved but empty reads as missing to `configured`; say which it is (never the
    // value): a pasted newline saved as the client secret looked exactly like no secret at all.
    let blank = |name: &str| {
        env.secret(name)
            .map(|secret| secret.to_string())
            .or_else(|_| env.var(name).map(|var| var.to_string()))
            .is_ok_and(|value| value.trim().is_empty())
    };
    let github = match &config {
        Err(_) if blank(CLIENT_ID_VAR) || blank(CLIENT_SECRET_VAR) => {
            Err((github::GithubOff::SecretBlank, None))
        }
        Err(_) => Err((github::GithubOff::NotConfigured, None)),
        Ok(config) if config.hub_origin != request_origin(uri, headers) => Err((
            github::GithubOff::OtherAddress,
            Some(config.hub_origin.as_str()),
        )),
        Ok(_) => Ok(()),
    };
    let mut response = Json(github::options(
        header(headers, SIGNIN_EMAIL_HEADER).as_deref(),
        github,
    ))
    .into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn authorize(env: &Env, req: &Request) -> Result<String, ApiError> {
    let config = config(env, req.headers())?;
    let query = github::parse_query(req.uri().query().unwrap_or(""));
    let database = database(env)?;
    let ip = client_ip(req.headers());
    github::authorize(
        &D1::new(&database),
        &config,
        &query,
        ip.as_deref(),
        now_ms(),
    )
    .await
}

async fn link(env: &Env, req: Request) -> Result<serde_json::Value, ApiError> {
    let config = config(env, req.headers())?;
    let (headers, body) = read_body(req).await?;
    let database = database(env)?;
    let db = D1::new(&database);
    let caller = caller(&db, &headers).await?;
    let ip = client_ip(&headers);
    github::link_start(&db, &config, &caller, &body, ip.as_deref(), now_ms()).await
}

async fn callback(env: &Env, req: &Request) -> Result<String, ApiError> {
    // The connected account's GitHub tokens are sealed with the master key (M6-001c).
    let keys = crate::secrets::routes::keyring(env).await.ok().flatten();
    let config = config(env, req.headers())?.with_keys(keys);
    let query = github::parse_query(req.uri().query().unwrap_or(""));
    let database = database(env)?;
    github::callback(&D1::new(&database), &config, &FetchGithub, &query, now_ms()).await
}

async fn token(env: &Env, req: Request) -> Result<(u16, serde_json::Value), ApiError> {
    // A code is only ever traded where the flow is configured.
    config(env, req.headers())?;
    let (headers, body) = read_body(req).await?;
    let database = database(env)?;
    let db = D1::new(&database);
    let caller = caller(&db, &headers).await.ok();
    github::redeem(
        &db,
        &body,
        caller.as_ref(),
        now_ms(),
        &request_id_of(&headers),
    )
    .await
}

// ---- GitHub over fetch -------------------------------------------------------------------------

/// GitHub over `fetch`, redirects not followed. Answers are never logged.
struct FetchGithub;

async fn send(url: &str, init: &RequestInit) -> Result<GithubResponse, String> {
    let other = |error: worker::Error| error.to_string();
    let request = worker::Request::new_with_init(url, init).map_err(other)?;
    let mut response = Fetch::Request(request).send().await.map_err(other)?;
    let status = response.status_code();
    let text = response.text().await.unwrap_or_default();
    let body = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    Ok(GithubResponse { status, body })
}

impl SigninHttp for FetchGithub {
    async fn exchange(&self, request: &TokenExchange) -> Result<GithubResponse, String> {
        let other = |error: worker::Error| error.to_string();
        let headers = Headers::new();
        headers.set("accept", "application/json").map_err(other)?;
        headers
            .set("content-type", "application/x-www-form-urlencoded")
            .map_err(other)?;
        headers.set("user-agent", USER_AGENT).map_err(other)?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_redirect(RequestRedirect::Manual)
            .with_body(Some(JsValue::from_str(&request.form())));
        send("https://github.com/login/oauth/access_token", &init).await
    }

    async fn get(&self, path: &str, access_token: &str) -> Result<GithubResponse, String> {
        let other = |error: worker::Error| error.to_string();
        let headers = Headers::new();
        headers
            .set("authorization", &format!("Bearer {access_token}"))
            .map_err(other)?;
        headers
            .set("accept", "application/vnd.github+json")
            .map_err(other)?;
        headers
            .set("x-github-api-version", "2022-11-28")
            .map_err(other)?;
        headers.set("user-agent", USER_AGENT).map_err(other)?;
        let mut init = RequestInit::new();
        init.with_method(Method::Get)
            .with_headers(headers)
            .with_redirect(RequestRedirect::Manual);
        send(&format!("https://api.github.com{path}"), &init).await
    }
}
