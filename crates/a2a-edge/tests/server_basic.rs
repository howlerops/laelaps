//! M1A-005a: the A2A server pieces our fleet agents answer through: the Agent Card, the
//! JSON-RPC envelope with the `A2A-Version` check, and the TurnEvent → `Task` projection.

use std::future::Future;
use std::path::Path;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use a2a_edge::server::EXT_TURN_EVENT;
use a2a_edge::server::card::{self, CardSpec, SkillSpec};
use a2a_edge::server::rpc::{self, Backend};
use a2a_edge::server::task::project;
use protocol::a2a::rpc::{A2aError, RpcError};
use protocol::a2a::{
    GetTaskRequest, ListTasksRequest, ListTasksResponse, Message, Part, Role, SendMessageResponse,
    Task, TaskIdRequest, TaskState, TaskStatus,
};
use protocol::turn_event::Envelope;
use serde_json::{Value, json};

/// Polls a future that never waits (the fake backend answers at once).
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

fn spec() -> CardSpec {
    CardSpec {
        name: "reviewer".to_owned(),
        description: "Reviews pull requests on the build box.".to_owned(),
        url: "https://hub.example/a2a/agents/aa_1".to_owned(),
        version: "0.1.0".to_owned(),
        skills: vec![SkillSpec {
            id: "review".to_owned(),
            name: "Review".to_owned(),
            description: "Reads a diff and comments.".to_owned(),
            tags: vec!["code-review".to_owned()],
            examples: vec!["Review PR 12".to_owned()],
        }],
        provider: None,
        streaming: false,
        push_notifications: false,
    }
}

// ---- the card -----------------------------------------------------------------------------

#[test]
fn card_has_the_interface_capabilities_and_security() {
    let card = card::to_json(&card::build(&spec()));
    assert_eq!(card["name"], "reviewer");
    assert_eq!(
        card["supportedInterfaces"],
        json!([{
            "url": "https://hub.example/a2a/agents/aa_1",
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0",
        }])
    );
    assert_eq!(card["capabilities"]["streaming"], false);
    assert_eq!(card["capabilities"]["pushNotifications"], false);
    let extensions = card["capabilities"]["extensions"]
        .as_array()
        .expect("extensions");
    assert_eq!(extensions.len(), 1);
    assert_eq!(extensions[0]["uri"], EXT_TURN_EVENT);
    assert_eq!(extensions[0]["required"], false);
    assert_eq!(card["skills"][0]["id"], "review");
    assert_eq!(card["defaultInputModes"], json!(["text/plain"]));
    assert_eq!(
        card["securitySchemes"]["a2aKey"]["httpAuthSecurityScheme"]["scheme"],
        "Bearer"
    );
    assert_eq!(
        card["securityRequirements"],
        json!([{"schemes": {"a2aKey": {"list": []}}}])
    );
    // 1.0 shape: no 0.3 fields.
    for old in [
        "url",
        "preferredTransport",
        "additionalInterfaces",
        "protocolVersion",
    ] {
        assert!(card.get(old).is_none(), "0.3 field {old} on the card");
    }
    // The card parses back as a 1.0 card.
    let back: protocol::a2a::AgentCard = serde_json::from_value(card).expect("a card");
    assert_eq!(back.supported_interfaces[0].protocol_version, "1.0");
}

#[test]
fn a_card_without_skills_gets_one_chat_skill() {
    let mut spec = spec();
    spec.skills.clear();
    let card = card::to_json(&card::build(&spec));
    assert_eq!(card["skills"][0]["id"], "chat");
    assert_eq!(card["skills"][0]["description"], spec.description);
}

// ---- JSON-RPC -----------------------------------------------------------------------------

#[derive(Default)]
struct Fake {
    sent: Vec<rpc::SendParams>,
    asked: Vec<GetTaskRequest>,
}

fn task(id: &str, state: TaskState) -> Task {
    Task {
        id: id.to_owned(),
        context_id: Some("th_1".to_owned()),
        status: TaskStatus {
            state,
            message: None,
            timestamp: None,
        },
        artifacts: Vec::new(),
        history: Vec::new(),
        metadata: None,
    }
}

impl Backend for Fake {
    async fn send_message(
        &mut self,
        request: rpc::SendParams,
    ) -> Result<SendMessageResponse, RpcError> {
        self.sent.push(request);
        Ok(SendMessageResponse::Task(task(
            "tk_1",
            TaskState::Submitted,
        )))
    }

