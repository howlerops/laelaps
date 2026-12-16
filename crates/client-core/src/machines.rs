//! The org's machines: `GET /v1/machines` (client-api.md §5.1, M3-004b).
//!
//! The list the hub keeps in D1, with each machine's presence and the capabilities from its last
//! `hello` (`None` before the first one). A composer uses it to offer machines and harnesses;
//! the thread view's [`crate::view::machines`] is the presence seen through hosted threads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One machine of the caller's org.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub machine_id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub presence: Presence,
    /// `None` until the runner's first `hello`.
    #[serde(default)]
    pub capabilities: Option<Capabilities>,
}

/// A machine's presence (`online`, `asleep`, `offline`) and when it began (RFC 3339).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub state: String,
    pub since: String,
}

/// What the runner said it can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub harnesses: Vec<String>,
    #[serde(default)]
    pub spawn: Vec<String>,
    #[serde(default)]
    pub max_sessions: Option<u32>,
    /// The machine's local permission mode: a request is never looser than this.
    #[serde(default)]
    pub permission_mode: Option<String>,
}

impl Machine {
    pub fn is_online(&self) -> bool {
        self.presence.state == "online"
    }

    /// The harnesses this machine runs (empty before its first `hello`).
    pub fn harnesses(&self) -> &[String] {
        self.capabilities
            .as_ref()
            .map_or(&[], |capabilities| capabilities.harnesses.as_slice())
    }
}

/// Why the list could not be read.
#[derive(Debug, thiserror::Error)]
pub enum FetchMachinesError {
    #[error("transport: {0}")]
    Transport(String),
    /// Any answer other than 200; `body` is the hub's error body.
    #[error("GET /v1/machines answered HTTP {status}: {body}")]
    Refused { status: u16, body: Value },
    #[error("GET /v1/machines answered without a machines list: {0}")]
    Malformed(Value),
}

#[derive(Deserialize)]
struct Listed {
    machines: Vec<Machine>,
}

/// `GET {api}/machines` with the bearer `token` (when set). `api` is the `…/v1` base URL.
pub async fn fetch_machines(
    api: &str,
    token: Option<&str>,
) -> Result<Vec<Machine>, FetchMachinesError> {
    let mut builder = reqwest::Client::new().get(format!("{}/machines", api.trim_end_matches('/')));
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| FetchMachinesError::Transport(error.to_string()))?;
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(|error| FetchMachinesError::Transport(error.to_string()))?;
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        return Err(FetchMachinesError::Refused { status, body });
    }
    serde_json::from_value::<Listed>(body.clone())
        .map(|listed| listed.machines)
        .map_err(|_| FetchMachinesError::Malformed(body))
}
