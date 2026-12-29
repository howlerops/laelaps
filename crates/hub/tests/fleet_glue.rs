//! Native tests for the delegation glue (M5-014b): the Thread DO routes of
//! `threads::subagents`, driven through `threads::api::handle` the way the Durable Objects
//! call each other: after every request a child's envelopes go to its parent's
//! `child-events`, and a parent's ended task cancels its children.

use std::collections::HashMap;

use hub::threads::api::{ApiRequest, ApiResponse, handle};
use hub::threads::{MemoryStore, ThreadCore, ThreadStore};
use protocol::tunnel::{Actor, ActorKind, Command};
use protocol::turn_event::{
    Envelope, Event, RunError, RunErrorReason, RunFinished, RunOutcome, RunReason, RunStarted,
    StateScope, StateSnapshot, StopReason, TextMessageContent, TextMessageEnd, TextMessageStart,
    format_timestamp,
};
use serde_json::{Value, json};

/// 2026-10-27T22:00:03Z.
const NOW: u64 = 1_793_138_403_000;

fn actor() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_1".into(),
        name: None,
        device_id: None,
    }
}

#[derive(Default)]
struct Hub {
    cores: HashMap<String, ThreadCore<MemoryStore>>,
    keys: u64,
}

impl Hub {
    fn core(&mut self, thread: &str) -> &mut ThreadCore<MemoryStore> {
        self.cores
            .entry(thread.to_owned())
            .or_insert_with(|| ThreadCore::open(thread, MemoryStore::new()).expect("open"))
    }

