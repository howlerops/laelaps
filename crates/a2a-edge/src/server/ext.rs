//! Extension negotiation (M1A-005c, A2A §3.2.6). Our TurnEvent extension ([`EXT_TURN_EVENT`]) is
//! optional: its parts (`DataPart`s whose metadata names an `ext/kind`), its `ext/usage`
//! status metadata and its `ext/kind` artifact metadata go out only when the client's
//! `A2A-Extensions` header names it. Without it a client gets plain A2A: text messages, text
//! and diff artifacts, states. `ext/seq` stays on every update either way, since a client that
//! reconnects needs it to drop what it already has.

use protocol::a2a::{Artifact, Message, Metadata, Part, StreamResponse, Task};
use protocol::mapping::turn_a2a::{EXT_TURN_EVENT, KIND_KEY, USAGE_KEY};

/// The request and response header that lists extension URIs.
pub const EXTENSIONS_HEADER: &str = "A2A-Extensions";

/// `true` when the header's comma-separated list names [`EXT_TURN_EVENT`].
pub fn requested(header: Option<&str>) -> bool {
    header.is_some_and(|list| list.split(',').any(|uri| uri.trim() == EXT_TURN_EVENT))
}

fn is_ext_part(part: &Part) -> bool {
    part.metadata
        .as_ref()
        .is_some_and(|metadata| metadata.contains_key(KIND_KEY))
}

fn drop_keys(metadata: &mut Option<Metadata>, keys: &[&str]) {
    if let Some(map) = metadata {
        for key in keys {
            map.remove(*key);
        }
        if map.is_empty() {
            *metadata = None;
        }
    }
}

/// The message without extension parts; `None` when nothing is left.
pub fn message(mut message: Message) -> Option<Message> {
    message.parts.retain(|part| !is_ext_part(part));
    message.extensions.retain(|uri| uri != EXT_TURN_EVENT);
    (!message.parts.is_empty()).then_some(message)
}

/// The artifact without extension parts and metadata; `None` when nothing is left.
pub fn artifact(mut artifact: Artifact) -> Option<Artifact> {
    artifact.parts.retain(|part| !is_ext_part(part));
    artifact.extensions.retain(|uri| uri != EXT_TURN_EVENT);
    drop_keys(&mut artifact.metadata, &[KIND_KEY]);
    (!artifact.parts.is_empty()).then_some(artifact)
}

/// The task without extension content.
pub fn task(mut task: Task) -> Task {
    task.status.message = task.status.message.and_then(message);
    task.history = task.history.into_iter().filter_map(message).collect();
    task.artifacts = task.artifacts.into_iter().filter_map(artifact).collect();
    task
}

/// One stream item without extension content; `None` when nothing is left to send.
pub fn item(item: StreamResponse) -> Option<StreamResponse> {
    match item {
        StreamResponse::Task(t) => Some(StreamResponse::Task(task(t))),
        StreamResponse::Message(m) => message(m).map(StreamResponse::Message),
        StreamResponse::StatusUpdate(mut update) => {
            update.status.message = update.status.message.and_then(message);
            drop_keys(&mut update.metadata, &[USAGE_KEY]);
            Some(StreamResponse::StatusUpdate(update))
        }
        StreamResponse::ArtifactUpdate(mut update) => {
            let kept = artifact(update.artifact)?;
            update.artifact = kept;
            Some(StreamResponse::ArtifactUpdate(update))
        }
    }
}

