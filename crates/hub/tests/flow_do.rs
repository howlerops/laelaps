//! M5C-002 live: the Flow Durable Object under `wrangler dev`. Sequence, `when` and branch
//! steps; a timeout with a retry on real DO alarms; cancel; pause and resume; and a restart of
//! `wrangler dev` in the middle of a step that does not run the finished steps again.
//! M5C-007: a human gate's `Interrupt` in the run's state, answered or timed out on an alarm,
//! and a built-in `notify` action that finishes inside the DO.
//!
//! Run with `bash scripts/hub-test.sh flow_do`.

mod common;

use std::time::{Duration, Instant};

use common::{http, serial, unique};
use serde_json::{Value, json};

fn path(run: &str, rest: &str) -> String {
    if rest.is_empty() {
        format!("/v1/dev/flows/{run}")
    } else {
        format!("/v1/dev/flows/{run}/{rest}")
    }
}

fn start(run: &str, flow: &str, inputs: Value) -> Value {
    let reply = http(
        "POST",
        &path(run, "start"),
        true,
        None,
        Some(&json!({"flow": flow, "inputs": inputs})),
    );
    assert_eq!(reply.status, 201, "start {run}: {}", reply.body);
    reply.json()
}

fn state(run: &str) -> Value {
    let reply = http("GET", &path(run, ""), true, None, None);
    assert_eq!(reply.status, 200, "state {run}: {}", reply.body);
    reply.json()
}

fn post(run: &str, rest: &str, body: Value) -> common::Reply {
    http("POST", &path(run, rest), true, None, Some(&body))
}

fn complete(run: &str, step: &str, attempt: u64, output: Value) -> Value {
    let reply = post(
        run,
        &format!("steps/{step}/complete"),
        json!({"attempt": attempt, "output": output}),
    );
    assert_eq!(reply.status, 200, "complete {run}/{step}: {}", reply.body);
    reply.json()
}

fn row<'a>(state: &'a Value, step: &str) -> &'a Value {
    state["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|row| row["step_id"] == step)
        .unwrap_or_else(|| panic!("no row for {step}: {state}"))
}

fn has_row(state: &Value, step: &str) -> bool {
    state["steps"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["step_id"] == step))
}

fn wait_for(run: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let current = state(run);
        if done(&current) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "{run}: timed out waiting for {what}: {current}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

const SEQUENCE: &str = r#"
flow: live-seq
inputs:
  goal: string
steps:
  - id: prep
    action: flow.noop
  - id: build
    run: 'make {{inputs.goal}}'
  - id: extra
    when: "steps.build.exit_code != 0"
    run: make again
  - id: pick
    branch:
      if: "steps.build.exit_code == 0"
      then:
        - id: ok
          action: flow.noop
      else:
        - id: broken
          action: flow.noop
  - id: ship
    run: ship it
"#;

#[test]
fn a_sequence_with_when_and_a_branch_runs_to_the_end() {
    let _guard = serial();
    let run = unique("flow", "seq");
    let first = start(&run, SEQUENCE, json!({"goal": "release"}));
    // `prep` finishes inside the hub; `build` waits for its result.
    assert_eq!(row(&first, "prep")["status"], "succeeded");
    let build = row(&first, "build");
    assert_eq!(build["status"], "running");
    assert_eq!(build["idempotency_key"], format!("{run}:build:0:1"));

    let after = complete(&run, "build", 1, json!({"exit_code": 0, "stdout": "built"}));
    assert_eq!(row(&after, "extra")["status"], "skipped");
    assert_eq!(row(&after, "pick")["output"]["taken"], "then");
    assert_eq!(row(&after, "ok")["status"], "succeeded");
    assert!(
        !has_row(&after, "broken"),
        "the else side never ran: {after}"
    );
    assert_eq!(row(&after, "ship")["status"], "running");

    // A result for an attempt that is not running changes nothing.
    let stale = complete(&run, "build", 1, json!({"exit_code": 1}));
    assert_eq!(row(&stale, "ship")["status"], "running");

    let done = complete(&run, "ship", 1, json!({"exit_code": 0}));
    assert_eq!(done["status"], "succeeded", "{done}");
    // A finished run takes no more results.
    let reply = post(&run, "cancel", json!({}));
    assert_eq!(reply.status, 409, "{}", reply.body);

    // A second start of the same run is refused; an unknown run is a 404.
    let again = http(
        "POST",
        &path(&run, "start"),
        true,
        None,
        Some(&json!({"flow": SEQUENCE, "inputs": {"goal": "x"}})),
    );
    assert_eq!(again.status, 409, "{}", again.body);
    let missing = http("GET", &path(&unique("flow", "none"), ""), true, None, None);
    assert_eq!(missing.status, 404, "{}", missing.body);
}

const TIMEOUT: &str = r#"
flow: live-timeout
steps:
  - id: slow
    run: sleep forever
    timeout: 1s
    retries: 1
"#;

#[test]
fn a_step_that_times_out_is_retried_on_an_alarm_and_then_fails() {
    let _guard = serial();
    let run = unique("flow", "timeout");
    let first = start(&run, TIMEOUT, json!({}));
    assert_eq!(row(&first, "slow")["attempt"], 1);
    // The first attempt times out (1 s), waits 1 s, the second attempt times out too.
    let retried = wait_for(&run, "the second attempt", |s| {
        row(s, "slow")["attempt"] == 2
    });
    assert_eq!(
        row(&retried, "slow")["idempotency_key"],
        format!("{run}:slow:0:2")
    );
    let failed = wait_for(&run, "the run to fail", |s| s["status"] == "failed");
    assert_eq!(row(&failed, "slow")["status"], "failed");
    assert_eq!(row(&failed, "slow")["attempt"], 2);
}

const GATE: &str = r#"
flow: live-gate
inputs:
  repo: { type: string }
steps:
  - id: ship
    human: { prompt: 'Ship {{inputs.repo}}?', timeout: 2s, on_timeout: reject }
  - id: tell
    action: { name: notify, with: { text: 'ship {{inputs.repo}}: {{steps.ship.approved}} by {{steps.ship.by}}' } }
"#;

#[test]
fn a_human_gate_raises_an_interrupt_and_carries_on_when_answered_or_timed_out() {
    let _guard = serial();
    // Answered: the interrupt is open until the answer, then the notify action runs in the DO.
    let run = unique("flow", "gate");
    let first = start(&run, GATE, json!({"repo": "sm"}));
    let interrupt = &first["interrupts"][0];
    assert_eq!(interrupt["type"], "Interrupt", "{first}");
    assert_eq!(interrupt["kind"], "approval");
    assert_eq!(interrupt["title"], "Ship sm?");
    assert_eq!(interrupt["interrupt_id"], format!("{run}:ship:0:1"));
    assert!(
        interrupt["expires_at"]
            .as_str()
            .is_some_and(|t| t.ends_with('Z'))
    );
    let done = complete(
        &run,
        "ship",
        1,
        json!({"approved": true, "response": null, "by": "jacob"}),
    );
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["interrupts"], json!([]));
    assert_eq!(
        row(&done, "tell")["output"]["output"]["text"],
        "ship sm: true by jacob"
    );
    // Nobody answers: the alarm applies on_timeout (reject) and the flow goes on.
    let run = unique("flow", "gate-timeout");
    start(&run, GATE, json!({"repo": "sm"}));
    let timed_out = wait_for(&run, "the gate to time out", |s| s["status"] == "succeeded");
    assert_eq!(row(&timed_out, "ship")["output"]["by"], "timeout");
    assert_eq!(
        row(&timed_out, "tell")["output"]["output"]["text"],
        "ship sm: false by timeout"
    );
}

