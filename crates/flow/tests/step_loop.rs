//! `loop` steps (M5C-005): `until` and `while`, the `max_iterations` ceiling, no-progress
//! detection, and each iteration's outputs as `steps.<id>[i]`.

use flow::Flow;
use flow::engine::{
    Effects, Engine, MemoryFlowStore, RunStatus, StepFailure, StepOutcome, StepRef, StepStatus,
};
use serde_json::{Map, Value, json};

const T0: u64 = 1_800_000_000_000;

fn flow(yaml: &str) -> Flow {
    Flow::from_yaml(yaml).unwrap_or_else(|e| panic!("flow: {:?}", e.problems()))
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn started(effects: &Effects) -> Vec<(&str, u32)> {
    effects
        .start
        .iter()
        .map(|s| (s.step_ref.step_id.as_str(), s.step_ref.iteration))
        .collect()
}

fn only(effects: &Effects, id: &str) -> StepRef {
    assert_eq!(effects.start.len(), 1, "{:?}", started(effects));
    assert_eq!(
        effects.start[0].step_ref.step_id,
        id,
        "{:?}",
        started(effects)
    );
    effects.start[0].step_ref.clone()
}

fn prompt(effects: &Effects) -> &str {
    effects.start[0].prompt.as_deref().unwrap_or("")
}

fn ok(fields: Value) -> StepOutcome {
    StepOutcome::Succeeded(obj(fields))
}

fn exit(code: i64) -> StepOutcome {
    ok(json!({"exit_code": code, "stdout": "", "stderr": ""}))
}

fn engine() -> Engine<MemoryFlowStore> {
    Engine::new(MemoryFlowStore::default())
}

fn loop_output(e: &Engine<MemoryFlowStore>, id: &str) -> (StepStatus, Value) {
    let row = &e.store().steps[&(id.to_owned(), 0)];
    (row.status, row.output.clone().unwrap_or(Value::Null))
}

const UNTIL: &str = r#"
flow: fix
steps:
  - id: again
    loop: { until: 'steps.check.exit_code == 0', max_iterations: 5 }
    steps:
      - id: fix
        agent: 'label:worker'
        prompt: 'Fix, try {{iteration}}'
      - id: check
        run: cargo test
  - id: report
    agent: 'label:writer'
    prompt: '{{steps.check.exit_code}}: {{steps.fix[0].output}}, {{steps.fix[1].output}} ({{steps.again.iterations}}, {{steps.again.stop_reason}})'
"#;

#[test]
fn until_stops_the_loop_and_each_iteration_is_readable_after_it() {
    let mut e = engine();
    let effects = e.start("r", flow(UNTIL), &Map::new(), T0).unwrap();
    let fix = only(&effects, "fix");
    assert_eq!((fix.iteration, prompt(&effects)), (1, "Fix, try 0"));
    assert_eq!(effects.start[0].idempotency_key, "r:fix:1:1");

    let effects = e
        .complete(&fix, ok(json!({"output": "first"})), T0 + 1)
        .unwrap();
    let check = only(&effects, "check");
    let effects = e.complete(&check, exit(1), T0 + 2).unwrap();
    let fix = only(&effects, "fix");
    assert_eq!((fix.iteration, prompt(&effects)), (2, "Fix, try 1"));
    assert_eq!(effects.start[0].idempotency_key, "r:fix:2:1");

    let effects = e
        .complete(&fix, ok(json!({"output": "second"})), T0 + 3)
        .unwrap();
    let check = only(&effects, "check");
    let effects = e.complete(&check, exit(0), T0 + 4).unwrap();
    only(&effects, "report");
    assert_eq!(prompt(&effects), "0: first, second (2, condition)");
    let (status, output) = loop_output(&e, "again");
    assert_eq!(status, StepStatus::Succeeded);
    assert_eq!(
        output,
        json!({"status": "succeeded", "iterations": 2, "stop_reason": "condition"})
    );
}

#[test]
fn max_iterations_ends_a_loop_whose_condition_never_holds() {
    let yaml = r#"
flow: ceiling
steps:
  - id: again
    loop: { until: 'steps.check.exit_code == 0', max_iterations: 3 }
    steps:
      - id: check
        run: cargo test
  - id: after
    run: 'echo {{steps.again.stop_reason}}'
"#;
    let mut e = engine();
    let mut effects = e.start("r", flow(yaml), &Map::new(), T0).unwrap();
    for i in 1..=3 {
        let check = only(&effects, "check");
        assert_eq!(check.iteration, i);
        effects = e.complete(&check, exit(1), T0 + u64::from(i)).unwrap();
    }
    only(&effects, "after");
    let output = loop_output(&e, "again").1;
    assert_eq!(output["iterations"], 3);
    assert_eq!(output["stop_reason"], "max_iterations");
    assert_eq!(output["status"], "succeeded");
}

#[test]
fn while_is_checked_before_each_iteration_including_the_first() {
    let yaml = r#"
flow: count
inputs:
  rounds: integer
steps:
  - id: again
    loop: { while: 'iteration < inputs.rounds', max_iterations: 10 }
    steps:
      - id: work
        agent: 'label:worker'
        prompt: 'round {{iteration}}'
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &obj(json!({"rounds": 2})), T0)
        .unwrap();
    assert_eq!(prompt(&effects), "round 0");
    let effects = e
        .complete(&only(&effects, "work"), ok(json!({"output": 1})), T0 + 1)
        .unwrap();
    assert_eq!(prompt(&effects), "round 1");
    let effects = e
        .complete(&only(&effects, "work"), ok(json!({"output": 2})), T0 + 2)
        .unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
    assert_eq!(loop_output(&e, "again").1["iterations"], 2);

    let mut none = engine();
    let effects = none
        .start("r", flow(yaml), &obj(json!({"rounds": 0})), T0)
        .unwrap();
    assert!(effects.start.is_empty());
    assert_eq!(effects.status, RunStatus::Succeeded);
    let output = loop_output(&none, "again").1;
    assert_eq!(output["iterations"], 0);
    assert_eq!(output["stop_reason"], "condition");
}

