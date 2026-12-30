//! Native unit tests for [`ThreadCore`] and the pure HTTP layer ([`api::handle`]) over a
//! [`MemoryStore`].

use protocol::tunnel::{Actor, ActorKind, Command, ContentPart, Outcome};
use protocol::turn_event::{
    Envelope, Event, Interrupt, InterruptKind, InterruptOption, PatchOp, PatchOpKind,
    PermissionOptionKind, ResolvedOutcome, RunError, RunErrorReason, RunFinished, RunOutcome,
    RunReason, RunStarted, StateDelta, StateScope, StateSnapshot, StopReason, TextMessageContent,
    TextMessageEnd, TextMessageStart, format_timestamp,
};
use serde_json::{Value, json};

use super::api::{self, ApiRequest};
use super::{
    EVENT_ID_TTL_MS, IDEMPOTENCY_TTL_MS, MemoryStore, PromptBody, ThreadCore, ThreadStore,
    event_message,
};

/// 2026-10-27T22:00:03Z.
const NOW: u64 = 1_793_138_403_000;

fn actor(id: &str) -> Actor {
    Actor {
        kind: ActorKind::User,
        id: id.to_owned(),
        name: Some(format!("name of {id}")),
        device_id: Some(format!("dev_{id}")),
    }
}

fn core() -> ThreadCore<MemoryStore> {
    ThreadCore::open("th_1", MemoryStore::new()).expect("open")
}

fn envelope(task: Option<&str>, run: Option<&str>, event: impl Into<Event>) -> Envelope {
    Envelope::new(
        "th_1",
        task.map(str::to_owned),
        run.map(str::to_owned),
        format_timestamp(NOW),
        event,
    )
}

fn run_event(task: &str, run: &str, event: impl Into<Event>) -> Envelope {
    envelope(Some(task), Some(run), event)
}

fn started(task: &str, run: &str) -> Envelope {
    run_event(
        task,
        run,
        RunStarted {
            reason: RunReason::Prompt,
            parent_run_id: None,
            agent_id: None,
            machine_id: None,
        },
    )
}

fn resume(task: &str, run: &str, parent: &str) -> Envelope {
    run_event(
        task,
        run,
        RunStarted {
            reason: RunReason::Resume,
            parent_run_id: Some(parent.to_owned()),
            agent_id: None,
            machine_id: None,
        },
    )
}

fn success(task: &str, run: &str) -> Envelope {
    run_event(
        task,
        run,
        RunFinished {
            outcome: RunOutcome::Success {
                stop_reason: Some(StopReason::EndTurn),
            },
        },
    )
}

fn text_end(task: &str, run: &str) -> Envelope {
    run_event(
        task,
        run,
        TextMessageEnd {
            message_id: "m".to_owned(),
        },
    )
}

fn text_start(task: &str, run: &str) -> Envelope {
    run_event(
        task,
        run,
        TextMessageStart {
            message_id: "m".to_owned(),
            role: Default::default(),
        },
    )
}

fn interrupt(task: &str, run: &str, id: &str, expires_ms: u64) -> Envelope {
    run_event(
        task,
        run,
        Interrupt {
            interrupt_id: id.to_owned(),
            kind: InterruptKind::Approval,
            title: "Allow?".to_owned(),
            message: None,
            expires_at: format_timestamp(expires_ms),
            tool_call_id: None,
            options: Some(vec![InterruptOption {
                option_id: "allow".to_owned(),
                name: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }]),
            response_schema: None,
            url: None,
        },
    )
}

/// A form or auth interrupt (no options): `kind` is the interrupt's kind.
fn open_interrupt(
    task: &str,
    run: &str,
    id: &str,
    kind: InterruptKind,
    expires_ms: u64,
) -> Envelope {
    run_event(
        task,
        run,
        Interrupt {
            interrupt_id: id.to_owned(),
            kind,
            title: format!("{kind:?} for {id}"),
            message: None,
            expires_at: format_timestamp(expires_ms),
            tool_call_id: None,
            options: None,
            response_schema: None,
            url: (kind == InterruptKind::Auth).then(|| "https://example.test/login".to_owned()),
        },
    )
}

fn pause(task: &str, run: &str, ids: &[&str]) -> Envelope {
    run_event(
        task,
        run,
        RunFinished {
            outcome: RunOutcome::Interrupt {
                interrupt_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            },
        },
    )
}

fn prompt(task: &str, text: &str) -> PromptBody {
    PromptBody {
        task_id: Some(task.to_owned()),
        message_id: None,
        parts: vec![ContentPart::Text {
            text: text.to_owned(),
        }],
    }
}

fn append(core: &mut ThreadCore<MemoryStore>, envelope: Envelope) -> Envelope {
    core.append(envelope, NOW).expect("append accepted")
}

/// Starts `task` through the prompt route and the runner's `RunStarted`.
fn start_task(core: &mut ThreadCore<MemoryStore>, task: &str, run: &str) {
    let reply = core
        .submit_prompt(
            &actor("usr_1"),
            &format!("idk_{task}"),
            prompt(task, "go"),
            NOW,
        )
        .expect("prompt");
    assert_eq!(reply.body["status"], "started");
    append(core, started(task, run));
}

fn types(core: &mut ThreadCore<MemoryStore>) -> Vec<(u64, &'static str)> {
    core.take_appended()
        .iter()
        .map(|e| (e.seq, e.event.type_name()))
        .collect()
}

fn commands(core: &ThreadCore<MemoryStore>) -> Vec<Command> {
    core.store()
        .unacked_commands(100)
        .expect("commands")
        .into_iter()
        .map(|record| record.command)
        .collect()
}

// ---- seq and validation -----------------------------------------------------------------

#[test]
fn seq_is_assigned_by_the_core_and_gap_free() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");
    append(&mut core, text_start("tk_1", "run_1"));
    append(&mut core, text_end("tk_1", "run_1"));
    let seqs: Vec<u64> = core.take_appended().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, [1, 2, 3, 4]);
    assert_eq!(core.head_seq(), 4);

    // A producer that sends its own seq is refused and the log is untouched.
    let mut stamped = success("tk_1", "run_1");
    stamped.seq = 9;
    let error = core.append(stamped, NOW).expect_err("seq must be 0");
    assert_eq!((error.status, error.code), (422, "invalid_sequence"));
    assert_eq!(core.head_seq(), 4);
    assert_eq!(append(&mut core, success("tk_1", "run_1")).seq, 5);
}

#[test]
fn section_5_violations_are_rejected_with_422_and_leave_the_log_unchanged() {
    let mut core = core();
    // RunStarted outside any task (a task opens with UserMessage).
    let error = core
        .append(started("tk_1", "run_1"), NOW)
        .expect_err("no task");
    assert_eq!((error.status, error.code), (422, "invalid_sequence"));
    assert_eq!(core.head_seq(), 0);

    start_task(&mut core, "tk_1", "run_1");
    // Content for a message that was never started.
    let content = run_event(
        "tk_1",
        "run_1",
        protocol::turn_event::TextMessageContent {
            message_id: "nope".into(),
            delta: "x".into(),
        },
    );
    assert_eq!(core.append(content, NOW).expect_err("rule 4").status, 422);
    // A second task while one runs (rule 2).
    let second = envelope(
        Some("tk_2"),
        None,
        protocol::turn_event::UserMessage {
            message_id: "msg".into(),
            parts: vec![ContentPart::Text { text: "x".into() }],
            author: actor("usr_1"),
        },
    );
    assert_eq!(core.append(second, NOW).expect_err("rule 2").status, 422);
    // A different thread id.
    let mut foreign = text_start("tk_1", "run_1");
    foreign.thread_id = "th_other".into();
    assert_eq!(core.append(foreign, NOW).expect_err("thread").status, 400);

    assert_eq!(core.head_seq(), 2);
    // The validator is intact after the rejections: the log keeps going.
    assert_eq!(append(&mut core, text_start("tk_1", "run_1")).seq, 3);
}

#[test]
fn reopening_rebuilds_the_validator_from_the_stored_log() {
    let mut first = core();
    start_task(&mut first, "tk_1", "run_1");
    append(&mut first, text_start("tk_1", "run_1"));
    let store = first.store().clone();

    let mut second = ThreadCore::open("th_1", store).expect("reopen");
    assert_eq!(second.head_seq(), 3);
    // The open message from before the "restart" is known: ending it is valid, starting it
    // again is not.
    assert_eq!(
        second
            .append(text_start("tk_1", "run_1"), NOW)
            .expect_err("duplicate")
            .status,
        422
    );
    assert_eq!(append(&mut second, text_end("tk_1", "run_1")).seq, 4);
}

// ---- state ------------------------------------------------------------------------------

fn usage_snapshot(used: u64) -> Envelope {
    let snapshot = json!({ "context_used": used, "context_size": 1000, "cost": null });
    envelope(
        None,
        None,
        StateSnapshot {
            scope: StateScope::Usage,
            snapshot: snapshot.as_object().cloned().unwrap_or_default(),
        },
    )
}

fn usage_delta(used: u64) -> Envelope {
    envelope(
        None,
        None,
        StateDelta {
            scope: StateScope::Usage,
            patch: vec![PatchOp {
                op: PatchOpKind::Replace,
                path: "/context_used".into(),
                from: None,
                value: Some(json!(used)),
            }],
        },
    )
}

#[test]
fn snapshot_and_delta_build_the_state_as_of_each_seq() {
    let mut core = core();
    append(&mut core, usage_snapshot(10)); // 1
    append(&mut core, usage_delta(20)); // 2
    append(&mut core, usage_delta(30)); // 3

    assert_eq!(core.states_at(0).expect("states"), json!({}));
    assert_eq!(
        core.states_at(1).expect("states")["usage"]["context_used"],
        10
    );
    assert_eq!(
        core.states_at(2).expect("states")["usage"]["context_used"],
        20
    );
    let head = core.states_at(3).expect("states");
    assert_eq!(head["usage"]["context_used"], 30);
    assert_eq!(head["usage"]["context_size"], 1000);

    // A delta that does not apply, and a delta before any snapshot, are 422 and change nothing.
    let bad = envelope(
        None,
        None,
        StateDelta {
            scope: StateScope::Usage,
            patch: vec![PatchOp {
                op: PatchOpKind::Remove,
                path: "/missing".into(),
                from: None,
                value: None,
            }],
        },
    );
    assert_eq!(core.append(bad, NOW).expect_err("bad patch").status, 422);
    let early = envelope(
        None,
        None,
        StateDelta {
            scope: StateScope::Session,
            patch: vec![],
        },
    );
    assert_eq!(core.append(early, NOW).expect_err("rule 8").status, 422);
    assert_eq!(core.head_seq(), 3);
}

// ---- catch-up (turn-event.md §6) --------------------------------------------------------

#[test]
fn catch_up_replays_from_the_open_run_boundary() {
    let mut core = core();
    append(&mut core, usage_snapshot(10)); // 1
    start_task(&mut core, "tk_1", "run_1"); // 2 UserMessage, 3 RunStarted
    append(&mut core, usage_delta(20)); // 4
    append(&mut core, text_start("tk_1", "run_1")); // 5
    append(&mut core, text_end("tk_1", "run_1")); // 6
    core.take_appended();

    // after = 5 is inside run_1 (RunStarted at 3): replay from 3, snapshot as of 2.
    let messages = core.catch_up(5).expect("catch up").collect::<Vec<_>>();
    assert_eq!(
        messages[0],
        json!({"type": "hello", "head_seq": 6, "replay_from": 3})
    );
    assert_eq!(messages[1]["type"], "snapshot");
    assert_eq!(messages[1]["at_seq"], 2);
    assert_eq!(messages[1]["states"]["usage"]["context_used"], 10);
    let replayed: Vec<u64> = messages[2..messages.len() - 1]
        .iter()
        .map(|m| m["envelope"]["seq"].as_u64().expect("seq"))
        .collect();
    assert_eq!(replayed, [3, 4, 5, 6]);
    assert_eq!(messages.last(), Some(&json!({"type": "live"})));

    // after = 0 replays everything; the snapshot is empty.
    let all = core.catch_up(0).expect("catch up").collect::<Vec<_>>();
    assert_eq!(all[0]["replay_from"], 1);
    assert_eq!(
        all[1],
        json!({"type": "snapshot", "at_seq": 0, "states": {}})
    );
    assert_eq!(all.len(), 2 + 6 + 1);

    // The run ends at 7: a client that has seen 7 replays nothing but the snapshot at head.
    append(&mut core, success("tk_1", "run_1"));
    let done = core.catch_up(7).expect("catch up").collect::<Vec<_>>();
    assert_eq!(done[0]["replay_from"], 8);
    assert_eq!(done[1]["at_seq"], 7);
    assert_eq!(done[1]["states"]["usage"]["context_used"], 20);
    assert_eq!(done.len(), 3);

    // after = 6 is still inside the (just ended) run: boundary again.
    assert_eq!(
        core.catch_up(6).expect("catch up").collect::<Vec<_>>()[0]["replay_from"],
        3
    );
    // after beyond the head is treated as the head.
    assert_eq!(
        core.catch_up(99).expect("catch up").collect::<Vec<_>>()[0]["replay_from"],
        8
    );
}

#[test]
fn catch_up_boundary_follows_the_resume_run_of_a_paused_task() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1"); // 1, 2
    append(&mut core, interrupt("tk_1", "run_1", "int_1", NOW + 60_000)); // 3
    append(&mut core, pause("tk_1", "run_1", &["int_1"])); // 4
    // Between the runs no run is open: a client at 4 replays from 5.
    assert_eq!(
        core.catch_up(4).expect("catch up").collect::<Vec<_>>()[0]["replay_from"],
        5
    );
    core.resolve_interrupt(
        "int_1",
        ResolvedOutcome::Selected {
            option_id: "allow".into(),
        },
        actor("usr_1"),
        NOW,
    )
    .expect("resolve"); // 5
    append(&mut core, resume("tk_1", "run_2", "run_1")); // 6
    append(&mut core, text_start("tk_1", "run_2")); // 7
    assert_eq!(
        core.catch_up(7).expect("catch up").collect::<Vec<_>>()[0]["replay_from"],
        6
    );
}

// ---- interrupts (client-api.md §5.4) ----------------------------------------------------

fn paused_with_interrupt(core: &mut ThreadCore<MemoryStore>, expires_ms: u64) {
    start_task(core, "tk_1", "run_1");
    append(core, interrupt("tk_1", "run_1", "int_1", expires_ms));
    append(core, pause("tk_1", "run_1", &["int_1"]));
    core.take_appended();
}

fn allow() -> ResolvedOutcome {
    ResolvedOutcome::Selected {
        option_id: "allow".into(),
    }
}

#[test]
fn first_interrupt_answer_wins_and_later_answers_name_the_resolver() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);

    let reply = core
        .answer_interrupt(&actor("usr_1"), "idk_a1", "int_1", allow(), NOW)
        .expect("first answer");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["interrupt_id"], "int_1");
    assert_eq!(reply.body["resolved_by"]["id"], "usr_1");
    // The hub appended InterruptResolved (task-scoped) with the resolver.
    let appended = core.take_appended();
    assert_eq!(appended.len(), 1);
    assert_eq!(appended[0].event.type_name(), "InterruptResolved");
    assert_eq!(appended[0].task_id.as_deref(), Some("tk_1"));
    assert_eq!(appended[0].run_id, None);
    // ... and queued the approval command with the client's idempotency key.
    let queued = core.store().unacked_commands(10).expect("commands");
    assert_eq!(
        queued.last().map(|c| c.idempotency_key.as_str()),
        Some("idk_a1")
    );
    assert!(matches!(
        &queued.last().map(|c| &c.command),
        Some(Command::Approval { outcome: Outcome::Selected { option_id }, .. }) if option_id == "allow"
    ));

    // A second answer from someone else: 409 naming usr_1; nothing appended.
    let error = core
        .answer_interrupt(&actor("usr_2"), "idk_a2", "int_1", allow(), NOW)
        .expect_err("second answer");
    assert_eq!((error.status, error.code), (409, "already_resolved"));
    assert_eq!(
        error.resolved_by.as_ref().map(|a| a.id.as_str()),
        Some("usr_1")
    );
    assert_eq!(error.body()["resolved_by"]["device_id"], "dev_usr_1");
    assert!(core.take_appended().is_empty());
}

