//! M7-006: lines from the omp extension become a valid TurnEvent log.

use protocol::mapping::acp_turn::{validate_complete, validate_sequence};
use protocol::turn_event::{
    Actor, ActorKind, Envelope, Event, InterruptResolved, ResolvedOutcome, ThreadSeq,
};
use runner::omp_bridge::{BridgeMessage, LineError, OmpBridge, parse_line, tool_kind};

const T0: u64 = 1_797_368_060_000;

fn new_bridge(thread: &str, machine: Option<String>) -> OmpBridge {
    OmpBridge::with_ids(
        thread,
        machine,
        std::sync::Arc::new(sidecar::bridge::SequentialGenerator::new()),
    )
}

/// Feeds lines (as the extension writes them) and returns the stamped envelopes.
fn run(bridge: &mut OmpBridge, lines: &[&str]) -> Vec<Envelope> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let msg = parse_line(line).unwrap_or_else(|e| panic!("line {i}: {e:?}: {line}"));
        out.extend(bridge.on_message(msg, T0 + i as u64 * 10));
    }
    out
}

fn stamp(envelopes: Vec<Envelope>) -> Vec<Envelope> {
    let mut seq = ThreadSeq::new();
    envelopes
        .into_iter()
        .map(|e| seq.stamp(e).expect("stamp"))
        .collect()
}

fn types(envelopes: &[Envelope]) -> Vec<String> {
    envelopes
        .iter()
        .map(|e| {
            serde_json::to_value(&e.event).expect("event json")["type"]
                .as_str()
                .unwrap_or("?")
                .to_owned()
        })
        .collect()
}

/// The lines real omp 19.6.1 wrote for "read hello.txt" with a scripted model (captured from
/// `packages/omp-bridge/e2e/run.sh`; the tool result is shortened).
const READ_RUN: &[&str] = &[
    r#"{"v":1,"kind":"session","session_id":"01a27b7c-1614-748a-9a93-70ae4cf7e347","cwd":"/tmp/omp-e2e"}"#,
    r#"{"v":1,"kind":"run_started","reason":"prompt","prompt":"read hello.txt"}"#,
    r#"{"v":1,"kind":"message_end","message_id":"m1797368060689","role":"assistant"}"#,
    r#"{"v":1,"kind":"tool_start","tool_call_id":"mock-tc-1","tool_name":"read","args":{"path":"hello.txt"}}"#,
    r#"{"v":1,"kind":"tool_end","tool_call_id":"mock-tc-1","tool_name":"read","is_error":false,"result":{"content":[{"type":"text","text":"hi"}],"details":{"fileSize":3}}}"#,
    r#"{"v":1,"kind":"text_delta","message_id":"m1797368060829","delta":"Read it. The file says hi."}"#,
    r#"{"v":1,"kind":"message_end","message_id":"m1797368060829","role":"assistant"}"#,
    r#"{"v":1,"kind":"run_finished","stop_reason":"stop"}"#,
    r#"{"v":1,"kind":"shutdown"}"#,
];

#[test]
fn a_real_omp_run_maps_to_a_complete_valid_log() {
    let mut bridge = new_bridge("th_omp", Some("mac_1".to_owned()));
    let log = stamp(run(&mut bridge, READ_RUN));
    validate_complete(&log).expect("valid complete log");
    assert_eq!(
        types(&log),
        [
            "UserMessage",
            "RunStarted",
            "ToolCallStart",
            "ToolCallArgs",
            "ToolCallResult",
            "ToolCallEnd",
            "TextMessageStart",
            "TextMessageContent",
            "TextMessageEnd",
            "RunFinished",
        ]
    );
    assert_eq!(bridge.session_id(), "01a27b7c-1614-748a-9a93-70ae4cf7e347");
    let json = serde_json::to_value(&log).expect("json");
    assert_eq!(json[0]["event"]["parts"][0]["text"], "read hello.txt");
    assert_eq!(json[0]["event"]["author"]["id"], "local");
    assert_eq!(json[1]["event"]["agent_id"], "omp");
    assert_eq!(json[1]["event"]["machine_id"], "mac_1");
    assert_eq!(json[2]["event"]["kind"], "read");
    assert_eq!(json[3]["event"]["raw_input"]["path"], "hello.txt");
    assert_eq!(json[4]["event"]["content"][0]["text"], "hi");
    assert_eq!(json[7]["event"]["delta"], "Read it. The file says hi.");
    assert_eq!(json[9]["event"]["outcome"]["stop_reason"], "end_turn");
}