    async fn list_tasks(
        &mut self,
        request: ListTasksRequest,
    ) -> Result<ListTasksResponse, RpcError> {
        Ok(ListTasksResponse {
            tasks: vec![task("tk_1", TaskState::Working)],
            next_page_token: String::new(),
            page_size: request.page_size,
            total_size: Some(1),
        })
    }

    async fn cancel_task(&mut self, request: TaskIdRequest) -> Result<Task, RpcError> {
        if request.id == "tk_1" {
            Ok(task("tk_1", TaskState::Canceled))
        } else {
            Err(RpcError::a2a(A2aError::TaskNotFound, "no such task"))
        }
    }

    async fn get_task(&mut self, request: GetTaskRequest) -> Result<Task, RpcError> {
        let known = request.id == "tk_1";
        self.asked.push(request);
        if known {
            Ok(task("tk_1", TaskState::Working))
        } else {
            Err(RpcError::a2a(A2aError::TaskNotFound, "no such task"))
        }
    }
}

fn call(fake: &mut Fake, version: Option<&str>, body: &str) -> Value {
    block_on(rpc::handle(fake, version, body.as_bytes()))
}

fn send_body(id: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "SendMessage",
        "params": {
            "message": {
                "messageId": "m_1",
                "role": "ROLE_USER",
                "parts": [{"text": "review PR 12"}],
            }
        }
    })
    .to_string()
}

fn error_code(answer: &Value) -> i64 {
    answer["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("not an error: {answer}"))
}

#[test]
fn send_message_reaches_the_backend_and_answers_a_task() {
    let mut fake = Fake::default();
    let answer = call(&mut fake, Some("1.0"), &send_body(json!(7)));
    assert_eq!(answer["jsonrpc"], "2.0");
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["task"]["id"], "tk_1");
    assert_eq!(
        answer["result"]["task"]["status"]["state"],
        "TASK_STATE_SUBMITTED"
    );
    assert_eq!(fake.sent.len(), 1);
    assert_eq!(
        rpc::part_text(&fake.sent[0].parts[0]).unwrap(),
        Some("review PR 12")
    );
}

#[test]
fn get_task_answers_the_task_or_task_not_found() {
    let mut fake = Fake::default();
    let body = |id: &str| {
        json!({"jsonrpc": "2.0", "id": "a", "method": "GetTask", "params": {"id": id, "historyLength": 2}})
            .to_string()
    };
    let answer = call(&mut fake, Some(" 1.0 "), &body("tk_1"));
    assert_eq!(answer["result"]["status"]["state"], "TASK_STATE_WORKING");
    assert_eq!(fake.asked[0].history_length, Some(2));
    let answer = call(&mut fake, Some("1.0"), &body("tk_9"));
    assert_eq!(error_code(&answer), A2aError::TaskNotFound.code());
    assert_eq!(answer["error"]["data"][0]["reason"], "TASK_NOT_FOUND");
    assert_eq!(answer["id"], "a");
}

#[test]
fn a_missing_or_other_version_is_version_not_supported() {
    for version in [None, Some("0.3"), Some("1.1"), Some("")] {
        let mut fake = Fake::default();
        let answer = call(&mut fake, version, &send_body(json!("x")));
        assert_eq!(
            error_code(&answer),
            A2aError::VersionNotSupported.code(),
            "{version:?}: {answer}"
        );
        assert_eq!(
            answer["error"]["data"][0]["reason"],
            "VERSION_NOT_SUPPORTED"
        );
        assert_eq!(answer["id"], "x", "the error keeps the request id");
        assert!(fake.sent.is_empty(), "{version:?} reached the backend");
    }
}

#[test]
fn malformed_requests_get_the_json_rpc_errors() {
    let mut fake = Fake::default();
    let cases = [
        ("{not json", -32700),
        ("[]", -32600),
        (
            r#"{"jsonrpc":"1.0","id":1,"method":"GetTask","params":{"id":"t"}}"#,
            -32600,
        ),
        (
            r#"{"jsonrpc":"2.0","id":{},"method":"GetTask","params":{"id":"t"}}"#,
            -32600,
        ),
        (r#"{"jsonrpc":"2.0","id":1,"params":{}}"#, -32600),
        (
            r#"{"jsonrpc":"2.0","id":1,"method":"message/send","params":{}}"#,
            -32601,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"method":"GetTask","params":{"nope":1}}"#,
            -32602,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{"message":{}}}"#,
            -32602,
        ),
    ];
    for (body, code) in cases {
        let answer = call(&mut fake, Some("1.0"), body);
        assert_eq!(error_code(&answer), code, "{body}: {answer}");
    }
    assert!(fake.sent.is_empty() && fake.asked.is_empty());
}