    /// One request to the thread's DO, then the cross-thread glue of `do/thread.rs`.
    fn call(&mut self, method: &str, path: &str, body: Value) -> ApiResponse {
        let thread = hub::threads::api::thread_id_of(path).expect("thread path");
        self.keys += 1;
        let request = ApiRequest {
            method: method.into(),
            path: path.into(),
            query: path
                .split_once('?')
                .map(|(_, q)| {
                    q.split('&')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(k, v)| (k.to_owned(), v.to_owned()))
                        .collect()
                })
                .unwrap_or_default(),
            actor: Some(actor()),
            idempotency_key: Some(format!("key_{}", self.keys)),
            body,
            dev_fixtures: true,
        };
        let request = ApiRequest {
            path: request
                .path
                .split('?')
                .next()
                .unwrap_or_default()
                .to_owned(),
            ..request
        };
        let core = self.core(&thread);
        let response = handle(core, &request, NOW);
        let appended = core.take_appended();
        let cancels = core.take_child_cancels();
        let forward = core.for_parent(&appended).expect("for_parent");
        let spent = core.spend_for_parent().expect("spend_for_parent");
        if let Some((parent, envelopes)) = forward {
            let reply = self.call(
                "POST",
                &format!("/internal/threads/{parent}/child-events"),
                json!({ "envelopes": envelopes, "spent_usd": spent, "child_thread_id": thread }),
            );
            assert_eq!(reply.status, 200, "child-events: {}", reply.body);
        }
        for cancel in cancels {
            let reply = self.call(
                "POST",
                &format!(
                    "/internal/threads/{}/tasks/{}/cancel",
                    cancel.child_thread_id, cancel.child_task_id
                ),
                Value::Null,
            );
            assert!(reply.status < 300, "cancel: {}", reply.body);
        }
        response
    }

    fn events(&mut self, thread: &str, task: &str, run: &str, events: Vec<Event>) {
        let envelopes: Vec<Value> = events
            .into_iter()
            .map(|event| {
                // State events are thread-scoped: no task or run (turn-event rule 3).
                let scoped = !matches!(event, Event::StateSnapshot(_) | Event::StateDelta(_));
                serde_json::to_value(Envelope::new(
                    thread,
                    scoped.then(|| task.into()),
                    scoped.then(|| run.into()),
                    format_timestamp(NOW),
                    event,
                ))
                .expect("envelope")
            })
            .collect();
        let reply = self.call(
            "POST",
            &format!("/internal/threads/{thread}/events"),
            json!({ "envelopes": envelopes }),
        );
        assert_eq!(reply.status, 200, "events: {}", reply.body);
    }

    fn log(&mut self, thread: &str) -> Vec<Envelope> {
        let core = self.core(thread);
        core.store().read_range(1, core.head_seq()).expect("log")
    }

    /// A parent thread with a running task `tk_p` in run `run_p`.
    fn parent(&mut self, thread: &str) {
        let reply = self.call(
            "POST",
            &format!("/internal/threads/{thread}/init"),
            json!({
                "machine_id": "mch_1",
                "agent": "claude",
                "workspace": {"path": "/w"},
                "permission_mode": "default",
            }),
        );
        assert_eq!(reply.status, 200, "init: {}", reply.body);
        let reply = self.call(
            "POST",
            &format!("/v1/threads/{thread}/prompts"),
            json!({"task_id": "tk_p", "parts": [{"type": "text", "text": "plan"}]}),
        );
        assert!(reply.status < 300, "prompt: {}", reply.body);
        self.events(thread, "tk_p", "run_p", vec![started(RunReason::Prompt)]);
    }

    /// Delegates through the parent DO and creates the child like the Worker does.
    fn delegate(&mut self, thread: &str, wait: bool) -> Value {
        let reply = self.call(
            "POST",
            &format!("/internal/threads/{thread}/delegate"),
            json!({
                "task_id": "tk_p",
                "agent_id": "codex",
                "name": "reviewer",
                "prompt": [{"type": "text", "text": "review it"}],
                "wait": wait,
            }),
        );
        assert_eq!(reply.status, 201, "delegate: {}", reply.body);
        let answer = reply.body;
        let child = answer["child_thread_id"]
            .as_str()
            .expect("child")
            .to_owned();
        let reply = self.call(
            "POST",
            &format!("/internal/threads/{child}/create-child"),
            json!({
                "create": answer["create"],
                "parent": answer["parent"],
                "actor": {"kind": "agent", "id": "claude"},
            }),
        );
        assert_eq!(reply.status, 201, "create-child: {}", reply.body);
        answer
    }

    fn state(&mut self, thread: &str, task: &str) -> Value {
        let reply = self.call(
            "GET",
            &format!("/internal/threads/{thread}/tasks/{task}/state"),
            Value::Null,
        );
        assert_eq!(reply.status, 200, "state: {}", reply.body);
        reply.body
    }
}

fn started(reason: RunReason) -> Event {
    RunStarted {
        reason,
        parent_run_id: None,
        agent_id: None,
        machine_id: None,
    }
    .into()
}

fn success() -> Event {
    RunFinished {
        outcome: RunOutcome::Success {
            stop_reason: Some(StopReason::EndTurn),
        },
    }
    .into()
}

