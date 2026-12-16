//! Sending a prompt to a thread: `POST /v1/threads/{id}/prompts` (client-api.md §5.3, M3-017c).
//!
//! The hub starts the task at once when the thread is idle (`status: "started"`) and otherwise
//! queues it (`status: "pending"` with its `position`). As with thread creation, the caller makes
//! the `Idempotency-Key` once per user intent and sends the same key on a retry.

use protocol::tunnel::ContentPart;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::outbox::valid_key;

/// The `POST /v1/threads/{id}/prompts` body. `task_id` and `message_id` are client-chosen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub task_id: String,
    pub message_id: String,
    pub parts: Vec<ContentPart>,
}

/// The 202 answer: `{ task_id, status, position? }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptAccepted {
    pub task_id: String,
    /// `started` or `pending`.
    pub status: String,
    /// The queue position of a pending task, from 1.
    #[serde(default)]
    pub position: Option<u64>,
}

/// Why a hub request in this module or in [`crate::attachments`] did not succeed. A refused or
/// failed request may be retried with the same key.
#[derive(Debug, thiserror::Error)]
pub enum HubRequestError {
    #[error("idempotency key {0:?} is not 1-128 characters of [A-Za-z0-9_:.-]")]
    BadKey(String),
    #[error("transport: {0}")]
    Transport(String),
    /// An answer other than the expected status; `body` is the hub's error body (or `null`).
    #[error("{route} answered HTTP {status}: {body}")]
    Refused {
        route: &'static str,
        status: u16,
        body: Value,
    },
    #[error("{route} answered with an unexpected body: {body}")]
    Malformed { route: &'static str, body: Value },
}

/// Sends a request, reads the whole answer, and checks its status. Returns the answer's JSON
/// (`null` for an empty body).
pub(crate) async fn call(
    builder: reqwest::RequestBuilder,
    route: &'static str,
    expected: u16,
) -> Result<Value, HubRequestError> {
    let response = builder
        .send()
        .await
        .map_err(|error| HubRequestError::Transport(error.to_string()))?;
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(|error| HubRequestError::Transport(error.to_string()))?;
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != expected {
        return Err(HubRequestError::Refused {
            route,
            status,
            body,
        });
    }
    Ok(body)
}

/// `POST {api}/threads/{thread_id}/prompts` with the bearer `token` (when set) and
/// `Idempotency-Key`. `api` is the `…/v1` base URL. Returns the 202 answer.
pub async fn send_prompt(
    api: &str,
    token: Option<&str>,
    idempotency_key: &str,
    thread_id: &str,
    prompt: &Prompt,
) -> Result<PromptAccepted, HubRequestError> {
    const ROUTE: &str = "POST /v1/threads/{id}/prompts";
    if !valid_key(idempotency_key) {
        return Err(HubRequestError::BadKey(idempotency_key.to_owned()));
    }
    let mut builder = reqwest::Client::new()
        .post(format!(
            "{}/threads/{thread_id}/prompts",
            api.trim_end_matches('/')
        ))
        .header("Idempotency-Key", idempotency_key)
        .json(prompt);
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    let body = call(builder, ROUTE, 202).await?;
    serde_json::from_value(body.clone())
        .map_err(|_| HubRequestError::Malformed { route: ROUTE, body })
}