#[test]
fn methods_not_served_yet_say_so() {
    let mut fake = Fake::default();
    let cases = [
        (
            "SendStreamingMessage",
            json!({"message": {"messageId": "m", "role": "ROLE_USER", "parts": [{"text": "hi"}]}}),
            A2aError::UnsupportedOperation,
        ),
        (
            "SubscribeToTask",
            json!({"id": "tk_1"}),
            A2aError::UnsupportedOperation,
        ),
        (
            "CreateTaskPushNotificationConfig",
            json!({"taskId": "tk_1", "url": "https://example.com/hook"}),
            A2aError::PushNotificationNotSupported,
        ),
        (
            "ListTaskPushNotificationConfigs",
            json!({"taskId": "tk_1"}),
            A2aError::PushNotificationNotSupported,
        ),
        (
            "GetExtendedAgentCard",
            json!({}),
            A2aError::ExtendedAgentCardNotConfigured,
        ),
    ];
    for (method, params, kind) in cases {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let answer = call(&mut fake, Some("1.0"), &body.to_string());
        assert_eq!(error_code(&answer), kind.code(), "{method}: {answer}");
    }
    // The extended card takes no params at all.
    let answer = call(
        &mut fake,
        Some("1.0"),
        r#"{"jsonrpc":"2.0","id":2,"method":"GetExtendedAgentCard"}"#,
    );
    assert_eq!(
        error_code(&answer),
        A2aError::ExtendedAgentCardNotConfigured.code()
    );
}

#[test]
fn list_and_cancel_reach_the_backend() {
    let mut fake = Fake::default();
    let listed = call(
        &mut fake,
        Some("1.0"),
        r#"{"jsonrpc":"2.0","id":1,"method":"ListTasks","params":{"pageSize":5,"status":"TASK_STATE_WORKING"}}"#,
    );
    assert_eq!(listed["result"]["tasks"][0]["id"], "tk_1", "{listed}");
    assert_eq!(listed["result"]["pageSize"], 5);
    let cancelled = call(
        &mut fake,
        Some("1.0"),
        r#"{"jsonrpc":"2.0","id":2,"method":"CancelTask","params":{"id":"tk_1"}}"#,
    );
    assert_eq!(
        cancelled["result"]["status"]["state"],
        "TASK_STATE_CANCELED"
    );
    let unknown = call(
        &mut fake,
        Some("1.0"),
        r#"{"jsonrpc":"2.0","id":3,"method":"CancelTask","params":{"id":"tk_9"}}"#,
    );
    assert_eq!(error_code(&unknown), A2aError::TaskNotFound.code());
    let bad = call(
        &mut fake,
        Some("1.0"),
        r#"{"jsonrpc":"2.0","id":4,"method":"CancelTask","params":{}}"#,
    );
    assert_eq!(error_code(&bad), -32602);
}

// ---- the task projection ------------------------------------------------------------------

fn envelopes(events: &[(Option<&str>, Value)]) -> Vec<Envelope> {
    events
        .iter()
        .enumerate()
        .map(|(n, (task, event))| {
            serde_json::from_value(json!({
                "v": 1,
                "seq": n + 1,
                "thread_id": "th_1",
                "task_id": task,
                "run_id": task.map(|_| "run_1"),
                "ts": format!("2026-12-16T10:00:{:02}.000Z", n),
                "event": event,
            }))
            .unwrap_or_else(|error| panic!("envelope {n}: {error}"))
        })
        .collect()
}

fn prompt(task: &'static str) -> (Option<&'static str>, Value) {
    (
        Some(task),
        json!({
            "type": "UserMessage",
            "message_id": "m_1",
            "parts": [
                {"type": "text", "text": "fix the test"},
                {"type": "file", "name": "log.txt", "mime_type": "text/plain", "url": "https://hub.example/f/1"},
            ],
            "author": {"kind": "agent", "id": "a2a_key_1"},
        }),
    )
}