const APPROVAL_RUN: &[&str] = &[
    r#"{"v":1,"kind":"session","session_id":"s1"}"#,
    r#"{"v":1,"kind":"run_started","reason":"prompt","prompt":"list files"}"#,
    r#"{"v":1,"kind":"text_delta","message_id":"m1","delta":"Listing."}"#,
    r#"{"v":1,"kind":"approval_requested","approval_id":"ap1","tool_call_id":"tc1","tool_name":"bash","prompt":"Run ls -la?","answerable":true}"#,
];

const AFTER_APPROVAL: &[&str] = &[
    r#"{"v":1,"kind":"tool_start","tool_call_id":"tc1","tool_name":"bash","args":{"command":"ls -la"}}"#,
    r#"{"v":1,"kind":"tool_end","tool_call_id":"tc1","tool_name":"bash","is_error":false,"result":{"content":[{"type":"text","text":"a.rs"}]}}"#,
    r#"{"v":1,"kind":"run_finished","stop_reason":"stop"}"#,
];

#[test]
fn an_approval_pauses_the_run_and_the_hubs_answer_goes_back_to_omp() {
    let mut bridge = new_bridge("th_omp", None);
    let mut log = run(&mut bridge, APPROVAL_RUN);
    let json = serde_json::to_value(&log).expect("json");
    let interrupt = &json[log.len() - 2]["event"];
    assert_eq!(interrupt["type"], "Interrupt");
    assert_eq!(interrupt["interrupt_id"], "int_1");
    assert_eq!(json[log.len() - 1]["event"]["outcome"]["type"], "interrupt");
    let text = interrupt.to_string();
    for option in ["allow_once", "allow_always", "reject_once"] {
        assert!(text.contains(option), "{option} offered: {text}");
    }
    assert!(text.contains("Run ls -la?"), "omp's prompt is the title");
    assert_eq!(bridge.open_interrupts().collect::<Vec<_>>(), ["int_1"]);

    // The phone picks "Allow for this session": omp gets "session".
    assert_eq!(bridge.answer("int_9", "allow_once"), None);
    assert_eq!(bridge.answer("int_1", "nope"), None);
    let line = bridge.answer("int_1", "allow_always").expect("answer line");
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line).expect("json"),
        serde_json::json!({"kind": "resolve_approval", "approval_id": "ap1", "answer": "session"})
    );

    // The hub records its own InterruptResolved; omp then reports the approval resolved.
    log.push(Envelope::new(
        "th_omp",
        Some("task_1".to_owned()),
        None,
        "2026-12-15T21:00:00.000Z",
        InterruptResolved {
            interrupt_id: "int_1".to_owned(),
            outcome: ResolvedOutcome::Selected {
                option_id: "allow_always".to_owned(),
            },
            resolved_by: Actor {
                kind: ActorKind::User,
                id: "usr_1".to_owned(),
                name: None,
                device_id: Some("phone".to_owned()),
            },
        },
    ));
    let resolved = parse_line(
        r#"{"v":1,"kind":"approval_resolved","approval_id":"ap1","approved":true,"by":"extension"}"#,
    )
    .expect("line");
    let resumed = bridge.on_message(resolved, T0 + 1000);
    assert_eq!(
        types(&resumed),
        ["RunStarted"],
        "resumes without a second resolve"
    );
    log.extend(resumed);
    log.extend(run(&mut bridge, AFTER_APPROVAL));
    let log = stamp(log);
    validate_complete(&log).expect("valid complete log");
    assert_eq!(bridge.open_interrupts().count(), 0);
    assert_eq!(bridge.answer("int_1", "allow_once"), None, "closed");
}