#[test]
fn interrupt_answers_check_existence_expiry_and_outcome() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 1_000);

    let missing = core
        .answer_interrupt(&actor("usr_1"), "k", "int_9", allow(), NOW)
        .expect_err("unknown");
    assert_eq!(missing.status, 404);

    let wrong_option = core
        .answer_interrupt(
            &actor("usr_1"),
            "k",
            "int_1",
            ResolvedOutcome::Selected {
                option_id: "nope".into(),
            },
            NOW,
        )
        .expect_err("option");
    assert_eq!(wrong_option.status, 400);
    let not_a_form = core
        .answer_interrupt(
            &actor("usr_1"),
            "k",
            "int_1",
            ResolvedOutcome::Submitted { data: json!({}) },
            NOW,
        )
        .expect_err("form outcome");
    assert_eq!(not_a_form.status, 400);

    // At and after expires_at the answer is 410 and nothing is appended.
    let expired = core
        .answer_interrupt(&actor("usr_1"), "k", "int_1", allow(), NOW + 1_000)
        .expect_err("expired");
    assert_eq!((expired.status, expired.code), (410, "expired"));
    assert!(core.take_appended().is_empty());
    assert_eq!(
        core.store().unacked_commands(10).expect("commands").len(),
        1
    );
}

// ---- prompts and the pending queue (client-api.md §5.3) ---------------------------------

#[test]
fn pending_tasks_queue_while_a_task_runs_and_start_in_order() {
    let mut core = core();
    let me = actor("usr_1");

    // Idle: the hub emits UserMessage (not the runner) and queues the prompt command.
    let first = core
        .submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    assert_eq!(first.status, 202);
    assert_eq!(first.body, json!({"task_id": "tk_1", "status": "started"}));
    assert_eq!(types(&mut core), [(1, "UserMessage")]);
    append(&mut core, started("tk_1", "run_1"));

    // Running: the next two become pending, first with a StateSnapshot{thread}, then a delta.
    let second = core
        .submit_prompt(&me, "idk_2", prompt("tk_2", "second"), NOW)
        .expect("queue");
    assert_eq!(
        second.body,
        json!({"task_id": "tk_2", "status": "pending", "position": 1})
    );
    let third = core
        .submit_prompt(&me, "idk_3", prompt("tk_3", "third"), NOW)
        .expect("queue");
    assert_eq!(third.body["position"], 2);
    let events = core.take_appended();
    assert_eq!(
        events
            .iter()
            .map(|e| e.event.type_name())
            .collect::<Vec<_>>(),
        ["RunStarted", "StateSnapshot", "StateDelta"]
    );

    // List.
    let listed = core.list_pending().expect("list").body;
    let ids: Vec<&str> = listed["pending"]
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|p| p["task_id"].as_str())
        .collect();
    assert_eq!(ids, ["tk_2", "tk_3"]);
    assert_eq!(listed["pending"][0]["preview"], "second");
    assert_eq!(listed["pending"][0]["author"]["id"], "usr_1");
    let thread_state = core.states_at(core.head_seq()).expect("states")["thread"].clone();
    assert_eq!(
        thread_state["pending_tasks"].as_array().map(Vec::len),
        Some(2)
    );

    // Remove tk_3: 204, a delta, gone from the list; removing again is 409 task_started? No:
    // it is finished (dropped), so it is no longer pending.
    let removed = core.remove_pending("tk_3", NOW).expect("remove");
    assert_eq!((removed.status, removed.body), (204, Value::Null));
    assert_eq!(types(&mut core).last().map(|t| t.1), Some("StateDelta"));
    assert_eq!(
        core.list_pending().expect("list").body["pending"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        core.remove_pending("tk_9", NOW)
            .expect_err("unknown")
            .status,
        404
    );

    // The running task ends: tk_2 starts by itself (UserMessage + delta + prompt command).
    append(&mut core, success("tk_1", "run_1"));
    assert_eq!(
        types(&mut core),
        [(6, "RunFinished"), (7, "UserMessage"), (8, "StateDelta")]
    );
    assert!(
        core.list_pending().expect("list").body["pending"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );
    assert_eq!(
        core.states_at(core.head_seq()).expect("states")["thread"]["pending_tasks"],
        json!([])
    );
    let prompts: Vec<String> = commands(&core)
        .into_iter()
        .filter_map(|c| match c {
            Command::Prompt { task_id, .. } => Some(task_id),
            _ => None,
        })
        .collect();
    assert_eq!(prompts, ["tk_1", "tk_2"]);
    // A started task cannot be deleted from the queue.
    let started = core.remove_pending("tk_2", NOW).expect_err("started");
    assert_eq!((started.status, started.code), (409, "task_started"));
}

/// A key the redactor knows (`threads::redact`), inside an otherwise plain prompt.
const LEAKY: &str =
    "use sk-ant-api03-FAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKE-FAKEFAKEFAKEFAKEFAKEFAKEFAKE please";

fn text_parts(parts: &[ContentPart]) -> Vec<String> {
    parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text } => Some(text.clone()),
            ContentPart::File { .. } => None,
        })
        .collect()
}

#[test]
fn stored_prompts_are_redacted_and_the_raw_prompt_lives_only_in_the_unacked_command() {
    // M2-008g. A started task's stored parts and every pending preview are redacted; the queued
    // prompt command carries the raw text to the runner and is dropped once acked.
    let mut core = core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", LEAKY), NOW)
        .expect("start");
    let task = core.store().get_task("tk_1").expect("get").expect("task");
    assert!(
        text_parts(&task.parts)
            .iter()
            .all(|text| !text.contains("sk-ant-") && text.contains("[redacted:")),
        "a started task keeps no raw prompt: {:?}",
        task.parts
    );
    assert!(!task.preview.contains("sk-ant-"));
    let queued = core.store().unacked_commands(10).expect("commands");
    let raw = queued
        .iter()
        .find_map(|record| match &record.command {
            Command::Prompt { parts, .. } => Some(text_parts(parts)),
            _ => None,
        })
        .expect("the prompt command");
    assert_eq!(raw, [LEAKY], "the runner gets the prompt as typed");

    // Acked: the command, raw prompt and all, is gone from the store.
    let ids: Vec<u64> = queued.iter().map(|record| record.id).collect();
    assert_eq!(core.ack_commands(&ids).expect("ack"), ids.len());
    assert!(
        core.store()
            .unacked_commands(10)
            .expect("commands")
            .is_empty()
    );
    assert_eq!(core.ack_commands(&ids).expect("ack again"), 0);

    // Pending behind a running task: the preview served by GET /pending is redacted; once it
    // starts its stored parts are redacted too.
    append(&mut core, started("tk_1", "run_1"));
    core.submit_prompt(&me, "idk_2", prompt("tk_2", LEAKY), NOW)
        .expect("queue");
    let listed = core.list_pending().expect("list").body;
    let preview = listed["pending"][0]["preview"].as_str().expect("preview");
    assert!(
        preview.starts_with("use [redacted:") && !preview.contains("sk-ant-"),
        "{preview}"
    );
    let state = core.states_at(core.head_seq()).expect("states")["thread"].clone();
    assert!(!state.to_string().contains("sk-ant-"));
    append(&mut core, success("tk_1", "run_1"));
    let task = core.store().get_task("tk_2").expect("get").expect("task");
    assert!(
        text_parts(&task.parts)
            .iter()
            .all(|t| !t.contains("sk-ant-"))
    );
    let raw: Vec<Vec<String>> = commands(&core)
        .into_iter()
        .filter_map(|c| match c {
            Command::Prompt { parts, .. } => Some(text_parts(&parts)),
            _ => None,
        })
        .collect();
    assert_eq!(raw, [vec![LEAKY.to_owned()]]);
}

#[test]
fn a_preview_is_redacted_before_it_is_cut() {
    // A secret that starts near the end of the preview window must not leave its first
    // characters behind once the preview is cut.
    let mut core = core();
    let me = actor("usr_1");
    let padding = "x ".repeat(34);
    let text = format!("{padding}{LEAKY}");
    start_task(&mut core, "tk_1", "run_1");
    core.submit_prompt(&me, "idk_2", prompt("tk_2", &text), NOW)
        .expect("queue");
    let listed = core.list_pending().expect("list").body;
    let preview = listed["pending"][0]["preview"].as_str().expect("preview");
    assert!(!preview.contains("sk-ant"), "{preview}");
}

#[test]
fn prompts_validate_ids_and_parts() {
    let mut core = core();
    let me = actor("usr_1");
    let empty = PromptBody {
        task_id: None,
        message_id: None,
        parts: vec![],
    };
    assert_eq!(
        core.submit_prompt(&me, "k", empty, NOW)
            .expect_err("empty")
            .status,
        400
    );
    let bad_id = prompt("has space", "x");
    assert_eq!(
        core.submit_prompt(&me, "k", bad_id, NOW)
            .expect_err("id")
            .status,
        400
    );
    // Generated ids are valid and distinct.
    let a = core
        .submit_prompt(
            &me,
            "k1",
            PromptBody {
                task_id: None,
                message_id: None,
                parts: vec![ContentPart::Text { text: "a".into() }],
            },
            NOW,
        )
        .expect("a");
    let id = a.body["task_id"].as_str().expect("task id").to_owned();
    assert!(protocol::turn_event::is_valid_id(&id));
    assert_eq!(
        core.submit_prompt(&me, "k2", prompt(&id, "again"), NOW)
            .expect_err("reused")
            .status,
        400
    );
}

// ---- cancel (client-api.md §5.5) --------------------------------------------------------

#[test]
fn cancel_of_a_running_task_abandons_open_interrupts_and_queues_the_command() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");
    append(
        &mut core,
        interrupt("tk_1", "run_1", "int_1", NOW + 600_000),
    );
    core.take_appended();

    let reply = core
        .cancel(&actor("usr_2"), "idk_c", "tk_1", NOW)
        .expect("cancel");
    assert_eq!(reply.status, 202);
    assert_eq!(reply.body["status"], "cancelling");
    // int_1 is resolved as cancelled by the canceller; the runner's RunError arrives later.
    let appended = core.take_appended();
    assert_eq!(appended.len(), 1);
    match &appended[0].event {
        Event::InterruptResolved(resolved) => {
            assert_eq!(resolved.outcome, ResolvedOutcome::Cancelled);
            assert_eq!(resolved.resolved_by.id, "usr_2");
        }
        other => panic!("expected InterruptResolved, got {other:?}"),
    }
    assert!(matches!(
        commands(&core).last(),
        Some(Command::Cancel { task_id, .. }) if task_id == "tk_1"
    ));
    // A late answer to the abandoned interrupt is 409.
    assert_eq!(
        core.answer_interrupt(&actor("usr_1"), "k", "int_1", allow(), NOW)
            .expect_err("late")
            .status,
        409
    );
    // The runner ends the task with RunError{cancelled}: accepted through append.
    append(
        &mut core,
        run_event(
            "tk_1",
            "run_1",
            RunError {
                reason: RunErrorReason::Cancelled,
                code: None,
                message: "cancelled".into(),
            },
        ),
    );
    // Cancelling a finished task changes nothing.
    let again = core
        .cancel(&actor("usr_2"), "idk_c2", "tk_1", NOW)
        .expect("again");
    assert_eq!(
        (again.status, again.body),
        (200, json!({"status": "already_finished"}))
    );
    assert_eq!(
        core.cancel(&actor("usr_2"), "k", "tk_9", NOW)
            .expect_err("unknown")
            .status,
        404
    );
}

#[test]
fn cancel_of_a_task_the_runner_never_started_ends_it_with_run_error_cancelled() {
    let mut core = core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "second"), NOW)
        .expect("queue");
    core.take_appended();

    // The prompt command was never picked up: the hub ends tk_1 itself and retracts the command.
    let reply = core.cancel(&me, "idk_c", "tk_1", NOW).expect("cancel");
    assert_eq!(reply.body["status"], "cancelled");
    let events = core.take_appended();
    let names: Vec<&str> = events.iter().map(|e| e.event.type_name()).collect();
    assert_eq!(
        names,
        ["RunStarted", "RunError", "UserMessage", "StateDelta"],
        "synthetic run, then tk_2 starts"
    );
    match &events[1].event {
        Event::RunError(error) => assert_eq!(error.reason, RunErrorReason::Cancelled),
        other => panic!("expected RunError, got {other:?}"),
    }
    let queued = commands(&core);
    assert_eq!(
        queued.len(),
        1,
        "tk_1's prompt retracted, tk_2's queued: {queued:?}"
    );
    assert!(matches!(&queued[0], Command::Prompt { task_id, .. } if task_id == "tk_2"));

    // A pending task is simply dropped from the queue by cancel.
    core.submit_prompt(&me, "idk_3", prompt("tk_3", "third"), NOW)
        .expect("queue");
    let dropped = core
        .cancel(&me, "idk_c3", "tk_3", NOW)
        .expect("cancel pending");
    assert_eq!(dropped.body["status"], "cancelled");
    assert!(
        core.list_pending().expect("list").body["pending"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );
}

#[test]
fn cancel_after_the_runner_took_the_prompt_goes_to_the_runner() {
    let mut core = core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    let ids: Vec<u64> = core
        .store()
        .unacked_commands(10)
        .expect("commands")
        .iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(core.ack_commands(&ids).expect("ack"), 1);
    core.take_appended();

    let reply = core.cancel(&me, "idk_c", "tk_1", NOW).expect("cancel");
    assert_eq!(reply.body["status"], "cancelling");
    assert!(core.take_appended().is_empty(), "the runner ends the task");
    assert!(matches!(commands(&core)[..], [Command::Cancel { .. }]));
}

// ---- idempotency (client-api.md §3) -----------------------------------------------------

fn request(method: &str, path: &str, user: &str, key: Option<&str>, body: Value) -> ApiRequest {
    ApiRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: Vec::new(),
        actor: Some(actor(user)),
        idempotency_key: key.map(str::to_owned),
        body,
        dev_fixtures: false,
    }
}

#[test]
fn idempotency_replays_the_same_answer_and_rejects_a_changed_body() {
    let mut core = core();
    let path = "/v1/threads/th_1/prompts";
    let body = json!({"task_id": "tk_1", "parts": [{"type": "text", "text": "hi"}]});

    let first = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("idk_1"), body.clone()),
        NOW,
    );
    assert_eq!(
        (first.status, &first.body),
        (202, &json!({"task_id": "tk_1", "status": "started"}))
    );
    assert_eq!(core.take_appended().len(), 1);

    // Same key, same body: same answer, no new effect (no event, no command).
    let replay = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("idk_1"), body.clone()),
        NOW + 5,
    );
    assert_eq!(replay, first);
    assert!(core.take_appended().is_empty());
    assert_eq!(commands(&core).len(), 1);
    assert_eq!(core.head_seq(), 1);

    // Same key, different body: 422 idempotency_mismatch.
    let other = json!({"task_id": "tk_2", "parts": [{"type": "text", "text": "other"}]});
    let mismatch = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("idk_1"), other.clone()),
        NOW,
    );
    assert_eq!(mismatch.status, 422);
    assert_eq!(mismatch.body["error"], "idempotency_mismatch");

    // Keys are per user: another user's identical key is a fresh request.
    let theirs = api::handle(
        &mut core,
        &request("POST", path, "usr_2", Some("idk_1"), other),
        NOW,
    );
    assert_eq!(theirs.status, 202);
    assert_eq!(theirs.body["status"], "pending");

    // After 24 hours the key is free again.
    let later = NOW + IDEMPOTENCY_TTL_MS + 1;
    let stale = api::handle(
        &mut core,
        &request(
            "POST",
            path,
            "usr_1",
            Some("idk_1"),
            json!({"task_id": "tk_3", "parts": [{"type": "text", "text": "later"}]}),
        ),
        later,
    );
    assert_eq!(stale.status, 202);
}

