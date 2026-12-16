//! The AG-UI pairing validator.

use protocol::agui::Event;
use protocol::agui::pairing::Validator;
use serde_json::{Value, json};

fn parse(values: &[Value]) -> Vec<Event> {
    values
        .iter()
        .map(|v| serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{e}: {v}")))
        .collect()
}

fn fixture(name: &str) -> Vec<Event> {
    let path = format!("{}/tests/fixtures/agui/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn start() -> Value {
    json!({"type": "RUN_STARTED", "threadId": "t", "runId": "r"})
}
fn finish() -> Value {
    json!({"type": "RUN_FINISHED", "threadId": "t", "runId": "r"})
}

/// The index and reason of the first broken rule.
fn broken(values: &[Value]) -> (usize, String) {
    let err = Validator::check_all(&parse(values)).expect_err("expected a pairing error");
    (err.index, err.reason)
}

#[test]
fn the_fixture_streams_pass() {
    Validator::check_all(&fixture("run.jsonl")).unwrap();
    Validator::check_all(&fixture("interrupt.jsonl")).unwrap();
}

#[test]
fn text_message_content_without_start_is_rejected() {
    let (i, why) = broken(&[
        start(),
        json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": "hi"}),
        finish(),
    ]);
    assert_eq!(i, 1);
    assert!(
        why.contains("TEXT_MESSAGE_CONTENT") && why.contains("without a start"),
        "{why}"
    );
    // Content for another id than the open one is rejected too.
    let (i, _) = broken(&[
        start(),
        json!({"type": "TEXT_MESSAGE_START", "messageId": "a", "role": "assistant"}),
        json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "b", "delta": "hi"}),
    ]);
    assert_eq!(i, 2);
}

#[test]
fn an_unclosed_subagent_before_run_finished_is_rejected() {
    let (i, why) = broken(&[
        start(),
        json!({"type": "SUBAGENT_STARTED", "subagentRunId": "s", "name": "helper"}),
        json!({"type": "TEXT_MESSAGE_CHUNK", "messageId": "m", "delta": "x", "subagentRunId": "s"}),
        finish(),
    ]);
    assert_eq!(i, 3);
    assert!(why.contains("subagent s still open"), "{why}");
}

#[test]
fn other_open_streams_block_run_finished() {
    for opener in [
        json!({"type": "TEXT_MESSAGE_START", "messageId": "m", "role": "assistant"}),
        json!({"type": "TOOL_CALL_START", "toolCallId": "c", "toolCallName": "x"}),
        json!({"type": "STEP_STARTED", "stepName": "s"}),
        json!({"type": "REASONING_START", "messageId": "r"}),
    ] {
        let (i, why) = broken(&[start(), opener, finish()]);
        assert_eq!(i, 2, "{why}");
        assert!(why.contains("still open"), "{why}");
    }
}

#[test]
fn run_lifecycle_rules() {
    // Nothing before RUN_STARTED.
    assert_eq!(
        broken(&[json!({"type": "STEP_STARTED", "stepName": "s"})]).0,
        0
    );
    // No second RUN_STARTED inside a run.
    assert_eq!(broken(&[start(), start()]).0, 1);
    // Nothing after RUN_ERROR, not even a new run.
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "RUN_ERROR", "message": "x"}),
            start()
        ])
        .0,
        2
    );
    // A stream that ends inside a run.
    assert_eq!(broken(&[start()]).0, 1);
    // An interrupt outcome with no interrupts.
    let empty = json!({"type": "RUN_FINISHED", "threadId": "t", "runId": "r",
        "outcome": {"type": "interrupt", "interrupts": []}});
    assert_eq!(broken(&[start(), empty]).0, 1);
    // RUN_ERROR closes whatever is open.
    Validator::check_all(&parse(&[
        start(),
        json!({"type": "TEXT_MESSAGE_START", "messageId": "m", "role": "assistant"}),
        json!({"type": "RUN_ERROR", "message": "x"}),
    ]))
    .unwrap();
}

#[test]
fn start_end_and_chunk_rules() {
    // Reopening an id.
    let m = json!({"type": "TEXT_MESSAGE_START", "messageId": "m", "role": "assistant"});
    assert_eq!(broken(&[start(), m.clone(), m]).0, 2);
    // Empty content delta.
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "TEXT_MESSAGE_START", "messageId": "m", "role": "assistant"}),
            json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": ""}),
        ])
        .0,
        2
    );
    // Tool args without a start; a result before the end.
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "TOOL_CALL_ARGS", "toolCallId": "c", "delta": "{}"})
        ])
        .0,
        1
    );
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "TOOL_CALL_START", "toolCallId": "c", "toolCallName": "x"}),
            json!({"type": "TOOL_CALL_RESULT", "messageId": "m", "toolCallId": "c", "content": "ok"}),
        ])
        .0,
        2
    );
    // A first chunk with no id; a first tool chunk with no name.
    assert_eq!(
        broken(&[start(), json!({"type": "TEXT_MESSAGE_CHUNK", "delta": "x"})]).0,
        1
    );
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "TOOL_CALL_CHUNK", "toolCallId": "c", "delta": "x"})
        ])
        .0,
        1
    );
    // STEP_FINISHED for a step that never started.
    assert_eq!(
        broken(&[start(), json!({"type": "STEP_FINISHED", "stepName": "s"})]).0,
        1
    );
    // An event for a subagent that is not open.
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "CUSTOM", "name": "x", "value": 1, "subagentRunId": "nope"})
        ])
        .0,
        1
    );
    // REASONING_END with a reasoning message still open.
    assert_eq!(
        broken(&[
            start(),
            json!({"type": "REASONING_START", "messageId": "r"}),
            json!({"type": "REASONING_MESSAGE_START", "messageId": "rm", "role": "reasoning"}),
            json!({"type": "REASONING_END", "messageId": "r"}),
        ])
        .0,
        3
    );
    // Chunks close themselves at the end of the run.
    Validator::check_all(&parse(&[
        start(),
        json!({"type": "TEXT_MESSAGE_CHUNK", "messageId": "m", "delta": "x"}),
        finish(),
    ]))
    .unwrap();
}
