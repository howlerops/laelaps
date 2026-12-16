//! Live suite for `POST /mcp/fleet` (M5-014b): a task with a fleet token lists the agents,
//! delegates to one, waits for the child's answer, and cancels another child, end to end
//! through the Worker, D1 and the Thread Durable Objects. And (M5-014c) a prompt reaches the
//! runner with a thread token that speaks for the running task and its budget. Run with
//! `bash scripts/hub-test.sh fleet_route`.

mod common;

use std::time::{Duration, Instant};

use common::tunnel::Runner;
use common::{dev_credential, http, http_as, init_thread, prompt, serial, unique};
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

fn token(thread: &str, task: &str, run: &str) -> String {
    let reply = http(
        "POST",
        "/v1/dev/fleet/tokens",
        true,
        None,
        Some(&json!({ "thread_id": thread, "task_id": task, "run_id": run })),
    );
    assert_eq!(reply.status, 201, "dev fleet token: {}", reply.body);
    reply.json()["token"].as_str().expect("token").to_owned()
}

/// One `tools/call`; the tool's `structuredContent` and whether it is an error.
fn call(token: &str, tool: &str, arguments: Value) -> (Value, bool) {
    let reply = http_as(
        "POST",
        "/mcp/fleet",
        Some(token),
        None,
        Some(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        })),
    );
    assert_eq!(reply.status, 200, "{tool}: {}", reply.body);
    let result = reply.json()["result"].clone();
    (
        result["structuredContent"].clone(),
        result["isError"].as_bool().unwrap_or(false),
    )
}

fn runner_event(thread: &str, task: &str, run: &str, event: Value) {
    let envelope = json!({
        "v": 1,
        "seq": 0,
        "thread_id": thread,
        "task_id": task,
        "run_id": run,
        "ts": format_timestamp(common::now_ms()),
        "event": event,
    });
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/events"),
        true,
        None,
        Some(&envelope),
    );
    assert_eq!(reply.status, 200, "dev append on {thread}: {}", reply.body);
}

fn export_types(thread: &str) -> Vec<String> {
    let reply = http(
        "GET",
        &format!("/v1/threads/{thread}/export"),
        true,
        None,
        None,
    );
    assert_eq!(reply.status, 200, "export {thread}: {}", reply.body);
    reply
        .body
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|e| e["event"]["type"].as_str().map(str::to_owned))
        .collect()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A parent thread with task `tk_p` running as `run_p`, and a token for it.