#[test]
fn writes_need_a_valid_idempotency_key_and_errors_have_the_api_shape() {
    let mut core = core();
    let path = "/v1/threads/th_1/prompts";
    let body = json!({"parts": [{"type": "text", "text": "hi"}]});

    let missing = api::handle(
        &mut core,
        &request("POST", path, "usr_1", None, body.clone()),
        NOW,
    );
    assert_eq!(missing.status, 400);
    assert_eq!(missing.body["error"], "idempotency_key_required");
    let bad = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("has space"), body.clone()),
        NOW,
    );
    assert_eq!(
        (bad.status, bad.body["error"].as_str()),
        (400, Some("invalid_request"))
    );
    // A client cannot send a key that reads as a locally typed prompt (client-api.md §6).
    let local = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("local:1"), body.clone()),
        NOW,
    );
    assert_eq!(
        (local.status, local.body["error"].as_str()),
        (400, Some("invalid_request"))
    );
    let malformed = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("k"), json!({"parts": "x"})),
        NOW,
    );
    assert_eq!(malformed.status, 400);
    assert!(malformed.body["message"].is_string());
    let unknown = api::handle(
        &mut core,
        &request("GET", "/v1/threads/th_1/nope", "usr_1", None, Value::Null),
        NOW,
    );
    assert_eq!(
        (unknown.status, unknown.body["error"].as_str()),
        (404, Some("not_found"))
    );
    // A failed attempt is not stored: the same key can be retried.
    let missing_task = request(
        "POST",
        "/v1/threads/th_1/cancel",
        "usr_1",
        Some("idk_x"),
        json!({"task_id": "tk_1"}),
    );
    assert_eq!(api::handle(&mut core, &missing_task, NOW).status, 404);
    api::handle(
        &mut core,
        &request(
            "POST",
            path,
            "usr_1",
            Some("idk_p"),
            json!({"task_id": "tk_1", "parts": [{"type": "text", "text": "x"}]}),
        ),
        NOW,
    );
    assert_eq!(api::handle(&mut core, &missing_task, NOW).status, 202);
}

#[test]
fn interrupt_route_replays_the_winner_and_409s_other_keys() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);
    let path = "/v1/threads/th_1/interrupts/int_1";
    let body = json!({"outcome": {"type": "selected", "option_id": "allow"}});

    let first = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("idk_a"), body.clone()),
        NOW,
    );
    assert_eq!(first.status, 200);
    let replay = api::handle(
        &mut core,
        &request("POST", path, "usr_1", Some("idk_a"), body.clone()),
        NOW,
    );
    assert_eq!(replay, first, "the winner's retry gets its own 200 back");
    let loser = api::handle(
        &mut core,
        &request("POST", path, "usr_2", Some("idk_b"), body),
        NOW,
    );
    assert_eq!(loser.status, 409);
    assert_eq!(loser.body["error"], "already_resolved");
    assert_eq!(loser.body["resolved_by"]["id"], "usr_1");
}

fn machine_prompt(core: &mut ThreadCore<MemoryStore>, task: &str, text: &str) -> api::ApiResponse {
    let request = request(
        "POST",
        "/internal/threads/th_1/local-prompts",
        "ignored",
        None,
        json!({
            "task_id": task,
            "message_id": format!("msg_{task}"),
            "parts": [{"type": "text", "text": text}],
            "actor": actor("local:mch_1"),
        }),
    );
    api::handle(core, &request, NOW)
}

fn prompt_tasks(core: &ThreadCore<MemoryStore>) -> Vec<String> {
    commands(core)
        .into_iter()
        .filter_map(|c| match c {
            Command::Prompt { task_id, .. } => Some(task_id),
            _ => None,
        })
        .collect()
}

#[test]
fn a_terminal_prompt_is_queued_like_a_phone_prompt_and_comes_back_in_queue_order() {
    let mut core = core();
    let me = actor("usr_1");
    // Idle: the terminal's prompt starts at once, authored by the local user.
    let first = machine_prompt(&mut core, "tk_loc1", "typed here");
    assert_eq!(first.status, 202);
    assert_eq!(first.body["status"], "started");
    assert_eq!(prompt_tasks(&core), ["tk_loc1"]);
    let message = core.take_appended();
    assert_eq!(message[0].event.type_name(), "UserMessage");
    assert_eq!(message[0].task_id.as_deref(), Some("tk_loc1"));
    append(&mut core, started("tk_loc1", "run_1"));

    // Running: a phone prompt, a terminal prompt and another phone prompt queue in the order
    // they reached the hub, whoever sent them.
    core.submit_prompt(&me, "idk_p1", prompt("tk_ph1", "phone one"), NOW)
        .expect("phone");
    let local = machine_prompt(&mut core, "tk_loc2", "typed here too");
    assert_eq!(
        local.body,
        json!({"task_id": "tk_loc2", "status": "pending", "position": 2})
    );
    core.submit_prompt(&me, "idk_p2", prompt("tk_ph2", "phone two"), NOW)
        .expect("phone");
    let pending = core.list_pending().expect("list").body;
    let ids: Vec<&str> = pending["pending"]
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|p| p["task_id"].as_str())
        .collect();
    assert_eq!(ids, ["tk_ph1", "tk_loc2", "tk_ph2"]);
    assert_eq!(pending["pending"][1]["author"]["id"], "local:mch_1");

    // Each task starts only when the one before ended; the commands go down in that order.
    append(&mut core, success("tk_loc1", "run_1"));
    append(&mut core, started("tk_ph1", "run_2"));
    append(&mut core, success("tk_ph1", "run_2"));
    append(&mut core, started("tk_loc2", "run_3"));
    append(&mut core, success("tk_loc2", "run_3"));
    assert_eq!(
        prompt_tasks(&core),
        ["tk_loc1", "tk_ph1", "tk_loc2", "tk_ph2"]
    );
}

#[test]
fn a_repeated_terminal_prompt_queues_one_task_and_a_bad_one_is_refused() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");
    let first = machine_prompt(&mut core, "tk_loc", "once");
    assert_eq!(first.body["status"], "pending");
    // A retransmit replays the stored answer: no second task, no second pending entry.
    let again = machine_prompt(&mut core, "tk_loc", "once");
    assert_eq!((again.status, again.body), (first.status, first.body));
    assert_eq!(
        core.list_pending().expect("list").body["pending"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    // The same task id with another text is refused, an empty prompt too.
    assert_eq!(machine_prompt(&mut core, "tk_loc", "other").status, 422);
    let request = request(
        "POST",
        "/internal/threads/th_1/local-prompts",
        "ignored",
        None,
        json!({"task_id": "tk_e", "message_id": "msg_e", "parts": [], "actor": actor("local:mch_1")}),
    );
    assert_eq!(api::handle(&mut core, &request, NOW).status, 400);
}

fn approvals(core: &ThreadCore<MemoryStore>) -> Vec<Command> {
    commands(core)
        .into_iter()
        .filter(|command| matches!(command, Command::Approval { .. }))
        .collect()
}

fn machine_answer(
    core: &mut ThreadCore<MemoryStore>,
    answer_id: &str,
    interrupt_id: &str,
) -> Value {
    let request = request(
        "POST",
        "/internal/threads/th_1/interrupt-answers",
        "ignored",
        None,
        json!({
            "answer_id": answer_id,
            "interrupt_id": interrupt_id,
            "outcome": {"type": "selected", "option_id": "allow"},
            "actor": actor("local:mch_1"),
        }),
    );
    let response = api::handle(core, &request, NOW);
    assert_eq!(response.status, 200, "{:?}", response.body);
    response.body
}

#[test]
fn a_terminal_answer_that_wins_is_resolved_like_the_phone_route_and_the_phone_then_gets_409() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);

    let verdict = machine_answer(&mut core, "ans_1", "int_1");
    assert_eq!(verdict["status"], "accepted");
    assert_eq!(verdict["resolved_by"]["id"], "local:mch_1");
    let appended = core.take_appended();
    assert_eq!(appended.len(), 1);
    assert_eq!(appended[0].event.type_name(), "InterruptResolved");
    // The approval command goes to the runner like a phone's answer would.
    assert!(matches!(
        &approvals(&core)[..],
        [Command::Approval { interrupt_id, outcome: Outcome::Selected { option_id }, resolved_by, .. }]
            if interrupt_id == "int_1" && option_id == "allow" && resolved_by.id == "local:mch_1"
    ));

    // The phone's POST now loses, naming the terminal.
    let loser = api::handle(
        &mut core,
        &request(
            "POST",
            "/v1/threads/th_1/interrupts/int_1",
            "usr_1",
            Some("idk_p"),
            json!({"outcome": {"type": "selected", "option_id": "allow"}}),
        ),
        NOW,
    );
    assert_eq!(loser.status, 409);
    assert_eq!(loser.body["resolved_by"]["id"], "local:mch_1");
    assert_eq!(
        approvals(&core).len(),
        1,
        "only the winner's command is queued"
    );
}

/// A terminal answer sent again with the same `answer_id` (the runner reconnected before the
/// verdict arrived, M2B-010d) gets the first verdict back and resolves nothing twice.
#[test]
fn a_terminal_answer_sent_again_gets_the_first_verdict_and_changes_nothing() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);
    let first = machine_answer(&mut core, "ans_1", "int_1");
    assert_eq!(first["status"], "accepted");
    assert_eq!(core.take_appended().len(), 1);

    let again = machine_answer(&mut core, "ans_1", "int_1");
    assert_eq!(again, first, "the stored verdict, not already_resolved");
    assert!(core.take_appended().is_empty());
    assert_eq!(approvals(&core).len(), 1, "one approval command");
}

#[test]
fn a_terminal_answer_that_loses_to_the_phone_is_refused_with_the_winner_and_changes_nothing() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);
    core.answer_interrupt(&actor("usr_1"), "idk_a1", "int_1", allow(), NOW)
        .expect("phone answer");
    core.take_appended();

    let verdict = machine_answer(&mut core, "ans_1", "int_1");
    assert_eq!(verdict["status"], "already_resolved");
    assert_eq!(verdict["resolved_by"]["id"], "usr_1");
    assert!(core.take_appended().is_empty());
    assert!(
        matches!(
            &approvals(&core)[..],
            [Command::Approval { outcome: Outcome::Selected { option_id }, resolved_by, .. }]
                if option_id == "allow" && resolved_by.id == "usr_1"
        ),
        "the agent is told the phone's choice only"
    );
}

#[test]
fn a_repeated_terminal_answer_gets_its_first_verdict_and_an_unknown_interrupt_is_rejected() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);
    let first = machine_answer(&mut core, "ans_1", "int_1");
    let again = machine_answer(&mut core, "ans_1", "int_1");
    assert_eq!(
        first, again,
        "a retransmit does not turn the winner into a loser"
    );
    assert_eq!(approvals(&core).len(), 1);

    let rejected = machine_answer(&mut core, "ans_2", "int_9");
    assert_eq!(rejected["status"], "rejected");
    assert!(rejected["resolved_by"].is_null());
    assert!(
        rejected["message"]
            .as_str()
            .is_some_and(|m| m.contains("int_9"))
    );
}

#[test]
fn dev_and_internal_routes() {
    let mut core = core();
    let envelope = serde_json::to_value(text_start("tk_1", "run_1")).expect("json");

    // The dev route is a 404 unless DEV_FIXTURES is on.
    let mut dev = request(
        "POST",
        "/v1/dev/threads/th_1/events",
        "usr_1",
        None,
        envelope.clone(),
    );
    assert_eq!(api::handle(&mut core, &dev, NOW).status, 404);
    dev.dev_fixtures = true;
    // Not valid yet (no task): 422.
    assert_eq!(api::handle(&mut core, &dev, NOW).status, 422);

    // Internal batch: UserMessage is hub-emitted via the prompt route; the runner's events come in.
    start_task(&mut core, "tk_1", "run_1");
    let batch = json!({"envelopes": [envelope, serde_json::to_value(text_end("tk_1", "run_1")).expect("json")]});
    let internal = request(
        "POST",
        "/internal/threads/th_1/events",
        "usr_1",
        None,
        batch,
    );
    let stored = api::handle(&mut core, &internal, NOW);
    assert_eq!(stored.status, 200);
    let seqs: Vec<u64> = stored.body["stored"]
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|e| e["seq"].as_u64())
        .collect();
    assert_eq!(seqs, [3, 4]);

    // Commands: list, ack, list again.
    let list = request(
        "GET",
        "/internal/threads/th_1/commands",
        "usr_1",
        None,
        Value::Null,
    );
    let commands = api::handle(&mut core, &list, NOW);
    let first = &commands.body["commands"][0];
    assert_eq!(first["command"]["kind"], "prompt");
    assert_eq!(first["idempotency_key"], "idk_tk_1");
    let ack = request(
        "POST",
        "/internal/threads/th_1/commands/ack",
        "usr_1",
        None,
        json!({"ids": [first["id"]]}),
    );
    assert_eq!(api::handle(&mut core, &ack, NOW).body["acked"], 1);
    assert_eq!(
        api::handle(&mut core, &list, NOW).body["commands"],
        json!([])
    );

    // Init publishes the thread state; GET /v1/threads/{id} reports it.
    let init = request(
        "POST",
        "/internal/threads/th_1/init",
        "usr_1",
        None,
        json!({"machine_id": "mch_1", "agent": "claude", "title": "Upgrade axum"}),
    );
    assert_eq!(api::handle(&mut core, &init, NOW).status, 200);
    let info = api::handle(
        &mut core,
        &request("GET", "/v1/threads/th_1", "usr_1", None, Value::Null),
        NOW,
    )
    .body;
    assert_eq!(info["title"], "Upgrade axum");
    assert_eq!(info["machine_id"], "mch_1");
    assert_eq!(info["head_seq"], core.head_seq());
    assert_eq!(info["states"]["thread"]["title"], "Upgrade axum");
}

#[test]
fn an_untouched_thread_is_a_404() {
    let core = core();
    assert_eq!(core.thread_info().expect_err("empty").status, 404);
}

#[test]
fn event_messages_wrap_the_envelope() {
    let mut core = core();
    let stored = append(&mut core, usage_snapshot(1));
    let message = event_message(&stored);
    assert_eq!(message["type"], "event");
    assert_eq!(message["envelope"]["seq"], 1);
    assert_eq!(message["envelope"]["event"]["type"], "StateSnapshot");
}

// ---- M2-008c: event_id dedupe (tunnel.md §4.2) and POST /v1/threads ------------------------

/// `{event_id, envelope}`: the frame shape the Machine DO sends to the internal events route.
fn framed(event_id: &str, envelope: &Envelope) -> Value {
    json!({ "event_id": event_id, "envelope": envelope })
}

#[test]
fn a_repeated_event_id_is_acknowledged_without_a_second_append() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");
    core.take_appended();

    let body = framed("evt_1", &text_start("tk_1", "run_1"));
    let first = api::handle(
        &mut core,
        &request(
            "POST",
            "/internal/threads/th_1/events",
            "usr_1",
            None,
            body.clone(),
        ),
        NOW,
    );
    assert_eq!(first.status, 200, "{:?}", first.body);
    assert_eq!(first.body["stored"][0]["seq"], 3);
    let head = core.head_seq();

    // A retransmit inside the 24 h window: 200, nothing appended, nothing broadcast.
    let again = api::handle(
        &mut core,
        &request(
            "POST",
            "/internal/threads/th_1/events",
            "usr_1",
            None,
            body.clone(),
        ),
        NOW + 60_000,
    );
    assert_eq!(again.status, 200);
    assert_eq!(again.body, json!({ "stored": [], "duplicate": true }));
    assert_eq!(core.head_seq(), head);
    assert_eq!(
        core.take_appended().len(),
        1,
        "only the first delivery appended"
    );

    // The dev route runs the same handler, so the same duplicate.
    let mut dev = request("POST", "/v1/dev/threads/th_1/events", "usr_1", None, body);
    dev.dev_fixtures = true;
    assert_eq!(
        api::handle(&mut core, &dev, NOW + 120_000).body["duplicate"],
        true
    );
    assert_eq!(core.head_seq(), head);
}

