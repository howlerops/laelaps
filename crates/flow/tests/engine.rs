//! The flow run state machine (M5C-002): sequence, `when`, branch, timeouts and retries on
//! alarms, restart without re-running finished steps, cancel, pause and resume.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use flow::Flow;
use flow::engine::drive::{Started, StepRunner, drive};
use flow::engine::{
    Effects, Engine, EngineError, MemoryFlowStore, RunStatus, StartStep, StepFailure, StepOutcome,
    StepRef, StepStatus,
};
use serde_json::{Map, Value, json};

const T0: u64 = 1_800_000_000_000;

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

fn flow(yaml: &str) -> Flow {
    Flow::from_yaml(yaml).unwrap_or_else(|e| panic!("flow: {:?}", e.problems()))
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn started(effects: &Effects) -> Vec<&str> {
    effects
        .start
        .iter()
        .map(|s| s.step_ref.step_id.as_str())
        .collect()
}

fn engine() -> Engine<MemoryFlowStore> {
    Engine::new(MemoryFlowStore::default())
}

fn ok(fields: Value) -> StepOutcome {
    StepOutcome::Succeeded(obj(fields))
}

fn step(effects: &Effects, id: &str) -> StepRef {
    effects
        .start
        .iter()
        .find(|s| s.step_ref.step_id == id)
        .unwrap_or_else(|| panic!("{id} not started: {:?}", started(effects)))
        .step_ref
        .clone()
}

fn row_status(engine: &Engine<MemoryFlowStore>, id: &str) -> StepStatus {
    engine.store().steps[&(id.to_owned(), 0)].status
}

const SEQUENCE: &str = r#"
flow: seq
inputs:
  goal: string
  tone: { type: string, default: plain }
steps:
  - id: plan
    agent: 'label:planner'
    prompt: 'Plan {{inputs.goal}} ({{inputs.tone}})'
  - id: verify
    run: cargo test
  - id: extra
    when: "steps.verify.exit_code != 0"
    run: cargo test -- --nocapture
  - id: ship
    agent: 'label:worker'
    prompt: 'Ship: {{steps.plan.output}} after {{steps.verify.stdout}}'
"#;

#[test]
fn steps_run_in_order_and_later_prompts_see_earlier_outputs() {
    let mut e = engine();
    let effects = e
        .start(
            "run_1",
            flow(SEQUENCE),
            &obj(json!({"goal": "the release"})),
            T0,
        )
        .unwrap();
    assert_eq!(started(&effects), ["plan"]);
    assert_eq!(
        effects.start[0].prompt.as_deref(),
        Some("Plan the release (plain)")
    );
    assert_eq!(effects.start[0].kind, "agent");
    assert_eq!(effects.start[0].idempotency_key, "run_1:plan:0:1");
    assert_eq!(effects.alarm_at, None);

    let effects = e
        .complete(
            &step(&effects, "plan"),
            ok(json!({"output": "three steps"})),
            T0 + 1,
        )
        .unwrap();
    assert_eq!(started(&effects), ["verify"]);
    let effects = e
        .complete(
            &step(&effects, "verify"),
            ok(json!({"exit_code": 0, "stdout": "42 passed", "stderr": ""})),
            T0 + 2,
        )
        .unwrap();
    // `extra` is skipped: its `when` is false.
    assert_eq!(started(&effects), ["ship"]);
    assert_eq!(row_status(&e, "extra"), StepStatus::Skipped);
    assert_eq!(
        effects.start[0].prompt.as_deref(),
        Some("Ship: three steps after 42 passed")
    );
    let effects = e
        .complete(&step(&effects, "ship"), ok(json!({"output": null})), T0 + 3)
        .unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
    assert!(effects.start.is_empty());
    let state = e.state().unwrap();
    assert_eq!(state["status"], "succeeded");
    assert_eq!(state["steps"].as_array().unwrap().len(), 4);
}

#[test]
fn a_result_for_an_attempt_that_is_not_running_changes_nothing() {
    let mut e = engine();
    let effects = e
        .start("run_1", flow(SEQUENCE), &obj(json!({"goal": "g"})), T0)
        .unwrap();
    let plan = step(&effects, "plan");
    let first = e.complete(&plan, ok(json!({"output": 1})), T0 + 1).unwrap();
    assert_eq!(started(&first), ["verify"]);
    let again = e.complete(&plan, ok(json!({"output": 2})), T0 + 2).unwrap();
    assert!(again.start.is_empty(), "the duplicate starts nothing");
    assert_eq!(
        e.store().steps[&("plan".to_owned(), 0)]
            .output
            .as_ref()
            .unwrap()["output"],
        1
    );
    let unknown = StepRef {
        step_id: "nope".into(),
        iteration: 0,
        attempt: 1,
    };
    assert!(matches!(
        e.complete(&unknown, ok(json!({})), T0),
        Err(EngineError::UnknownStep(_))
    ));
}

const BRANCHES: &str = r#"
flow: branches
inputs: { size: integer, lane: string }
steps:
  - id: decide
    branch:
      if: "inputs.size > 10"
      then:
        - id: big
          run: make big
      else:
        - id: small
          run: make small
  - id: route
    branch:
      switch: "inputs.lane"
      cases:
        rust:
          - id: cargo
            run: cargo build
        web:
          - id: npm
            run: npm run build
      default:
        - id: other
          run: make
  - id: done
    action: notify.done
"#;

#[test]
fn branches_take_one_arm_and_record_it() {
    let mut e = engine();
    let effects = e
        .start(
            "run_b",
            flow(BRANCHES),
            &obj(json!({"size": 3, "lane": "web"})),
            T0,
        )
        .unwrap();
    assert_eq!(started(&effects), ["small"]);
    let effects = e
        .complete(
            &step(&effects, "small"),
            ok(json!({"exit_code": 0})),
            T0 + 1,
        )
        .unwrap();
    assert_eq!(started(&effects), ["npm"]);
    let decide = &e.store().steps[&("decide".to_owned(), 0)];
    assert_eq!(decide.status, StepStatus::Succeeded);
    assert_eq!(decide.output.as_ref().unwrap()["taken"], "else");
    let effects = e
        .complete(&step(&effects, "npm"), ok(json!({"exit_code": 0})), T0 + 2)
        .unwrap();
    assert_eq!(started(&effects), ["done"]);
    assert_eq!(
        e.store().steps[&("route".to_owned(), 0)]
            .output
            .as_ref()
            .unwrap()["taken"],
        "case:web"
    );

    let mut other = engine();
    let effects = other
        .start(
            "run_c",
            flow(BRANCHES),
            &obj(json!({"size": 30, "lane": "go"})),
            T0,
        )
        .unwrap();
    assert_eq!(started(&effects), ["big"]);
    let effects = other
        .complete(&step(&effects, "big"), ok(json!({"exit_code": 0})), T0 + 1)
        .unwrap();
    assert_eq!(started(&effects), ["other"], "no case matches: default");
}

const RETRY: &str = r#"
flow: retry
steps:
  - id: flaky
    run: ./flaky.sh
    timeout: 30s
    retries: 2
  - id: after
    action: notify.done
"#;

#[test]
fn a_timed_out_attempt_is_retried_on_the_alarm_with_a_new_key() {
    let mut e = engine();
    let effects = e.start("run_r", flow(RETRY), &Map::new(), T0).unwrap();
    assert_eq!(
        effects.alarm_at,
        Some(T0 + 30_000),
        "the attempt's deadline"
    );

    // Too early: nothing happens.
    let early = e.alarm(T0 + 29_000).unwrap();
    assert!(early.start.is_empty() && early.cancel.is_empty());
    assert_eq!(early.alarm_at, Some(T0 + 30_000));

    let timed_out = e.alarm(T0 + 30_000).unwrap();
    assert_eq!(timed_out.cancel.len(), 1, "the late attempt is stopped");
    assert_eq!(timed_out.cancel[0].attempt, 1);
    assert_eq!(row_status(&e, "flaky"), StepStatus::Retrying);
    assert_eq!(timed_out.alarm_at, Some(T0 + 31_000), "1 s backoff");

    let retried = e.alarm(T0 + 31_000).unwrap();
    assert_eq!(started(&retried), ["flaky"]);
    assert_eq!(retried.start[0].step_ref.attempt, 2);
    assert_eq!(retried.start[0].idempotency_key, "run_r:flaky:0:2");
    assert_eq!(retried.alarm_at, Some(T0 + 61_000));

    // The first attempt answering late is ignored; the second one counts.
    let late = StepRef {
        step_id: "flaky".into(),
        iteration: 0,
        attempt: 1,
    };
    assert!(
        e.complete(&late, ok(json!({"exit_code": 0})), T0 + 32_000)
            .unwrap()
            .start
            .is_empty()
    );
    let done = e
        .complete(
            &step(&retried, "flaky"),
            ok(json!({"exit_code": 0})),
            T0 + 33_000,
        )
        .unwrap();
    assert_eq!(started(&done), ["after"]);
    assert_eq!(done.alarm_at, None);
}

#[test]
fn the_run_fails_when_retries_run_out_or_a_failure_is_final() {
    let mut e = engine();
    let mut effects = e.start("run_f", flow(RETRY), &Map::new(), T0).unwrap();
    let mut now = T0;
    for attempt in 1..=3 {
        assert_eq!(effects.start[0].step_ref.attempt, attempt);
        now += 10;
        effects = e
            .complete(
                &step(&effects, "flaky"),
                StepOutcome::Failed(StepFailure::new("exit 1", true)),
                now,
            )
            .unwrap();
        if attempt < 3 {
            assert!(effects.start.is_empty());
            now = effects.alarm_at.expect("retry alarm");
            effects = e.alarm(now).unwrap();
        }
    }
    assert_eq!(effects.status, RunStatus::Failed);
    let state = e.state().unwrap();
    assert_eq!(state["error"], "step flaky: exit 1");
    assert_eq!(effects.alarm_at, None);

    let mut once = engine();
    let effects = once.start("run_g", flow(RETRY), &Map::new(), T0).unwrap();
    let effects = once
        .complete(
            &step(&effects, "flaky"),
            StepOutcome::Failed(StepFailure::new("bad config", false)),
            T0 + 1,
        )
        .unwrap();
    assert_eq!(
        effects.status,
        RunStatus::Failed,
        "not retryable: no second attempt"
    );
}

#[test]
fn a_restarted_host_resumes_without_rerunning_finished_steps() {
    let mut e = engine();
    let effects = e
        .start("run_s", flow(SEQUENCE), &obj(json!({"goal": "g"})), T0)
        .unwrap();
    let effects = e
        .complete(&step(&effects, "plan"), ok(json!({"output": "p"})), T0 + 1)
        .unwrap();
    let verify_key = effects.start[0].idempotency_key.clone();

    // The host goes away mid-step; a new one has only the stored rows.
    let store = e.into_store();
    let mut back = Engine::new(store);
    let recovered = back.recover(T0 + 5).unwrap();
    assert_eq!(
        started(&recovered),
        ["verify"],
        "only the running step, plan is not rerun"
    );
    assert_eq!(recovered.start[0].idempotency_key, verify_key);
    let effects = back
        .complete(
            &step(&recovered, "verify"),
            ok(json!({"exit_code": 1, "stdout": "1 failed", "stderr": ""})),
            T0 + 6,
        )
        .unwrap();
    assert_eq!(started(&effects), ["extra"], "the when now holds");
}

#[test]
fn cancel_stops_running_and_retrying_steps() {
    let mut e = engine();
    let effects = e.start("run_x", flow(RETRY), &Map::new(), T0).unwrap();
    let flaky = step(&effects, "flaky");
    let cancelled = e.cancel(T0 + 5).unwrap();
    assert_eq!(cancelled.status, RunStatus::Cancelled);
    assert_eq!(cancelled.cancel, std::slice::from_ref(&flaky));
    assert_eq!(cancelled.alarm_at, None);
    assert_eq!(row_status(&e, "flaky"), StepStatus::Cancelled);
    assert!(
        e.complete(&flaky, ok(json!({})), T0 + 6)
            .unwrap()
            .start
            .is_empty()
    );
    assert!(matches!(
        e.cancel(T0 + 7),
        Err(EngineError::Finished("cancelled"))
    ));

    let mut r = engine();
    let effects = r.start("run_y", flow(RETRY), &Map::new(), T0).unwrap();
    r.complete(
        &step(&effects, "flaky"),
        StepOutcome::Failed(StepFailure::new("exit 1", true)),
        T0 + 1,
    )
    .unwrap();
    let cancelled = r.cancel(T0 + 2).unwrap();
    assert!(
        cancelled.cancel.is_empty(),
        "a waiting retry has nothing running"
    );
    assert_eq!(row_status(&r, "flaky"), StepStatus::Cancelled);
}

#[test]
fn pause_holds_new_steps_and_resume_starts_them() {
    let mut e = engine();
    let effects = e
        .start("run_p", flow(SEQUENCE), &obj(json!({"goal": "g"})), T0)
        .unwrap();
    let plan = step(&effects, "plan");
    assert_eq!(e.pause(T0 + 1).unwrap().status, RunStatus::Paused);
    let held = e
        .complete(&plan, ok(json!({"output": "p"})), T0 + 2)
        .unwrap();
    assert!(held.start.is_empty(), "paused: verify waits");
    assert_eq!(held.status, RunStatus::Paused);
    assert_eq!(
        row_status(&e, "plan"),
        StepStatus::Succeeded,
        "the running step's result is kept"
    );
    let resumed = e.resume(T0 + 3).unwrap();
    assert_eq!(started(&resumed), ["verify"]);
    assert_eq!(resumed.status, RunStatus::Running);
}

#[test]
fn start_refuses_bad_inputs_and_nested_iterations() {
    let missing = engine().start("r", flow(SEQUENCE), &Map::new(), T0);
    assert!(matches!(missing, Err(EngineError::Invalid(m)) if m.contains("goal is required")));
    let unknown = engine().start("r", flow(SEQUENCE), &obj(json!({"goal": "g", "x": 1})), T0);
    assert!(matches!(unknown, Err(EngineError::Invalid(m)) if m.contains("unknown input x")));
    let nested = flow(
        r#"
flow: l
steps:
  - id: again
    loop: { until: "true", max_iterations: 3 }
    steps:
      - id: inner
        loop: { until: "true", max_iterations: 3 }
        steps:
          - id: work
            run: make
"#,
    );
    let refused = engine().start("r", nested, &Map::new(), T0);
    assert!(
        matches!(&refused, Err(EngineError::Invalid(m)) if m.contains("inner (a loop inside a map or loop)")),
        "{refused:?}"
    );
    let mut twice = engine();
    twice.start("r", flow(RETRY), &Map::new(), T0).unwrap();
    assert!(matches!(
        twice.start("r", flow(RETRY), &Map::new(), T0),
        Err(EngineError::AlreadyStarted)
    ));
}

/// Finishes `action` steps at once and leaves the rest running.
#[derive(Default)]
struct Runner {
    started: Vec<String>,
    cancelled: Vec<String>,
}

impl StepRunner for Runner {
    async fn start(&mut self, step: &StartStep) -> Started {
        self.started.push(step.idempotency_key.clone());
        if step.kind == "action" {
            Started::Finished(StepOutcome::Succeeded(Map::new()))
        } else {
            Started::Pending
        }
    }

    async fn cancel(&mut self, _run_id: &str, step: &StepRef) {
        self.cancelled.push(step.step_id.clone());
    }
}

#[test]
fn drive_runs_steps_that_finish_at_once_through_to_the_end() {
    let mut e = engine();
    let mut runner = Runner::default();
    let effects = e
        .start(
            "run_d",
            flow(BRANCHES),
            &obj(json!({"size": 3, "lane": "rust"})),
            T0,
        )
        .unwrap();
    let effects = block_on(drive(&mut e, &mut runner, "run_d", effects, T0)).unwrap();
    assert_eq!(effects.status, RunStatus::Running);
    let effects = e
        .complete(
            &step(&effects, "small"),
            ok(json!({"exit_code": 0})),
            T0 + 1,
        )
        .unwrap();
    let effects = block_on(drive(&mut e, &mut runner, "run_d", effects, T0 + 1)).unwrap();
    let effects = e
        .complete(
            &step(&effects, "cargo"),
            ok(json!({"exit_code": 0})),
            T0 + 2,
        )
        .unwrap();
    // `done` is an action: it finishes inside drive and the run ends.
    let effects = block_on(drive(&mut e, &mut runner, "run_d", effects, T0 + 2)).unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
    assert_eq!(
        runner.started,
        ["run_d:small:0:1", "run_d:cargo:0:1", "run_d:done:0:1"]
    );

    let mut c = engine();
    let effects = c.start("run_e", flow(RETRY), &Map::new(), T0).unwrap();
    block_on(drive(&mut c, &mut runner, "run_e", effects, T0)).unwrap();
    let effects = c.cancel(T0 + 1).unwrap();
    block_on(drive(&mut c, &mut runner, "run_e", effects, T0 + 1)).unwrap();
    assert_eq!(runner.cancelled, ["flaky"]);
}
