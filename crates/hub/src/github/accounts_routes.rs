//! The connected GitHub accounts' routes (wasm32 only, M6-001c; the logic is in `accounts.rs`),
//! served by the A2A Worker and forwarded by the hub (`a2a::forward`, `/v1/github/{*rest}`):
//!
//! | Route                                 | Auth                                                 |
//! | ------------------------------------- | ---------------------------------------------------- |
//! | `GET /v1/github/accounts`             | a member's session: their accounts, the install URL  |
//! | `DELETE /v1/github/accounts/{id}`     | a member's session: their own account only           |
//! | `GET /v1/github/repos`                | a member's session: the repos their accounts reach   |
//! | `POST /v1/github/repos`               | a member's session: a new private repo (`new_repo`)  |
//! | `GET /v1/github/branches?repo=o/n`    | a member's session: that repo's branches             |
//! | `GET /v1/github/users/{login}`        | an admin's session: who that is, for an invite       |
//! | `GET /v1/threads/{id}/pulls`          | a member's session: the task's pull requests (`pulls`) |
//! | `POST /v1/threads/{id}/pulls/merge`   | a member's session: merges one, as themselves        |
//!
//! Config on the A2A Worker: the master key (as the org credentials, `secrets::routes::keyring`),
//! the GitHub App's client id and secret (`auth::github`, for refreshes and revokes), and the
//! app's slug ([`SLUG_VAR`], else `GET /app` with the app's JWT, kept for the isolate's life).

use std::cell::RefCell;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, Method as HttpMethod, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::any,
};
use serde_json::Value;
use worker::wasm_bindgen::JsValue;
use worker::{Env, Fetch, Headers, Method, RequestInit, RequestRedirect};