const TWO: &str = r#"
flow: live-two
steps:
  - id: first
    run: one
  - id: second
    run: two
"#;

#[test]
fn cancel_stops_the_run_and_its_running_step() {
    let _guard = serial();
    let run = unique("flow", "cancel");
    start(&run, TWO, json!({}));
    let reply = post(&run, "cancel", json!({}));
    assert_eq!(reply.status, 200, "{}", reply.body);
    let cancelled = reply.json();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(row(&cancelled, "first")["status"], "cancelled");
    assert!(!has_row(&cancelled, "second"));
    // A late result for the cancelled step changes nothing.
    let late = post(
        &run,
        "steps/first/complete",
        json!({"attempt": 1, "output": {}}),
    );
    assert!(matches!(late.status, 200 | 409), "{}", late.body);
    let still = state(&run);
    assert_eq!(still["status"], "cancelled");
    assert_eq!(row(&still, "first")["status"], "cancelled");
    assert!(!has_row(&still, "second"));
}

#[test]
fn pause_holds_the_next_step_until_resume() {
    let _guard = serial();
    let run = unique("flow", "pause");
    start(&run, TWO, json!({}));
    let paused = post(&run, "pause", json!({}));
    assert_eq!(paused.status, 200, "{}", paused.body);
    assert_eq!(paused.json()["status"], "paused");
    // The running step may still finish, but nothing new starts.
    let held = complete(&run, "first", 1, json!({"exit_code": 0}));
    assert_eq!(held["status"], "paused");
    assert!(!has_row(&held, "second"), "{held}");
    let resumed = post(&run, "resume", json!({}));
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let resumed = resumed.json();
    assert_eq!(resumed["status"], "running");
    assert_eq!(row(&resumed, "second")["status"], "running");
}

fn restart_wrangler() {
    let request = std::env::var("HUB_RESTART_REQUEST")
        .expect("HUB_RESTART_REQUEST: run this suite with scripts/hub-test.sh");
    let done = std::env::var("HUB_RESTART_DONE").expect("HUB_RESTART_DONE");
    let _ = std::fs::remove_file(&done);
    std::fs::write(&request, "restart").expect("write the restart request");
    let deadline = Instant::now() + Duration::from_secs(240);
    loop {
        if let Ok(text) = std::fs::read_to_string(&done) {
            assert_eq!(text.trim(), "ok", "wrangler did not come back");
            return;
        }
        assert!(Instant::now() < deadline, "wrangler restart timed out");
        std::thread::sleep(Duration::from_millis(300));
    }
}

const RESTART: &str = r#"
flow: live-restart
steps:
  - id: prep
    action: flow.noop
  - id: build
    run: make
  - id: after
    action: flow.noop
  - id: ship
    run: ship
"#;

#[test]
fn a_restart_mid_step_resumes_without_running_finished_steps_again() {
    let _guard = serial();
    let run = unique("flow", "restart");
    let before = start(&run, RESTART, json!({}));
    let prep = row(&before, "prep").clone();
    assert_eq!(prep["status"], "succeeded");
    assert_eq!(row(&before, "build")["status"], "running");

    restart_wrangler();

    // After the restart the run is where it was: `prep` is the same finished row and `build`
    // is the same attempt with the same key.
    let after = state(&run);
    assert_eq!(after["status"], "running");
    assert_eq!(row(&after, "prep"), &prep, "prep changed after the restart");
    assert_eq!(row(&after, "build")["attempt"], 1);
    assert_eq!(
        row(&after, "build")["idempotency_key"],
        format!("{run}:build:0:1")
    );

    let next = complete(&run, "build", 1, json!({"exit_code": 0}));
    assert_eq!(row(&next, "prep"), &prep);
    assert_eq!(row(&next, "after")["status"], "succeeded");
    assert_eq!(row(&next, "ship")["status"], "running");
}