fn running_parent(name: &str) -> (String, String) {
    let thread = unique("th", name);
    init_thread(&thread, &unique("mch", name));
    let started = prompt(&thread, "tk_p", &unique("idk", name));
    assert_eq!(started.status, 202, "prompt: {}", started.body);
    runner_event(
        &thread,
        "tk_p",
        "run_p",
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    let token = token(&thread, "tk_p", "run_p");
    (thread, token)
}

#[test]
fn requests_without_a_valid_token_are_refused() {
    let _guard = serial();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let missing = http_as("POST", "/mcp/fleet", None, None, Some(&body));
    assert_eq!(missing.status, 401, "{}", missing.body);
    let forged = http_as(
        "POST",
        "/mcp/fleet",
        Some("smt1.bad.token"),
        None,
        Some(&body),
    );
    assert_eq!(forged.status, 401, "{}", forged.body);
    let get = http_as("GET", "/mcp/fleet", Some("x"), None, None);
    assert_eq!(get.status, 405, "{}", get.body);
}

#[test]
fn a_task_delegates_waits_for_the_answer_and_cancels() {
    let _guard = serial();
    let (parent, token) = running_parent("fleet");

    // The machine advertises nothing, so the caller's own agent is the fleet.
    let (listed, error) = call(&token, "list_agents", json!({}));
    assert!(!error, "list_agents: {listed}");
    let ids: Vec<&str> = listed["agents"]
        .as_array()
        .expect("agents")
        .iter()
        .filter_map(|a| a["id"].as_str())
        .collect();
    assert_eq!(ids, ["claude"]);

    let (unknown, error) = call(
        &token,
        "delegate",
        json!({ "agent": "nobody", "prompt": "x", "wait": false }),
    );
    assert!(error, "an unknown agent is a tool error: {unknown}");
    assert_eq!(unknown["error"]["code"], "unknown_agent");

    // A child that answers.
    let (child, error) = call(
        &token,
        "delegate",
        json!({ "agent": "claude", "prompt": "Write the release note.", "wait": false, "name": "notes" }),
    );
    assert!(!error, "delegate: {child}");
    let child_thread = child["thread_id"].as_str().expect("thread_id").to_owned();
    let child_task = child["task_id"].as_str().expect("task_id").to_owned();
    assert!(
        matches!(child["status"].as_str(), Some("pending" | "running")),
        "{child}"
    );
    assert!(
        export_types(&parent).contains(&"SubagentStarted".to_owned()),
        "the parent shows the child"
    );
    assert!(
        export_types(&child_thread).contains(&"UserMessage".to_owned()),
        "the child thread holds the prompt"
    );

    runner_event(
        &child_thread,
        &child_task,
        "run_c",
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    for event in [
        json!({ "type": "TextMessageStart", "message_id": "m1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "m1", "delta": "Shipped." }),
        json!({ "type": "TextMessageEnd", "message_id": "m1" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    ] {
        runner_event(&child_thread, &child_task, "run_c", event);
    }
    let (answer, error) = call(
        &token,
        "await_task",
        json!({ "task_id": child_task, "timeout_seconds": 10 }),
    );
    assert!(!error, "await_task: {answer}");
    assert_eq!(answer["status"], "succeeded", "{answer}");
    assert_eq!(answer["text"], "Shipped.", "{answer}");
    wait_for("the parent's SubagentFinished", || {
        export_types(&parent).contains(&"SubagentFinished".to_owned())
    });

    // A child that is cancelled before any runner picks it up.
    let (second, error) = call(
        &token,
        "delegate",
        json!({ "agent": "claude", "prompt": "Never mind.", "wait": false }),
    );
    assert!(!error, "delegate: {second}");
    let second_task = second["task_id"].as_str().expect("task_id").to_owned();
    let (cancelled, error) = call(&token, "cancel_task", json!({ "task_id": second_task }));
    assert!(!error, "cancel_task: {cancelled}");
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");

    // Another task's child is not this task's to see.
    let (_, other_token) = running_parent("other");
    let (foreign, error) = call(&other_token, "await_task", json!({ "task_id": child_task }));
    assert!(error, "a foreign task is a tool error: {foreign}");
}

/// What the harness reports the thread's open task has cost so far (thread-scoped state).
fn cost(thread: &str, amount: f64) {
    let envelope = json!({
        "v": 1,
        "seq": 0,
        "thread_id": thread,
        "task_id": null,
        "run_id": null,
        "ts": format_timestamp(common::now_ms()),
        "event": {
            "type": "StateSnapshot",
            "scope": "usage",
            "snapshot": { "turn_cost": { "amount": amount, "currency": "USD" } },
        },
    });
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/events"),
        true,
        None,
        Some(&envelope),
    );
    assert_eq!(reply.status, 200, "dev cost on {thread}: {}", reply.body);
}

#[test]
fn a_prompt_brings_the_runner_a_token_for_the_running_task_and_its_budget() {
    let _guard = serial();
    let machine = unique("mch", "tok");
    let credential = dev_credential(&machine);
    let mut runner = Runner::first(&machine, &credential);
    let thread = unique("th", "tok");
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/init"),
        true,
        None,
        Some(&json!({
            "machine_id": machine,
            "agent": "claude",
            "title": "fleet token",
            "workspace": {"path": "/tmp/work"},
            "permission_mode": "default",
            "budget_usd": 1.0,
        })),
    );
    assert_eq!(reply.status, 200, "thread init: {}", reply.body);
    let started = prompt(&thread, "tk_p", &unique("idk", "tok"));
    assert_eq!(started.status, 202, "prompt: {}", started.body);

    runner.read_commands(1);
    let command = &runner.commands[0]["command"];
    assert_eq!(command["kind"], "prompt", "{command}");
    let token = command["fleet_token"]
        .as_str()
        .unwrap_or_else(|| panic!("no fleet token on the prompt: {command}"))
        .to_owned();
    assert!(token.starts_with("smt1."), "{token}");

    runner_event(
        &thread,
        "tk_p",
        "run_p",
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    cost(&thread, 0.75);

    // The thread token speaks for tk_p: its child shows up under it.
    let (child, error) = call(
        &token,
        "delegate",
        json!({ "agent": "claude", "prompt": "Check the tests.", "wait": false }),
    );
    assert!(!error, "delegate with the thread token: {child}");
    assert!(
        export_types(&thread).contains(&"SubagentStarted".to_owned()),
        "the running task shows the child"
    );
    let (seen, error) = call(&token, "get_task", json!({ "task_id": child["task_id"] }));
    assert!(!error, "get_task: {seen}");

    // Once the task has spent its budget, it cannot start another child.
    cost(&thread, 1.0);
    let (refused, error) = call(
        &token,
        "delegate",
        json!({ "agent": "claude", "prompt": "One more.", "wait": false }),
    );
    assert!(error, "a spent budget is a tool error: {refused}");
    assert_eq!(refused["error"]["code"], "budget_exhausted", "{refused}");
}