fn say(
    task: &'static str,
    id: &str,
    chunks: &[&str],
    end: bool,
) -> Vec<(Option<&'static str>, Value)> {
    let mut out = vec![(
        Some(task),
        json!({"type": "TextMessageStart", "message_id": id, "role": "assistant"}),
    )];
    for chunk in chunks {
        out.push((
            Some(task),
            json!({"type": "TextMessageContent", "message_id": id, "delta": chunk}),
        ));
    }
    if end {
        out.push((
            Some(task),
            json!({"type": "TextMessageEnd", "message_id": id}),
        ));
    }
    out
}

fn interrupt(task: &'static str, id: &str, kind: &str) -> (Option<&'static str>, Value) {
    (
        Some(task),
        json!({
            "type": "Interrupt",
            "interrupt_id": id,
            "kind": kind,
            "title": "Run the tests?",
            "message": "npm test",
            "expires_at": "2026-12-17T10:00:00.000Z",
        }),
    )
}

fn started() -> (Option<&'static str>, Value) {
    (
        Some("tk_1"),
        json!({"type": "RunStarted", "reason": "prompt"}),
    )
}

fn finished() -> (Option<&'static str>, Value) {
    (
        Some("tk_1"),
        json!({"type": "RunFinished", "outcome": {"type": "success", "stop_reason": "end_turn"}}),
    )
}

#[test]
fn a_finished_task_is_completed_with_history_and_its_answer() {
    let mut events = vec![prompt("tk_1"), started()];
    events.extend(say("tk_1", "m_2", &["Found ", "it."], true));
    events.extend(say("tk_1", "m_3", &["Fixed."], true));
    events.push(finished());
    // Another task in the same thread is not this one's.
    events.push(prompt("tk_2"));
    let refs = vec!["tk_0".to_owned()];
    let task = project("tk_1", "th_1", &envelopes(&events), &refs, None);
    assert_eq!(task.id, "tk_1");
    assert_eq!(task.context_id.as_deref(), Some("th_1"));
    assert_eq!(task.status.state, TaskState::Completed);
    assert_eq!(
        task.status.timestamp.as_deref(),
        Some("2026-12-16T10:00:09.000Z")
    );
    assert_eq!(task.history.len(), 3);
    let user: &Message = &task.history[0];
    assert_eq!(user.role, Role::User);
    assert_eq!(user.reference_task_ids, refs);
    assert_eq!(user.parts[0].as_text(), Some("fix the test"));
    assert_eq!(user.parts[1].filename.as_deref(), Some("log.txt"));
    assert_eq!(user.parts[1].media_type.as_deref(), Some("text/plain"));
    assert_eq!(task.history[1].parts[0].as_text(), Some("Found it."));
    assert_eq!(task.history[1].role, Role::Agent);
    let answer = task.status.message.as_ref().expect("the answer");
    assert_eq!(answer.parts[0].as_text(), Some("Fixed."));
    assert_eq!(answer.message_id, "m_3");

    let short = project("tk_1", "th_1", &envelopes(&events), &refs, Some(1));
    assert_eq!(short.history.len(), 1);
    assert_eq!(short.history[0].message_id, "m_3");
    let none = project("tk_1", "th_1", &envelopes(&events), &refs, Some(0));
    assert!(none.history.is_empty());
    // JSON shape: protobuf enum names, camelCase.
    let json = serde_json::to_value(&task).expect("json");
    assert_eq!(json["status"]["state"], "TASK_STATE_COMPLETED");
    assert_eq!(json["contextId"], "th_1");
    assert_eq!(json["history"][0]["referenceTaskIds"], json!(["tk_0"]));
}

#[test]
fn a_queued_or_running_task_is_submitted_or_working() {
    let queued = project("tk_1", "th_1", &envelopes(&[prompt("tk_1")]), &[], None);
    assert_eq!(queued.status.state, TaskState::Submitted);
    assert!(queued.status.message.is_none());
    let empty = project("tk_1", "th_1", &[], &[], None);
    assert_eq!(empty.status.state, TaskState::Submitted);
    assert!(empty.history.is_empty());

    let mut events = vec![prompt("tk_1"), started()];
    events.extend(say("tk_1", "m_2", &["Look", "ing"], false));
    let running = project("tk_1", "th_1", &envelopes(&events), &[], None);
    assert_eq!(running.status.state, TaskState::Working);
    assert_eq!(running.history.len(), 2, "text so far counts");
    assert_eq!(running.history[1].parts[0].as_text(), Some("Looking"));
}