const NO_PROGRESS: &str = r#"
flow: stuck
steps:
  - id: again
    loop:
      until: 'steps.test.exit_code == 0'
      max_iterations: 10
      no_progress: { same_diff_twice: true, same_failing_tests: true }
    steps:
      - id: fix
        agent: 'label:worker'
        prompt: 'Fix it'
      - id: test
        run: cargo test
"#;

#[test]
fn the_same_diff_twice_ends_the_loop_as_no_progress() {
    let mut e = engine();
    let effects = e.start("r", flow(NO_PROGRESS), &Map::new(), T0).unwrap();
    let mut effects = effects;
    for (i, diff) in ["a", "b", "b"].iter().enumerate() {
        let fix = only(&effects, "fix");
        effects = e
            .complete(&fix, ok(json!({"output": "", "diff": diff})), T0 + 1)
            .unwrap();
        let test = only(&effects, "test");
        effects = e.complete(&test, exit(1), T0 + 2).unwrap();
        if i < 2 {
            assert_eq!(effects.status, RunStatus::Running, "iteration {i}");
        }
    }
    assert_eq!(effects.status, RunStatus::Succeeded);
    let output = loop_output(&e, "again").1;
    assert_eq!(output["stop_reason"], "no_progress");
    assert_eq!(output["iterations"], 3);
}

