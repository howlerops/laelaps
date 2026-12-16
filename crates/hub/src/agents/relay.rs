//! Relayed agents (M2B-018, tunnel.md §3.9): an A2A agent on a user's LAN or VPN, which the
//! hub cannot reach, is reached through a runner on that network. The user lists the agent's URL
//! on that machine (`sm relay add`); the runner reports its list in `hello`, which the Machine
//! DO keeps and D1 mirrors (`machines.capabilities.relays`).
//!
//! An admin registers such an agent with `via_machine_id` (client-api.md §5.16). The registry
//! then checks the agent's URL against that machine's list instead of the public-address guard:
//! the guard is relaxed for the listed URLs alone, and the runner checks the list again.
//!
//! This module is the native part: the call the A2A Worker sends the Machine DO
//! (`POST /internal/machines/{id}/relay`, a [`RelayCall`]), the DO's checks, and how its answer
//! is spelled: on success the agent's own body, streamed, with [`RELAY_HEADER`] `ok`, the
//! agent's status in [`STATUS_HEADER`] and its (filtered) headers as JSON in
//! [`HEADERS_HEADER`]; on failure `{code, message}` with [`RELAY_HEADER`] `error` and the status
//! of [`status_of`].

use a2a_edge::client::registry::{Net, NetError};
use protocol::tunnel::relay::{
    MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, MAX_TIMEOUT_MS, METHODS, listed_for,
};
use protocol::tunnel::{Frame, RelayErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{Db, opt_text};
use crate::threads::ApiError;

/// `ok` or `error` on the Machine DO's answer.
pub const RELAY_HEADER: &str = "x-sm-relay";
/// The agent's HTTP status, on an `ok` answer.
pub const STATUS_HEADER: &str = "x-sm-relay-status";
/// The agent's headers (`[[name, value], ...]`), on an `ok` answer.
pub const HEADERS_HEADER: &str = "x-sm-relay-headers";
/// How long the DO waits for the runner's head beyond the request's own limit (ms).
pub const HEAD_GRACE_MS: u64 = 5_000;

/// How the registry reaches a relayed agent: the network through machine `machine_id` (the
/// Machine DO in the Worker, a fake in tests).
pub trait Relay {
    type Net: Net;
    fn net(&self, machine_id: &str) -> Self::Net;
}

/// One relayed request, as the A2A Worker asks it of the Machine DO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayCall {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// The request body, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub timeout_ms: u64,
    pub max_bytes: u64,
}