#[test]
fn open_interrupts_ask_for_input_or_auth() {
    let mut events = vec![
        prompt("tk_1"),
        started(),
        interrupt("tk_1", "in_1", "approval"),
    ];
    events.push((
        Some("tk_1"),
        json!({"type": "RunFinished", "outcome": {"type": "interrupt", "interrupt_ids": ["in_1"]}}),
    ));
    let task = project("tk_1", "th_1", &envelopes(&events), &[], None);
    assert_eq!(task.status.state, TaskState::InputRequired);
    let ask = task.status.message.as_ref().expect("the ask");
    assert_eq!(ask.parts[0].as_text(), Some("Run the tests?: npm test"));

    let auth = vec![prompt("tk_1"), started(), interrupt("tk_1", "in_2", "auth")];
    let task = project("tk_1", "th_1", &envelopes(&auth), &[], None);
    assert_eq!(task.status.state, TaskState::AuthRequired);

    events.push((
        Some("tk_1"),
        json!({
            "type": "InterruptResolved",
            "interrupt_id": "in_1",
            "outcome": {"type": "selected", "option_id": "allow"},
            "resolved_by": {"kind": "user", "id": "usr_1"},
        }),
    ));
    let task = project("tk_1", "th_1", &envelopes(&events), &[], None);
    assert_eq!(task.status.state, TaskState::Working);
}

#[test]
fn errors_and_cancels_end_the_task() {
    let failed = vec![
        prompt("tk_1"),
        started(),
        (
            Some("tk_1"),
            json!({"type": "RunError", "reason": "error", "code": "harness_exited", "message": "the agent stopped"}),
        ),
    ];
    let task = project("tk_1", "th_1", &envelopes(&failed), &[], None);
    assert_eq!(task.status.state, TaskState::Failed);
    let why = task.status.message.as_ref().expect("why");
    assert_eq!(why.parts[0].as_text(), Some("the agent stopped"));

    let cancelled = vec![
        prompt("tk_1"),
        started(),
        interrupt("tk_1", "in_1", "approval"),
        (
            Some("tk_1"),
            json!({"type": "RunError", "reason": "cancelled", "message": "cancelled by the user"}),
        ),
    ];
    let task = project("tk_1", "th_1", &envelopes(&cancelled), &[], None);
    assert_eq!(
        task.status.state,
        TaskState::Canceled,
        "a cancel wins over an open ask"
    );
}

/// The recorded ACP turns of protocol's golden tests project to the state their last event says.
#[test]
fn golden_turns_project_to_their_final_state() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../protocol/tests/golden/acp_turn");
    let cases = [
        ("agent_message_chunk", TaskState::Completed),
        ("cancel_running", TaskState::Canceled),
        ("harness_error", TaskState::Failed),
        ("elicitation_url", TaskState::Completed),
        ("request_permission_two_pauses", TaskState::Completed),
        ("second_prompt_new_task", TaskState::Completed),
    ];
    for (case, state) in cases {
        let text = std::fs::read_to_string(dir.join(case).join("expected.json"))
            .unwrap_or_else(|error| panic!("{case}: {error}"));
        let log: Vec<Envelope> = serde_json::from_str(&text).expect("envelopes");
        let task = project("tk_1", "th_1", &log, &[], None);
        assert_eq!(task.status.state, state, "{case}");
        assert_eq!(task.history[0].role, Role::User, "{case}");
        // A round trip through the 1.0 JSON keeps the task.
        let back: Task =
            serde_json::from_value(serde_json::to_value(&task).expect("json")).expect("a task");
        assert_eq!(back, task, "{case}");
    }
}

#[test]
fn parts_of_a_text_message_are_text() {
    let parts = a2a_edge::server::task::parts_of(&[protocol::tunnel::ContentPart::Text {
        text: "hi".to_owned(),
    }]);
    assert_eq!(parts, vec![Part::text("hi")]);
}

#[test]
fn a_part_holds_exactly_one_kind() {
    use serde_json::json;
    assert_eq!(rpc::part_text(&json!({"text": "hi"})).unwrap(), Some("hi"));
    assert_eq!(rpc::part_text(&json!({"url": "https://x"})).unwrap(), None);
    for bad in [json!("text"), json!({}), json!({"text": "a", "data": {}})] {
        let error = rpc::part_text(&bad).unwrap_err();
        assert_eq!(
            error.code,
            protocol::a2a::rpc::codes::INVALID_PARAMS,
            "{bad}"
        );
    }
}