fn types(log: &[Envelope]) -> Vec<String> {
    log.iter()
        .map(|e| {
            serde_json::to_value(&e.event).expect("event")["type"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

#[test]
fn a_child_runs_nested_in_its_parent_and_closes_with_its_answer() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let d = hub.delegate("th_p", true);
    let child = d["child_thread_id"].as_str().unwrap().to_owned();
    let task = d["child_task_id"].as_str().unwrap().to_owned();
    assert_eq!(d["depth"], 1);
    assert_eq!(d["create"]["agent"], "codex");
    assert_eq!(d["create"]["machine_id"], "mch_1");
    assert_eq!(d["parent"]["child_task_id"], task);

    // Dec 29: the child's dispatch names its parent, so its runner leaves the pull request to
    // the parent's task (the parent's own command names none).
    let parent_of = |hub: &mut Hub, thread: &str| -> Vec<Option<String>> {
        hub.core(thread)
            .store()
            .unacked_commands(10)
            .expect("commands")
            .into_iter()
            .filter_map(|row| match row.command {
                Command::Dispatch {
                    parent_thread_id, ..
                } => Some(parent_thread_id),
                _ => None,
            })
            .collect()
    };
    assert_eq!(parent_of(&mut hub, &child), [Some("th_p".to_owned())]);

    // The child thread has its prompt and knows its parent.
    let child_log = hub.log(&child);
    assert!(types(&child_log).contains(&"UserMessage".to_owned()));
    assert_eq!(hub.state(&child, &task)["status"], "running");

    // The child's runner works and finishes.
    hub.events(
        &child,
        &task,
        "run_c",
        vec![
            started(RunReason::Prompt),
            TextMessageStart {
                message_id: "m1".into(),
                role: Default::default(),
            }
            .into(),
            TextMessageContent {
                message_id: "m1".into(),
                delta: "looks good".into(),
            }
            .into(),
            TextMessageEnd {
                message_id: "m1".into(),
            }
            .into(),
            success(),
        ],
    );
    assert_eq!(hub.state(&child, &task)["status"], "succeeded");

    let parent = hub.log("th_p");
    let kinds = types(&parent);
    assert!(kinds.contains(&"SubagentStarted".to_owned()), "{kinds:?}");
    assert!(
        kinds.iter().filter(|k| *k == "Raw").count() >= 5,
        "{kinds:?}"
    );
    let finished = parent
        .iter()
        .find(|e| matches!(e.event, Event::SubagentFinished(_)))
        .expect("SubagentFinished");
    let Event::SubagentFinished(finished) = &finished.event else {
        unreachable!()
    };
    assert_eq!(finished.result.as_ref().unwrap()["text"], "looks good");
    assert_eq!(finished.result.as_ref().unwrap()["child_task_id"], task);

    let reply = hub.call(
        "GET",
        "/internal/threads/th_p/subagents?task_id=tk_p",
        Value::Null,
    );
    assert_eq!(reply.body["subagents"][0]["status"], "closed");
    assert_eq!(reply.body["subagents"][0]["text"], "looks good");

    // The parent can end now: its subagent is closed.
    hub.events("th_p", "tk_p", "run_p", vec![success()]);
    assert!(matches!(
        hub.log("th_p").last().unwrap().event,
        Event::RunFinished(_)
    ));
}

#[test]
fn a_parent_that_ends_cancels_its_waiting_children_first() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let d = hub.delegate("th_p", true);
    let child = d["child_thread_id"].as_str().unwrap().to_owned();
    let task = d["child_task_id"].as_str().unwrap().to_owned();
    hub.events(&child, &task, "run_c", vec![started(RunReason::Prompt)]);

    hub.events(
        "th_p",
        "tk_p",
        "run_p",
        vec![
            RunError {
                reason: RunErrorReason::Cancelled,
                code: None,
                message: "stopped".into(),
            }
            .into(),
        ],
    );
    let parent = types(&hub.log("th_p"));
    let error_at = parent
        .iter()
        .position(|k| k == "SubagentError")
        .expect("closed");
    let end_at = parent.iter().rposition(|k| k == "RunError").expect("ended");
    assert!(error_at < end_at, "{parent:?}");
    // The child's runner got a cancel command; its answer ends the child.
    hub.events(
        &child,
        &task,
        "run_c",
        vec![
            RunError {
                reason: RunErrorReason::Cancelled,
                code: None,
                message: "cancelled".into(),
            }
            .into(),
        ],
    );
    assert_eq!(hub.state(&child, &task)["status"], "cancelled");
    // The parent already closed it: nothing more is nested after the parent's end.
    assert_eq!(
        types(&hub.log("th_p")).last().map(String::as_str),
        Some("RunError")
    );
}

#[test]
fn a_child_not_yet_picked_up_is_cancelled_by_the_hub_itself() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let d = hub.delegate("th_p", false);
    let child = d["child_thread_id"].as_str().unwrap().to_owned();
    let task = d["child_task_id"].as_str().unwrap().to_owned();
    let reply = hub.call(
        "POST",
        &format!("/internal/threads/{child}/tasks/{task}/cancel"),
        Value::Null,
    );
    assert_eq!(reply.status, 202, "{}", reply.body);
    assert_eq!(hub.state(&child, &task)["status"], "cancelled");
    let parent = types(&hub.log("th_p"));
    assert!(parent.contains(&"SubagentError".to_owned()), "{parent:?}");
}

#[test]
fn a_child_delegates_one_level_deeper() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let d = hub.delegate("th_p", true);
    let child = d["child_thread_id"].as_str().unwrap().to_owned();
    let task = d["child_task_id"].as_str().unwrap().to_owned();
    hub.events(&child, &task, "run_c", vec![started(RunReason::Prompt)]);
    let reply = hub.call(
        "POST",
        &format!("/internal/threads/{child}/delegate"),
        json!({
            "task_id": task,
            "agent_id": "omp",
            "prompt": [{"type": "text", "text": "dig"}],
        }),
    );
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert_eq!(reply.body["depth"], 2);
    let started = hub
        .log(&child)
        .into_iter()
        .find_map(|e| match e.event {
            Event::SubagentStarted(s) => Some(s),
            _ => None,
        })
        .expect("SubagentStarted");
    assert_eq!(
        started.parent_subagent_run_id.as_deref(),
        d["subagent_run_id"].as_str()
    );
}

