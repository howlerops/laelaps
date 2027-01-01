//! The way out to Cloudflare (wasm32 only): the account from the desk Worker's secrets, and its fetch.

use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};
use serde_json::Value;
use worker::js_sys::Uint8Array;
use worker::{
    AbortController, Delay, Env, Fetch, Headers, Method, Request, RequestInit, RequestRedirect,
};

use super::cloudflare::{ADDRESS, API, Account, Body, Call, Host, Page, form};

/// The account that has the apps and nothing else, and a token that may edit the Workers in it. Until
/// both are set, nothing goes live. Secrets of the desk Worker (docs/ops/hub.md, "Apps").
const ID_SECRET: &str = "APPS_CLOUDFLARE_ACCOUNT_ID";
const TOKEN_SECRET: &str = "APPS_CLOUDFLARE_API_TOKEN";
/// Only the tests set these two: the stand-in's API, and where its apps answer.
const API_VAR: &str = "APPS_CLOUDFLARE_API";
const ADDRESS_VAR: &str = "APPS_ADDRESS";

/// Files of an app go up with it.
const PATIENCE: Duration = Duration::from_secs(60);
const PAGE_PATIENCE: Duration = Duration::from_secs(10);

/// The account this desk is set up with, if any.
pub fn account(env: &Env) -> Option<Account<Net>> {
    let of = |name: &str| {
        let value = env.var(name).ok()?.to_string();
        Some(value.trim().to_owned()).filter(|value| !value.is_empty())
    };
    let id = of(ID_SECRET).filter(|id| id.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    Some(Account {
        host: Net,
        api: of(API_VAR).unwrap_or_else(|| API.to_owned()),
        id,
        token: of(TOKEN_SECRET)?,
        address: of(ADDRESS_VAR).unwrap_or_else(|| ADDRESS.to_owned()),
    })
}

/// The Worker's fetch.
pub struct Net;

/// Sends it and reads all of the answer, or gives up.
async fn send(request: Request, patience: Duration) -> Result<Page, String> {
    let controller = AbortController::default();
    let signal = controller.signal();
    let work = async {
        let mut answer = Fetch::Request(request).send_with_signal(&signal).await?;
        let kind = answer.headers().get("content-type")?.unwrap_or_default();
        Ok(Page {
            status: answer.status_code(),
            kind,
            location: answer.headers().get("location")?,
            bytes: answer.bytes().await?,
        })
    };
    match select(pin!(work), pin!(Delay::from(patience))).await {
        Either::Left((answer, _)) => answer.map_err(|error: worker::Error| error.to_string()),
        Either::Right(_) => {
            controller.abort();
            Err("it took too long".to_owned())
        }
    }
}

impl Host for Net {
    async fn call(&self, call: Call) -> Result<(u16, Value), String> {
        let (kind, bytes) = match &call.body {
            Body::None => (None, None),
            Body::Json(value) => (
                Some("application/json".to_owned()),
                Some(value.to_string().into_bytes()),
            ),
            Body::Form(parts) => {
                let (kind, bytes) = form(parts).map_err(|error| error.message)?;
                (Some(kind), Some(bytes))
            }
        };
        let request = || {
            let headers = Headers::new();
            headers.set("authorization", &format!("Bearer {}", call.bearer))?;
            if let Some(kind) = &kind {
                headers.set("content-type", kind)?;
            }
            let mut init = RequestInit::new();
            init.with_method(Method::from(call.method.to_owned()))
                .with_headers(headers)
                .with_redirect(RequestRedirect::Manual)
                .with_body(bytes.as_deref().map(|bytes| Uint8Array::from(bytes).into()));
            Request::new_with_init(&call.url, &init)
        };
        let request = request().map_err(|error| error.to_string())?;
        let answer = send(request, PATIENCE).await?;
        let body = serde_json::from_slice(&answer.bytes).unwrap_or(Value::Null);
        Ok((answer.status, body))
    }

    async fn page(&self, url: &str) -> Result<Page, String> {
        let mut init = RequestInit::new();
        init.with_redirect(RequestRedirect::Manual);
        let request = Request::new_with_init(url, &init).map_err(|error| error.to_string())?;
        send(request, PAGE_PATIENCE).await
    }
}