#[test]
fn the_same_failing_tests_end_the_loop_but_a_changed_set_goes_on() {
    let mut e = engine();
    let mut effects = e.start("r", flow(NO_PROGRESS), &Map::new(), T0).unwrap();
    let sets = [json!(["a", "b"]), json!(["c"]), json!(["c"])];
    for set in &sets {
        let fix = only(&effects, "fix");
        effects = e.complete(&fix, ok(json!({"output": ""})), T0 + 1).unwrap();
        let test = only(&effects, "test");
        effects = e
            .complete(
                &test,
                ok(json!({"exit_code": 1, "stdout": "", "stderr": "", "failing_tests": set})),
                T0 + 2,
            )
            .unwrap();
    }
    let output = loop_output(&e, "again").1;
    assert_eq!(output["stop_reason"], "no_progress");
    assert_eq!(output["iterations"], 3);

    // The same set in another order is the same set; an empty one never counts.
    let mut e = engine();
    let mut effects = e.start("r", flow(NO_PROGRESS), &Map::new(), T0).unwrap();
    for set in [json!([]), json!([]), json!(["y", "x"]), json!(["x", "y"])] {
        let fix = only(&effects, "fix");
        effects = e.complete(&fix, ok(json!({"output": ""})), T0 + 1).unwrap();
        let test = only(&effects, "test");
        effects = e
            .complete(
                &test,
                ok(json!({"exit_code": 1, "stdout": "", "stderr": "", "failing_tests": set})),
                T0 + 2,
            )
            .unwrap();
    }
    assert_eq!(loop_output(&e, "again").1["iterations"], 4);
    assert_eq!(effects.status, RunStatus::Succeeded);
}

#[test]
fn a_failed_iteration_fails_the_loop_and_the_run() {
    let mut e = engine();
    let effects = e.start("r", flow(UNTIL), &Map::new(), T0).unwrap();
    let effects = e
        .complete(
            &only(&effects, "fix"),
            StepOutcome::Failed(StepFailure::new("gave up", false)),
            T0 + 1,
        )
        .unwrap();
    assert_eq!(effects.status, RunStatus::Failed);
    let (status, output) = loop_output(&e, "again");
    assert_eq!(status, StepStatus::Failed);
    assert_eq!(output["stop_reason"], "failed");
    let error = e.state().unwrap()["error"].as_str().unwrap().to_owned();
    assert!(
        error.contains("again: iteration 0: step fix: gave up"),
        "{error}"
    );
}

#[test]
fn a_body_step_reads_its_own_earlier_iterations() {
    let yaml = r#"
flow: draft
steps:
  - id: again
    loop: { until: 'iteration == 2', max_iterations: 5 }
    steps:
      - id: write
        agent: 'label:writer'
        prompt: 'try {{iteration}} after {{iteration == 0 ? "nothing" : steps.write[iteration - 1].output}}'
"#;
    let mut e = engine();
    let effects = e.start("r", flow(yaml), &Map::new(), T0).unwrap();
    assert_eq!(prompt(&effects), "try 0 after nothing");
    let effects = e
        .complete(&only(&effects, "write"), ok(json!({"output": "A"})), T0 + 1)
        .unwrap();
    assert_eq!(prompt(&effects), "try 1 after A");
    let effects = e
        .complete(&only(&effects, "write"), ok(json!({"output": "B"})), T0 + 2)
        .unwrap();
    assert_eq!(prompt(&effects), "try 2 after B");
}

#[test]
fn a_restart_midway_reissues_the_current_iteration_only() {
    let mut e = engine();
    let effects = e.start("r", flow(UNTIL), &Map::new(), T0).unwrap();
    let effects = e
        .complete(
            &only(&effects, "fix"),
            ok(json!({"output": "first"})),
            T0 + 1,
        )
        .unwrap();
    let effects = e
        .complete(&only(&effects, "check"), exit(1), T0 + 2)
        .unwrap();
    let key = effects.start[0].idempotency_key.clone();
    assert_eq!(key, "r:fix:2:1");

    let mut e = Engine::new(e.into_store());
    let effects = e.recover(T0 + 10).unwrap();
    assert_eq!(started(&effects), [("fix", 2)]);
    assert_eq!(effects.start[0].idempotency_key, key);
    assert_eq!(prompt(&effects), "Fix, try 1");
}

