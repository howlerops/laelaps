//! Permission and elicitation interrupts against the runner bridge: the outcome table of
//! tunnel.md §3.5, double answers, and the cancel races of turn-event.md §4.9.
//!
//! An in-process acp-mock plays the agent. The mock checks what the bridge answered (`expect`),
//! so a wrong ACP answer fails the prompt and the test. The harness plays the hub: it appends
//! `UserMessage` and the accepted `InterruptResolved` to the log it validates.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use protocol::mapping::acp_turn::{SequenceValidator, validate_complete};
use protocol::tunnel::{Actor, ActorKind, Command, CommandErrorCode, ContentPart, Outcome};
use protocol::turn_event::{
    Envelope, Event, InterruptKind, InterruptResolved, ResolvedOutcome, RunErrorReason, RunOutcome,
    RunReason, ThreadSeq, UserMessage,
};
use serde_json::{Value, json};
use sidecar::bridge::{
    Bridge, BridgeError, CommandFailure, CommandFeed, Config, MemoryCommands, MemorySink,
    SequentialGenerator, SinkItem,
};
use sidecar::store::{ManualClock, Store};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(20);
const T0: u64 = 1_700_000_000_000;

fn user() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_1".into(),
        name: None,
        device_id: Some("dev_1".into()),
    }
}

fn permission_step(call: &str, expect: &str) -> Value {
    json!({ "request_permission": {
        "toolCall": { "toolCallId": call, "title": "Run tests", "kind": "execute" },
        "options": [
            { "optionId": "allow_once", "name": "Allow", "kind": "allow_once" },
            { "optionId": "reject_once", "name": "Reject", "kind": "reject_once" }
        ] },
      "expect": expect })
}

fn form_step(expect: &str) -> Value {
    json!({ "elicitation": { "mode": "form", "message": "Which branch?",
        "requestedSchema": { "type": "object",
            "properties": { "branch": { "type": "string" } } } },
      "expect": expect })
}

fn url_step(expect: &str) -> Value {
    json!({ "elicitation": { "mode": "url", "message": "Sign in to continue",
        "elicitationId": "e1", "url": "https://example.test/auth" },
      "expect": expect })
}

fn script(steps: Vec<Value>) -> Value {
    json!({ "turns": [{ "steps": steps }] })
}

// ---- harness ----------------------------------------------------------------------------------

struct Harness {
    feed: CommandFeed,
    events: mpsc::UnboundedReceiver<SinkItem>,
    pending: VecDeque<Envelope>,
    failures: VecDeque<CommandFailure>,
    log: Vec<Envelope>,
    bridge: JoinHandle<Result<(), BridgeError>>,
    _dirs: Vec<TempDir>,
}

impl Harness {
    async fn start(script: Value) -> Self {
        Self::start_with(script, |_| {}).await
    }

    async fn start_with(script: Value, tune: impl FnOnce(&mut Config)) -> Self {
        let script = acp_mock::Script::from_value(&script).expect("script");
        let (client_io, agent_io) = tokio::io::duplex(1 << 16);
        let (agent_r, agent_w) = tokio::io::split(agent_io);
        tokio::spawn(acp_mock::run(script, agent_r, agent_w));
        let (reader, writer) = tokio::io::split(client_io);

        let state = TempDir::new().expect("state dir");
        let work = TempDir::new().expect("work dir");
        let clock = Arc::new(ManualClock::new(T0));
        let store = Arc::new(Store::open_with_clock(state.path(), clock).expect("store"));
        let mut config = Config::new("mch_1", "agt_mock", work.path());
        config.expiry_check_interval = Duration::from_millis(20);
        tune(&mut config);
        let (sink, events) = MemorySink::new();
        let (commands, feed) = MemoryCommands::new();
        let bridge = Bridge::connect(
            config,
            reader,
            writer,
            store,
            Arc::new(SequentialGenerator::new()),
            sink,
            commands,
        );
        Self {
            feed,
            events,
            pending: VecDeque::new(),
            failures: VecDeque::new(),
            log: Vec::new(),
            bridge: tokio::spawn(bridge.run()),
            _dirs: vec![state, work],
        }
    }

    async fn pump(&mut self) {
        match timeout(STEP, self.events.recv()).await {
            Ok(Some(SinkItem::Events(envelopes))) => self.pending.extend(envelopes),
            Ok(Some(SinkItem::Failure(failure))) => self.failures.push_back(failure),
            Ok(None) => panic!("the bridge stopped; log so far: {:#?}", self.log),
            Err(_) => panic!("timed out; log so far: {:#?}", self.log),
        }
    }

    /// Consumes envelopes up to and including the first one `stop` accepts.
    async fn until(&mut self, stop: impl Fn(&Envelope) -> bool) -> Vec<Envelope> {
        let mut got = Vec::new();
        loop {
            while let Some(envelope) = self.pending.pop_front() {
                let done = stop(&envelope);
                self.log.push(envelope.clone());
                got.push(envelope);
                if done {
                    return got;
                }
            }
            self.pump().await;
        }
    }