/// A JSON-RPC answer without extension content: the task of `GetTask` and `CancelTask`, the
/// `task` of `SendMessage` and each of `ListTasks`' `tasks`. Anything else is left as it is.
pub fn answer(answer: &mut serde_json::Value) {
    let Some(result) = answer.get_mut("result") else {
        return;
    };
    let strip = |value: &mut serde_json::Value| {
        if let Ok(t) = serde_json::from_value::<Task>(value.clone())
            && let Ok(stripped) = serde_json::to_value(task(t))
        {
            *value = stripped;
        }
    };
    if let Some(tasks) = result.get_mut("tasks").and_then(|t| t.as_array_mut()) {
        tasks.iter_mut().for_each(strip);
    } else if let Some(one) = result.get_mut("task") {
        strip(one);
    } else if result.get("status").is_some() {
        strip(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::a2a::{
        Role, TaskArtifactUpdateEvent, TaskState, TaskStatus, TaskStatusUpdateEvent,
    };
    use serde_json::{Map, json};

    fn ext_part() -> Part {
        let mut metadata = Map::new();
        metadata.insert(KIND_KEY.to_owned(), json!("tool"));
        Part {
            metadata: Some(metadata),
            ..Part::text("x")
        }
    }

    fn msg(parts: Vec<Part>) -> Message {
        Message {
            message_id: "m".into(),
            context_id: None,
            task_id: None,
            role: Role::Agent,
            parts,
            metadata: None,
            extensions: vec![EXT_TURN_EVENT.to_owned()],
            reference_task_ids: Vec::new(),
        }
    }

    #[test]
    fn the_header_names_the_extension_in_a_list() {
        assert!(requested(Some(EXT_TURN_EVENT)));
        assert!(requested(Some(&format!(
            "https://other.example/x, {EXT_TURN_EVENT} "
        ))));
        assert!(!requested(Some("https://other.example/x")));
        assert!(!requested(None));
    }

    #[test]
    fn ext_parts_go_and_plain_parts_stay() {
        assert_eq!(message(msg(vec![ext_part()])), None);
        let kept = message(msg(vec![ext_part(), Part::text("hello")])).unwrap();
        assert_eq!(kept.parts, vec![Part::text("hello")]);
        assert!(kept.extensions.is_empty());

        let mut metadata = Map::new();
        metadata.insert("ext/seq".into(), json!(4));
        metadata.insert(USAGE_KEY.into(), json!({}));
        let status = StreamResponse::StatusUpdate(TaskStatusUpdateEvent {
            task_id: "t".into(),
            context_id: "c".into(),
            status: TaskStatus {
                state: TaskState::Working,
                message: Some(msg(vec![ext_part()])),
                timestamp: None,
            },
            metadata: Some(metadata),
        });
        let Some(StreamResponse::StatusUpdate(update)) = item(status) else {
            panic!("a status update stays");
        };
        assert_eq!(update.status.message, None);
        assert_eq!(
            update.metadata.unwrap().keys().collect::<Vec<_>>(),
            ["ext/seq"]
        );

        let mut artifact_meta = Map::new();
        artifact_meta.insert(KIND_KEY.into(), json!("terminal"));
        artifact_meta.insert("command".into(), json!("ls"));
        let terminal = StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent {
            task_id: "t".into(),
            context_id: "c".into(),
            artifact: Artifact {
                artifact_id: "a".into(),
                name: None,
                description: None,
                parts: vec![Part::text("out")],
                metadata: Some(artifact_meta),
                extensions: vec![EXT_TURN_EVENT.to_owned()],
            },
            append: None,
            last_chunk: None,
            metadata: None,
        });
        let Some(StreamResponse::ArtifactUpdate(update)) = item(terminal) else {
            panic!("a text artifact stays");
        };
        assert_eq!(
            update.artifact.metadata.unwrap().keys().collect::<Vec<_>>(),
            ["command"]
        );
        let checkpoint = StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent {
            task_id: "t".into(),
            context_id: "c".into(),
            artifact: Artifact {
                artifact_id: "cp".into(),
                name: None,
                description: None,
                parts: vec![ext_part()],
                metadata: None,
                extensions: Vec::new(),
            },
            append: None,
            last_chunk: Some(true),
            metadata: None,
        });
        assert_eq!(item(checkpoint), None);
    }

    #[test]
    fn an_answer_loses_its_extension_parts_wherever_its_tasks_are() {
        let task = json!({
            "id": "tk_1", "contextId": "th_1",
            "status": { "state": "TASK_STATE_WORKING", "message": {
                "messageId": "m", "role": "ROLE_AGENT",
                "parts": [{ "text": "hi" }, { "data": {}, "metadata": { "ext/kind": "tool" } }],
                "extensions": [EXT_TURN_EVENT],
            } },
        });
        for mut body in [
            json!({ "jsonrpc": "2.0", "id": 1, "result": task.clone() }),
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "task": task.clone() } }),
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "tasks": [task.clone()] } }),
        ] {
            answer(&mut body);
            let text = body.to_string();
            assert!(!text.contains("ext/kind"), "{text}");
            assert!(!text.contains(EXT_TURN_EVENT), "{text}");
            assert!(text.contains("\"hi\""), "{text}");
        }
        let mut error = json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32001 } });
        answer(&mut error);
        assert_eq!(error["error"]["code"], -32001);
    }
}
