//! Push webhooks from a BYO agent (M2-006, A2A §13.2): the agent posts task updates to a URL
//! the hub gave it in `SendMessage`'s `configuration.taskPushNotificationConfig`, with the
//! config's token in [`TOKEN_HEADER`].
//!
//! Pure: [`config`] builds what is sent, [`parse`] reads one webhook body into a stream item,
//! [`task_id`] says which outside task it is about. Checking the token, the queue and the
//! append are the hub's (`crates/hub/src/a2a/push_in.rs`).

use protocol::a2a::{StreamResponse, Task, TaskPushNotificationConfig};

/// The header an agent puts the config's token in.
pub const TOKEN_HEADER: &str = "X-A2A-Notification-Token";
/// The largest webhook body taken (bytes).
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The push config sent with a message: the hub's webhook URL for `config_id`, and its token.
pub fn config(origin: &str, config_id: &str, token: &str) -> TaskPushNotificationConfig {
    TaskPushNotificationConfig {
        tenant: None,
        id: Some(config_id.to_owned()),
        task_id: None,
        url: format!("{}/a2a/push/{config_id}", origin.trim_end_matches('/')),
        token: Some(token.to_owned()),
        authentication: None,
    }
}

/// Why a webhook body was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushError {
    TooLarge,
    /// Not a `StreamResponse` (or a bare `Task`).
    Malformed(String),
}

/// One webhook body: a `StreamResponse` (`{"task"}`, `{"statusUpdate"}`, `{"artifactUpdate"}`,
/// `{"message"}`), or a bare `Task` as older agents send.
pub fn parse(body: &[u8]) -> Result<StreamResponse, PushError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(PushError::TooLarge);
    }
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| PushError::Malformed(e.to_string()))?;
    if let Ok(item) = serde_json::from_value::<StreamResponse>(value.clone()) {
        return Ok(item);
    }
    serde_json::from_value::<Task>(value)
        .map(StreamResponse::Task)
        .map_err(|e| PushError::Malformed(e.to_string()))
}

/// The outside task an item is about (`None` for a message that names none).
pub fn task_id(item: &StreamResponse) -> Option<&str> {
    match item {
        StreamResponse::Task(task) => Some(&task.id),
        StreamResponse::Message(message) => message.task_id.as_deref(),
        StreamResponse::StatusUpdate(update) => Some(&update.task_id),
        StreamResponse::ArtifactUpdate(update) => Some(&update.task_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_config_points_at_the_hubs_webhook() {
        let config = config("https://hub.example/", "pcf_1", "smp_x");
        assert_eq!(config.url, "https://hub.example/a2a/push/pcf_1");
        assert_eq!(config.token.as_deref(), Some("smp_x"));
        let sent = serde_json::to_value(&config).unwrap();
        assert_eq!(sent["id"], "pcf_1");
        assert!(sent.get("authentication").is_none());
    }

    #[test]
    fn a_body_is_a_stream_item_or_a_bare_task() {
        let status = json!({ "statusUpdate": {
            "taskId": "t1", "contextId": "c1",
            "status": { "state": "TASK_STATE_WORKING" },
        }});
        let item = parse(status.to_string().as_bytes()).unwrap();
        assert_eq!(task_id(&item), Some("t1"));
        let bare =
            json!({ "id": "t2", "contextId": "c1", "status": { "state": "TASK_STATE_COMPLETED" } });
        let item = parse(bare.to_string().as_bytes()).unwrap();
        assert!(matches!(item, StreamResponse::Task(_)));
        assert_eq!(task_id(&item), Some("t2"));
        assert!(matches!(parse(b"{}"), Err(PushError::Malformed(_))));
        assert!(matches!(parse(b"nope"), Err(PushError::Malformed(_))));
        let big = vec![b' '; MAX_BODY_BYTES + 1];
        assert_eq!(parse(&big), Err(PushError::TooLarge));
    }
}