#[test]
fn an_approval_answered_in_omp_resolves_the_interrupt_locally() {
    let mut bridge = new_bridge("th_omp", None);
    let mut log = run(&mut bridge, APPROVAL_RUN);
    let resolved = parse_line(
        r#"{"v":1,"kind":"approval_resolved","approval_id":"ap1","approved":false,"by":"local"}"#,
    )
    .expect("line");
    let out = bridge.on_message(resolved, T0 + 1000);
    assert_eq!(types(&out), ["InterruptResolved", "RunStarted"]);
    let json = serde_json::to_value(&out[0]).expect("json");
    assert_eq!(json["event"]["outcome"]["option_id"], "reject_once");
    assert_eq!(json["event"]["resolved_by"]["id"], "local");
    log.extend(out);
    log.extend(run(
        &mut bridge,
        &[r#"{"v":1,"kind":"run_finished","stop_reason":"stop"}"#],
    ));
    validate_complete(&stamp(log)).expect("valid complete log");
}

#[test]
fn an_approval_omp_alone_can_answer_is_not_offered_to_the_hub() {
    let mut bridge = new_bridge("th_omp", None);
    let mut lines = APPROVAL_RUN.to_vec();
    lines[3] = r#"{"v":1,"kind":"approval_requested","approval_id":"ap1","tool_call_id":"tc1","tool_name":"bash","answerable":false}"#;
    let log = run(&mut bridge, &lines);
    assert!(!types(&log).contains(&"Interrupt".to_owned()));
    assert_eq!(bridge.open_interrupts().count(), 0);
    validate_sequence(&stamp(log)).expect("valid so far");
}

#[test]
fn errors_and_exits_end_the_run() {
    let mut bridge = new_bridge("th_omp", None);
    let log = run(
        &mut bridge,
        &[
            r#"{"v":1,"kind":"run_started","reason":"prompt","prompt":"hi"}"#,
            r#"{"v":1,"kind":"thinking_delta","message_id":"m1","delta":"hmm"}"#,
            r#"{"v":1,"kind":"run_error","message":"rate limited"}"#,
        ],
    );
    assert_eq!(types(&log).last().map(String::as_str), Some("RunError"));
    assert!(types(&log).contains(&"ReasoningMessageContent".to_owned()));
    validate_complete(&stamp(log)).expect("valid");

    let mut bridge = new_bridge("th_omp", None);
    let log = run(
        &mut bridge,
        &[
            r#"{"v":1,"kind":"run_started","reason":"prompt","prompt":"hi"}"#,
            r#"{"v":1,"kind":"tool_start","tool_call_id":"t1","tool_name":"bash","args":{}}"#,
            r#"{"v":1,"kind":"shutdown"}"#,
        ],
    );
    let last = log.last().expect("events");
    assert!(
        matches!(&last.event, Event::RunError(e) if e.code.as_deref() == Some("harness_exited"))
    );
    validate_complete(&stamp(log)).expect("valid");

    // A second prompt is a new task.
    let mut bridge = new_bridge("th_omp", None);
    let log = run(
        &mut bridge,
        &[
            r#"{"v":1,"kind":"run_started","reason":"prompt","prompt":"one"}"#,
            r#"{"v":1,"kind":"run_finished","stop_reason":"stop"}"#,
            r#"{"v":1,"kind":"run_started","reason":"prompt","prompt":"two"}"#,
            r#"{"v":1,"kind":"run_finished","stop_reason":"length"}"#,
        ],
    );
    let tasks: Vec<_> = log.iter().filter_map(|e| e.task_id.clone()).collect();
    assert!(tasks.contains(&"task_1".to_owned()) && tasks.contains(&"task_2".to_owned()));
    validate_complete(&stamp(log)).expect("valid");
}

#[test]
fn bad_lines_are_rejected_not_fatal() {
    assert_eq!(parse_line("nope"), Err(LineError::NotJson));
    assert_eq!(
        parse_line(r#"{"kind":"shutdown"}"#),
        Err(LineError::Version)
    );
    assert_eq!(
        parse_line(r#"{"v":2,"kind":"shutdown"}"#),
        Err(LineError::Version)
    );
    assert_eq!(
        parse_line(r#"{"v":1,"kind":"plan_review"}"#),
        Err(LineError::UnknownKind("plan_review".to_owned()))
    );
    assert_eq!(
        parse_line(r#"{"v":1,"kind":"text_delta"}"#),
        Err(LineError::Missing("delta"))
    );
    assert_eq!(
        parse_line(r#"{"v":1,"kind":"message_end"}"#),
        Ok(BridgeMessage::MessageEnd)
    );
}

#[test]
fn omp_tools_get_acp_kinds() {
    assert_eq!(tool_kind("read"), "read");
    assert_eq!(tool_kind("edit"), "edit");
    assert_eq!(tool_kind("bash"), "execute");
    assert_eq!(tool_kind("grep"), "search");
    assert_eq!(tool_kind("fetch"), "fetch");
    assert_eq!(tool_kind("something_new"), "other");
}

/// Acceptance for M7-006: the approval turn through the bridge gives the same log as the ACP
/// path (`sm` driving `omp acp`) given the same turn as ACP messages.
#[test]
fn the_bridge_matches_the_acp_path_for_a_turn_with_an_approval() {
    use protocol::acp;
    use protocol::mapping::acp_turn::{AcpTurnMapper, LocalPrompt, StartTask};
    use protocol::turn_event::{ContentPart, format_timestamp};

    let ts = |i: u64| format_timestamp(T0 + i * 10);
    let mut acp_log = Vec::new();
    let mut m = AcpTurnMapper::with_sequential_ids("th_omp");
    let mut start = StartTask::new("task_1");
    start.agent_id = Some("omp".to_owned());
    start.user_message = Some(LocalPrompt {
        parts: vec![ContentPart::Text {
            text: "list files".to_owned(),
        }],
        author: runner::omp_bridge::local_user(),
    });
    acp_log.extend(m.start_task(start, &ts(1)));
    let update = |m: &mut AcpTurnMapper, u: serde_json::Value, t: &str| {
        m.on_session_update_json(&serde_json::json!({"sessionId": "s1", "update": u}), t)
            .expect("update")
    };
    acp_log.extend(update(
        &mut m,
        serde_json::json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Listing."}}),
        &ts(2),
    ));
    let request: acp::RequestPermissionRequest = serde_json::from_value(serde_json::json!({
        "sessionId": "s1",
        "toolCall": {"toolCallId": "tc1", "title": "Run ls -la?", "kind": "execute", "status": "pending"},
        "options": [
            {"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "allow_always", "name": "Allow for this session", "kind": "allow_always"},
            {"optionId": "reject_once", "name": "Deny", "kind": "reject_once"}
        ]
    }))
    .expect("request");
    acp_log.extend(m.on_request_permission(
        &request,
        "int_1",
        &format_timestamp(T0 + 30 + runner::omp_bridge::APPROVAL_TTL_MS),
        &ts(3),
    ));
    m.note_interrupt_resolved("int_1");
    acp_log.extend(m.resume(&format_timestamp(T0 + 1000)));
    acp_log.extend(update(
        &mut m,
        serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": "tc1", "title": "bash", "kind": "execute", "status": "in_progress", "rawInput": {"command": "ls -la"}}),
        &ts(0),
    ));
    acp_log.extend(update(
        &mut m,
        serde_json::json!({"sessionUpdate": "tool_call_update", "toolCallId": "tc1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "a.rs"}}]}),
        &ts(1),
    ));
    acp_log.extend(m.on_prompt_response(acp::StopReason::EndTurn, &ts(2)));

    let mut bridge = new_bridge("th_omp", None);
    let mut bridge_log = run(&mut bridge, APPROVAL_RUN);
    bridge_log.extend(
        bridge.on_message(
            parse_line(r#"{"v":1,"kind":"approval_resolved","approval_id":"ap1","approved":true,"by":"extension"}"#)
                .expect("line"),
            T0 + 1000,
        ),
    );
    bridge_log.extend(run(&mut bridge, AFTER_APPROVAL));

    let strip = |log: Vec<Envelope>| -> Vec<serde_json::Value> {
        log.into_iter()
            .map(|e| {
                let mut v = serde_json::to_value(e).expect("json");
                v.as_object_mut().expect("object").remove("raw");
                v
            })
            .collect()
    };
    assert_eq!(strip(bridge_log), strip(acp_log));
}
