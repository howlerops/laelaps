//! AG-UI 1.0 fixtures parse into the typed model and serialize back unchanged.

use protocol::agui::{
    Event, EventKind, Interrupt, Message, ResumeStatus, RunAgentInput, RunOutcome, SubagentOutcome,
    TextRole,
};
use serde_json::{Value, json};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/agui/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn events(name: &str) -> Vec<Event> {
    fixture(name)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let original: Value = serde_json::from_str(line).unwrap();
            let e: Event = serde_json::from_value(original.clone())
                .unwrap_or_else(|err| panic!("parse failed: {err}\n{line}"));
            assert_eq!(
                serde_json::to_value(&e).unwrap(),
                original,
                "round trip changed {line}"
            );
            e
        })
        .collect()
}

#[test]
fn every_event_type_roundtrips() {
    let mut all = events("run.jsonl");
    all.extend(events("interrupt.jsonl"));
    let mut types: Vec<String> = all.iter().map(Event::type_name).collect();
    types.sort();
    types.dedup();
    let expected = [
        "ACTIVITY_DELTA",
        "ACTIVITY_SNAPSHOT",
        "CUSTOM",
        "MESSAGES_SNAPSHOT",
        "RAW",
        "REASONING_ENCRYPTED_VALUE",
        "REASONING_END",
        "REASONING_MESSAGE_CONTENT",
        "REASONING_MESSAGE_END",
        "REASONING_MESSAGE_START",
        "REASONING_START",
        "RUN_FINISHED",
        "RUN_STARTED",
        "STATE_DELTA",
        "STATE_SNAPSHOT",
        "STEP_FINISHED",
        "STEP_STARTED",
        "SUBAGENT_FINISHED",
        "SUBAGENT_STARTED",
        "TEXT_MESSAGE_CHUNK",
        "TEXT_MESSAGE_CONTENT",
        "TEXT_MESSAGE_END",
        "TEXT_MESSAGE_START",
        "TOOL_CALL_ARGS",
        "TOOL_CALL_CHUNK",
        "TOOL_CALL_END",
        "TOOL_CALL_RESULT",
        "TOOL_CALL_START",
    ];
    assert_eq!(types, expected);
    // The ones the fixtures don't stream, built and round-tripped here.
    for v in [
        json!({"type": "RUN_ERROR", "message": "boom", "code": "E1"}),
        json!({"type": "REASONING_MESSAGE_CHUNK", "messageId": "r", "delta": "x"}),
        json!({"type": "SUBAGENT_ERROR", "subagentRunId": "s", "message": "failed"}),
    ] {
        let e: Event = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&e).unwrap(), v);
    }
}

#[test]
fn type_tags_are_screaming_snake() {
    for e in events("run.jsonl") {
        let t = e.type_name();
        assert!(t.chars().all(|c| c.is_ascii_uppercase() || c == '_'), "{t}");
    }
    assert!(
        serde_json::from_value::<Event>(
            json!({"type": "RunStarted", "threadId": "t", "runId": "r"})
        )
        .is_err()
    );
    assert!(serde_json::from_value::<Event>(json!({"type": "THINKING_START"})).is_err());
}

#[test]
fn base_fields_and_subagent_ids_land_in_base() {
    let run = events("run.jsonl");
    assert_eq!(run[0].base.timestamp, Some(1765850000000));
    let custom = run.iter().find(|e| e.type_name() == "CUSTOM").unwrap();
    assert_eq!(custom.base.metadata.as_ref().unwrap()["k"], "v");
    assert_eq!(custom.base.raw_event, Some(json!({"x": 1})));
    let started = run
        .iter()
        .find(|e| e.type_name() == "SUBAGENT_STARTED")
        .unwrap();
    assert_eq!(started.base.subagent_run_id.as_deref(), Some("sa-1"));
    // A SUBAGENT_* event without its id is not valid.
    assert!(
        serde_json::from_value::<Event>(json!({"type": "SUBAGENT_STARTED", "name": "x"})).is_err()
    );
}

#[test]
fn run_finished_carries_an_interrupt_outcome() {
    let evs = events("interrupt.jsonl");
    let EventKind::RunFinished {
        outcome: Some(RunOutcome::Interrupt { interrupts }),
        ..
    } = &evs[6].kind
    else {
        panic!("expected an interrupt outcome")
    };
    assert_eq!(interrupts.len(), 2);
    assert_eq!(interrupts[0].reason, "confirmation");
    assert_eq!(interrupts[0].tool_call_id.as_deref(), Some("tc-9"));
    assert!(interrupts[0].response_schema.is_some());
    let EventKind::SubagentFinished {
        outcome: Some(SubagentOutcome::Suspended { interrupt_ids }),
        ..
    } = &evs[4].kind
    else {
        panic!("expected a suspended subagent")
    };
    assert_eq!(interrupt_ids, &["int-1"]);
    // No outcome means success (legacy completion).
    let EventKind::RunFinished { outcome, .. } = &evs[9].kind else {
        unreachable!()
    };
    assert!(outcome.is_none());
}

#[test]
fn run_agent_input_roundtrips_with_resume() {
    let text = fixture("run_agent_input.json");
    let original: Value = serde_json::from_str(&text).unwrap();
    let input: RunAgentInput = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(&input).unwrap(), original);
    assert_eq!(input.resume.len(), 2);
    assert_eq!(input.resume[0].status, ResumeStatus::Resolved);
    assert_eq!(input.resume[1].status, ResumeStatus::Cancelled);
    assert!(input.resume[1].payload.is_none());
    assert!(
        matches!(input.messages[1], Message::Assistant { ref tool_calls, .. } if tool_calls.len() == 1)
    );

    let open = |id: &str| Interrupt {
        id: id.into(),
        reason: "confirmation".into(),
        message: None,
        tool_call_id: None,
        response_schema: None,
        expires_at: None,
        metadata: None,
        subagent_run_id: None,
    };
    assert!(input.check_resume(&[open("int-1"), open("int-2")]).is_ok());
    // Partial resumes and unknown interrupts are rejected.
    assert!(
        input
            .check_resume(&[open("int-1"), open("int-2"), open("int-3")])
            .is_err()
    );
    assert!(input.check_resume(&[open("int-1")]).is_err());
}

#[test]
fn messages_snapshot_has_every_role() {
    let run = events("run.jsonl");
    let EventKind::MessagesSnapshot { messages } = &run
        .iter()
        .find(|e| e.type_name() == "MESSAGES_SNAPSHOT")
        .unwrap()
        .kind
    else {
        unreachable!()
    };
    assert_eq!(messages.len(), 7);
    let start = run
        .iter()
        .find(|e| e.type_name() == "TEXT_MESSAGE_START")
        .unwrap();
    assert!(matches!(
        start.kind,
        EventKind::TextMessageStart {
            role: TextRole::Assistant,
            ..
        }
    ));
}