/// `{events: [{event_id, envelope}...]}` (M2-005): each at most once, in order, and a batch
/// sent again appends nothing.
#[test]
fn a_batch_of_framed_events_appends_each_once() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");
    core.take_appended();
    let post = |core: &mut ThreadCore<_>, body: Value, at: u64| {
        api::handle(
            core,
            &request("POST", "/internal/threads/th_1/events", "usr_1", None, body),
            at,
        )
    };
    let first = json!({ "events": [
        framed("a2a.x.s1.0", &text_start("tk_1", "run_1")),
        framed("a2a.x.s1.1", &text_end("tk_1", "run_1")),
    ]});
    let answer = post(&mut core, first.clone(), NOW);
    assert_eq!(answer.status, 200, "{:?}", answer.body);
    assert_eq!(answer.body["stored"].as_array().unwrap().len(), 2);
    assert_eq!(answer.body["duplicates"], 0);
    let head = core.head_seq();

    // Sent again with one more: only the new one is appended.
    let mut again = first;
    again["events"].as_array_mut().unwrap().push(framed(
        "a2a.x.s2.0",
        &run_event(
            "tk_1",
            "run_1",
            TextMessageStart {
                message_id: "m2".to_owned(),
                role: Default::default(),
            },
        ),
    ));
    let answer = post(&mut core, again, NOW + 1_000);
    assert_eq!(answer.status, 200, "{:?}", answer.body);
    assert_eq!(answer.body["stored"].as_array().unwrap().len(), 1);
    assert_eq!(answer.body["duplicates"], 2);
    assert_eq!(core.head_seq(), head + 1);

    // A bad item is refused.
    let bad = json!({ "events": [{ "event_id": "no spaces", "envelope": {} }] });
    assert_eq!(post(&mut core, bad, NOW + 2_000).status, 400);
}

#[test]
fn event_ids_are_remembered_for_24_hours_and_a_failed_append_is_not() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");

    // A refused envelope (its run is unknown) leaves its event_id unrecorded.
    let bad = framed(
        "evt_bad",
        &Envelope::new(
            "th_1",
            Some("tk_1".to_owned()),
            Some("run_missing".to_owned()),
            format_timestamp(NOW),
            TextMessageStart {
                message_id: "m".to_owned(),
                role: Default::default(),
            },
        ),
    );
    let refused = api::handle(
        &mut core,
        &request("POST", "/internal/threads/th_1/events", "usr_1", None, bad),
        NOW,
    );
    assert_eq!(refused.status, 422);
    assert!(!core.store().event_seen("evt_bad", NOW).expect("seen"));

    let ok = framed("evt_ok", &text_start("tk_1", "run_1"));
    let stored = api::handle(
        &mut core,
        &request("POST", "/internal/threads/th_1/events", "usr_1", None, ok),
        NOW,
    );
    assert_eq!(stored.status, 200, "{:?}", stored.body);
    // Remembered inside the window, forgotten at its end.
    assert!(
        core.store()
            .event_seen("evt_ok", NOW + EVENT_ID_TTL_MS - 1)
            .expect("seen")
    );
    assert!(
        !core
            .store()
            .event_seen("evt_ok", NOW + EVENT_ID_TTL_MS)
            .expect("seen")
    );

    // A malformed event_id is a 400, not a dedupe key.
    let malformed = json!({ "event_id": "not valid!", "envelope": {} });
    let reply = api::handle(
        &mut core,
        &request(
            "POST",
            "/internal/threads/th_1/events",
            "usr_1",
            None,
            malformed,
        ),
        NOW,
    );
    assert_eq!(reply.status, 400);
}

fn create_body(prompt: bool) -> Value {
    let mut body = json!({
        "machine_id": "mch_1",
        "agent": "claude",
        "workspace": { "path": "/tmp/work", "spawn": "worktree" },
        "permission_mode": "default",
        "title": "Upgrade axum",
    });
    if prompt {
        body["prompt"] = json!({
            "task_id": "tk_1",
            "message_id": "msg_1",
            "parts": [{ "type": "text", "text": "Upgrade axum to 0.8" }],
        });
    }
    body
}

fn create(core: &mut ThreadCore<MemoryStore>, key: &str, body: Value) -> api::ApiResponse {
    api::handle(
        core,
        &request(
            "POST",
            "/internal/threads/th_1/create",
            "usr_1",
            Some(key),
            body,
        ),
        NOW,
    )
}

