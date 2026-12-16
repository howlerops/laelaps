//! M1A-005b: `TaskStream` turns a thread's NDJSON into A2A SSE frames, and `streaming_call`
//! reads the two streaming methods.

use a2a_edge::server::stream::{StreamCall, TaskStream, streaming_call};
use protocol::a2a::rpc::Id;
use serde_json::{Value, json};

fn envelope(seq: u64, task: Option<&str>, event: Value) -> Value {
    json!({
        "v": 1, "seq": seq, "thread_id": "th_1", "task_id": task, "run_id": "run_1",
        "ts": format!("2026-12-16T10:00:{seq:02}.000Z"), "event": event,
    })
}

fn ndjson(lines: &[Value]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// The JSON-RPC responses in an SSE text.
fn frames(text: &str) -> Vec<Value> {
    text.split("\n\n")
        .filter(|block| !block.is_empty())
        .map(|block| {
            let data = block.strip_prefix("data: ").expect("a data line");
            serde_json::from_str(data).expect("JSON")
        })
        .collect()
}

fn stored() -> Vec<Value> {
    vec![
        envelope(
            1,
            Some("tk_1"),
            json!({ "type": "UserMessage", "message_id": "m_u", "parts": [{ "type": "text", "text": "hi" }],
                    "author": { "kind": "user", "id": "usr_1" } }),
        ),
        envelope(
            2,
            Some("tk_1"),
            json!({ "type": "RunStarted", "reason": "prompt" }),
        ),
    ]
}

fn live() -> Vec<Value> {
    vec![
        envelope(
            4,
            Some("tk_other"),
            json!({ "type": "RunStarted", "reason": "prompt" }),
        ),
        envelope(
            5,
            Some("tk_1"),
            json!({ "type": "TextMessageStart", "message_id": "m_a", "role": "assistant" }),
        ),
        envelope(
            6,
            Some("tk_1"),
            json!({ "type": "TextMessageContent", "message_id": "m_a", "delta": "Hello" }),
        ),
        envelope(
            7,
            Some("tk_1"),
            json!({ "type": "TextMessageEnd", "message_id": "m_a" }),
        ),
        envelope(
            8,
            Some("tk_1"),
            json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
        ),
        envelope(
            9,
            Some("tk_1"),
            json!({ "type": "TextMessageStart", "message_id": "m_x", "role": "assistant" }),
        ),
    ]
}

fn whole() -> String {
    let mut text = ndjson(&stored());
    text.push_str("{\"head\":3}\n");
    text.push_str(&ndjson(&live()));
    text
}

fn stream() -> TaskStream {
    TaskStream::new(Id::Num(3), "tk_1", "th_1", vec!["tk_0".to_owned()], None)
}

#[test]
fn the_task_comes_first_then_its_updates_until_it_is_final() {
    let mut stream = stream();
    let out = frames(&stream.feed(whole().as_bytes()));
    assert!(stream.done());
    assert_eq!(out.len(), 3, "{out:#?}");
    for frame in &out {
        assert_eq!(frame["jsonrpc"], "2.0");
        assert_eq!(frame["id"], 3);
    }
    let task = &out[0]["result"]["task"];
    assert_eq!(task["id"], "tk_1");
    assert_eq!(task["status"]["state"], "TASK_STATE_WORKING");
    assert_eq!(task["history"][0]["referenceTaskIds"][0], "tk_0");
    let text = &out[1]["result"]["statusUpdate"];
    assert_eq!(text["status"]["message"]["parts"][0]["text"], "Hello");
    assert_eq!(text["metadata"]["ext/seq"], 7);
    let done = &out[2]["result"]["statusUpdate"];
    assert_eq!(done["status"]["state"], "TASK_STATE_COMPLETED");
    assert_eq!(done["metadata"]["ext/seq"], 8);
}

#[test]
fn bytes_split_anywhere_give_the_same_frames() {
    let text = whole();
    let mut once = stream();
    let all = once.feed(text.as_bytes());
    let mut split = stream();
    let mut pieces = String::new();
    for byte in text.as_bytes() {
        pieces.push_str(&split.feed(std::slice::from_ref(byte)));
    }
    assert_eq!(pieces, all);
}

#[test]
fn subscribers_of_one_log_see_the_same_frames() {
    let outs: Vec<String> = (0..3).map(|_| stream().feed(whole().as_bytes())).collect();
    assert!(outs.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn a_final_task_answers_itself_alone() {
    let mut text = ndjson(&stored());
    text.push_str(&ndjson(&[envelope(
        3,
        Some("tk_1"),
        json!({ "type": "RunError", "reason": "cancelled", "message": "stop" }),
    )]));
    text.push_str("{\"head\":3}\n");
    let mut stream = stream();
    let out = frames(&stream.feed(text.as_bytes()));
    assert!(stream.done());
    assert_eq!(out.len(), 1);
    assert_eq!(
        out[0]["result"]["task"]["status"]["state"],
        "TASK_STATE_CANCELED"
    );
}

#[test]
fn a_paused_task_stays_open_until_it_is_answered_and_done() {
    let mut text = ndjson(&stored());
    text.push_str(&ndjson(&[
        envelope(
            3,
            Some("tk_1"),
            json!({ "type": "Interrupt", "interrupt_id": "int_1", "kind": "approval", "title": "Allow?",
                    "expires_at": "2026-12-16T11:00:00.000Z" }),
        ),
        envelope(4, Some("tk_1"), json!({ "type": "RunFinished", "outcome": { "type": "interrupt", "interrupt_ids": ["int_1"] } })),
    ]));
    text.push_str("{\"head\":4}\n");
    let mut stream = stream();
    let out = frames(&stream.feed(text.as_bytes()));
    assert!(!stream.done(), "a paused task waits");
    assert_eq!(
        out[0]["result"]["task"]["status"]["state"],
        "TASK_STATE_INPUT_REQUIRED"
    );
    let next = ndjson(&[
        envelope(
            5,
            None,
            json!({ "type": "StateDelta", "scope": "usage", "patch": [] }),
        ),
        envelope(
            6,
            Some("tk_1"),
            json!({ "type": "InterruptResolved", "interrupt_id": "int_1",
                    "outcome": { "type": "selected", "option_id": "allow" },
                    "resolved_by": { "kind": "user", "id": "usr_1" } }),
        ),
        envelope(
            7,
            Some("tk_1"),
            json!({ "type": "RunStarted", "reason": "resume" }),
        ),
    ]);
    let out = frames(&stream.feed(next.as_bytes()));
    assert!(!stream.done());
    let states: Vec<&Value> = out
        .iter()
        .map(|f| &f["result"]["statusUpdate"]["status"]["state"])
        .collect();
    assert_eq!(
        states,
        ["TASK_STATE_WORKING", "TASK_STATE_WORKING"],
        "{out:#?}"
    );
    let end = ndjson(&[envelope(
        8,
        Some("tk_1"),
        json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
    )]);
    let out = frames(&stream.feed(end.as_bytes()));
    assert!(stream.done());
    assert_eq!(
        out[0]["result"]["statusUpdate"]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );
}

#[test]
fn the_streaming_methods_are_read_and_others_are_left_alone() {
    let body = |method: &str, params: Value| {
        json!({ "jsonrpc": "2.0", "id": "r1", "method": method, "params": params })
            .to_string()
            .into_bytes()
    };
    assert!(streaming_call(Some("1.0"), &body("GetTask", json!({ "id": "tk_1" }))).is_none());
    assert!(streaming_call(Some("1.0"), b"not json").is_none());

    let Some(Ok((id, StreamCall::Subscribe(task)))) = streaming_call(
        Some("1.0"),
        &body("SubscribeToTask", json!({ "id": "tk_1" })),
    ) else {
        panic!("a subscribe");
    };
    assert_eq!((id, task.as_str()), (Id::Str("r1".to_owned()), "tk_1"));

    let message = json!({ "message": { "messageId": "m1", "role": "ROLE_USER", "parts": [{ "text": "hi" }] } });
    let Some(Ok((_, StreamCall::Send(params)))) =
        streaming_call(Some("1.0"), &body("SendStreamingMessage", message.clone()))
    else {
        panic!("a send");
    };
    assert_eq!(params.message_id, "m1");

    let Some(Err(error)) = streaming_call(None, &body("SendStreamingMessage", message)) else {
        panic!("no version is an error");
    };
    assert_eq!(error["error"]["code"], -32009);
    assert_eq!(error["id"], "r1");
    let Some(Err(error)) = streaming_call(Some("1.0"), &body("SubscribeToTask", json!({}))) else {
        panic!("no id is an error");
    };
    assert_eq!(error["error"]["code"], -32602);
}
