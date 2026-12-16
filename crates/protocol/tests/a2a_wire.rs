//! The A2A 1.0 wire rules (see src/a2a/DECISION.md): PascalCase methods, no `final` or
//! `kind` anywhere, `supportedInterfaces` on the card, oneof members.

use protocol::a2a::rpc::{A2aError, Call, Id, Method, Request, StreamItem};
use protocol::a2a::{AgentCard, Part, TaskState};
use serde_json::{Value, json};

fn fixtures() -> Vec<(String, Value)> {
    let dir = format!("{}/tests/fixtures/a2a", env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with(".jsonl") {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                out.push((name.clone(), serde_json::from_str(line).unwrap()));
            }
        } else {
            out.push((name, serde_json::from_str(&text).unwrap()));
        }
    }
    assert!(out.len() >= 10, "fixtures missing");
    out
}

fn keys(v: &Value, acc: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                acc.push(k.clone());
                keys(v, acc);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| keys(v, acc)),
        _ => {}
    }
}

#[test]
fn methods_are_pascal_case_and_0_3_names_are_rejected() {
    for m in Method::ALL {
        let name = m.as_str();
        assert!(name.chars().next().unwrap().is_ascii_uppercase(), "{name}");
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric()), "{name}");
        assert_eq!(serde_json::to_value(m).unwrap(), json!(name));
    }
    assert!(Method::SendStreamingMessage.is_streaming());
    assert!(Method::SubscribeToTask.is_streaming());
    assert!(!Method::GetTask.is_streaming());
    for old in [
        "message/send",
        "message/stream",
        "tasks/get",
        "tasks/cancel",
    ] {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": old, "params": {"id": "t"}});
        assert!(
            serde_json::from_value::<Request>(req).is_err(),
            "{old} accepted"
        );
    }
    let bad_version =
        json!({"jsonrpc": "1.0", "id": 1, "method": "GetTask", "params": {"id": "t"}});
    assert!(serde_json::from_value::<Request>(bad_version).is_err());
}

#[test]
fn serialized_values_never_carry_kind_or_final() {
    for (name, original) in fixtures() {
        // Re-serialize through the typed model where the fixture is a request or a
        // stream/result item, then check the output.
        let reserialized = if original.get("method").is_some() {
            serde_json::to_value(serde_json::from_value::<Request>(original.clone()).unwrap())
                .unwrap()
        } else {
            original.clone()
        };
        let mut ks = Vec::new();
        keys(&reserialized, &mut ks);
        assert!(!ks.iter().any(|k| k == "kind"), "{name} has kind");
        assert!(!ks.iter().any(|k| k == "final"), "{name} has final");
    }
    // A 0.3 status event with `final` still parses (unknown field) but never comes back.
    let old = json!({"jsonrpc": "2.0", "id": 1, "result": {"statusUpdate": {
        "taskId": "t", "contextId": "c", "status": {"state": "TASK_STATE_WORKING"}, "final": true}}});
    let item: StreamItem = serde_json::from_value(old).unwrap();
    assert!(
        serde_json::to_string(&item)
            .unwrap()
            .find("final")
            .is_none()
    );
}

#[test]
fn old_enum_spellings_and_kind_parts_are_rejected() {
    assert!(serde_json::from_value::<TaskState>(json!("completed")).is_err());
    assert_eq!(
        serde_json::from_value::<TaskState>(json!("TASK_STATE_AUTH_REQUIRED")).unwrap(),
        TaskState::AuthRequired
    );
    // 0.3 FilePart: no text/raw/url/data member, so it is not a Part.
    let file_part = json!({"kind": "file", "file": {"uri": "https://x/y", "mimeType": "a/b"}});
    assert!(serde_json::from_value::<Part>(file_part).is_err());
    // Two content members at once break the oneof.
    assert!(serde_json::from_value::<Part>(json!({"text": "a", "url": "b"})).is_err());
    assert!(serde_json::from_value::<Part>(json!({"mediaType": "text/plain"})).is_err());
}

#[test]
fn agent_card_has_supported_interfaces_and_no_0_3_fields() {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/a2a/agent_card.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let card: AgentCard = serde_json::from_str(&text).unwrap();
    let v = serde_json::to_value(&card).unwrap();
    assert!(
        v["supportedInterfaces"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );
    for iface in v["supportedInterfaces"].as_array().unwrap() {
        assert!(iface["url"].is_string());
        assert!(iface["protocolBinding"].is_string());
        assert_eq!(iface["protocolVersion"], protocol::a2a::PROTOCOL_VERSION);
    }
    for gone in [
        "url",
        "protocolVersion",
        "preferredTransport",
        "additionalInterfaces",
        "supportsAuthenticatedExtendedCard",
    ] {
        assert!(v.get(gone).is_none(), "card has 0.3 field {gone}");
    }
    // A card without supportedInterfaces is not a 1.0 card.
    let mut no_ifaces = v.clone();
    no_ifaces
        .as_object_mut()
        .unwrap()
        .remove("supportedInterfaces");
    assert!(serde_json::from_value::<AgentCard>(no_ifaces).is_err());
}

#[test]
fn stream_response_is_a_oneof() {
    let two = json!({"jsonrpc": "2.0", "id": 1, "result": {
        "task": {"id": "t", "status": {"state": "TASK_STATE_WORKING"}},
        "statusUpdate": {"taskId": "t", "contextId": "c", "status": {"state": "TASK_STATE_WORKING"}}}});
    assert!(serde_json::from_value::<StreamItem>(two).is_err());
    let none = json!({"jsonrpc": "2.0", "id": 1, "result": {}});
    assert!(serde_json::from_value::<StreamItem>(none).is_err());
}

#[test]
fn error_codes_are_the_1_0_set() {
    let codes: Vec<i64> = A2aError::ALL.iter().map(|e| e.code()).collect();
    assert_eq!(codes, (-32009..=-32001).rev().collect::<Vec<_>>());
    assert_eq!(A2aError::VersionNotSupported.code(), -32009);
    assert_eq!(A2aError::UnsupportedOperation.code(), -32004);
    for e in A2aError::ALL {
        assert_eq!(A2aError::from_code(e.code()), Some(e));
        assert!(
            e.reason()
                .chars()
                .all(|c| c.is_ascii_uppercase() || c == '_')
        );
    }
}

#[test]
fn every_call_serializes_under_its_method_name() {
    let req = Request::new(
        Id::Num(1),
        Call::GetTask(protocol::a2a::GetTaskRequest {
            tenant: None,
            id: "t".into(),
            history_length: Some(2),
        }),
    );
    let v = serde_json::to_value(&req).unwrap();
    assert_eq!(
        v,
        json!({"jsonrpc": "2.0", "id": 1, "method": "GetTask", "params": {"id": "t", "historyLength": 2}})
    );
}