/// The Machine DO's view of the thread's unacked commands.
fn queued(core: &mut ThreadCore<MemoryStore>) -> Vec<Value> {
    api::handle(
        core,
        &request(
            "GET",
            "/internal/threads/th_1/commands",
            "usr_1",
            None,
            Value::Null,
        ),
        NOW,
    )
    .body["commands"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[test]
fn creating_a_thread_records_the_host_and_queues_the_dispatch_of_its_first_task() {
    let mut core = core();
    let reply = create(&mut core, "idk_create_1", create_body(true));
    assert_eq!(reply.status, 201, "{:?}", reply.body);
    assert_eq!(
        reply.body,
        json!({ "thread_id": "th_1", "task_id": "tk_1", "status": "started" })
    );

    // Thread state (the init hook), then the hub's UserMessage.
    let info = api::handle(
        &mut core,
        &request("GET", "/v1/threads/th_1", "usr_1", None, Value::Null),
        NOW,
    )
    .body;
    assert_eq!(info["machine_id"], "mch_1");
    assert_eq!(info["title"], "Upgrade axum");
    assert_eq!(info["head_seq"], 2);
    assert_eq!(info["states"]["thread"]["machine_id"], "mch_1");
    let types: Vec<&str> = core
        .store()
        .read_range(1, 2)
        .expect("range")
        .iter()
        .map(|e| e.event.type_name())
        .collect();
    assert_eq!(types, ["StateSnapshot", "UserMessage"]);

    let commands = queued(&mut core);
    assert_eq!(commands.len(), 1);
    let command = &commands[0];
    assert_eq!(command["machine_id"], "mch_1");
    assert_eq!(command["idempotency_key"], "idk_create_1");
    assert_eq!(command["command"]["kind"], "dispatch");
    assert_eq!(command["command"]["thread_id"], "th_1");
    assert_eq!(command["command"]["task_id"], "tk_1");
    assert_eq!(command["command"]["agent"], "claude");
    assert_eq!(command["command"]["workspace"]["path"], "/tmp/work");
    assert_eq!(command["command"]["permission_mode"], "default");
    assert_eq!(command["command"]["message_id"], "msg_1");
    assert_eq!(command["command"]["author"]["id"], "usr_1");

    // Replay: the stored answer, no second thread, no second command.
    let replay = create(&mut core, "idk_create_1", create_body(true));
    assert_eq!(replay, reply);
    assert_eq!(core.head_seq(), 2);
    assert_eq!(queued(&mut core).len(), 1);

    // The same key with another body is refused.
    let mut other = create_body(true);
    other["title"] = json!("Something else");
    assert_eq!(create(&mut core, "idk_create_1", other).status, 422);
}

#[test]
fn a_thread_created_without_a_prompt_is_idle_and_queues_nothing() {
    let mut core = core();
    let reply = create(&mut core, "idk_idle", create_body(false));
    assert_eq!(reply.status, 201, "{:?}", reply.body);
    assert_eq!(
        reply.body,
        json!({ "thread_id": "th_1", "task_id": null, "status": "idle" })
    );
    assert_eq!(core.head_seq(), 1);
    assert!(queued(&mut core).is_empty());
    // A second create of the same thread is a conflict.
    assert_eq!(
        create(&mut core, "idk_again", create_body(false)).status,
        409
    );
}

#[test]
fn a_rejected_create_writes_nothing() {
    let mut core = core();
    let mut bad = create_body(true);
    bad["machine_id"] = json!("not valid!");
    assert_eq!(create(&mut core, "idk_bad", bad).status, 400);
    let mut no_parts = create_body(true);
    no_parts["prompt"]["parts"] = json!([]);
    assert_eq!(create(&mut core, "idk_bad_2", no_parts).status, 400);
    assert_eq!(core.head_seq(), 0);
    assert!(queued(&mut core).is_empty());
    assert_eq!(
        api::handle(
            &mut core,
            &request("GET", "/v1/threads/th_1", "usr_1", None, Value::Null),
            NOW,
        )
        .status,
        404
    );
}

#[test]
fn cancelling_a_dispatch_the_runner_never_received_retracts_it() {
    let mut core = core();
    assert_eq!(
        create(&mut core, "idk_create_x", create_body(true)).status,
        201
    );
    assert_eq!(queued(&mut core).len(), 1);
    let cancel = request(
        "POST",
        "/v1/threads/th_1/cancel",
        "usr_1",
        Some("idk_cancel_x"),
        json!({ "task_id": "tk_1" }),
    );
    let reply = api::handle(&mut core, &cancel, NOW);
    assert_eq!(reply.status, 202, "{:?}", reply.body);
    // The dispatch is gone; the hub ends the task itself (RunStarted + RunError cancelled).
    assert!(queued(&mut core).is_empty());
    let types: Vec<&str> = core
        .store()
        .read_range(3, 4)
        .expect("range")
        .iter()
        .map(|e| e.event.type_name())
        .collect();
    assert_eq!(types, ["RunStarted", "RunError"]);
}

// ---- session mode and config (client-api.md §5.5a) --------------------------------------

/// A thread with a `session` state that advertises two modes and two config options (a select
/// and a boolean), as a runner's `session/new` snapshot does.
fn core_with_session_state() -> ThreadCore<MemoryStore> {
    let mut core = core();
    assert_eq!(
        create(&mut core, "idk_create_session", create_body(false)).status,
        201
    );
    let snapshot = json!({
        "available_commands": [],
        "current_mode_id": "code",
        "modes": [
            { "id": "code", "name": "Code" },
            { "id": "plan", "name": "Plan" }
        ],
        "config_options": [
            {
                "id": "model", "name": "Model", "type": "select", "currentValue": "sonnet",
                "options": [
                    { "value": "sonnet", "name": "Sonnet" },
                    { "value": "opus", "name": "Opus" }
                ]
            },
            { "id": "auto_fix", "name": "Auto fix", "type": "boolean", "currentValue": false }
        ]
    });
    append(
        &mut core,
        envelope(
            None,
            None,
            StateSnapshot {
                scope: StateScope::Session,
                snapshot: snapshot.as_object().cloned().unwrap_or_default(),
            },
        ),
    );
    core
}

fn session_route(key: &str, body: Value) -> ApiRequest {
    request("POST", "/v1/threads/th_1/session", "usr_1", Some(key), body)
}

/// The `session_config` commands the Machine DO would see, as their wire form.
fn queued_session_configs(core: &mut ThreadCore<MemoryStore>) -> Vec<Value> {
    queued(core)
        .into_iter()
        .filter(|command| command["command"]["kind"] == "session_config")
        .collect()
}

#[test]
fn a_session_change_is_checked_against_the_advertised_state_and_queues_a_command() {
    let mut core = core_with_session_state();

    // Each of these is refused with 400 and queues nothing.
    let refused = [
        json!({}),
        json!({ "mode_id": "nope" }),
        json!({ "config": { "id": "nope", "value": "opus" } }),
        json!({ "config": { "id": "model", "value": "gpt" } }),
        json!({ "config": { "id": "auto_fix", "value": "yes" } }),
        json!({ "config": { "id": "model" } }),
    ];
    for (index, body) in refused.into_iter().enumerate() {
        let key = format!("idk_refused_{index}");
        let reply = api::handle(&mut core, &session_route(&key, body.clone()), NOW);
        assert_eq!(reply.status, 400, "{body} was accepted: {:?}", reply.body);
        assert_eq!(reply.body["error"], "invalid_request", "{body}");
    }
    assert!(
        queued_session_configs(&mut core).is_empty(),
        "a refused change queued"
    );

    // A valid mode and config option: 202, one command, nothing else.
    let body = json!({ "mode_id": "plan", "config": { "id": "model", "value": "opus" } });
    let reply = api::handle(
        &mut core,
        &session_route("idk_session_ok", body.clone()),
        NOW,
    );
    assert_eq!(reply.status, 202, "{:?}", reply.body);
    let commands = queued_session_configs(&mut core);
    assert_eq!(commands.len(), 1, "{commands:?}");
    let command = &commands[0]["command"];
    assert_eq!(command["thread_id"], "th_1");
    assert_eq!(command["mode_id"], "plan");
    assert_eq!(command["config"], json!({ "id": "model", "value": "opus" }));
    assert_eq!(commands[0]["idempotency_key"], "idk_session_ok");

    // A boolean option alone, with no mode.
    let flag = json!({ "config": { "id": "auto_fix", "value": true } });
    let reply = api::handle(&mut core, &session_route("idk_session_flag", flag), NOW);
    assert_eq!(reply.status, 202, "{:?}", reply.body);
    let commands = queued_session_configs(&mut core);
    assert_eq!(commands.len(), 2);
    assert!(
        commands[1]["command"]
            .get("mode_id")
            .is_none_or(Value::is_null)
    );
    assert_eq!(commands[1]["command"]["config"]["value"], true);
}

#[test]
fn a_session_change_replays_the_same_answer_and_queues_once() {
    let mut core = core_with_session_state();
    let body = json!({ "mode_id": "plan" });
    let first = api::handle(
        &mut core,
        &session_route("idk_session_replay", body.clone()),
        NOW,
    );
    assert_eq!(first.status, 202);
    let replay = api::handle(&mut core, &session_route("idk_session_replay", body), NOW);
    assert_eq!(replay, first, "the stored answer is replayed");
    assert_eq!(
        queued_session_configs(&mut core).len(),
        1,
        "no second command"
    );

    // The same key with another body is refused, and nothing is queued for it.
    let changed = json!({ "mode_id": "code" });
    let mismatch = api::handle(
        &mut core,
        &session_route("idk_session_replay", changed),
        NOW,
    );
    assert_eq!(mismatch.status, 422);
    assert_eq!(queued_session_configs(&mut core).len(), 1);
}

#[test]
fn a_session_change_needs_a_known_thread_and_a_key() {
    // No thread at all: 404, nothing queued.
    let mut empty = core();
    let reply = api::handle(
        &mut empty,
        &session_route("idk_session_none", json!({ "mode_id": "plan" })),
        NOW,
    );
    assert_eq!(reply.status, 404, "{:?}", reply.body);
    assert!(queued(&mut empty).is_empty());

    // A thread with no session state yet: nothing is advertised, so any change is refused.
    let mut bare = core();
    assert_eq!(
        create(&mut bare, "idk_create_bare", create_body(false)).status,
        201
    );
    let reply = api::handle(
        &mut bare,
        &session_route("idk_session_bare", json!({ "mode_id": "plan" })),
        NOW,
    );
    assert_eq!(reply.status, 400, "{:?}", reply.body);
    assert!(queued_session_configs(&mut bare).is_empty());

    // Without an Idempotency-Key the write is refused.
    let mut keyed = core_with_session_state();
    let no_key = request(
        "POST",
        "/v1/threads/th_1/session",
        "usr_1",
        None,
        json!({ "mode_id": "plan" }),
    );
    assert_eq!(api::handle(&mut keyed, &no_key, NOW).status, 400);
    assert!(queued_session_configs(&mut keyed).is_empty());
}

// ---- titles, archive, delete and the task index (client-api.md §5.2, M2-010) ---------------

fn created(core: &mut ThreadCore<MemoryStore>, body: Value) {
    let body: super::CreateThreadBody = serde_json::from_value(body).expect("create body");
    core.create_thread(&actor("usr_1"), "idk_create", body, NOW)
        .expect("create");
}

fn title_of(core: &ThreadCore<MemoryStore>) -> (String, &'static str) {
    let row = core.index_row(NOW).expect("index row");
    (row.title, row.title_source)
}

fn rename(title: Option<&str>, archived: Option<bool>) -> super::core::UpdateThreadBody {
    super::core::UpdateThreadBody {
        title: title.map(str::to_owned),
        archived,
    }
}

#[test]
fn the_auto_title_is_the_first_prompts_first_line_and_a_client_title_wins() {
    let mut core = core();
    let mut body = create_body(true);
    body.as_object_mut().expect("object").remove("title");
    body["prompt"]["parts"][0]["text"] = json!("# Upgrade axum to 0.8\nthen run the tests");
    created(&mut core, body);
    assert_eq!(
        title_of(&core),
        ("Upgrade axum to 0.8".to_owned(), "derived")
    );

    let reply = core
        .update_thread(rename(Some("  Axum upgrade  "), None), NOW)
        .expect("rename");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["title"], "Axum upgrade");
    assert_eq!(title_of(&core), ("Axum upgrade".to_owned(), "user"));
}

#[test]
fn a_title_given_at_creation_is_the_clients_and_is_never_replaced() {
    let mut core = core();
    created(&mut core, create_body(true));
    assert_eq!(title_of(&core), ("Upgrade axum".to_owned(), "user"));
}

#[test]
fn a_rename_is_a_thread_state_delta_for_subscribers() {
    let mut core = core();
    created(&mut core, create_body(false));
    core.take_appended();
    core.update_thread(rename(Some("New name"), None), NOW)
        .expect("rename");
    let appended = core.take_appended();
    assert!(
        appended.iter().any(|envelope| matches!(
            &envelope.event,
            Event::StateDelta(delta) if delta.scope == StateScope::Thread
        )),
        "a thread StateDelta: {appended:?}"
    );
}

#[test]
fn archive_and_delete_are_reflected_in_the_index_row() {
    let mut core = core();
    created(&mut core, create_body(false));
    core.update_thread(rename(None, Some(true)), NOW)
        .expect("archive");
    assert!(core.index_row(NOW).expect("row").archived);
    core.update_thread(rename(None, Some(false)), NOW)
        .expect("unarchive");
    assert!(!core.index_row(NOW).expect("row").archived);

    let deleted = core.delete_thread(NOW).expect("delete");
    assert_eq!(deleted.status, 204);
    assert!(core.index_row(NOW).expect("row").deleted);
}

#[test]
fn the_runners_close_and_reopen_are_reflected_in_the_index_row() {
    let mut core = core();
    created(&mut core, create_body(false));
    let detach = |core: &mut ThreadCore<MemoryStore>, body: Value| {
        let init = request("POST", "/internal/threads/th_1/init", "ignored", None, body);
        api::handle(core, &init, NOW)
    };
    let head = core.index_row(NOW).expect("row").last_seq;
    let closed = detach(
        &mut core,
        json!({"machine_id": "mch_1", "org_id": "org_1", "detached": true}),
    );
    assert_eq!(closed.status, 200);
    let row = core.index_row(NOW).expect("row");
    assert!(row.detached);
    assert_eq!(row.last_seq, head, "a close appends nothing to the thread");
    assert!(crate::tasks::index::changes_index(
        "POST",
        "/internal/threads/th_1/init",
        &[]
    ));

    let reopened = detach(&mut core, json!({"machine_id": "mch_1", "detached": false}));
    assert_eq!(reopened.status, 200);
    assert!(!core.index_row(NOW).expect("row").detached);

    let bad = detach(&mut core, json!({"machine_id": "mch_1", "detached": "yes"}));
    assert_eq!(bad.status, 400);
}

#[test]
fn the_index_status_follows_the_run_and_its_approvals() {
    let mut core = core();
    created(&mut core, create_body(true));
    assert_eq!(core.index_row(NOW).expect("row").status, "running");
    append(&mut core, started("tk_1", "run_1"));
    append(&mut core, interrupt("tk_1", "run_1", "int_1", NOW + 60_000));
    let waiting = core.index_row(NOW).expect("row");
    assert_eq!(waiting.status, "waiting");
    assert_eq!(waiting.pending_interrupts.len(), 1);
    assert_eq!(waiting.pending_interrupts[0].interrupt_id, "int_1");
    assert_eq!(waiting.pending_interrupts[0].title, "Allow?");
    assert_eq!(waiting.pending_interrupts[0].options[0].option_id, "allow");
    let answer = core
        .answer_interrupt(
            &actor("usr_2"),
            "idk_answer",
            "int_1",
            ResolvedOutcome::Selected {
                option_id: "allow".to_owned(),
            },
            NOW,
        )
        .expect("answer");
    assert_eq!(answer.status, 200);
    let answered = core.index_row(NOW).expect("row");
    assert_eq!(answered.status, "running");
    assert!(answered.pending_interrupts.is_empty());
    append(&mut core, success("tk_1", "run_1"));
    assert_eq!(core.index_row(NOW).expect("row").status, "done");
}

#[test]
fn the_index_lists_form_and_auth_interrupts_with_their_kind_and_no_options() {
    let mut core = core();
    created(&mut core, create_body(true));
    append(&mut core, started("tk_1", "run_1"));
    append(
        &mut core,
        open_interrupt(
            "tk_1",
            "run_1",
            "int_form",
            InterruptKind::Form,
            NOW + 60_000,
        ),
    );
    append(
        &mut core,
        open_interrupt(
            "tk_1",
            "run_1",
            "int_auth",
            InterruptKind::Auth,
            NOW + 60_000,
        ),
    );
    let waiting = core.index_row(NOW).expect("row");
    assert_eq!(waiting.status, "waiting");
    let listed: Vec<(&str, InterruptKind, usize)> = waiting
        .pending_interrupts
        .iter()
        .map(|p| (p.interrupt_id.as_str(), p.kind, p.options.len()))
        .collect();
    assert_eq!(
        listed,
        [
            ("int_form", InterruptKind::Form, 0),
            ("int_auth", InterruptKind::Auth, 0),
        ]
    );
    assert_eq!(waiting.pending_interrupts[0].title, "Form for int_form");

    let form = core
        .answer_interrupt(
            &actor("usr_2"),
            "idk_form",
            "int_form",
            ResolvedOutcome::Submitted {
                data: json!({ "branch": "main" }),
            },
            NOW,
        )
        .expect("answer form");
    assert_eq!(form.status, 200);
    let auth = core
        .answer_interrupt(
            &actor("usr_2"),
            "idk_auth",
            "int_auth",
            ResolvedOutcome::Declined,
            NOW,
        )
        .expect("answer auth");
    assert_eq!(auth.status, 200);
    let answered = core.index_row(NOW).expect("row");
    assert_eq!(answered.status, "running");
    assert!(answered.pending_interrupts.is_empty());
}

#[test]
fn a_thread_is_done_after_its_last_task_succeeds_until_the_next_prompt() {
    let mut core = core();
    created(&mut core, create_body(false));
    assert_eq!(core.index_row(NOW).expect("row").status, "open");
    start_task(&mut core, "tk_1", "run_1");
    assert_eq!(core.index_row(NOW).expect("row").status, "running");
    // A second prompt queues behind the running task: the first task's end is not `done`
    // while a task is pending (the next one starts at once).
    let queued = core
        .submit_prompt(&actor("usr_1"), "idk_tk_2", prompt("tk_2", "more"), NOW)
        .expect("queue");
    assert_eq!(queued.body["status"], "pending");
    append(&mut core, success("tk_1", "run_1"));
    assert_eq!(core.index_row(NOW).expect("row").status, "running");
    append(&mut core, started("tk_2", "run_2"));
    append(&mut core, success("tk_2", "run_2"));
    assert_eq!(core.index_row(NOW).expect("row").status, "done");
    // The next prompt makes it running again, and a failed run is `failed`, not done.
    start_task(&mut core, "tk_3", "run_3");
    assert_eq!(core.index_row(NOW).expect("row").status, "running");
    append(
        &mut core,
        run_event(
            "tk_3",
            "run_3",
            RunError {
                reason: RunErrorReason::Error,
                code: None,
                message: "boom".to_owned(),
            },
        ),
    );
    assert_eq!(core.index_row(NOW).expect("row").status, "failed");
}

fn run_error(task: &str, run: &str, reason: RunErrorReason) -> Envelope {
    run_event(
        task,
        run,
        RunError {
            reason,
            code: None,
            message: "ended".to_owned(),
        },
    )
}

#[test]
fn failed_and_cancelled_last_until_the_next_prompt_and_waiting_wins() {
    let mut core = core();
    created(&mut core, create_body(false));
    start_task(&mut core, "tk_1", "run_1");
    append(
        &mut core,
        run_error("tk_1", "run_1", RunErrorReason::Cancelled),
    );
    assert_eq!(core.index_row(NOW).expect("row").status, "cancelled");
    // The next prompt clears it: running again, then failed.
    start_task(&mut core, "tk_2", "run_2");
    assert_eq!(core.index_row(NOW).expect("row").status, "running");
    append(&mut core, run_error("tk_2", "run_2", RunErrorReason::Error));
    assert_eq!(core.index_row(NOW).expect("row").status, "failed");
    // A success after that is done, not failed.
    start_task(&mut core, "tk_3", "run_3");
    append(&mut core, success("tk_3", "run_3"));
    assert_eq!(core.index_row(NOW).expect("row").status, "done");
    // A failure, then a new task with an open interrupt: waiting (needs_you) wins.
    start_task(&mut core, "tk_4", "run_4");
    append(&mut core, run_error("tk_4", "run_4", RunErrorReason::Error));
    assert_eq!(core.index_row(NOW).expect("row").status, "failed");
    start_task(&mut core, "tk_5", "run_5");
    append(
        &mut core,
        open_interrupt(
            "tk_5",
            "run_5",
            "int_1",
            InterruptKind::Approval,
            NOW + 60_000,
        ),
    );
    assert_eq!(core.index_row(NOW).expect("row").status, "waiting");
}

#[test]
fn a_deleted_thread_is_404_not_found_on_every_client_route() {
    let mut core = core();
    created(&mut core, create_body(true));
    let routes = [
        ("GET", "/v1/threads/th_1", Value::Null),
        ("PATCH", "/v1/threads/th_1", json!({"title": "x"})),
        ("GET", "/v1/threads/th_1/pending", Value::Null),
        (
            "POST",
            "/v1/threads/th_1/prompts",
            json!({"task_id": "tk_9", "parts": [{"type": "text", "text": "hi"}]}),
        ),
        ("DELETE", "/v1/threads/th_1/pending/tk_9", Value::Null),
        (
            "POST",
            "/v1/threads/th_1/interrupts/int_1",
            json!({"outcome": {"kind": "cancelled"}}),
        ),
        (
            "POST",
            "/v1/threads/th_1/cancel",
            json!({"task_id": "tk_1"}),
        ),
        ("POST", "/v1/threads/th_1/session", json!({})),
        ("DELETE", "/v1/threads/th_1", Value::Null),
    ];
    let before = api::handle(
        &mut core,
        &request("GET", "/v1/threads/th_1", "usr_1", None, Value::Null),
        NOW,
    );
    assert_eq!(before.status, 200);
    core.delete_thread(NOW).expect("delete");
    for (method, path, body) in &routes {
        let answer = api::handle(
            &mut core,
            &request(method, path, "usr_1", Some("idk_after"), body.clone()),
            NOW,
        );
        assert_eq!(answer.status, 404, "{method} {path} after the delete");
        assert_eq!(answer.body["error"], "not_found", "{method} {path}");
    }
    assert_eq!(
        core.catch_up(0).err().map(|error| error.status),
        Some(404),
        "subscribe"
    );
    // The runner's internal route still reaches it: events of a running task are not lost.
    let internal = api::handle(
        &mut core,
        &request(
            "POST",
            "/internal/threads/th_1/reindex",
            "usr_1",
            None,
            Value::Null,
        ),
        NOW,
    );
    assert_eq!(internal.status, 204);
}

#[test]
fn rename_and_delete_of_an_unknown_thread_are_404_and_a_bad_body_is_400() {
    let mut core = core();
    assert_eq!(
        core.update_thread(rename(Some("x"), None), NOW)
            .expect_err("unknown")
            .status,
        404
    );
    assert_eq!(core.delete_thread(NOW).expect_err("unknown").status, 404);

    created(&mut core, create_body(false));
    assert_eq!(
        core.update_thread(rename(None, None), NOW)
            .expect_err("empty")
            .status,
        400
    );
    assert_eq!(
        core.update_thread(rename(Some("   "), None), NOW)
            .expect_err("blank")
            .status,
        400
    );
    let long = "x".repeat(201);
    assert_eq!(
        core.update_thread(rename(Some(&long), None), NOW)
            .expect_err("long")
            .status,
        400
    );
}

#[test]
fn the_http_layer_routes_patch_and_delete_to_the_core() {
    let mut core = core();
    created(&mut core, create_body(false));
    let request_for = |method: &str, key: Option<&str>, body: Value| ApiRequest {
        method: method.to_owned(),
        path: "/v1/threads/th_1".to_owned(),
        query: Vec::new(),
        actor: Some(actor("usr_1")),
        idempotency_key: key.map(str::to_owned),
        body,
        dev_fixtures: false,
    };
    let patch = request_for(
        "PATCH",
        None,
        json!({ "title": "Via HTTP", "archived": false }),
    );
    let answer = api::handle(&mut core, &patch, NOW);
    assert_eq!(answer.status, 200, "{:?}", answer.body);
    assert_eq!(answer.body["title"], "Via HTTP");
    let typo = request_for("PATCH", None, json!({ "tittle": "typo" }));
    assert_eq!(api::handle(&mut core, &typo, NOW).status, 400);

    let delete_without_key = request_for("DELETE", None, Value::Null);
    assert_eq!(
        api::handle(&mut core, &delete_without_key, NOW).status,
        400,
        "key required"
    );
    let delete = request_for("DELETE", Some("idk_del"), Value::Null);
    assert_eq!(api::handle(&mut core, &delete, NOW).status, 204);
    assert!(core.index_row(NOW).expect("row").deleted);
}

fn init_with_running_task(core: &mut ThreadCore<MemoryStore>, task: Value) -> api::ApiResponse {
    let init = request(
        "POST",
        "/internal/threads/th_1/init",
        "ignored",
        None,
        json!({
            "machine_id": "mch_1",
            "agent": "claude",
            "title": "typed offline",
            "running_task": task,
        }),
    );
    api::handle(core, &init, NOW)
}

#[test]
fn a_task_the_runner_started_before_it_registered_is_busy_for_the_first_shared_prompt() {
    let mut core = core();
    // `thread_open` names the task the runner is running; its events have not arrived yet.
    assert_eq!(
        init_with_running_task(&mut core, json!("tk_off")).status,
        200
    );

    // A phone prompt and a terminal prompt wait; nothing goes down to the runner.
    let phone = core
        .submit_prompt(&actor("usr_1"), "idk_p1", prompt("tk_ph1", "phone"), NOW)
        .expect("phone");
    assert_eq!(
        phone.body,
        json!({"task_id": "tk_ph1", "status": "pending", "position": 1})
    );
    let local = machine_prompt(&mut core, "tk_loc", "typed here");
    assert_eq!(local.body["status"], "pending");
    assert!(prompt_tasks(&core).is_empty());

    // Then the runner's own history arrives (a `UserMessage` the hub did not write, `RunStarted`).
    let opened = envelope(
        Some("tk_off"),
        None,
        protocol::turn_event::UserMessage {
            message_id: "msg_off".into(),
            parts: vec![ContentPart::Text {
                text: "typed offline".into(),
            }],
            author: actor("local:mch_1"),
        },
    );
    append(&mut core, opened);
    append(&mut core, started("tk_off", "run_off"));
    assert!(prompt_tasks(&core).is_empty());

    // When the offline task ends the phone's prompt runs once, then the terminal's.
    append(&mut core, success("tk_off", "run_off"));
    assert_eq!(prompt_tasks(&core), ["tk_ph1"]);
    append(&mut core, started("tk_ph1", "run_2"));
    append(&mut core, success("tk_ph1", "run_2"));
    assert_eq!(prompt_tasks(&core), ["tk_ph1", "tk_loc"]);
}

#[test]
fn a_registration_without_a_running_task_leaves_the_thread_idle_and_a_bad_task_id_is_refused() {
    let mut core = core();
    assert_eq!(
        init_with_running_task(&mut core, json!("bad id")).status,
        400
    );
    assert_eq!(init_with_running_task(&mut core, json!(7)).status, 400);
    let idle = core
        .submit_prompt(&actor("usr_1"), "idk_p1", prompt("tk_ph1", "phone"), NOW)
        .expect("phone");
    assert_eq!(idle.body["status"], "started");
}

#[test]
fn a_cancel_of_the_offline_task_goes_down_as_a_cancel_command() {
    let mut core = core();
    assert_eq!(
        init_with_running_task(&mut core, json!("tk_off")).status,
        200
    );
    let cancel = core
        .cancel(&actor("usr_1"), "idk_c1", "tk_off", NOW)
        .expect("cancel");
    assert_eq!(cancel.body["status"], "cancelling");
    assert!(matches!(
        commands(&core).as_slice(),
        [Command::Cancel { task_id, .. }] if task_id == "tk_off"
    ));
}

#[test]
fn export_returns_the_log_as_jsonl_in_seq_order() {
    let mut core = core();
    created(&mut core, create_body(false));
    start_task(&mut core, "tk_1", "run_1");
    append(&mut core, success("tk_1", "run_1"));
    let answer = api::handle(
        &mut core,
        &request("GET", "/v1/threads/th_1/export", "usr_1", None, Value::Null),
        NOW,
    );
    assert_eq!(answer.status, 200);
    assert_eq!(answer.content_type, Some("application/x-ndjson"));
    let Value::String(text) = &answer.body else {
        panic!("export body is text: {:?}", answer.body);
    };
    assert!(text.ends_with('\n'));
    let seqs: Vec<u64> = text
        .lines()
        .map(|line| {
            let envelope: Envelope = serde_json::from_str(line).expect("each line is an envelope");
            envelope.seq
        })
        .collect();
    let expected: Vec<u64> = (1..=seqs.len() as u64).collect();
    assert_eq!(seqs, expected, "every stored event once, in order");
    assert!(seqs.len() >= 3, "prompt, start and finish: {seqs:?}");

    let unknown = api::handle(
        &mut ThreadCore::new_in_memory("th_2"),
        &request("GET", "/v1/threads/th_2/export", "usr_1", None, Value::Null),
        NOW,
    );
    assert_eq!(unknown.status, 404);
}

#[test]
fn delete_purges_the_content_cancels_the_running_task_and_names_the_attachments() {
    let mut core = core();
    created(&mut core, create_body(false));
    let with_file = PromptBody {
        task_id: Some("tk_1".to_owned()),
        message_id: None,
        parts: vec![
            ContentPart::Text {
                text: "see the log".to_owned(),
            },
            ContentPart::File {
                name: "log.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                url: "https://hub.test/v1/attachments/org_1/att_1?exp=1&sig=x".to_owned(),
                size: Some(3),
                sha256: None,
            },
        ],
    };
    core.submit_prompt(&actor("usr_1"), "idk_tk_1", with_file, NOW)
        .expect("prompt");
    append(&mut core, started("tk_1", "run_1"));
    core.update_thread(rename(Some("Secret plan"), None), NOW)
        .expect("rename");

    let answer = api::handle(
        &mut core,
        &request(
            "DELETE",
            "/v1/threads/th_1",
            "usr_1",
            Some("idk_del"),
            Value::Null,
        ),
        NOW,
    );
    assert_eq!(answer.status, 204);
    assert_eq!(
        core.take_purged_attachments(),
        vec![("org_1".to_owned(), "att_1".to_owned())]
    );

    // Nothing of the content is left: no events, no title, no task.
    let row = core.index_row(NOW).expect("tombstone row");
    assert!(row.deleted);
    assert_eq!(row.title, "");
    assert_eq!(row.last_seq, 0);
    assert!(row.pending_interrupts.is_empty());
    // The running task gets a cancel, and nothing else is queued.
    assert_eq!(
        commands(&core),
        vec![Command::Cancel {
            thread_id: "th_1".to_owned(),
            task_id: "tk_1".to_owned(),
        }]
    );
    // Every client route is 404, the export included.
    let export = api::handle(
        &mut core,
        &request("GET", "/v1/threads/th_1/export", "usr_1", None, Value::Null),
        NOW,
    );
    assert_eq!(export.status, 404);
    // The runner's late output is accepted and dropped.
    let late = api::handle(
        &mut core,
        &request(
            "POST",
            "/internal/threads/th_1/events",
            "ignored",
            None,
            serde_json::to_value(success("tk_1", "run_1")).expect("json"),
        ),
        NOW,
    );
    assert_eq!(late.status, 200);
    assert_eq!(late.body["deleted"], true);
    assert_eq!(core.index_row(NOW).expect("row").last_seq, 0);
    // A repeat of the delete, even with the same key, finds no thread.
    let replay = api::handle(
        &mut core,
        &request(
            "DELETE",
            "/v1/threads/th_1",
            "usr_1",
            Some("idk_del"),
            Value::Null,
        ),
        NOW,
    );
    assert_eq!(
        replay.status, 404,
        "the thread is gone for every client route"
    );
}

fn exported(core: &mut ThreadCore<MemoryStore>, thread: &str) -> String {
    let answer = api::handle(
        core,
        &request(
            "GET",
            &format!("/v1/threads/{thread}/export"),
            "usr_1",
            None,
            Value::Null,
        ),
        NOW,
    );
    assert_eq!(answer.status, 200, "export: {:?}", answer.body);
    match answer.body {
        Value::String(text) => text,
        other => panic!("export body is text: {other:?}"),
    }
}

fn import_request(thread: &str, body: Value) -> ApiRequest {
    request(
        "POST",
        &format!("/internal/threads/{thread}/import"),
        "usr_1",
        None,
        body,
    )
}

#[test]
fn import_rebuilds_an_exported_thread_with_the_same_log_and_states() {
    let mut core = core();
    created(&mut core, create_body(false));
    start_task(&mut core, "tk_1", "run_1");
    append(&mut core, success("tk_1", "run_1"));
    let text = exported(&mut core, "th_1");
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("envelope"))
        .collect();
    let info = match core.thread_info().expect("info").body {
        Value::Object(info) => info,
        other => panic!("info: {other:?}"),
    };

    let mut restored = ThreadCore::new_in_memory("th_1");
    let answer = api::handle(
        &mut restored,
        &import_request("th_1", json!({ "info": info, "events": events })),
        NOW,
    );
    assert_eq!(answer.status, 201, "import: {:?}", answer.body);
    assert_eq!(answer.body["head_seq"], json!(events.len()));
    assert_eq!(
        exported(&mut restored, "th_1"),
        text,
        "same log, line for line"
    );
    assert_eq!(
        restored.thread_info().expect("info").body,
        core.thread_info().expect("info").body,
        "same info and states"
    );
    assert_eq!(
        restored.index_row(NOW).expect("row").title,
        "Upgrade axum".to_owned()
    );

    // A second import into the now non-empty thread is refused and changes nothing.
    let again = api::handle(
        &mut restored,
        &import_request("th_1", json!({ "info": info, "events": events })),
        NOW,
    );
    assert_eq!(again.status, 409);
    assert_eq!(again.body["error"], json!("thread_exists"));
    assert_eq!(restored.head_seq(), events.len() as u64);
}