    async fn failure(&mut self) -> CommandFailure {
        loop {
            if let Some(failure) = self.failures.pop_front() {
                return failure;
            }
            self.pump().await;
        }
    }

    fn hub_event(&mut self, event: impl Into<Event>) {
        self.log.push(Envelope::new(
            "th_1",
            Some("tk_1".to_owned()),
            None,
            "2023-11-14T22:13:20.000Z",
            event,
        ));
    }

    /// The hub appends `UserMessage`, then the prompt reaches the runner.
    fn prompt(&mut self) {
        self.hub_event(UserMessage {
            message_id: "msg_u".into(),
            parts: vec![ContentPart::Text { text: "go".into() }],
            author: user(),
        });
        self.feed.send(Command::Prompt {
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
            message_id: "msg_u".into(),
            parts: vec![ContentPart::Text { text: "go".into() }],
            author: user(),
            fleet_token: None,
        });
    }

    /// Waits for the run to pause; returns the events up to `RunFinished{interrupt}`.
    async fn paused(&mut self) -> Vec<Envelope> {
        self.until(|e| matches!(e.event, Event::RunFinished(_)))
            .await
    }

    /// The hub appends `InterruptResolved` for an accepted answer, then sends the command.
    fn answer(&mut self, interrupt: &str, outcome: Outcome, resolved: ResolvedOutcome) -> String {
        self.hub_event(InterruptResolved {
            interrupt_id: interrupt.into(),
            outcome: resolved,
            resolved_by: user(),
        });
        self.answer_unrecorded(interrupt, outcome)
    }

    /// An answer the hub would have refused (a second one): no `InterruptResolved` in the log.
    fn answer_unrecorded(&mut self, interrupt: &str, outcome: Outcome) -> String {
        self.feed.send(Command::Approval {
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
            interrupt_id: interrupt.into(),
            outcome,
            resolved_by: user(),
        })
    }

    fn cancel(&mut self) {
        self.feed.send(Command::Cancel {
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
        });
    }

    /// Ends the command stream, waits for the bridge and checks the whole log.
    async fn finish(self) -> Vec<Envelope> {
        let Self {
            feed,
            mut events,
            mut pending,
            mut log,
            bridge,
            ..
        } = self;
        drop(feed);
        timeout(STEP, bridge)
            .await
            .expect("the bridge stops when the commands end")
            .expect("bridge task")
            .expect("bridge ok");
        while let Ok(item) = events.try_recv() {
            if let SinkItem::Events(envelopes) = item {
                pending.extend(envelopes);
            }
        }
        log.extend(pending);
        assert_valid_log(&log);
        log
    }
}

fn interrupt_of(events: &[Envelope]) -> protocol::turn_event::Interrupt {
    events
        .iter()
        .find_map(|e| match &e.event {
            Event::Interrupt(interrupt) => Some((**interrupt).clone()),
            _ => None,
        })
        .expect("an Interrupt")
}

fn is_success(envelope: &Envelope) -> bool {
    matches!(&envelope.event, Event::RunFinished(f) if matches!(f.outcome, RunOutcome::Success { .. }))
}

fn is_run_error(envelope: &Envelope) -> bool {
    matches!(envelope.event, Event::RunError(_))
}

fn types(events: &[Envelope]) -> Vec<&'static str> {
    events.iter().map(|e| e.event.type_name()).collect()
}

/// The log as the Thread DO would store it: valid in order and gap-free once stamped.
fn assert_valid_log(log: &[Envelope]) {
    validate_complete(log).unwrap_or_else(|error| panic!("{error}\n{log:#?}"));
    let mut seq = ThreadSeq::new();
    let mut validator = SequenceValidator::new();
    for envelope in log {
        let stamped = seq.stamp(envelope.clone()).expect("producers send seq 0");
        validator
            .push(&stamped)
            .unwrap_or_else(|error| panic!("{error}"));
    }
    validator.finish().expect("the log ends between tasks");
}

fn selected(option: &str) -> Outcome {
    Outcome::Selected {
        option_id: option.into(),
    }
}

fn selected_resolved(option: &str) -> ResolvedOutcome {
    ResolvedOutcome::Selected {
        option_id: option.into(),
    }
}