#[test]
fn delegation_needs_an_open_run_and_a_valid_child() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let reply = hub.call(
        "POST",
        "/internal/threads/th_p/delegate",
        json!({"task_id": "tk_nope", "agent_id": "codex", "prompt": [{"type": "text", "text": "x"}]}),
    );
    assert_eq!(reply.status, 404);
    let reply = hub.call(
        "POST",
        "/internal/threads/th_p/delegate",
        json!({"task_id": "tk_p", "agent_id": "codex", "prompt": []}),
    );
    assert_eq!(reply.status, 400);
    hub.events("th_p", "tk_p", "run_p", vec![success()]);
    let reply = hub.call(
        "POST",
        "/internal/threads/th_p/delegate",
        json!({"task_id": "tk_p", "agent_id": "codex", "prompt": [{"type": "text", "text": "x"}]}),
    );
    assert_eq!(reply.status, 409, "{}", reply.body);
}

#[test]
fn a_child_that_could_not_be_created_fails_its_subagent() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let reply = hub.call(
        "POST",
        "/internal/threads/th_p/delegate",
        json!({"task_id": "tk_p", "agent_id": "codex", "prompt": [{"type": "text", "text": "x"}]}),
    );
    let run = reply.body["subagent_run_id"].as_str().unwrap().to_owned();
    let reply = hub.call(
        "POST",
        &format!("/internal/threads/th_p/subagents/{run}/fail"),
        json!({"message": "no such machine"}),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    // The nested failure and the close.
    assert_eq!(reply.body["appended"], 2);
    let error = hub
        .log("th_p")
        .into_iter()
        .find_map(|e| match e.event {
            Event::SubagentError(s) => Some(s),
            _ => None,
        })
        .expect("SubagentError");
    assert_eq!(error.code.as_deref(), Some("child_not_started"));
    hub.events("th_p", "tk_p", "run_p", vec![success()]);
}

#[test]
fn the_fleet_context_names_the_machine_and_agent() {
    let mut hub = Hub::default();
    hub.parent("th_p");
    let reply = hub.call("GET", "/internal/threads/th_p/fleet-context", Value::Null);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["machine_id"], "mch_1");
    assert_eq!(reply.body["agent"], "claude");
}

/// What the harness reports the task has cost so far, in USD.
fn cost(amount: f64) -> Event {
    StateSnapshot {
        scope: StateScope::Usage,
        snapshot: json!({"turn_cost": {"amount": amount, "currency": "USD"}})
            .as_object()
            .cloned()
            .unwrap(),
    }
    .into()
}