#[test]
fn import_into_a_deleted_thread_clears_the_mark_and_refuses_a_gap() {
    let mut core = core();
    created(&mut core, create_body(false));
    let text = exported(&mut core, "th_1");
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("envelope"))
        .collect();
    let deleted = api::handle(
        &mut core,
        &request(
            "DELETE",
            "/v1/threads/th_1",
            "usr_1",
            Some("idk_del"),
            Value::Null,
        ),
        NOW,
    );
    assert_eq!(deleted.status, 204);
    assert!(core.is_deleted().expect("flag"));

    // A log with a hole is refused before anything is appended.
    let mut holed = events.clone();
    holed[0]["seq"] = json!(2);
    let refused = api::handle(
        &mut core,
        &import_request("th_1", json!({ "events": holed })),
        NOW,
    );
    assert_eq!(refused.status, 400, "gap: {:?}", refused.body);

    let mut fresh = ThreadCore::new_in_memory("th_1");
    let empty = api::handle(
        &mut fresh,
        &import_request("th_1", json!({ "events": [] })),
        NOW,
    );
    assert_eq!(empty.status, 400);

    let answer = api::handle(
        &mut core,
        &import_request("th_1", json!({ "events": events })),
        NOW,
    );
    assert_eq!(answer.status, 201, "import after delete: {:?}", answer.body);
    assert!(!core.is_deleted().expect("flag"));
    assert_eq!(exported(&mut core, "th_1"), text);
}

// ---- AG-UI routes (M2-007b) ---------------------------------------------------------------

fn agui_run_body(run_id: &str, text: &str) -> Value {
    json!({
        "threadId": "th_1",
        "runId": run_id,
        "messages": [
            {"role": "assistant", "id": "msg_0", "content": "earlier"},
            {"role": "user", "id": "msg_1", "content": text}
        ],
        "tools": [],
        "context": []
    })
}

/// `(id, data)` of each SSE frame, after the `retry:` preamble.
fn sse_frames(body: &str) -> Vec<(u64, Value)> {
    assert!(
        body.starts_with("retry: "),
        "stream opens with retry: {body}"
    );
    body.split("\n\n")
        .filter(|block| block.starts_with("id: "))
        .map(|block| {
            let mut lines = block.lines();
            let id = lines.next().unwrap()["id: ".len()..].parse().unwrap();
            let data = serde_json::from_str(&lines.next().unwrap()["data: ".len()..]).unwrap();
            (id, data)
        })
        .collect()
}

fn agui_events(core: &mut ThreadCore<MemoryStore>, last_event_id: Option<u64>) -> String {
    let mut req = request(
        "GET",
        "/agui/threads/th_1/events",
        "usr_1",
        None,
        Value::Null,
    );
    if let Some(seq) = last_event_id {
        req.query
            .push(("last_event_id".to_owned(), seq.to_string()));
    }
    let response = api::handle(core, &req, NOW);
    assert_eq!(response.status, 200, "{:?}", response.body);
    assert_eq!(response.content_type, Some("text/event-stream"));
    response.body.as_str().unwrap().to_owned()
}

#[test]
fn agui_run_queues_the_last_user_message_once_and_answers_the_stream_cursor() {
    let mut core = core();
    let head = core.head_seq();
    let path = "/agui/threads/th_1/runs";
    let body = agui_run_body("run_client_1", "hello there");
    let first = api::handle(
        &mut core,
        &request("POST", path, "usr_1", None, body.clone()),
        NOW,
    );
    assert_eq!(first.status, 202, "{:?}", first.body);
    assert_eq!(first.body["stream_after"], head);
    assert_eq!(first.body["run_id"], "run_client_1");
    let task_id = first.body["task_id"].as_str().expect("task id").to_owned();
    assert_eq!(
        task_id, "tk_run_client_1",
        "the task is named after the client's run"
    );
    let commands = core.pending_commands(10).unwrap();
    assert_eq!(commands.len(), 1, "one prompt command: {commands:?}");
    assert!(commands[0].to_string().contains("hello there"));
    assert!(commands[0].to_string().contains(&task_id));

    let retry = api::handle(&mut core, &request("POST", path, "usr_1", None, body), NOW);
    assert_eq!(retry, first, "the runId is the idempotency key");
    assert_eq!(
        core.pending_commands(10).unwrap().len(),
        1,
        "nothing queued twice"
    );

    let mut wrong = agui_run_body("run_client_2", "x");
    wrong["threadId"] = json!("th_other");
    let response = api::handle(&mut core, &request("POST", path, "usr_1", None, wrong), NOW);
    assert_eq!(response.status, 400);

    let mut no_user = agui_run_body("run_client_3", "x");
    no_user["messages"].as_array_mut().unwrap().pop();
    let response = api::handle(
        &mut core,
        &request("POST", path, "usr_1", None, no_user),
        NOW,
    );
    assert_eq!(response.status, 400);

    let mut anonymous = request(
        "POST",
        path,
        "usr_1",
        None,
        agui_run_body("run_client_4", "x"),
    );
    anonymous.actor = None;
    assert_eq!(api::handle(&mut core, &anonymous, NOW).status, 401);
}

