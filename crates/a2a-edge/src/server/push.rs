//! Push notifications to A2A clients (M1A-008, A2A §13.2): what a client's push config may say,
//! and what a notification carries.
//!
//! A client names a webhook for one of its tasks (`CreateTaskPushNotificationConfig`, or
//! `configuration.taskPushNotificationConfig` on `SendMessage`). The URL must be `https` to a
//! public address (the registry's SSRF guard, [`check_url`]); a `token` comes back in the
//! `X-A2A-Notification-Token` header of every notification. Other `authentication` schemes are
//! not offered (the hub would have to keep the client's credentials).
//!
//! Each time the task's status changes, the client gets one `StreamResponse` as
//! `application/a2a+json`: a `statusUpdate` while the task runs or waits, and the whole `task`
//! (with its artifacts) once it is final. [`delivery_key`] names a status, so a status is sent
//! once per config even when a delivery is retried.

use protocol::a2a::rpc::{RpcError, codes};
use protocol::a2a::{StreamResponse, Task, TaskPushNotificationConfig, TaskStatusUpdateEvent};

use crate::client::registry::{UrlPolicy, check_url};

/// The body's content type.
pub const CONTENT_TYPE: &str = "application/a2a+json";
/// The header the client's token comes back in.
pub use crate::client::push::TOKEN_HEADER;
/// Configs one task may have.
pub const MAX_CONFIGS_PER_TASK: i64 = 10;
/// The longest token kept (bytes).
pub const MAX_TOKEN_BYTES: usize = 512;
/// How long a webhook has to answer (ms).
pub const TIMEOUT_MS: u64 = 15_000;
/// Failed deliveries in a row after which a config is disabled.
pub const MAX_FAILURES: i64 = 5;

/// A client's config, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// The client's id for it, if it gave one.
    pub id: Option<String>,
    pub url: String,
    pub token: Option<String>,
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(codes::INVALID_PARAMS, message)
}

/// `[A-Za-z0-9_.:-]`, 1 to 100 characters.
fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// Checks a client's config: the URL through the SSRF guard (`https`, public), the token's
/// size, the id's characters; `authentication` is refused.
pub fn check(config: &TaskPushNotificationConfig, urls: &UrlPolicy) -> Result<Checked, RpcError> {
    if config.authentication.is_some() {
        return Err(invalid(
            "authentication is not supported for push notifications; use token",
        ));
    }
    let id = match config.id.as_deref() {
        None | Some("") => None,
        Some(id) if plain_id(id) => Some(id.to_owned()),
        Some(_) => return Err(invalid("id is 1-100 characters of [A-Za-z0-9_.:-]")),
    };
    let token = match config.token.as_deref() {
        None | Some("") => None,
        Some(token) if token.len() > MAX_TOKEN_BYTES => {
            return Err(invalid(format!("token is at most {MAX_TOKEN_BYTES} bytes")));
        }
        Some(token) if token.chars().any(char::is_control) => {
            return Err(invalid("token has no control characters"));
        }
        Some(token) => Some(token.to_owned()),
    };
    let target = check_url(&config.url, urls).map_err(|error| invalid(error.to_string()))?;
    Ok(Checked {
        id,
        url: target.url.to_string(),
        token,
    })
}