fn context(hub: &mut Hub, thread: &str) -> Value {
    let reply = hub.call(
        "GET",
        &format!("/internal/threads/{thread}/fleet-context"),
        Value::Null,
    );
    assert_eq!(reply.status, 200, "fleet-context: {}", reply.body);
    reply.body
}

#[test]
fn a_childs_spend_counts_against_its_parents_budget() {
    let mut hub = Hub::default();
    let reply = hub.call(
        "POST",
        "/internal/threads/th_b/init",
        json!({
            "machine_id": "mch_1",
            "agent": "omp",
            "workspace": {"path": "/w"},
            "permission_mode": "default",
            "budget_usd": 2.0,
        }),
    );
    assert_eq!(reply.status, 200, "init: {}", reply.body);
    assert_eq!(context(&mut hub, "th_b")["running_task_id"], Value::Null);
    let reply = hub.call(
        "POST",
        "/v1/threads/th_b/prompts",
        json!({"task_id": "tk_p", "parts": [{"type": "text", "text": "plan"}]}),
    );
    assert!(reply.status < 300, "prompt: {}", reply.body);
    hub.events(
        "th_b",
        "tk_p",
        "run_p",
        vec![started(RunReason::Prompt), cost(0.5)],
    );

    let parent = context(&mut hub, "th_b");
    assert_eq!(parent["running_task_id"], "tk_p");
    assert_eq!(parent["depth"], 0);
    assert_eq!(parent["budget_usd"], 2.0);
    assert_eq!(parent["spent_usd"], 0.5);
    assert_eq!(parent["remaining_usd"], 1.5);

    let reply = hub.call(
        "POST",
        "/internal/threads/th_b/delegate",
        json!({
            "task_id": "tk_p",
            "agent_id": "codex",
            "prompt": [{"type": "text", "text": "review it"}],
            "wait": false,
            "budget_usd": 1.0,
        }),
    );
    assert_eq!(reply.status, 201, "delegate: {}", reply.body);
    let d = reply.body;
    let child = d["child_thread_id"].as_str().unwrap().to_owned();
    let task = d["child_task_id"].as_str().unwrap().to_owned();
    let reply = hub.call(
        "POST",
        &format!("/internal/threads/{child}/create-child"),
        json!({"create": d["create"], "parent": d["parent"], "actor": {"kind": "agent", "id": "omp"}}),
    );
    assert_eq!(reply.status, 201, "create-child: {}", reply.body);

    // The child runs and spends; the parent sees it.
    hub.events(
        &child,
        &task,
        "run_c",
        vec![started(RunReason::Prompt), cost(0.4)],
    );
    let mine = context(&mut hub, &child);
    assert_eq!(mine["running_task_id"], task.as_str());
    assert_eq!(mine["depth"], 1);
    assert_eq!(mine["budget_usd"], 1.0);
    assert_eq!(mine["remaining_usd"], 0.6);
    let parent = context(&mut hub, "th_b");
    assert_eq!(parent["spent_usd"], 0.9);
    assert_eq!(parent["remaining_usd"], 1.1);

    // A lower report never takes spend back; a bad one is refused.
    let reply = hub.call(
        "POST",
        "/internal/threads/th_b/child-events",
        json!({"envelopes": [], "spent_usd": 0.1, "child_thread_id": child}),
    );
    assert_eq!(reply.status, 200, "child-events: {}", reply.body);
    assert_eq!(context(&mut hub, "th_b")["spent_usd"], 0.9);
    let reply = hub.call(
        "POST",
        "/internal/threads/th_b/child-events",
        json!({"envelopes": [], "spent_usd": -1.0, "child_thread_id": child}),
    );
    assert_eq!(reply.status, 400, "negative spend: {}", reply.body);
}