#[test]
fn agui_events_replay_from_last_event_id_equals_the_tail_of_the_full_stream() {
    let mut core = core();
    start_task(&mut core, "tk_1", "run_1");
    append(&mut core, text_start("tk_1", "run_1"));
    append(&mut core, text_end("tk_1", "run_1"));
    append(&mut core, success("tk_1", "run_1"));
    start_task(&mut core, "tk_2", "run_2");
    append(&mut core, text_start("tk_2", "run_2"));
    append(&mut core, text_end("tk_2", "run_2"));
    append(
        &mut core,
        interrupt("tk_2", "run_2", "int_2", NOW + 600_000),
    );
    append(&mut core, pause("tk_2", "run_2", &["int_2"]));

    let full = sse_frames(&agui_events(&mut core, None));
    let types: Vec<&str> = full
        .iter()
        .map(|(_, e)| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(types.first(), Some(&"RUN_STARTED"), "{types:?}");
    assert!(types.contains(&"RUN_FINISHED"), "{types:?}");
    assert!(
        full.windows(2).all(|w| w[0].0 <= w[1].0),
        "ids never go back"
    );
    let last = full.last().unwrap();
    assert_eq!(last.1["type"], "RUN_FINISHED");
    assert_eq!(last.1["outcome"]["type"], "interrupt", "{}", last.1);

    for after in 0..=core.head_seq() {
        let tail = sse_frames(&agui_events(&mut core, Some(after)));
        let expected: Vec<(u64, Value)> =
            full.iter().filter(|(id, _)| *id > after).cloned().collect();
        assert_eq!(tail, expected, "replay after {after}");
    }

    let mut bad = request(
        "GET",
        "/agui/threads/th_1/events",
        "usr_1",
        None,
        Value::Null,
    );
    bad.query.push(("after".to_owned(), "-1".to_owned()));
    assert_eq!(api::handle(&mut core, &bad, NOW).status, 400);
}

#[test]
fn agui_resume_answers_the_open_interrupt_of_its_task() {
    let mut core = core();
    paused_with_interrupt(&mut core, NOW + 600_000);
    let path = "/agui/threads/th_1/runs";
    let body = json!({
        "threadId": "th_1",
        "runId": "run_client_r",
        "messages": [],
        "resume": [{"interruptId": "int_1", "status": "resolved", "payload": {"optionId": "allow"}}]
    });
    let response = api::handle(&mut core, &request("POST", path, "usr_1", None, body), NOW);
    assert_eq!(response.status, 202, "{:?}", response.body);
    assert_eq!(response.body["task_id"], "tk_1");
    let commands = core.pending_commands(10).unwrap();
    assert!(
        commands.iter().any(|c| c.to_string().contains("allow")),
        "the approval goes to the runner: {commands:?}"
    );
    // The interrupt is answered: a second answer from someone else loses.
    let late = api::handle(
        &mut core,
        &request(
            "POST",
            "/v1/threads/th_1/interrupts/int_1",
            "usr_2",
            Some("idk_late"),
            json!({"outcome": {"type": "selected", "option_id": "allow"}}),
        ),
        NOW,
    );
    assert_eq!(late.status, 409);
}

#[test]
fn agui_resume_maps_payloads_to_outcomes() {
    use crate::agui::{RunCommand, parse_run};
    let run = |item: Value| {
        parse_run(
            "th_1",
            &json!({"threadId": "th_1", "runId": "r1", "messages": [], "resume": [item]}),
        )
        .unwrap()
        .command
    };
    assert_eq!(
        run(json!({"interruptId": "i", "status": "resolved", "payload": {"optionId": "deny"}})),
        RunCommand::Resume(vec![(
            "i".into(),
            ResolvedOutcome::Selected {
                option_id: "deny".into()
            }
        )])
    );
    assert_eq!(
        run(json!({"interruptId": "i", "status": "resolved", "payload": {"name": "x"}})),
        RunCommand::Resume(vec![(
            "i".into(),
            ResolvedOutcome::Submitted {
                data: json!({"name": "x"})
            }
        )])
    );
    assert_eq!(
        run(json!({"interruptId": "i", "status": "cancelled"})),
        RunCommand::Resume(vec![("i".into(), ResolvedOutcome::Cancelled)])
    );
    let parts = parse_run(
        "th_1",
        &json!({"threadId": "th_1", "runId": "r2", "messages": [
            {"role": "user", "id": "m", "content": [
                {"type": "text", "text": "a"}, {"type": "binary", "mimeType": "image/png"}, {"type": "text", "text": "b"}
            ]}
        ]}),
    )
    .unwrap()
    .command;
    let RunCommand::Prompt(prompt) = parts else {
        panic!("a prompt")
    };
    assert_eq!(prompt.message_id.as_deref(), Some("m"));
    assert_eq!(prompt.parts.len(), 2, "only text parts are taken");
    assert!(
        parse_run(
            "th_1",
            &json!({"threadId": "th_1", "runId": "local:x", "messages": []})
        )
        .is_err()
    );
}

// ---- shared context (CTX-001) --------------------------------------------------------------

fn command_parts(core: &ThreadCore<MemoryStore>) -> Vec<Vec<String>> {
    core.store()
        .unacked_commands(10)
        .expect("commands")
        .into_iter()
        .filter_map(|record| match record.command {
            Command::Dispatch { parts, .. } | Command::Prompt { parts, .. } => Some(
                parts
                    .into_iter()
                    .map(|part| match part {
                        ContentPart::Text { text } => text,
                        ContentPart::File { name, .. } => name,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn the_context_note_goes_before_the_first_command_and_never_into_the_transcript() {
    // With a prompt at the create.
    let mut core = core();
    let mut body = create_body(true);
    body["prompt"]["parts"][0]["text"] = json!("Fix it");
    body["context"] = json!("Agreed so far");
    created(&mut core, body);
    assert_eq!(
        command_parts(&core),
        [[
            format!("{}Agreed so far", super::core::CONTEXT_NOTE_HEAD),
            "Fix it".to_owned()
        ]]
    );
    let told: Vec<Envelope> = core.take_appended();
    let said = told.iter().find_map(|e| match &e.event {
        Event::UserMessage(message) => Some(message.parts.clone()),
        _ => None,
    });
    assert_eq!(
        said,
        Some(vec![ContentPart::Text {
            text: "Fix it".to_owned()
        }])
    );

    // Without one, before the first prompt only.
    let mut core = ThreadCore::new_in_memory("th_1");
    let mut body = create_body(false);
    body["context"] = json!("Agreed so far");
    created(&mut core, body);
    core.submit_prompt(&actor("usr_1"), "idk_1", prompt("tk_1", "One"), NOW)
        .expect("first");
    append(&mut core, started("tk_1", "run_1"));
    append(&mut core, success("tk_1", "run_1"));
    core.submit_prompt(&actor("usr_1"), "idk_2", prompt("tk_2", "Two"), NOW)
        .expect("second");
    let parts = command_parts(&core);
    assert_eq!(
        parts[0],
        [
            format!("{}Agreed so far", super::core::CONTEXT_NOTE_HEAD),
            "One".to_owned()
        ]
    );
    assert_eq!(parts[1], ["Two"]);

    // A command of the harness's own goes as it is, and the note with the message after it.
    let mut core = ThreadCore::new_in_memory("th_1");
    let mut body = create_body(true);
    body["prompt"]["parts"][0]["text"] = json!("/review");
    body["context"] = json!("Agreed so far");
    let task = body["prompt"]["task_id"].as_str().unwrap().to_owned();
    created(&mut core, body);
    append(&mut core, started(&task, "run_1"));
    append(&mut core, success(&task, "run_1"));
    core.submit_prompt(&actor("usr_1"), "idk_2", prompt("tk_2", "Two"), NOW)
        .expect("second");
    let parts = command_parts(&core);
    assert_eq!(parts[0], ["/review"]);
    assert_eq!(
        parts[1],
        [
            format!("{}Agreed so far", super::core::CONTEXT_NOTE_HEAD),
            "Two".to_owned()
        ]
    );
}

#[test]
fn the_last_message_is_read_only_after_a_run_ends_well_in_a_thread_with_a_note() {
    let say = |core: &mut ThreadCore<MemoryStore>, id: &str, chunks: usize| {
        let start = TextMessageStart {
            message_id: id.to_owned(),
            role: Default::default(),
        };
        append(core, run_event("tk_1", "run_1", start));
        for n in 0..chunks {
            let chunk = TextMessageContent {
                message_id: id.to_owned(),
                delta: format!("{id}{n} "),
            };
            append(core, run_event("tk_1", "run_1", chunk));
        }
        let end = TextMessageEnd {
            message_id: id.to_owned(),
        };
        append(core, run_event("tk_1", "run_1", end));
    };
    for note in [true, false] {
        let mut core = ThreadCore::new_in_memory("th_1");
        let mut body = create_body(false);
        if note {
            body["context"] = json!("Agreed so far");
        }
        created(&mut core, body);
        core.submit_prompt(&actor("usr_1"), "idk_1", prompt("tk_1", "One"), NOW)
            .expect("prompt");
        append(&mut core, started("tk_1", "run_1"));
        say(&mut core, "a", 2);
        // Longer than one page of the log.
        say(&mut core, "b", 700);
        core.take_appended();
        append(&mut core, success("tk_1", "run_1"));
        let appended = core.take_appended();
        let last = core.last_message(&appended).expect("read");
        assert_eq!(core.last_message(&[]).expect("read"), None);
        if !note {
            assert_eq!(last, None);
            continue;
        }
        let last = last.expect("a last message");
        assert_eq!(
            (last.task_id.as_str(), last.message_id.as_str()),
            ("tk_1", "b")
        );
        assert!(last.text.starts_with("b0 b1 ") && last.text.ends_with("b699 "));
        assert_eq!(last.text.split_whitespace().count(), 700);
    }
}

#[test]
fn a_create_tried_again_is_the_same_request_whatever_its_note() {
    let mut core = ThreadCore::new_in_memory("th_1");
    let path = "/internal/threads/th_1/create";
    let mut create = |note: Option<&str>| {
        let mut body = create_body(true);
        if let Some(note) = note {
            body["context"] = json!(note);
        }
        let request = request("POST", path, "usr_1", Some("idk_1"), body);
        api::handle(&mut core, &request, NOW)
    };
    let first = create(Some("Agreed so far"));
    assert_eq!(first.status, 201);
    assert_eq!(create(Some("Agreed since")), first);
    assert_eq!(create(None), first);
}

// ---- a run its runner lost (Dec 29) -----------------------------------------------------

fn run_lost(task: &str) -> Envelope {
    envelope(
        None,
        None,
        protocol::turn_event::Custom {
            name: protocol::turn_event::Custom::RUN_LOST.to_owned(),
            value: json!({ "task_id": task }).as_object().cloned().unwrap(),
        },
    )
}

#[test]
fn a_run_its_restarted_runner_lost_ends_with_a_plain_error_and_the_next_task_starts() {
    let mut core = core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    append(&mut core, started("tk_1", "run_1"));
    append(&mut core, text_start("tk_1", "run_1"));
    append(
        &mut core,
        run_event(
            "tk_1",
            "run_1",
            protocol::turn_event::ToolCallStart {
                tool_call_id: "tc_1".to_owned(),
                title: Some("Bash".to_owned()),
                kind: None,
                status: None,
                locations: None,
                parent_message_id: None,
            },
        ),
    );
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "second"), NOW)
        .expect("queue");
    core.take_appended();

    // A run_lost for another task changes nothing.
    append(&mut core, run_lost("tk_9"));
    assert_eq!(
        types(&mut core).iter().map(|(_, t)| *t).collect::<Vec<_>>(),
        ["Custom"]
    );

    append(&mut core, run_lost("tk_1"));
    let appended = core.take_appended();
    let names: Vec<&str> = appended.iter().map(|e| e.event.type_name()).collect();
    assert_eq!(
        &names[..4],
        ["Custom", "TextMessageEnd", "ToolCallEnd", "RunError"],
        "{names:?}"
    );
    let Event::RunError(error) = &appended[3].event else {
        panic!("not a RunError");
    };
    assert_eq!(error.code.as_deref(), Some("runner_restarted"));
    assert!(error.message.contains("Send your message again"));
    assert_eq!(appended[3].run_id.as_deref(), Some("run_1"));
    // The queued message starts now.
    assert!(names[4..].contains(&"UserMessage"), "{names:?}");
    assert!(matches!(
        commands(&core).last(),
        Some(Command::Prompt { task_id, .. } | Command::Dispatch { task_id, .. }) if task_id == "tk_2"
    ));

    // Said again (a second restart): nothing more.
    append(&mut core, run_lost("tk_1"));
    assert_eq!(
        types(&mut core).iter().map(|(_, t)| *t).collect::<Vec<_>>(),
        ["Custom"]
    );
}

/// An agent that stopped itself waits for the person's word: its thread is not done until then.
#[test]
fn a_task_whose_agent_needs_the_person_waits_and_is_done_after_the_next() {
    let mut core = core();
    let me = actor("usr_1");
    let status = |core: &ThreadCore<MemoryStore>| {
        let row = core.index_row(NOW).expect("row");
        assert!(row.pending_interrupts.is_empty(), "nothing to approve");
        row.status
    };
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "fix it"), NOW)
        .expect("start");
    append(&mut core, started("tk_1", "run_1"));
    let stopped = RunFinished {
        outcome: RunOutcome::Success {
            stop_reason: Some(StopReason::NeedsPerson),
        },
    };
    append(&mut core, run_event("tk_1", "run_1", stopped));
    assert_eq!(status(&core), "waiting");
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "go on"), NOW)
        .expect("start");
    assert_eq!(status(&core), "running");
    append(&mut core, started("tk_2", "run_2"));
    append(&mut core, success("tk_2", "run_2"));
    assert_eq!(status(&core), "done");
}

// ---- a new runner process (Dec 29) ------------------------------------------------------------

fn runner_restarted(machine: &str) -> Envelope {
    envelope(
        None,
        None,
        protocol::turn_event::Custom {
            name: protocol::turn_event::Custom::RUNNER_RESTARTED.to_owned(),
            value: json!({ "machine_id": machine })
                .as_object()
                .cloned()
                .unwrap(),
        },
    )
}

fn hosted_core() -> ThreadCore<MemoryStore> {
    let mut core = core();
    let reply = api::handle(
        &mut core,
        &request(
            "POST",
            "/internal/threads/th_1/init",
            "usr_1",
            None,
            json!({"machine_id": "mch_1", "agent": "claude", "workspace": {"path": "/w"}, "permission_mode": "bypassPermissions"}),
        ),
        NOW,
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    core
}

#[test]
fn a_session_that_a_new_runner_process_opens_again_has_what_the_person_picked() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    append(&mut core, started("tk_1", "run_1"));
    let snapshot = json!({
        "current_mode_id": "bypassPermissions",
        "modes": [{ "id": "default", "name": "Ask" }, { "id": "plan", "name": "Plan" }],
        "config_options": [{ "id": "effort", "name": "Effort", "type": "select",
            "currentValue": "high", "options": [{ "value": "low", "name": "Low" }] }],
    });
    append(
        &mut core,
        envelope(
            None,
            None,
            StateSnapshot {
                scope: StateScope::Session,
                snapshot: snapshot.as_object().cloned().unwrap(),
            },
        ),
    );
    let pick = |body: Value| serde_json::from_value(body).expect("a session body");
    core.session_config("idk_2", pick(json!({ "mode_id": "plan" })), NOW)
        .expect("a mode");
    core.session_config("idk_3", pick(json!({ "mode_id": "default" })), NOW)
        .expect("another");
    let effort = json!({ "config": { "id": "effort", "value": "low" } });
    core.session_config("idk_4", pick(effort), NOW)
        .expect("an option");
    ack_all(&mut core);
    append(&mut core, runner_restarted("mch_1"));
    core.submit_prompt(&me, "idk_5", prompt("tk_2", "again"), NOW)
        .expect("start");
    let queued = commands(&core);
    let [
        Command::Dispatch {
            permission_mode, ..
        },
        Command::SessionConfig {
            mode_id: None,
            config: Some(config),
            ..
        },
    ] = &queued[queued.len() - 2..]
    else {
        panic!("{queued:#?}");
    };
    assert_eq!(permission_mode, "default", "not what the task began with");
    assert_eq!(
        (config.id.as_str(), &config.value),
        ("effort", &json!("low"))
    );
}

fn ack_all(core: &mut ThreadCore<MemoryStore>) {
    let ids: Vec<u64> = core
        .store()
        .unacked_commands(10)
        .expect("commands")
        .iter()
        .map(|c| c.id)
        .collect();
    core.ack_commands(&ids).expect("ack");
}

#[test]
fn a_new_runner_process_ends_the_open_run_its_machine_lost() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    ack_all(&mut core);
    append(&mut core, started("tk_1", "run_1"));
    append(&mut core, text_start("tk_1", "run_1"));
    core.take_appended();

    // Another machine's restart is not this thread's.
    append(&mut core, runner_restarted("mch_other"));
    assert_eq!(
        types(&mut core).iter().map(|(_, t)| *t).collect::<Vec<_>>(),
        ["Custom"]
    );

    append(&mut core, runner_restarted("mch_1"));
    let names: Vec<&str> = core
        .take_appended()
        .iter()
        .map(|e| e.event.type_name())
        .collect();
    assert_eq!(names, ["Custom", "TextMessageEnd", "RunError"]);
}

#[test]
fn after_a_new_runner_process_the_next_message_is_a_dispatch_once() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    ack_all(&mut core);
    append(&mut core, started("tk_1", "run_1"));
    append(&mut core, runner_restarted("mch_1"));
    core.take_appended();
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "again"), NOW + 1)
        .expect("again");
    let queued = core.store().unacked_commands(10).expect("commands");
    let last = queued.last().expect("a command");
    assert!(
        matches!(&last.command, Command::Dispatch { task_id, agent, .. } if task_id == "tk_2" && !agent.is_empty()),
        "{:?}",
        last.command
    );
    ack_all(&mut core);
    append(&mut core, started("tk_2", "run_2"));
    append(&mut core, success("tk_2", "run_2"));
    core.submit_prompt(&me, "idk_3", prompt("tk_3", "then"), NOW + 2)
        .expect("then");
    let queued = core.store().unacked_commands(10).expect("commands");
    assert!(matches!(
        &queued.last().expect("a command").command,
        Command::Prompt { .. }
    ));
}

#[test]
fn a_child_dispatched_again_after_a_restart_still_knows_its_parent() {
    let mut c = core();
    let create: super::CreateThreadBody = serde_json::from_value(json!({
        "machine_id": "mch_1", "agent": "claude", "workspace": {"path": "/w"},
        "prompt": {"task_id": "tk_1", "parts": [{"type": "text", "text": "review it"}]}
    }))
    .expect("create body");
    let parent = json!({"subagent_run_id": "run_sub", "thread_id": "th_parent", "task_id": "tk_p"});
    c.create_child(
        super::CreateChildBody {
            create,
            parent: parent.as_object().cloned().expect("object"),
            actor: actor("usr_1"),
        },
        NOW,
    )
    .expect("child");
    ack_all(&mut c);
    append(&mut c, started("tk_1", "run_1"));
    append(&mut c, runner_restarted("mch_1"));
    c.take_appended();
    c.submit_prompt(&actor("usr_1"), "idk_2", prompt("tk_2", "again"), NOW + 1)
        .expect("again");
    let queued = c.store().unacked_commands(10).expect("commands");
    assert!(
        matches!(
            &queued.last().expect("a command").command,
            Command::Dispatch { task_id, parent_thread_id: Some(p), .. } if task_id == "tk_2" && p == "th_parent"
        ),
        "{:?}",
        queued.last().map(|q| &q.command)
    );
}

fn session_lost(task: &str) -> Envelope {
    let mut value = serde_json::Map::new();
    value.insert("task_id".to_owned(), json!(task));
    envelope(
        None,
        None,
        protocol::turn_event::Custom {
            name: protocol::turn_event::Custom::SESSION_LOST.to_owned(),
            value,
        },
    )
}

fn said(task: &str, run: &str, words: &str) -> Vec<Envelope> {
    vec![
        started(task, run),
        text_start(task, run),
        run_event(
            task,
            run,
            protocol::turn_event::TextMessageContent {
                message_id: "m".into(),
                delta: words.into(),
            },
        ),
        text_end(task, run),
        success(task, run),
    ]
}