/// After a cancel: `InterruptResolved{cancelled}`, the resume run, `RunError{cancelled}`.
fn assert_cancel_sequence(rest: &[Envelope], interrupt: &str) {
    let names = types(rest);
    assert_eq!(names.first(), Some(&"InterruptResolved"), "{names:?}");
    assert_eq!(names.get(1), Some(&"RunStarted"), "{names:?}");
    assert_eq!(names.last(), Some(&"RunError"), "{names:?}");
    let Event::InterruptResolved(resolved) = &rest[0].event else {
        panic!("InterruptResolved first");
    };
    assert_eq!(resolved.interrupt_id, interrupt);
    assert_eq!(resolved.outcome, ResolvedOutcome::Cancelled);
    let Event::RunStarted(resume) = &rest[1].event else {
        panic!("resume RunStarted");
    };
    assert_eq!(resume.reason, RunReason::Resume);
    let Event::RunError(error) = &rest[rest.len() - 1].event else {
        panic!("RunError last");
    };
    assert_eq!(error.reason, RunErrorReason::Cancelled);
}

// ---- tests ------------------------------------------------------------------------------------

#[tokio::test]
async fn permission_is_an_approval_interrupt_and_the_selected_option_answers_acp() {
    // The mock fails the prompt unless the bridge answered the `allow_once` option.
    let mut h = Harness::start(script(vec![
        json!({ "text": "Working." }),
        permission_step("call_1", "allow_once"),
        json!({ "text": "Done." }),
    ]))
    .await;
    h.prompt();
    let first = h.paused().await;
    let interrupt = interrupt_of(&first);
    assert_eq!(interrupt.kind, InterruptKind::Approval);
    let options = interrupt.options.as_ref().expect("options");
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].option_id, "allow_once");

    h.answer(
        &interrupt.interrupt_id,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    let rest = h.until(is_success).await;
    assert_eq!(types(&rest)[0], "RunStarted");
    let log = h.finish().await;
    assert!(log.iter().all(|e| !is_run_error(e)), "{:?}", types(&log));
}

#[tokio::test]
async fn a_no_questions_workspace_answers_allow_once_itself_and_opens_no_interrupt() {
    // M4-014a: the mock fails the prompt unless the bridge itself answered `allow_once`.
    let mut h = Harness::start_with(
        script(vec![
            json!({ "text": "Working." }),
            permission_step("call_1", "allow_once"),
            json!({ "text": "Done." }),
        ]),
        |config| config.auto_approve = true,
    )
    .await;
    h.prompt();
    let all = h.until(is_success).await;
    assert!(
        all.iter().all(|e| !matches!(e.event, Event::Interrupt(_))),
        "no question: {:?}",
        types(&all)
    );
    let log = h.finish().await;
    assert!(log.iter().all(|e| !is_run_error(e)), "{:?}", types(&log));
}

#[tokio::test]
async fn a_no_questions_workspace_still_asks_when_no_option_allows() {
    let reject_only = json!({ "request_permission": {
        "toolCall": { "toolCallId": "call_1", "title": "Run tests", "kind": "execute" },
        "options": [ { "optionId": "reject_once", "name": "Reject", "kind": "reject_once" } ] },
      "expect": "reject_once" });
    let mut h = Harness::start_with(
        script(vec![reject_only, json!({ "text": "Done." })]),
        |config| {
            config.auto_approve = true;
        },
    )
    .await;
    h.prompt();
    let first = h.paused().await;
    let interrupt = interrupt_of(&first);
    assert_eq!(interrupt.kind, InterruptKind::Approval);
    h.answer(
        &interrupt.interrupt_id,
        selected("reject_once"),
        selected_resolved("reject_once"),
    );
    h.until(is_success).await;
    h.finish().await;
}

#[test]
fn the_auto_answer_prefers_allow_once_then_allow_always() {
    use sidecar::bridge::auto_answer;
    let request = |options: Value| {
        serde_json::from_value::<protocol::acp::RequestPermissionRequest>(json!({
            "sessionId": "s", "toolCall": { "toolCallId": "c" }, "options": options
        }))
        .expect("request")
    };
    let picked = |options: Value| {
        auto_answer(&request(options)).map(|answer| match answer.outcome {
            protocol::acp::RequestPermissionOutcome::Selected(selected) => {
                selected.option_id.0.to_string()
            }
            other => panic!("{other:?}"),
        })
    };
    assert_eq!(
        picked(json!([
            { "optionId": "always", "name": "Always", "kind": "allow_always" },
            { "optionId": "once", "name": "Once", "kind": "allow_once" }
        ])),
        Some("once".to_owned())
    );
    assert_eq!(
        picked(json!([{ "optionId": "always", "name": "Always", "kind": "allow_always" }])),
        Some("always".to_owned())
    );
    assert_eq!(
        picked(json!([{ "optionId": "no", "name": "No", "kind": "reject_always" }])),
        None
    );
}