impl RelayCall {
    /// The DO's checks before anything goes down: the URL is at or under one the machine
    /// listed in its last `hello`, and the call is in bounds.
    pub fn check(&self, listed: &[String]) -> Result<(), (RelayErrorCode, String)> {
        if listed.is_empty() {
            return Err((
                RelayErrorCode::RelayOff,
                "the machine relays no agents".to_owned(),
            ));
        }
        if listed_for(listed, &self.url).is_none() {
            return Err((
                RelayErrorCode::NotListed,
                "the machine does not relay that URL".to_owned(),
            ));
        }
        if !METHODS.contains(&self.method.as_str()) {
            return Err((RelayErrorCode::Protocol, format!("method {}", self.method)));
        }
        // base64 is 4 characters for every 3 bytes.
        if self
            .body
            .as_ref()
            .is_some_and(|body| body.len() / 4 * 3 > MAX_REQUEST_BYTES)
        {
            return Err((
                RelayErrorCode::Protocol,
                "the request body is too large".to_owned(),
            ));
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_TIMEOUT_MS {
            return Err((
                RelayErrorCode::Protocol,
                "timeout_ms is out of range".to_owned(),
            ));
        }
        if self.max_bytes == 0 || self.max_bytes > MAX_RESPONSE_BYTES {
            return Err((
                RelayErrorCode::Protocol,
                "max_bytes is out of range".to_owned(),
            ));
        }
        Ok(())
    }

    /// The `relay_request` frame for the runner.
    pub fn frame(&self, request_id: &str) -> Frame {
        Frame::RelayRequest {
            request_id: request_id.to_owned(),
            method: self.method.clone(),
            url: self.url.clone(),
            headers: self.headers.clone(),
            body: self.body.clone(),
            timeout_ms: self.timeout_ms,
            max_bytes: self.max_bytes,
        }
    }
}

/// The relayed URLs in a machine's stored capabilities (the D1 mirror or the DO's own).
pub fn listed_of(capabilities: &Value) -> Vec<String> {
    capabilities["relays"]
        .as_array()
        .map(|urls| {
            urls.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The wire name of a code (`not_listed`, ...).
pub fn code_name(code: RelayErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The DO's HTTP status for a failed relay.
pub fn status_of(code: RelayErrorCode) -> u16 {
    match code {
        RelayErrorCode::NotListed | RelayErrorCode::RelayOff => 403,
        RelayErrorCode::TooMany => 429,
        RelayErrorCode::MachineOffline => 503,
        RelayErrorCode::Timeout => 504,
        RelayErrorCode::Protocol => 400,
        _ => 502,
    }
}

/// A failed relay as the registry and the ingest see it.
pub fn net_error(code: Option<RelayErrorCode>, message: &str) -> NetError {
    match code {
        Some(RelayErrorCode::Timeout) => NetError::Timeout,
        Some(RelayErrorCode::TooLarge) => NetError::TooLarge,
        Some(code) => NetError::Other(format!("relay {}: {message}", code_name(code))),
        None => NetError::Other(format!("relay: {message}")),
    }
}

/// Reads a failed relay's body (`{code, message}`).
pub fn parse_error(body: &str) -> NetError {
    let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let code = serde_json::from_value(value["code"].clone()).ok();
    net_error(
        code,
        value["message"].as_str().unwrap_or("the relay failed"),
    )
}

/// Reads an `ok` answer's head: the agent's status and headers.
pub fn parse_head(
    status: Option<&str>,
    headers: Option<&str>,
) -> Result<(u16, Vec<(String, String)>), NetError> {
    let status = status
        .and_then(|status| status.trim().parse::<u16>().ok())
        .ok_or_else(|| NetError::Other("relay: no status".to_owned()))?;
    let headers: Vec<(String, String)> = match headers {
        None => Vec::new(),
        Some(text) => serde_json::from_str(text)
            .map_err(|_| NetError::Other("relay: unreadable headers".to_owned()))?,
    };
    let headers = headers
        .into_iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), value))
        .collect();
    Ok((status, headers))
}

/// The URLs machine `machine_id` of `org_id` relays, from its last `hello` (the D1 mirror).
/// `404` for no such machine in the org, `409` for a revoked one.
pub async fn listed_on(
    db: &impl Db,
    org_id: &str,
    machine_id: &str,
) -> Result<Vec<String>, ApiError> {
    let rows = db
        .query(
            "SELECT capabilities, revoked_at FROM machines WHERE id = ? AND org_id = ?",
            &[machine_id.into(), org_id.into()],
        )
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let row = rows
        .first()
        .ok_or_else(|| ApiError::not_found(format!("no machine {machine_id}")))?;
    if opt_text(row, "revoked_at").ok().flatten().is_some() {
        return Err(ApiError::new(
            409,
            "machine_revoked",
            format!("machine {machine_id} is revoked"),
        ));
    }
    let capabilities = opt_text(row, "capabilities")
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    Ok(listed_of(&capabilities))
}

/// The listed URL that covers `url` on machine `machine_id`, or `403 not_relayed`.
pub async fn covering(
    db: &impl Db,
    org_id: &str,
    machine_id: &str,
    url: &str,
) -> Result<String, ApiError> {
    let listed = listed_on(db, org_id, machine_id).await?;
    listed_for(&listed, url).map(str::to_owned).ok_or_else(|| {
        ApiError::new(
            403,
            "not_relayed",
            format!(
                "machine {machine_id} does not relay {url}; list it there with `sm relay add <url>`"
            ),
        )
    })
}