use super::accounts::{self, AccountsHttp, Call, Linked, OauthClient, SLUG_VAR};
use super::app::GithubResponse;
use super::{new_repo, pulls};
use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::github::{CLIENT_ID_VAR, CLIENT_SECRET_VAR, parse_query};
use crate::auth::{authenticate, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::machines::routes::{database, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

const USER_AGENT: &str = "laelaps-hub";

/// The routes; merged into the A2A Worker's router by `worker.rs`.
pub fn account_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/github/accounts", any(run))
        .route("/v1/github/accounts/{id}", any(run))
        .route("/v1/github/repos", any(run))
        .route("/v1/github/branches", any(run))
        .route("/v1/github/users/{login}", any(run))
        .route("/v1/threads/{thread_id}/pulls", any(run))
        .route("/v1/threads/{thread_id}/pulls/merge", any(run))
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

/// The GitHub App's OAuth client, when the Worker has its id and secret.
pub fn client(env: &Env) -> Option<OauthClient> {
    OauthClient::new(
        configured(env, CLIENT_ID_VAR).as_deref(),
        configured(env, CLIENT_SECRET_VAR).as_deref(),
    )
}

thread_local! {
    /// The app's slug, once `GET /app` gave it (an isolate serves one app).
    static SLUG: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Where a person installs the app on another account or org: from [`SLUG_VAR`], else the slug
/// `GET /app` gives. `None` when neither is known.
async fn install_url(env: &Env) -> Option<String> {
    if let Some(slug) = configured(env, SLUG_VAR) {
        return accounts::install_url(&slug);
    }
    if let Some(slug) = SLUG.with(|s| s.borrow().clone()) {
        return accounts::install_url(&slug);
    }
    let app = super::app_worker::from_env(env);
    let slug = app
        .slug(u64::try_from(now_ms()).unwrap_or_default())
        .await?;
    SLUG.with(|s| *s.borrow_mut() = Some(slug.clone()));
    accounts::install_url(&slug)
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn json_body(body: axum::body::Body) -> Result<Value, ApiError> {
    let bytes = axum::body::to_bytes(body, 4096).await.ok();
    bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| ApiError::invalid_request("the body is JSON"))
}

fn no_method(path: &str) -> ApiError {
    let words = format!("{path} does not take this method");
    ApiError::new(405, "method_not_allowed", words)
}

/// One handler for all of them (one axum handler keeps the bundle small).
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = parse_query(req.uri().query().unwrap_or(""));
    let headers = req.headers().clone();
    let body = req.into_body();
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
        let caller = authenticate(
            &db,
            header(&headers, AUTHORIZATION.as_str()).as_deref(),
            dev,
        )
        .await?;
        let keys = crate::secrets::routes::keyring(&env).await.ok().flatten();
        let client = client(&env);
        let linked = Linked {
            db: &db,
            keys: keys.as_ref(),
            client: client.as_ref(),
            http: &FetchAccounts,
        };
        let now = now_ms();
        let account_id = path.strip_prefix("/v1/github/accounts/");
        match (method.clone(), path.as_str(), account_id) {
            (HttpMethod::GET, "/v1/github/accounts", _) => {
                let url = install_url(&env).await;
                accounts::list_accounts(&db, keys.as_ref(), &caller, url.as_deref(), now).await
            }
            (HttpMethod::DELETE, _, Some(id)) if !id.is_empty() && !id.contains('/') => {
                accounts::delete_account(&linked, &caller, id, &request_id_of(&headers)).await
            }
            (HttpMethod::GET, "/v1/github/repos", _) => {
                let url = install_url(&env).await;
                accounts::list_repos(&linked, &caller, url.as_deref(), now).await
            }
            (HttpMethod::POST, "/v1/github/repos", _) => {
                let body = json_body(body).await?;
                let what = new_repo::Wanted {
                    owner: body["owner"].as_str().unwrap_or_default(),
                    title: body["title"].as_str().unwrap_or_default(),
                };
                let app = super::app_worker::from_env(&env);
                new_repo::make(&linked, app.as_ref(), &caller, what, now).await
            }
            (HttpMethod::GET, "/v1/github/branches", _) => {
                let repo = query
                    .iter()
                    .find(|(k, _)| k == "repo")
                    .map(|(_, v)| v.as_str())
                    .unwrap_or_default();
                accounts::branches(&linked, &caller, repo, now).await
            }
            (HttpMethod::GET, _, _) if let Some(login) = path.strip_prefix("/v1/github/users/") => {
                accounts::person(&linked, &caller, login, now).await
            }
            _ if let Some(rest) = path.strip_prefix("/v1/threads/") => {
                let (thread_id, what) = rest.split_once('/').unwrap_or_default();
                match (method.clone(), what) {
                    (HttpMethod::GET, "pulls") => {
                        pulls::list(&linked, &caller, thread_id, now).await
                    }
                    (HttpMethod::POST, "pulls/merge") => {
                        let body = json_body(body).await?;
                        let what = pulls::Merge {
                            thread_id,
                            repo: body["repo"].as_str().unwrap_or_default(),
                            number: body["number"].as_i64().unwrap_or_default(),
                            head: body["head"].as_str().unwrap_or_default(),
                        };
                        pulls::merge(&linked, &caller, what, now).await
                    }
                    _ => Err(no_method(&path)),
                }
            }
            _ => Err(no_method(&path)),
        }
    }
    .await;
    respond(result, StatusCode::OK)
}

// ---- GitHub over fetch -------------------------------------------------------------------------

/// GitHub over `fetch`, redirects not followed. Answers are never logged.
pub struct FetchAccounts;

impl AccountsHttp for FetchAccounts {
    async fn send(&self, call: Call<'_>) -> Result<GithubResponse, String> {
        let other = |error: worker::Error| error.to_string();
        let headers = Headers::new();
        headers.set("user-agent", USER_AGENT).map_err(other)?;
        let mut init = RequestInit::new();
        init.with_redirect(RequestRedirect::Manual);
        let url = match call {
            Call::Get { path, token } => {
                headers
                    .set("authorization", &format!("Bearer {token}"))
                    .map_err(other)?;
                headers
                    .set("accept", "application/vnd.github+json")
                    .map_err(other)?;
                headers
                    .set("x-github-api-version", "2022-11-28")
                    .map_err(other)?;
                init.with_method(Method::Get);
                format!("https://api.github.com{path}")
            }
            Call::Change {
                method,
                path,
                token,
                body,
            } => {
                for (name, value) in [
                    ("authorization", format!("Bearer {token}")),
                    ("accept", "application/vnd.github+json".to_owned()),
                    ("x-github-api-version", "2022-11-28".to_owned()),
                    ("content-type", "application/json".to_owned()),
                ] {
                    headers.set(name, &value).map_err(other)?;
                }
                init.with_method(Method::from(method.to_owned()))
                    .with_body(Some(JsValue::from_str(&body.to_string())));
                format!("https://api.github.com{path}")
            }
            Call::Refresh { .. } => {
                headers.set("accept", "application/json").map_err(other)?;
                headers
                    .set("content-type", "application/x-www-form-urlencoded")
                    .map_err(other)?;
                init.with_method(Method::Post)
                    .with_body(Some(JsValue::from_str(&call.refresh_form())));
                "https://github.com/login/oauth/access_token".to_owned()
            }
            Call::Revoke {
                client,
                access_token,
            } => {
                headers
                    .set("authorization", &client.basic_auth())
                    .map_err(other)?;
                headers
                    .set("accept", "application/vnd.github+json")
                    .map_err(other)?;
                headers
                    .set("x-github-api-version", "2022-11-28")
                    .map_err(other)?;
                headers
                    .set("content-type", "application/json")
                    .map_err(other)?;
                let body = serde_json::json!({ "access_token": access_token }).to_string();
                init.with_method(Method::Delete)
                    .with_body(Some(JsValue::from_str(&body)));
                format!(
                    "https://api.github.com/applications/{}/token",
                    crate::auth::github::pct_encode(&client.id)
                )
            }
        };
        init.with_headers(headers);
        let request = worker::Request::new_with_init(&url, &init).map_err(other)?;
        let mut response = Fetch::Request(request).send().await.map_err(other)?;
        let status = response.status_code();
        let text = response.text().await.unwrap_or_default();
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(GithubResponse { status, body })
    }
}
