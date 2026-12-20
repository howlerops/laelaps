//! The GitHub App on the Worker (wasm32 only, M6-001b): RS256 through WebCrypto
//! (`crypto.subtle.importKey("pkcs8", …)` and `sign("RSASSA-PKCS1-v1_5", …)`), the GitHub API
//! through `fetch`, and the configuration read from the A2A Worker's env.

use serde_json::Value;
use worker::js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::wasm_bindgen_futures::JsFuture;
use worker::{Env, Fetch, Headers, Method, Request, RequestInit, RequestRedirect};

use super::app::{
    API_BASE, APP_ID_VAR, AppKey, AppTokens, GithubApp, GithubHttp, GithubRequest, GithubResponse,
    PRIVATE_KEY_SECRET, Rs256, Unconfigured,
};

/// RS256 with the runtime's WebCrypto.
pub struct WebCrypto;

fn js_error(value: JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            Reflect::get(&value, &JsValue::from_str("message"))
                .ok()
                .and_then(|m| m.as_string())
        })
        .unwrap_or_else(|| "WebCrypto failed".to_owned())
}

fn method(target: &JsValue, name: &str) -> Result<Function, String> {
    Reflect::get(target, &JsValue::from_str(name))
        .map_err(js_error)?
        .dyn_into::<Function>()
        .map_err(|_| format!("crypto.subtle.{name} is not available"))
}

async fn settle(promise: JsValue) -> Result<JsValue, String> {
    let promise = promise
        .dyn_into::<Promise>()
        .map_err(|_| "WebCrypto did not answer with a promise".to_owned())?;
    JsFuture::from(promise).await.map_err(js_error)
}

impl Rs256 for WebCrypto {
    async fn sign(&self, pkcs8_der: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
        let crypto = Reflect::get(&worker::js_sys::global(), &JsValue::from_str("crypto"))
            .map_err(js_error)?;
        let subtle = Reflect::get(&crypto, &JsValue::from_str("subtle")).map_err(js_error)?;
        let algorithm = Object::new();
        let set = |key: &str, value: &str| {
            Reflect::set(
                &algorithm,
                &JsValue::from_str(key),
                &JsValue::from_str(value),
            )
            .map_err(js_error)
        };
        set("name", "RSASSA-PKCS1-v1_5")?;
        set("hash", "SHA-256")?;
        let args = Array::of5(
            &JsValue::from_str("pkcs8"),
            &Uint8Array::from(pkcs8_der),
            &algorithm,
            &JsValue::FALSE,
            &Array::of1(&JsValue::from_str("sign")),
        );
        let key = settle(
            method(&subtle, "importKey")?
                .apply(&subtle, &args)
                .map_err(js_error)?,
        )
        .await?;
        let signature = settle(
            method(&subtle, "sign")?
                .apply(
                    &subtle,
                    &Array::of3(&algorithm, &key, &Uint8Array::from(message)),
                )
                .map_err(js_error)?,
        )
        .await?;
        Ok(Uint8Array::new(&signature).to_vec())
    }
}

/// The GitHub API over `fetch`, redirects not followed.
pub struct FetchGithub;

impl GithubHttp for FetchGithub {
    async fn send(&self, request: GithubRequest) -> Result<GithubResponse, String> {
        let other = |error: worker::Error| error.to_string();
        let headers = Headers::new();
        headers
            .set("authorization", &format!("Bearer {}", request.bearer))
            .map_err(other)?;
        headers
            .set("accept", "application/vnd.github+json")
            .map_err(other)?;
        headers
            .set("x-github-api-version", "2022-11-28")
            .map_err(other)?;
        headers.set("user-agent", "laelaps-hub").map_err(other)?;
        let mut init = RequestInit::new();
        init.with_method(if request.method == "POST" {
            Method::Post
        } else {
            Method::Get
        })
        .with_headers(headers.clone())
        .with_redirect(RequestRedirect::Manual);
        if let Some(body) = &request.body {
            headers
                .set("content-type", "application/json")
                .map_err(other)?;
            init.with_body(Some(JsValue::from_str(&body.to_string())));
        }
        let url = format!("{API_BASE}{}", request.path);
        let outgoing = Request::new_with_init(&url, &init).map_err(other)?;
        let mut response = Fetch::Request(outgoing).send().await.map_err(other)?;
        let status = response.status_code();
        let text = response.text().await.unwrap_or_default();
        let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
        Ok(GithubResponse { status, body })
    }
}

fn configured(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .map(|secret| secret.to_string())
        .or_else(|_| env.var(name).map(|var| var.to_string()))
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// The GitHub App as this Worker is configured: [`PRIVATE_KEY_SECRET`] and [`APP_ID_VAR`]
/// (a var, or a secret). When either is missing or unreadable, every token is `503
/// not_configured` saying which.
pub fn from_env(env: &Env) -> Box<dyn AppTokens> {
    let app_id = configured(env, APP_ID_VAR);
    let pem = configured(env, PRIVATE_KEY_SECRET);
    match AppKey::parse(app_id.as_deref(), pem.as_deref()) {
        Ok(key) => Box::new(GithubApp::new(key, WebCrypto, FetchGithub)),
        Err(error) => Box::new(Unconfigured(error)),
    }
}