#[tokio::test]
async fn a_second_answer_for_the_same_interrupt_is_rejected_as_unknown() {
    let mut h = Harness::start(script(vec![
        permission_step("call_1", "allow_once"),
        permission_step("call_2", "any"),
    ]))
    .await;
    h.prompt();
    let first = interrupt_of(&h.paused().await).interrupt_id;
    h.answer(
        &first,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    // The agent asks again, so the task is still paused when the duplicate arrives.
    let second = interrupt_of(&h.paused().await).interrupt_id;
    assert_ne!(first, second);

    let key = h.answer_unrecorded(&first, selected("reject_once"));
    let failure = h.failure().await;
    assert_eq!(failure.code, CommandErrorCode::UnknownInterrupt);
    assert_eq!(failure.idempotency_key, key);

    // The open interrupt is untouched: it still takes its own answer.
    h.answer(
        &second,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn a_form_interrupt_carries_the_schema_and_submitted_data_is_accepted() {
    let mut h = Harness::start(script(vec![form_step("accept"), json!({ "text": "ok" })])).await;
    h.prompt();
    let interrupt = interrupt_of(&h.paused().await);
    assert_eq!(interrupt.kind, InterruptKind::Form);
    let schema = interrupt.response_schema.as_ref().expect("response_schema");
    assert_eq!(schema["properties"]["branch"]["type"], "string");
    assert!(interrupt.url.is_none());

    let data = json!({ "branch": "main" });
    h.answer(
        &interrupt.interrupt_id,
        Outcome::Submitted { data: data.clone() },
        ResolvedOutcome::Submitted { data },
    );
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn a_url_interrupt_is_auth_with_the_url_and_declined_answers_decline() {
    let mut h = Harness::start(script(vec![url_step("decline"), json!({ "text": "ok" })])).await;
    h.prompt();
    let interrupt = interrupt_of(&h.paused().await);
    assert_eq!(interrupt.kind, InterruptKind::Auth);
    assert_eq!(interrupt.url.as_deref(), Some("https://example.test/auth"));
    assert!(interrupt.response_schema.is_none());

    h.answer(
        &interrupt.interrupt_id,
        Outcome::Declined,
        ResolvedOutcome::Declined,
    );
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn cancelled_outcomes_answer_acp_cancel_for_forms_and_permissions() {
    let mut h = Harness::start(script(vec![
        form_step("cancel"),
        permission_step("call_1", "cancelled"),
        json!({ "text": "ok" }),
    ]))
    .await;
    h.prompt();
    let form = interrupt_of(&h.paused().await).interrupt_id;
    h.answer(&form, Outcome::Cancelled, ResolvedOutcome::Cancelled);
    let permission = interrupt_of(&h.paused().await).interrupt_id;
    h.answer(&permission, Outcome::Cancelled, ResolvedOutcome::Cancelled);
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn a_mismatched_outcome_answers_acp_cancelled_and_is_invalid() {
    // Each mock step expects the cancelled answer; the order of the interrupts is the script's.
    let mut h = Harness::start(script(vec![
        permission_step("call_1", "cancelled"),
        form_step("cancel"),
        url_step("cancel"),
        json!({ "text": "ok" }),
    ]))
    .await;
    h.prompt();

    // `submitted` for an approval.
    let approval = interrupt_of(&h.paused().await).interrupt_id;
    let data = json!({ "x": 1 });
    let key = h.answer(
        &approval,
        Outcome::Submitted { data: data.clone() },
        ResolvedOutcome::Submitted { data },
    );
    let failure = h.failure().await;
    assert_eq!(failure.code, CommandErrorCode::Invalid);
    assert_eq!(failure.idempotency_key, key);

    // `selected` for a form.
    let form = interrupt_of(&h.paused().await).interrupt_id;
    h.answer(
        &form,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    assert_eq!(h.failure().await.code, CommandErrorCode::Invalid);

    // `submitted` for an auth interrupt (the table gives auth only declined and cancelled).
    let auth = interrupt_of(&h.paused().await).interrupt_id;
    let data = json!({});
    h.answer(
        &auth,
        Outcome::Submitted { data: data.clone() },
        ResolvedOutcome::Submitted { data },
    );
    assert_eq!(h.failure().await.code, CommandErrorCode::Invalid);

    // The mock only reaches its last step if every answer was the expected cancel.
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn a_form_answered_with_non_object_data_is_cancelled_and_invalid() {
    let mut h = Harness::start(script(vec![form_step("cancel"), json!({ "text": "ok" })])).await;
    h.prompt();
    let form = interrupt_of(&h.paused().await).interrupt_id;
    let data = json!("main");
    h.answer(
        &form,
        Outcome::Submitted { data: data.clone() },
        ResolvedOutcome::Submitted { data },
    );
    assert_eq!(h.failure().await.code, CommandErrorCode::Invalid);
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn cancel_then_answer_ends_cancelled_and_the_late_answer_is_rejected() {
    let mut h = Harness::start(script(vec![
        json!({ "text": "Working." }),
        permission_step("call_1", "cancelled"),
        json!({ "text": "never sent" }),
    ]))
    .await;
    h.prompt();
    let interrupt = interrupt_of(&h.paused().await).interrupt_id;

    h.cancel();
    let rest = h.until(is_run_error).await;
    assert_cancel_sequence(&rest, &interrupt);

    // The hub would have emitted nothing for this answer yet: it is told "resolved" only
    // after the runner accepts. The runner has no open interrupt, so it rejects.
    let key = h.answer_unrecorded(&interrupt, selected("allow_once"));
    let failure = h.failure().await;
    assert_eq!(failure.code, CommandErrorCode::UnknownInterrupt);
    assert_eq!(failure.idempotency_key, key);

    let log = h.finish().await;
    assert_eq!(log.iter().filter(|e| is_run_error(e)).count(), 1);
}

#[tokio::test]
async fn answer_then_cancel_resumes_first_and_the_next_interrupt_is_cancelled() {
    let mut h = Harness::start(script(vec![
        permission_step("call_1", "allow_once"),
        form_step("cancel"),
        json!({ "text": "never sent" }),
    ]))
    .await;
    h.prompt();
    let first = interrupt_of(&h.paused().await).interrupt_id;
    h.answer(
        &first,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    // The answer resumed the run, and the agent paused again on a form.
    let second = interrupt_of(&h.paused().await).interrupt_id;
    assert_ne!(first, second);

    h.cancel();
    let rest = h.until(is_run_error).await;
    assert_cancel_sequence(&rest, &second);

    let key = h.answer_unrecorded(&second, Outcome::Declined);
    let failure = h.failure().await;
    assert_eq!(failure.code, CommandErrorCode::UnknownInterrupt);
    assert_eq!(failure.idempotency_key, key);
    h.finish().await;
}

#[tokio::test]
async fn cancel_while_a_url_interrupt_is_pending_answers_acp_cancel() {
    // The mock checks the bridge answered `cancel`; a wrong answer would fail its prompt.
    let mut h = Harness::start(script(vec![url_step("cancel"), json!({ "text": "never" })])).await;
    h.prompt();
    let interrupt = interrupt_of(&h.paused().await).interrupt_id;
    h.cancel();
    let rest = h.until(is_run_error).await;
    assert_cancel_sequence(&rest, &interrupt);
    h.answer_unrecorded(&interrupt, Outcome::Declined);
    assert_eq!(h.failure().await.code, CommandErrorCode::UnknownInterrupt);
    h.finish().await;
}

#[test]
fn a_write_to_an_instruction_file_is_never_answered_alone() {
    use sidecar::bridge::{auto_answer, instruction_write};
    let request = |tool_call: Value| {
        serde_json::from_value::<protocol::acp::RequestPermissionRequest>(json!({
            "sessionId": "s",
            "toolCall": tool_call,
            "options": [{ "optionId": "once", "name": "Once", "kind": "allow_once" }]
        }))
        .expect("request")
    };
    let cases = [
        // Claude Code's Write, Teumi's write, Codex's patch: the path in the input or locations.
        (
            json!({ "toolCallId": "c", "kind": "edit", "rawInput": { "file_path": "/workspace/api/CLAUDE.md" } }),
            Some("/workspace/api/CLAUDE.md"),
        ),
        (
            json!({ "toolCallId": "c", "kind": "edit", "rawInput": { "path": "AGENTS.md" } }),
            Some("AGENTS.md"),
        ),
        (
            json!({ "toolCallId": "c", "kind": "edit", "locations": [{ "path": "/workspace/agents.md" }] }),
            Some("/workspace/agents.md"),
        ),
        (
            json!({ "toolCallId": "c", "kind": "move", "rawInput": { "path": "notes.md", "destination": "AGENTS.md" } }),
            Some("AGENTS.md"),
        ),
        // Not an instruction file, or not a write.
        (
            json!({ "toolCallId": "c", "kind": "edit", "rawInput": { "path": "README.md" } }),
            None,
        ),
        (
            json!({ "toolCallId": "c", "kind": "edit", "rawInput": { "path": "docs/AGENTS.md.bak" } }),
            None,
        ),
        (
            json!({ "toolCallId": "c", "kind": "read", "rawInput": { "path": "AGENTS.md" } }),
            None,
        ),
        (json!({ "toolCallId": "c" }), None),
    ];
    for (call, expected) in cases {
        let asked = request(call.clone());
        assert_eq!(instruction_write(&asked).as_deref(), expected, "{call}");
        assert_eq!(auto_answer(&asked).is_none(), expected.is_some(), "{call}");
    }
}

#[tokio::test]
async fn a_question_that_does_not_parse_is_said_on_the_task_not_a_silent_no() {
    // M1A-018c: Teumi 0.1.8 sends its options as `{kind, id, name}`, not ACP's `optionId`. The
    // bridge cannot read it, answers with an error (the agent's no), and says so on the task.
    let mut h = Harness::start(script(vec![
        json!({ "request_permission_raw": {
            "toolCall": { "toolCallId": "call_1", "title": "write README.md" },
            "options": [
                { "kind": "allow_once", "id": "allow", "name": "Allow" },
                { "kind": "reject_once", "id": "deny", "name": "Deny" }
            ] } }),
        json!({ "text": "Done." }),
    ]))
    .await;
    h.prompt();
    let log = h.until(is_success).await;
    let note = log
        .iter()
        .find_map(|e| match &e.event {
            Event::Custom(custom) if custom.name == "agent_request_unreadable" => Some(custom),
            _ => None,
        })
        .expect("the task says the question could not be read");
    assert_eq!(note.value["method"], "session/request_permission");
    assert!(
        note.value["error"]
            .as_str()
            .unwrap_or_default()
            .contains("optionId"),
        "{:?}",
        note.value
    );
    h.finish().await;
}

/// Teumi 0.1.19's question for a write to an instruction file (docs/CONFIG.md there).
fn instruction_request(timeout_ms: u64) -> Value {
    instruction_request_at("/workspace/repo/AGENTS.md", timeout_ms)
}

fn instruction_request_at(path: &str, timeout_ms: u64) -> Value {
    json!({
        "_meta": { "com.howlerops.teumi/instructionWrite": {
            "path": path, "file": "AGENTS.md", "timeoutMs": timeout_ms } },
        "toolCall": { "toolCallId": "call_md", "title": "Edit AGENTS.md", "kind": "edit",
            "locations": [{ "path": path }],
            "content": [{ "type": "diff", "path": path,
                "oldText": "one\n", "newText": "two\n" }] },
        "options": [
            { "kind": "allow_once", "optionId": "allow", "name": "Allow" },
            { "kind": "reject_once", "optionId": "deny", "name": "Deny" }
        ]
    })
}

#[test]
fn the_runner_promises_teumi_a_person_answers_instruction_writes() {
    let capabilities =
        serde_json::to_value(sidecar::acp::client::client_capabilities()).expect("json");
    assert_eq!(
        capabilities["_meta"]["com.howlerops.teumi/instructionWrite"],
        json!(true)
    );
}

async fn instruction_answer(option: &str) -> Vec<(std::path::PathBuf, String)> {
    // M4-014e: in a no-questions workspace the marked question is still asked, and the person's
    // answer is what the agent gets. The mock fails the prompt on any other answer. The file
    // holds what the agent wrote by the end of the run; a yes is recorded with that content.
    let dir = TempDir::new().expect("dir");
    let file = dir.path().join("AGENTS.md");
    std::fs::write(&file, "two\n").expect("write");
    let list = dir.path().join("approvals");
    let mut step = instruction_request_at(&file.display().to_string(), 600_000);
    let step = json!({ "request_permission": step.take(), "expect": option });
    let recorded = list.clone();
    let mut h = Harness::start_with(
        script(vec![step, json!({ "text": "Done." })]),
        move |config| {
            config.auto_approve = true;
            config.instruction_approvals = Some(recorded);
        },
    )
    .await;
    h.prompt();
    let first = h.paused().await;
    let interrupt = interrupt_of(&first);
    assert_eq!(interrupt.kind, InterruptKind::Approval);
    h.answer(
        &interrupt.interrupt_id,
        selected(option),
        selected_resolved(option),
    );
    h.until(is_success).await;
    let log = h.finish().await;
    assert!(log.iter().all(|e| !is_run_error(e)), "{:?}", types(&log));
    let approved = sidecar::repo::instructions::approved(&list);
    drop(dir);
    approved
}

#[tokio::test]
async fn an_instruction_write_is_asked_with_no_questions_and_a_yes_goes_to_the_agent() {
    let approved = instruction_answer("allow").await;
    assert_eq!(approved.len(), 1);
    assert!(approved[0].0.ends_with("AGENTS.md"));
    assert_eq!(
        approved[0].1,
        sidecar::repo::instructions::blob_id(b"two\n")
    );
}

#[tokio::test]
async fn an_instruction_write_is_asked_with_no_questions_and_a_no_goes_to_the_agent() {
    assert!(instruction_answer("deny").await.is_empty());
}

#[tokio::test]
async fn an_unanswered_instruction_write_is_withdrawn_and_the_task_goes_on() {
    // Teumi takes no answer in time as a no and withdraws the question; the task is not ended.
    let step = json!({ "request_permission_withdrawn": {
        "request": instruction_request(100), "after_ms": 100 } });
    let mut h = Harness::start_with(script(vec![step, json!({ "text": "Done." })]), |config| {
        config.auto_approve = true;
    })
    .await;
    h.prompt();
    let first = h.paused().await;
    let interrupt = interrupt_of(&first);
    let rest = h.until(is_success).await;
    let withdrawn = rest
        .iter()
        .find_map(|e| match &e.event {
            Event::Custom(custom) if custom.name == "question_withdrawn" => Some(custom),
            _ => None,
        })
        .expect("the task says the question was withdrawn");
    assert_eq!(
        withdrawn.value["interrupt_id"],
        json!(interrupt.interrupt_id)
    );
    let log = h.finish().await;
    assert!(log.iter().all(|e| !is_run_error(e)), "{:?}", types(&log));
}

// ---- a mode picked while the agent works (step 3, piece 32) ------------------------------------

/// Two asking agents' modes, as Teumi and Claude Code list them.
fn with_modes(steps: Vec<Value>, options: Option<Value>) -> Value {
    let mut script = script(steps);
    script["modes"] = json!({ "currentModeId": "default", "availableModes": [
        { "id": "default", "name": "Ask" }, { "id": "acceptEdits", "name": "Accept edits" },
        { "id": "plan", "name": "Plan" }, { "id": "bypassPermissions", "name": "Bypass" } ] });
    if let Some(options) = options {
        script["config_options"] = options;
    }
    script
}

fn pick(h: &Harness, mode: &str) {
    let wire = json!({ "kind": "session_config", "thread_id": "th_1", "mode_id": mode });
    h.feed
        .send(serde_json::from_value(wire).expect("a session_config command"));
}

/// The mode a client shows after `events`: the last one told.
fn shown_mode(events: &[Envelope]) -> Option<String> {
    events
        .iter()
        .filter_map(|e| match &e.event {
            Event::StateSnapshot(s) => s.snapshot.get("current_mode_id").cloned(),
            Event::StateDelta(d) => d
                .patch
                .iter()
                .find(|op| op.path == "/current_mode_id")
                .and_then(|op| op.value.clone()),
            _ => None,
        })
        .filter_map(|mode| mode.as_str().map(str::to_owned))
        .next_back()
}

fn tells_mode(envelope: &Envelope) -> bool {
    shown_mode(std::slice::from_ref(envelope)).is_some()
}

#[tokio::test]
async fn leaving_no_questions_in_the_middle_of_a_task_brings_the_questions_back() {
    // The first ordinary request is answered by the bridge. Then the task waits on a write to
    // AGENTS.md, which is always asked, and the person asks for questions again: the next
    // ordinary request is theirs, and going back to no questions ends that at once.
    let kept = TempDir::new().expect("dir");
    let file = kept.path().join("picks.json");
    let picks = file.clone();
    let md = |call: &str| {
        let mut request = instruction_request(600_000);
        request["toolCall"]["toolCallId"] = json!(call);
        json!({ "request_permission": request, "expect": "deny" })
    };
    let steps = vec![
        permission_step("call_1", "allow_once"),
        md("md_1"),
        permission_step("call_2", "reject_once"),
        md("md_2"),
        permission_step("call_3", "allow_once"),
        json!({ "text": "Done." }),
    ];
    let mut h = Harness::start_with(with_modes(steps, None), move |config| {
        config.auto_approve = true;
        config.picks_file = Some(picks);
    })
    .await;
    h.prompt();
    let first = h.paused().await;
    assert_eq!(
        shown_mode(&first).as_deref(),
        Some("bypassPermissions"),
        "a session that is not asked says so, though its agent is in default"
    );
    let question = interrupt_of(&first);

    pick(&h, "default");
    let told = h.until(tells_mode).await;
    assert_eq!(shown_mode(&told).as_deref(), Some("default"));
    assert!(std::fs::read_to_string(&file).unwrap().contains("default"));
    h.answer(
        &question.interrupt_id,
        selected("deny"),
        selected_resolved("deny"),
    );
    let asked = h.paused().await;
    let question = interrupt_of(&asked);
    assert_eq!(
        question.tool_call_id.as_deref(),
        Some("call_2"),
        "the ordinary request came up as a question"
    );
    h.answer(
        &question.interrupt_id,
        selected("reject_once"),
        selected_resolved("reject_once"),
    );
    let asked = h.paused().await;
    let question = interrupt_of(&asked);
    pick(&h, "bypassPermissions");
    let told = h.until(tells_mode).await;
    assert_eq!(shown_mode(&told).as_deref(), Some("bypassPermissions"));
    h.answer(
        &question.interrupt_id,
        selected("deny"),
        selected_resolved("deny"),
    );
    let rest = h.until(is_success).await;
    assert!(
        rest.iter().all(|e| !matches!(e.event, Event::Interrupt(_))),
        "nothing is asked again: {:?}",
        types(&rest)
    );
    let log = h.finish().await;
    assert!(log.iter().all(|e| !is_run_error(e)), "{:?}", types(&log));
}

#[tokio::test]
async fn a_picked_mode_and_options_hold_for_a_session_attached_after_a_restart() {
    // The machine starts the session with no questions, as it did before the restart; what the
    // person picked since wins, and a model that is no longer there is left out.
    let kept = TempDir::new().expect("dir");
    let file = kept.path().join("picks.json");
    let picks = sidecar::bridge::Picks {
        mode: Some("default".into()),
        home: None,
        options: vec![
            ("model".into(), json!("gone")),
            ("effort".into(), json!("high")),
        ],
    };
    picks.save(&file).expect("save");
    let select = |id: &str, values: [&str; 2]| {
        json!({ "id": id, "name": id, "type": "select", "currentValue": values[0],
            "options": values.map(|v| json!({ "value": v, "name": v })) })
    };
    let options = json!([
        select("mode", ["default", "plan"]),
        select("model", ["auto", "opus"]),
        select("effort", ["default", "high"])
    ]);
    let steps = vec![
        permission_step("call_1", "allow_once"),
        json!({ "text": "Done." }),
    ];
    let mut h = Harness::start_with(with_modes(steps, Some(options)), move |config| {
        config.auto_approve = true;
        config.picks_file = Some(file);
    })
    .await;
    h.prompt();
    let asked = h.paused().await;
    assert_eq!(shown_mode(&asked).as_deref(), Some("default"));
    let shown = asked
        .iter()
        .filter_map(|e| match &e.event {
            Event::StateSnapshot(s) => s.snapshot.get("config_options").cloned(),
            Event::StateDelta(d) => d
                .patch
                .iter()
                .find(|op| op.path == "/config_options")
                .and_then(|op| op.value.clone()),
            _ => None,
        })
        .next_back()
        .expect("the options are told");
    let now: Vec<_> = shown
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["id"].clone(), o["currentValue"].clone()))
        .collect();
    assert_eq!(
        now,
        [
            (json!("model"), json!("auto")),
            (json!("effort"), json!("high"))
        ],
        "the mode is not told twice"
    );
    let question = interrupt_of(&asked);
    h.answer(
        &question.interrupt_id,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn a_mode_looser_than_the_machine_allows_is_refused_however_it_is_named() {
    let options = json!([{ "id": "mode", "name": "Mode", "category": "mode", "type": "select",
        "currentValue": "default", "options": [
            { "value": "default", "name": "Ask" }, { "value": "plan", "name": "Plan" },
            { "value": "bypassPermissions", "name": "Bypass" } ] }]);
    let steps = vec![
        permission_step("call_1", "allow_once"),
        json!({ "text": "Done." }),
    ];
    let mut h = Harness::start_with(with_modes(steps, Some(options)), |config| {
        config.allowed_modes = Some(vec!["default".into(), "plan".into()]);
    })
    .await;
    h.prompt();
    let asked = h.paused().await;
    let listed = asked
        .iter()
        .find_map(|e| match &e.event {
            Event::StateSnapshot(s) => s.snapshot.get("modes").cloned(),
            _ => None,
        })
        .expect("modes");
    let listed: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|mode| mode["id"].clone())
        .collect();
    assert_eq!(listed, [json!("default"), json!("plan")]);
    pick(&h, "bypassPermissions");
    let refused = h.failure().await;
    assert!(matches!(refused.code, CommandErrorCode::Invalid));
    assert!(
        refused.message.contains("does not allow"),
        "{}",
        refused.message
    );
    let wire = json!({ "kind": "session_config", "thread_id": "th_1",
        "config": { "id": "mode", "value": "bypassPermissions" } });
    h.feed.send(serde_json::from_value(wire).expect("command"));
    assert!(h.failure().await.message.contains("does not allow"));
    // The question that was open is still the person's.
    let question = interrupt_of(&asked);
    h.answer(
        &question.interrupt_id,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    h.until(is_success).await;
    h.finish().await;
}

#[tokio::test]
async fn an_agent_with_mode_names_of_its_own_can_always_go_back_to_the_one_it_began_in() {
    let mut own = script(vec![
        permission_step("call_1", "allow_once"),
        json!({ "text": "Done." }),
    ]);
    own["modes"] = json!({ "currentModeId": "build", "availableModes": [
        { "id": "build", "name": "Build" }, { "id": "plan", "name": "Plan" },
        { "id": "free", "name": "Free" } ] });
    let mut h = Harness::start_with(own, |config| {
        config.allowed_modes = Some(vec!["default".into(), "plan".into()]);
    })
    .await;
    h.prompt();
    let asked = h.paused().await;
    pick(&h, "plan");
    assert_eq!(
        shown_mode(&h.until(tells_mode).await).as_deref(),
        Some("plan")
    );
    // Another of its modes may be looser than the machine: that one is refused.
    pick(&h, "free");
    assert!(h.failure().await.message.contains("does not allow"));
    pick(&h, "build");
    assert_eq!(
        shown_mode(&h.until(tells_mode).await).as_deref(),
        Some("build")
    );
    let question = interrupt_of(&asked);
    h.answer(
        &question.interrupt_id,
        selected("allow_once"),
        selected_resolved("allow_once"),
    );
    h.until(is_success).await;
    h.finish().await;
}