/// The status a notification is about, as a key: its state and time.
pub fn delivery_key(task: &Task) -> String {
    let state = serde_json::to_value(task.status.state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    format!(
        "{state}@{}",
        task.status.timestamp.as_deref().unwrap_or_default()
    )
}

/// What a client gets for a task's status: the whole task once it is final, else its status.
pub fn notification(task: &Task) -> StreamResponse {
    if task.status.state.is_terminal() {
        let mut task = task.clone();
        task.history.clear();
        StreamResponse::Task(task)
    } else {
        StreamResponse::StatusUpdate(TaskStatusUpdateEvent {
            task_id: task.id.clone(),
            context_id: task.context_id.clone().unwrap_or_default(),
            status: task.status.clone(),
            metadata: None,
        })
    }
}

/// Seconds before a failed delivery is tried again: 10 s, doubling, at most 5 minutes.
pub fn backoff_seconds(failures: i64) -> u32 {
    let doublings = u32::try_from(failures.clamp(1, 6) - 1).unwrap_or(0);
    (10_u32 << doublings).min(300)
}

#[cfg(test)]
mod tests {
    use protocol::a2a::{TaskState, TaskStatus};

    use super::*;

    fn config(url: &str) -> TaskPushNotificationConfig {
        TaskPushNotificationConfig {
            tenant: None,
            id: None,
            task_id: Some("tk_1".into()),
            url: url.into(),
            token: Some("t0k".into()),
            authentication: None,
        }
    }

    #[test]
    fn a_config_is_https_to_a_public_address() {
        let urls = UrlPolicy::default();
        let checked = check(&config("https://hooks.example.com/a2a"), &urls).unwrap();
        assert_eq!(checked.url, "https://hooks.example.com/a2a");
        assert_eq!(checked.token.as_deref(), Some("t0k"));
        for bad in [
            "http://hooks.example.com/a2a",
            "https://127.0.0.1/a2a",
            "https://10.0.0.8/a2a",
            "https://169.254.169.254/latest",
            "https://localhost/a2a",
            "ftp://hooks.example.com",
        ] {
            assert!(check(&config(bad), &urls).is_err(), "{bad}");
        }
        // Dev runs only: a loopback mock.
        let dev = UrlPolicy {
            allow_loopback: true,
            relayed: None,
        };
        assert!(check(&config("http://127.0.0.1:9/hook"), &dev).is_ok());
    }

    #[test]
    fn ids_tokens_and_authentication_are_checked() {
        let urls = UrlPolicy::default();
        let mut with_id = config("https://hooks.example.com/");
        with_id.id = Some("cfg-1".into());
        assert_eq!(check(&with_id, &urls).unwrap().id.as_deref(), Some("cfg-1"));
        with_id.id = Some("a b".into());
        assert!(check(&with_id, &urls).is_err());
        let mut long = config("https://hooks.example.com/");
        long.token = Some("x".repeat(MAX_TOKEN_BYTES + 1));
        assert!(check(&long, &urls).is_err());
        let mut auth = config("https://hooks.example.com/");
        auth.authentication = Some(protocol::a2a::AuthenticationInfo {
            scheme: "Bearer".into(),
            credentials: Some("secret".into()),
        });
        let refused = check(&auth, &urls).unwrap_err();
        assert_eq!(refused.code, codes::INVALID_PARAMS);
    }

    fn task(state: TaskState, at: &str) -> Task {
        Task {
            id: "tk_1".into(),
            context_id: Some("th_1".into()),
            status: TaskStatus {
                state,
                message: None,
                timestamp: Some(at.into()),
            },
            artifacts: Vec::new(),
            history: Vec::new(),
            metadata: None,
        }
    }

    #[test]
    fn a_running_task_sends_its_status_and_a_final_one_itself() {
        let working = task(TaskState::Working, "2026-12-16T10:00:00.000Z");
        let StreamResponse::StatusUpdate(update) = notification(&working) else {
            panic!("a status update");
        };
        assert_eq!(update.task_id, "tk_1");
        assert_eq!(update.context_id, "th_1");
        let done = task(TaskState::Completed, "2026-12-16T10:01:00.000Z");
        assert!(matches!(notification(&done), StreamResponse::Task(_)));
        assert_ne!(delivery_key(&working), delivery_key(&done));
        assert_eq!(
            delivery_key(&working),
            "TASK_STATE_WORKING@2026-12-16T10:00:00.000Z"
        );
    }

    #[test]
    fn retries_back_off() {
        assert_eq!(backoff_seconds(1), 10);
        assert_eq!(backoff_seconds(2), 20);
        assert_eq!(backoff_seconds(4), 80);
        assert_eq!(backoff_seconds(9), 300);
    }
}
