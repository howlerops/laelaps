//! A2A 1.0 fixtures parse into the typed model and serialize back unchanged.

use protocol::a2a::rpc::{
    A2aError, AgentCardResult, Call, Id, ListTasksResult, Method, Outcome, Request, Response,
    RpcError, SendMessageResult, StreamItem,
};
use protocol::a2a::{AgentCard, PartContent, Role, SendMessageResponse, StreamResponse, TaskState};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/a2a/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Parse `text` as `T`, serialize it, and check the JSON is unchanged.
fn roundtrip<T: Serialize + DeserializeOwned>(text: &str) -> T {
    let original: Value = serde_json::from_str(text).unwrap();
    let typed: T = serde_json::from_value(original.clone())
        .unwrap_or_else(|e| panic!("parse failed: {e}\n{text}"));
    let back = serde_json::to_value(&typed).unwrap();
    assert_eq!(back, original, "round trip changed the JSON");
    typed
}

#[test]
fn agent_card_roundtrips_and_keeps_unmodelled_fields() {
    let card: AgentCard = roundtrip(&fixture("agent_card.json"));
    assert_eq!(card.supported_interfaces.len(), 2);
    assert_eq!(card.supported_interfaces[0].protocol_binding, "JSONRPC");
    assert_eq!(card.supported_interfaces[1].tenant.as_deref(), Some("acme"));
    assert_eq!(card.capabilities.extended_agent_card, Some(true));
    assert!(card.extra.contains_key("securitySchemes"));
    assert!(card.extra.contains_key("securityRequirements"));
    assert_eq!(card.skills[0].id, "fix-bug");
}

#[test]
fn send_message_request_roundtrips_with_every_part_kind() {
    let req: Request = roundtrip(&fixture("send_message_request.json"));
    assert_eq!(req.id, Id::Str("req-1".into()));
    assert_eq!(req.call.method(), Method::SendMessage);
    let Call::SendMessage(params) = &req.call else {
        panic!("wrong call")
    };
    assert_eq!(params.message.role, Role::User);
    let kinds: Vec<&str> = params
        .message
        .parts
        .iter()
        .map(|p| match &p.content {
            PartContent::Text(_) => "text",
            PartContent::Raw(_) => "raw",
            PartContent::Url(_) => "url",
            PartContent::Data(_) => "data",
        })
        .collect();
    assert_eq!(kinds, ["text", "url", "raw", "data"]);
    assert_eq!(params.message.parts[1].filename.as_deref(), Some("doc.pdf"));
    let cfg = params.configuration.as_ref().unwrap();
    assert_eq!(cfg.history_length, Some(5));
}

#[test]
fn send_message_responses_roundtrip_as_task_or_message() {
    let r: SendMessageResult = roundtrip(&fixture("send_message_response_task.json"));
    let Outcome::Result(SendMessageResponse::Task(task)) = r.outcome else {
        panic!("expected a task")
    };
    assert_eq!(task.status.state, TaskState::Completed);
    assert!(task.status.state.is_terminal());
    assert_eq!(task.artifacts[0].parts[0].as_text(), Some("It is a PDF."));

    let r: SendMessageResult = roundtrip(&fixture("send_message_response_message.json"));
    assert_eq!(r.id, Id::Num(7));
    let Outcome::Result(SendMessageResponse::Message(m)) = r.outcome else {
        panic!("expected a message")
    };
    assert_eq!(m.role, Role::Agent);
}

#[test]
fn stream_items_roundtrip_in_order() {
    let items: Vec<StreamItem> = fixture("stream.jsonl")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(roundtrip)
        .collect();
    let shapes: Vec<&str> = items
        .iter()
        .map(|i| match &i.outcome {
            Outcome::Result(StreamResponse::Task(_)) => "task",
            Outcome::Result(StreamResponse::Message(_)) => "message",
            Outcome::Result(StreamResponse::StatusUpdate(_)) => "status",
            Outcome::Result(StreamResponse::ArtifactUpdate(_)) => "artifact",
            Outcome::Error(_) => "error",
        })
        .collect();
    assert_eq!(shapes, ["task", "status", "artifact", "artifact", "status"]);
    let Outcome::Result(StreamResponse::StatusUpdate(last)) = &items[4].outcome else {
        unreachable!()
    };
    assert!(last.status.state.is_interrupted());
    let Outcome::Result(StreamResponse::ArtifactUpdate(a)) = &items[3].outcome else {
        unreachable!()
    };
    assert_eq!((a.append, a.last_chunk), (Some(true), Some(true)));
}

#[test]
fn push_config_and_list_tasks_roundtrip() {
    let req: Request = roundtrip(&fixture("push_config_create.json"));
    let Call::CreateTaskPushNotificationConfig(cfg) = &req.call else {
        panic!("wrong call")
    };
    assert_eq!(cfg.url, "https://client.example.com/hook");
    assert_eq!(cfg.authentication.as_ref().unwrap().scheme, "Bearer");

    let r: ListTasksResult = roundtrip(&fixture("list_tasks.json"));
    let Outcome::Result(list) = r.outcome else {
        panic!("expected a result")
    };
    assert_eq!(list.next_page_token, "abc");
    assert_eq!(list.tasks[0].status.state, TaskState::Failed);
}

#[test]
fn errors_roundtrip_and_match_the_built_ones() {
    for (file, kind, msg) in [
        (
            "error_task_not_found.json",
            A2aError::TaskNotFound,
            "Task not found",
        ),
        (
            "error_version.json",
            A2aError::VersionNotSupported,
            "A2A version 0.3 is not supported",
        ),
    ] {
        let r: AgentCardResult = roundtrip(&fixture(file));
        let Outcome::Error(err) = &r.outcome else {
            panic!("expected an error")
        };
        assert_eq!(err.a2a_kind(), Some(kind));
        assert_eq!(err, &RpcError::a2a(kind, msg));
    }
    let built = serde_json::to_value(Response::<()>::err(
        Id::Null,
        RpcError::a2a(A2aError::UnsupportedOperation, "no"),
    ))
    .unwrap();
    assert_eq!(built["error"]["code"], -32004);
    assert_eq!(built["error"]["data"][0]["reason"], "UNSUPPORTED_OPERATION");
}