#[test]
fn a_retry_inside_an_iteration_keeps_that_iteration() {
    let yaml = r#"
flow: flaky
steps:
  - id: again
    loop: { until: 'true', max_iterations: 2 }
    steps:
      - id: call
        agent: 'label:worker'
        prompt: 'call {{iteration}}'
        retries: 1
"#;
    let mut e = engine();
    let effects = e.start("r", flow(yaml), &Map::new(), T0).unwrap();
    let effects = e
        .complete(
            &only(&effects, "call"),
            StepOutcome::Failed(StepFailure::new("flaky", true)),
            T0 + 1,
        )
        .unwrap();
    let effects = e.alarm(effects.alarm_at.unwrap()).unwrap();
    assert_eq!(started(&effects), [("call", 1)]);
    assert_eq!(effects.start[0].idempotency_key, "r:call:1:2");
    assert_eq!(prompt(&effects), "call 0");
}

#[test]
fn cancelling_the_run_cancels_the_running_iteration() {
    let mut e = engine();
    let effects = e.start("r", flow(UNTIL), &Map::new(), T0).unwrap();
    let fix = only(&effects, "fix");
    let effects = e.cancel(T0 + 1).unwrap();
    assert_eq!(effects.cancel, [fix]);
    assert_eq!(loop_output(&e, "again").0, StepStatus::Cancelled);
}

#[test]
fn a_loop_inside_a_map_is_refused_and_a_parallel_inside_a_loop_runs() {
    let nested = flow(
        r#"
flow: nested
inputs:
  xs: { type: list }
steps:
  - id: each
    map: { over: inputs.xs, as: x }
    steps:
      - id: again
        loop: { until: 'true', max_iterations: 2 }
        steps:
          - id: work
            run: make
"#,
    );
    let refused = engine().start("r", nested, &obj(json!({"xs": []})), T0);
    assert!(refused.is_err_and(|e| {
        e.to_string()
            .contains("again (a loop inside a map or loop)")
    }));

    let fan = flow(
        r#"
flow: fan
steps:
  - id: again
    loop: { until: 'steps.both.status == "succeeded" && iteration == 1', max_iterations: 3 }
    steps:
      - id: both
        parallel:
          branches:
            - id: left
              steps:
                - id: l
                  run: make left
            - id: right
              steps:
                - id: r
                  run: make right
"#,
    );
    let mut e = engine();
    let mut effects = e.start("r", fan, &Map::new(), T0).unwrap();
    for i in 1..=2 {
        assert_eq!(started(&effects), [("l", i), ("r", i)]);
        let (l, r) = (
            effects.start[0].step_ref.clone(),
            effects.start[1].step_ref.clone(),
        );
        e.complete(&l, exit(0), T0 + 1).unwrap();
        effects = e.complete(&r, exit(0), T0 + 2).unwrap();
    }
    assert_eq!(effects.status, RunStatus::Succeeded);
    assert_eq!(loop_output(&e, "again").1["iterations"], 2);
}

#[test]
fn only_a_loop_body_step_can_be_read_by_iteration() {
    let yaml = r#"
flow: index
steps:
  - id: once
    run: make
  - id: after
    run: 'echo {{steps.once[0].exit_code}}'
"#;
    let typo = r#"
flow: typo
steps:
  - id: again
    loop: { until: 'true', max_iterations: 2 }
    steps:
      - id: work
        run: make
  - id: after
    run: 'echo {{steps.work[0].exit_cod}}'
"#;
    let problems = Flow::from_yaml(typo)
        .and_then(|f| f.validate().map(|()| f))
        .expect_err("an iteration has the step's fields");
    let text = format!("{:?}", problems.problems());
    assert!(text.contains("a run step has no `exit_cod`"), "{text}");
    let problems = Flow::from_yaml(yaml)
        .and_then(|f| f.validate().map(|()| f))
        .expect_err("indexing a step outside a loop is refused");
    let text = format!("{:?}", problems.problems());
    assert!(text.contains("steps.once is not inside a loop"), "{text}");
}