#[test]
fn a_thread_that_names_a_model_starts_with_it_and_keeps_it() {
    let start = |model: Option<&str>| {
        let mut core = core();
        let mut body = json!({
            "machine_id": "mch_1",
            "agent": "teumi",
            "workspace": { "path": "/workspace" },
            "prompt": { "task_id": "tk_1", "parts": [{ "type": "text", "text": "go" }] },
        });
        if let Some(model) = model {
            body["model"] = json!(model);
        }
        let body = serde_json::from_value(body).expect("a body");
        core.create_thread(&actor("usr_1"), "idk_1", body, NOW)
            .expect("created");
        commands(&core)
    };
    let plain = start(None);
    assert!(
        matches!(plain[..], [Command::Dispatch { .. }]),
        "{plain:#?}"
    );
    // Right behind the dispatch: the runner refuses it for an agent that has no such model.
    let picked = start(Some("claude-sonnet-5-6"));
    let [
        Command::Dispatch { .. },
        Command::SessionConfig {
            mode_id: None,
            config: Some(config),
            ..
        },
    ] = &picked[..]
    else {
        panic!("{picked:#?}");
    };
    assert_eq!(config.id, "model");
    assert_eq!(config.value, json!("claude-sonnet-5-6"));
}

#[test]
fn a_message_that_goes_again_opens_the_session_as_the_person_picked() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    append(&mut core, started("tk_1", "run_1"));
    let snapshot = json!({
        "current_mode_id": "bypassPermissions",
        "modes": [{ "id": "default", "name": "Ask" }],
        "config_options": [
            { "id": "model", "name": "Model", "type": "select",
              "currentValue": "big", "options": [{ "value": "small", "name": "Small" }] },
            { "id": "effort", "name": "Effort", "type": "select",
              "currentValue": "high", "options": [{ "value": "low", "name": "Low" }] },
        ],
    });
    append(
        &mut core,
        envelope(
            None,
            None,
            StateSnapshot {
                scope: StateScope::Session,
                snapshot: snapshot.as_object().cloned().unwrap(),
            },
        ),
    );
    let pick = |body: Value| serde_json::from_value(body).expect("a session body");
    core.session_config("idk_2", pick(json!({ "mode_id": "default" })), NOW)
        .expect("a mode");
    let model = json!({ "config": { "id": "model", "value": "small" } });
    core.session_config("idk_m", pick(model), NOW)
        .expect("a model");
    let effort = json!({ "config": { "id": "effort", "value": "low" } });
    core.session_config("idk_3", pick(effort), NOW)
        .expect("an option");
    append(&mut core, success("tk_1", "run_1"));
    core.submit_prompt(&me, "idk_4", prompt("tk_2", "again"), NOW)
        .expect("start");
    ack_all(&mut core);
    append(&mut core, session_lost("tk_2"));
    let queued = commands(&core);
    let modes: Vec<&str> = queued
        .iter()
        .filter_map(|command| match command {
            Command::Dispatch {
                permission_mode, ..
            } => Some(permission_mode.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        modes.last(),
        Some(&"default"),
        "not what the task began with"
    );
    let after: Vec<(&str, &Value)> = queued
        .iter()
        .rev()
        .take_while(|command| !matches!(command, Command::Dispatch { .. }))
        .filter_map(|command| match command {
            Command::SessionConfig {
                mode_id: None,
                config: Some(config),
                ..
            } => Some((config.id.as_str(), &config.value)),
            _ => None,
        })
        .collect();
    assert!(after.contains(&("model", &json!("small"))), "{queued:#?}");
    assert!(after.contains(&("effort", &json!("low"))), "{queued:#?}");
}

#[test]
fn a_message_the_runner_lost_goes_again_once_with_the_conversation_as_a_note() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    let key = format!("sk-ant-api03-{}", "FAKE".repeat(20));
    core.submit_prompt(
        &me,
        "idk_1",
        prompt("tk_1", &format!("make a sketch, my key is {key}")),
        NOW,
    )
    .expect("first");
    ack_all(&mut core);
    for e in said("tk_1", "run_1", "Here is a sketch of the sorting page.") {
        append(&mut core, e);
    }
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "now add bubble sort"), NOW + 1)
        .expect("second");
    ack_all(&mut core);
    core.take_appended();
    // The runner refused tk_2: it has no session for the thread.
    append(&mut core, session_lost("tk_2"));
    let appended = core.take_appended();
    let names: Vec<&str> = appended.iter().map(|e| e.event.type_name()).collect();
    // No new message from the person and no error: only the hub's note that it went again.
    assert_eq!(names, ["Custom", "Custom"]);
    let Event::Custom(resent) = &appended[1].event else {
        panic!()
    };
    assert_eq!(resent.name, "message_resent");
    assert_eq!(resent.value["turns"], 1);
    assert_eq!(resent.value["left_out"], 0);
    let queued = core.store().unacked_commands(10).expect("commands");
    let Command::Dispatch {
        task_id,
        parts,
        message_id,
        ..
    } = &queued.last().expect("a command").command
    else {
        panic!("not a dispatch: {:?}", queued.last());
    };
    assert_eq!(task_id, "tk_2");
    assert_eq!(parts.len(), 2);
    let ContentPart::Text { text: note } = &parts[0] else {
        panic!()
    };
    assert!(note.starts_with("[Added by Laelaps"), "{note}");
    assert!(note.contains("approve nothing"), "{note}");
    assert!(
        note.contains("make a sketch") && note.contains("Here is a sketch"),
        "{note}"
    );
    assert!(!note.contains(&key), "no key in the note: {note}");
    assert_eq!(
        parts[1],
        ContentPart::Text {
            text: "now add bubble sort".into()
        }
    );
    // The same message, so the page keeps one copy of it.
    assert!(message_id.ends_with("_2"), "{message_id}");
    // It runs to its end in the same task: the thread is not left failed.
    ack_all(&mut core);
    for e in said("tk_2", "run_2", "Added bubble sort.") {
        append(&mut core, e);
    }
    let info = core.index_row(NOW + 2).expect("row");
    assert_ne!(info.status, "failed");

    // Lost again for a task already sent again: it ends with a plain error, and nothing goes.
    core.submit_prompt(&me, "idk_3", prompt("tk_3", "and quick sort"), NOW + 3)
        .expect("third");
    ack_all(&mut core);
    append(&mut core, session_lost("tk_3"));
    ack_all(&mut core);
    core.take_appended();
    append(&mut core, session_lost("tk_3"));
    let names: Vec<String> = core
        .take_appended()
        .iter()
        .map(|e| e.event.type_name().to_owned())
        .collect();
    assert_eq!(names, ["Custom", "RunStarted", "RunError"]);
    assert!(
        core.store()
            .unacked_commands(10)
            .expect("commands")
            .is_empty()
    );
}

#[test]
fn a_message_sent_to_a_computer_that_died_runs_after_the_wake() {
    // Dec 29, the Ideas computer: a message sent after the container stopped with no sleep
    // waits; the wake brings a new runner process that no longer knows the thread.
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("first");
    ack_all(&mut core);
    for e in said("tk_1", "run_1", "Done.") {
        append(&mut core, e);
    }
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "are you there"), NOW + 1)
        .expect("while it is gone");
    append(&mut core, runner_restarted("mch_1"));
    ack_all(&mut core);
    core.take_appended();
    append(&mut core, session_lost("tk_2"));
    let queued = core.store().unacked_commands(10).expect("commands");
    assert!(matches!(
        &queued.last().expect("a command").command,
        Command::Dispatch { task_id, .. } if task_id == "tk_2"
    ));
    ack_all(&mut core);
    for e in said("tk_2", "run_2", "I am here.") {
        append(&mut core, e);
    }
    assert_eq!(core.index_row(NOW + 2).expect("row").status, "done");
}

#[test]
fn a_task_that_already_ran_is_never_sent_twice() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("first");
    ack_all(&mut core);
    for e in said("tk_1", "run_1", "Done.") {
        append(&mut core, e);
    }
    core.take_appended();
    append(&mut core, session_lost("tk_1"));
    let names: Vec<&str> = core
        .take_appended()
        .iter()
        .map(|e| e.event.type_name())
        .collect();
    assert_eq!(names, ["Custom"]);
    assert!(
        core.store()
            .unacked_commands(10)
            .expect("commands")
            .is_empty()
    );
}

#[test]
fn the_note_keeps_the_newest_turns_and_says_how_many_it_left_out() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    let long = "word ".repeat(1_000);
    for n in 1..=5 {
        let task = format!("tk_{n}");
        core.submit_prompt(
            &me,
            &format!("idk_{n}"),
            prompt(&task, &format!("question {n}")),
            NOW + n,
        )
        .expect("ask");
        ack_all(&mut core);
        for e in said(&task, &format!("run_{n}"), &format!("answer {n} {long}")) {
            append(&mut core, e);
        }
    }
    core.submit_prompt(&me, "idk_6", prompt("tk_6", "the last"), NOW + 6)
        .expect("last");
    ack_all(&mut core);
    append(&mut core, session_lost("tk_6"));
    let queued = core.store().unacked_commands(10).expect("commands");
    let Command::Dispatch { parts, .. } = &queued.last().expect("a command").command else {
        panic!()
    };
    let ContentPart::Text { text: note } = &parts[0] else {
        panic!()
    };
    assert!(note.len() < 13_500, "{}", note.len());
    assert!(
        note.contains("question 5") && !note.contains("question 1"),
        "{note}"
    );
    assert!(note.contains("older turns are left out"), "{note}");
}

#[test]
fn a_new_runner_process_ends_a_task_it_took_and_never_started() {
    let mut core = hosted_core();
    core.submit_prompt(&actor("usr_1"), "idk_1", prompt("tk_1", "first"), NOW)
        .expect("start");
    ack_all(&mut core);
    core.take_appended();
    append(&mut core, runner_restarted("mch_1"));
    let appended = core.take_appended();
    let names: Vec<&str> = appended.iter().map(|e| e.event.type_name()).collect();
    assert_eq!(names, ["Custom", "RunStarted", "RunError"]);
    let Event::RunError(error) = &appended[2].event else {
        panic!("not a RunError");
    };
    assert_eq!(error.code.as_deref(), Some("runner_restarted"));
}

#[test]
fn a_message_that_wakes_a_sleeping_workspace_is_not_counted_as_lost() {
    // The Dec 27 wake: the message waits for the runner, and the new runner process's hello
    // comes first. The message has not been taken, so it must still run.
    let mut core = hosted_core();
    core.submit_prompt(&actor("usr_1"), "idk_1", prompt("tk_1", "wake up"), NOW)
        .expect("start");
    core.take_appended();
    append(&mut core, runner_restarted("mch_1"));
    assert_eq!(
        types(&mut core).iter().map(|(_, t)| *t).collect::<Vec<_>>(),
        ["Custom"]
    );
    assert_eq!(
        core.store().unacked_commands(10).expect("commands").len(),
        1
    );
    // It runs to its end as usual.
    ack_all(&mut core);
    append(&mut core, started("tk_1", "run_1"));
    append(&mut core, success("tk_1", "run_1"));
}

/// The dispatches queued for `task`, in order: (permission mode, `again`, the first part's text).
fn dispatches_of(core: &ThreadCore<MemoryStore>, task: &str) -> Vec<(String, bool, String)> {
    core.store()
        .unacked_commands(50)
        .expect("commands")
        .into_iter()
        .filter_map(|row| match row.command {
            Command::Dispatch {
                task_id,
                permission_mode,
                again,
                parts,
                ..
            } if task_id == task => {
                let first = match parts.first() {
                    Some(ContentPart::Text { text }) => text.clone(),
                    _ => String::new(),
                };
                Some((permission_mode, again, first))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn after_a_restart_with_no_record_of_the_thread_the_message_runs_once_with_the_note_as_picked() {
    // Dec 29: a lost computer comes back with only its files. The hub's dispatch after the
    // restart says so, the runner refuses it as unknown, and the message goes once more, in the
    // same task, with the earlier turns as a note and the mode the person picked.
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "make a sketch"), NOW)
        .expect("first");
    ack_all(&mut core);
    for e in said("tk_1", "run_1", "Here is a sketch of the sorting page.") {
        append(&mut core, e);
    }
    let snapshot = json!({
        "current_mode_id": "bypassPermissions",
        "modes": [{ "id": "default", "name": "Ask" }],
    });
    append(
        &mut core,
        envelope(
            None,
            None,
            StateSnapshot {
                scope: StateScope::Session,
                snapshot: snapshot.as_object().cloned().unwrap(),
            },
        ),
    );
    let pick = serde_json::from_value(json!({ "mode_id": "default" })).expect("a body");
    core.session_config("idk_m", pick, NOW).expect("a mode");
    ack_all(&mut core);
    append(&mut core, runner_restarted("mch_1"));
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "now add bubble sort"), NOW + 1)
        .expect("second");
    assert_eq!(
        dispatches_of(&core, "tk_2"),
        [("default".to_owned(), true, "now add bubble sort".to_owned())],
        "sent again after the restart, marked, as picked"
    );
    ack_all(&mut core);
    core.take_appended();
    // The runner had no record of the thread and refused the dispatch.
    append(&mut core, session_lost("tk_2"));
    let appended = core.take_appended();
    let names: Vec<&str> = appended
        .iter()
        .filter_map(|e| match &e.event {
            Event::Custom(custom) => Some(custom.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["session_lost", "message_resent"]);
    let sent = dispatches_of(&core, "tk_2");
    let [(mode, again, note)] = &sent[..] else {
        panic!("one resend: {sent:#?}");
    };
    assert_eq!((mode.as_str(), *again), ("default", false));
    assert!(note.starts_with("[Added by Laelaps"), "{note}");
    assert!(note.contains("Here is a sketch"), "{note}");
    assert!(
        matches!(core.store().get_task("tk_2").expect("read"), Some(t) if t.status == super::TaskStatus::Running),
        "the same task runs"
    );
    // A second refusal sends nothing more.
    ack_all(&mut core);
    append(&mut core, session_lost("tk_2"));
    assert!(dispatches_of(&core, "tk_2").is_empty(), "sent once");
}

#[test]
fn after_a_restart_a_runner_that_kept_the_thread_gets_the_message_once_with_no_note() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("first");
    ack_all(&mut core);
    for e in said("tk_1", "run_1", "done") {
        append(&mut core, e);
    }
    append(&mut core, runner_restarted("mch_1"));
    core.submit_prompt(&me, "idk_2", prompt("tk_2", "go on"), NOW + 1)
        .expect("second");
    ack_all(&mut core);
    core.take_appended();
    // The runner carried on: the run starts and ends as any other.
    for e in said("tk_2", "run_2", "carried on") {
        append(&mut core, e);
    }
    let names: Vec<String> = core
        .take_appended()
        .iter()
        .filter_map(|e| match &e.event {
            Event::Custom(custom) => Some(custom.name.clone()),
            _ => None,
        })
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n == "message_resent" || n == "session_lost"),
        "{names:?}"
    );
    assert!(
        dispatches_of(&core, "tk_2").is_empty(),
        "nothing sent again"
    );
}

#[test]
fn a_new_threads_first_message_is_never_marked_as_sent_again() {
    let mut core = hosted_core();
    let me = actor("usr_1");
    core.submit_prompt(&me, "idk_1", prompt("tk_1", "first"), NOW)
        .expect("first");
    assert!(
        dispatches_of(&core, "tk_1")
            .iter()
            .all(|(_, again, _)| !again),
        "{:#?}",
        dispatches_of(&core, "tk_1")
    );
    let mut c = self::core();
    let body: super::CreateThreadBody = serde_json::from_value(json!({
        "machine_id": "mch_1", "agent": "claude", "workspace": {"path": "/w"},
        "prompt": {"task_id": "tk_1", "parts": [{"type": "text", "text": "start"}]}
    }))
    .expect("create body");
    c.create_thread(&actor("usr_1"), "idk_create", body, NOW)
        .expect("create");
    assert_eq!(
        dispatches_of(&c, "tk_1")
            .iter()
            .map(|(_, again, _)| *again)
            .collect::<Vec<_>>(),
        [false]
    );
}
