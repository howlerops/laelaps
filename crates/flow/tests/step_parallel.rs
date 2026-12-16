//! `parallel` and `map` steps (M5C-004): join all, any and quorum(n), the losers cancelled,
//! the concurrency limit, a map over an earlier step's list output, and a restart midway.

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

fn refs(effects: &Effects) -> Vec<(&str, u32)> {
    effects
        .cancel
        .iter()
        .map(|r| (r.step_id.as_str(), r.iteration))
        .collect()
}

fn at(effects: &Effects, id: &str, iteration: u32) -> StepRef {
    effects
        .start
        .iter()
        .find(|s| s.step_ref.step_id == id && s.step_ref.iteration == iteration)
        .unwrap_or_else(|| panic!("{id}#{iteration} not started: {:?}", started(effects)))
        .step_ref
        .clone()
}

fn at0(effects: &Effects, id: &str) -> StepRef {
    at(effects, id, 0)
}

fn ok(fields: Value) -> StepOutcome {
    StepOutcome::Succeeded(obj(fields))
}

fn fail(message: &str) -> StepOutcome {
    StepOutcome::Failed(StepFailure::new(message, false))
}

fn engine() -> Engine<MemoryFlowStore> {
    Engine::new(MemoryFlowStore::default())
}

fn row(e: &Engine<MemoryFlowStore>, id: &str, iteration: u32) -> (StepStatus, Value) {
    let row = &e.store().steps[&(id.to_owned(), iteration)];
    (row.status, row.output.clone().unwrap_or(Value::Null))
}

fn three_branches(join: &str, concurrency: &str) -> Flow {
    flow(&format!(
        r#"
flow: fan
steps:
  - id: fan
    parallel:
      join: {join}
      {concurrency}
      branches:
        - id: x
          steps:
            - id: x1
              agent: 'label:worker'
              prompt: 'x'
        - id: y
          steps:
            - id: y1
              agent: 'label:worker'
              prompt: 'y'
        - id: z
          steps:
            - id: z1
              agent: 'label:worker'
              prompt: 'z'
  - id: after
    agent: 'label:worker'
    prompt: 'fan {{{{steps.fan.status}}}}, z {{{{steps.fan.results.z.status}}}}'
"#
    ))
}

#[test]
fn join_all_runs_every_branch_in_its_order_and_the_next_step_reads_them() {
    let yaml = r#"
flow: all
steps:
  - id: fan
    parallel:
      branches:
        - id: a
          steps:
            - id: a1
              run: make a
            - id: a2
              agent: 'label:worker'
              prompt: 'after {{steps.a1.stdout}}'
        - id: b
          steps:
            - id: b1
              run: make b
  - id: after
    agent: 'label:worker'
    prompt: '{{steps.a2.output}} and {{steps.fan.results.b.steps.b1.stdout}}'
"#;
    let mut e = engine();
    let effects = e.start("r", flow(yaml), &Map::new(), T0).unwrap();
    assert_eq!(started(&effects), [("a1", 0), ("b1", 0)]);

    let b1 = at0(&effects, "b1");
    let a1 = at0(&effects, "a1");
    let effects = e
        .complete(
            &b1,
            ok(json!({"exit_code": 0, "stdout": "B", "stderr": ""})),
            T0 + 1,
        )
        .unwrap();
    assert!(effects.start.is_empty(), "a is still running");
    assert_eq!(row(&e, "b", 0).0, StepStatus::Succeeded);
    assert_eq!(row(&e, "fan", 0).0, StepStatus::Running);

    let effects = e
        .complete(
            &a1,
            ok(json!({"exit_code": 0, "stdout": "A", "stderr": ""})),
            T0 + 2,
        )
        .unwrap();
    assert_eq!(started(&effects), [("a2", 0)]);
    assert_eq!(effects.start[0].prompt.as_deref(), Some("after A"));

    let effects = e
        .complete(&at0(&effects, "a2"), ok(json!({"output": "done"})), T0 + 3)
        .unwrap();
    assert_eq!(started(&effects), [("after", 0)]);
    assert_eq!(effects.start[0].prompt.as_deref(), Some("done and B"));
    let (status, output) = row(&e, "fan", 0);
    assert_eq!(status, StepStatus::Succeeded);
    assert_eq!(output["results"]["a"]["status"], "succeeded");
    assert_eq!(output["results"]["a"]["steps"]["a2"]["output"], "done");

    let effects = e
        .complete(&at0(&effects, "after"), ok(json!({"output": ""})), T0 + 4)
        .unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
}

#[test]
fn join_any_succeeds_on_the_first_branch_and_cancels_the_losers() {
    let mut e = engine();
    let effects = e
        .start(
            "r",
            three_branches("any", "concurrency: 2"),
            &Map::new(),
            T0,
        )
        .unwrap();
    // The limit holds the third branch back.
    assert_eq!(started(&effects), [("x1", 0), ("y1", 0)]);
    let y1 = at0(&effects, "y1");

    let effects = e
        .complete(&at0(&effects, "x1"), ok(json!({"output": "first"})), T0 + 1)
        .unwrap();
    assert_eq!(
        refs(&effects),
        [("y1", 0)],
        "the running loser is cancelled"
    );
    assert_eq!(started(&effects), [("after", 0)]);
    assert_eq!(
        effects.start[0].prompt.as_deref(),
        Some("fan succeeded, z skipped")
    );
    assert_eq!(row(&e, "y1", 0).0, StepStatus::Cancelled);
    assert_eq!(row(&e, "y", 0).0, StepStatus::Cancelled);
    assert!(!e.store().steps.contains_key(&("z1".to_owned(), 0)));
    let output = row(&e, "fan", 0).1;
    assert_eq!(output["results"]["x"]["status"], "succeeded");
    assert_eq!(output["results"]["y"]["status"], "cancelled");
    assert_eq!(output["results"]["z"]["status"], "skipped");

    // The loser's late result changes nothing.
    let late = e
        .complete(&y1, ok(json!({"output": "late"})), T0 + 2)
        .unwrap();
    assert!(late.start.is_empty() && late.cancel.is_empty());
    assert_eq!(row(&e, "y1", 0).0, StepStatus::Cancelled);
}

#[test]
fn quorum_succeeds_once_enough_branches_have_even_after_a_failure() {
    let mut e = engine();
    let effects = e
        .start("r", three_branches("quorum(2)", ""), &Map::new(), T0)
        .unwrap();
    assert_eq!(started(&effects), [("x1", 0), ("y1", 0), ("z1", 0)]);
    let (y1, z1) = (at0(&effects, "y1"), at0(&effects, "z1"));

    let effects = e
        .complete(&at0(&effects, "x1"), fail("no"), T0 + 1)
        .unwrap();
    assert!(effects.start.is_empty() && effects.cancel.is_empty());
    assert_eq!(effects.status, RunStatus::Running);

    let effects = e.complete(&y1, ok(json!({"output": 1})), T0 + 2).unwrap();
    assert!(effects.start.is_empty());
    let effects = e.complete(&z1, ok(json!({"output": 2})), T0 + 3).unwrap();
    assert_eq!(started(&effects), [("after", 0)]);
    let output = row(&e, "fan", 0).1;
    assert_eq!(output["results"]["x"]["status"], "failed");
    assert_eq!(output["status"], "succeeded");
}

#[test]
fn quorum_fails_as_soon_as_it_cannot_be_met_and_cancels_the_rest() {
    let mut e = engine();
    let effects = e
        .start("r", three_branches("quorum(2)", ""), &Map::new(), T0)
        .unwrap();
    let (y1, z1) = (at0(&effects, "y1"), at0(&effects, "z1"));
    e.complete(&at0(&effects, "x1"), fail("no"), T0 + 1)
        .unwrap();
    let effects = e.complete(&y1, fail("nor this"), T0 + 2).unwrap();
    assert_eq!(effects.status, RunStatus::Failed);
    assert_eq!(refs(&effects), [("z1", 0)]);
    assert_eq!(row(&e, "z1", 0).0, StepStatus::Cancelled);
    let (status, output) = row(&e, "fan", 0);
    assert_eq!(status, StepStatus::Failed);
    assert_eq!(output["results"]["z"]["status"], "cancelled");
    let error = e.state().unwrap()["error"].as_str().unwrap().to_owned();
    assert!(error.contains("join quorum(2) cannot be met"), "{error}");
    let late = e.complete(&z1, ok(json!({"output": 3})), T0 + 3).unwrap();
    assert!(late.start.is_empty());
}

#[test]
fn join_all_fails_on_the_first_failed_branch() {
    let mut e = engine();
    let effects = e
        .start("r", three_branches("all", ""), &Map::new(), T0)
        .unwrap();
    let effects = e
        .complete(&at0(&effects, "y1"), fail("broke"), T0 + 1)
        .unwrap();
    assert_eq!(effects.status, RunStatus::Failed);
    let mut cancelled = refs(&effects);
    cancelled.sort();
    assert_eq!(cancelled, [("x1", 0), ("z1", 0)]);
}

const LENSES: &str = r#"
flow: lenses
steps:
  - id: plan
    agent: 'label:planner'
    prompt: 'List the lenses'
  - id: reviews
    map: { over: steps.plan.output, as: lens, concurrency: 2 }
    steps:
      - id: review
        agent: 'label:reviewer'
        prompt: 'Review for {{lens}} (item {{index}})'
      - id: check
        run: 'check {{lens}} after {{steps.review.output}}'
  - id: report
    agent: 'label:writer'
    prompt: '{{size(steps.reviews.results)}} reviews; last {{steps.reviews.results[2].steps.check.stdout}}'
"#;

fn run_ok(stdout: &str) -> StepOutcome {
    ok(json!({"exit_code": 0, "stdout": stdout, "stderr": ""}))
}

#[test]
fn a_map_runs_its_body_per_item_of_a_list_output_within_the_limit() {
    let mut e = engine();
    let effects = e.start("r", flow(LENSES), &Map::new(), T0).unwrap();
    let effects = e
        .complete(
            &at0(&effects, "plan"),
            ok(json!({"output": ["security", "speed", "style"]})),
            T0 + 1,
        )
        .unwrap();
    // Two items at a time, each item's steps as their own iteration.
    assert_eq!(started(&effects), [("review", 1), ("review", 2)]);
    let prompts: Vec<_> = effects
        .start
        .iter()
        .map(|s| s.prompt.clone().unwrap())
        .collect();
    assert_eq!(
        prompts,
        ["Review for security (item 0)", "Review for speed (item 1)"]
    );
    assert_eq!(effects.start[0].idempotency_key, "r:review:1:1");
    let speed = at(&effects, "review", 2);

    let effects = e
        .complete(
            &at(&effects, "review", 1),
            ok(json!({"output": "fine"})),
            T0 + 2,
        )
        .unwrap();
    assert_eq!(
        started(&effects),
        [("check", 1)],
        "item 0 goes on; the limit is still full"
    );
    let check0 = at(&effects, "check", 1);

    let effects = e.complete(&check0, run_ok("ok 0"), T0 + 3).unwrap();
    assert_eq!(
        started(&effects),
        [("review", 3)],
        "item 2 starts when item 0 is done"
    );
    let style = at(&effects, "review", 3);

    let effects = e
        .complete(&speed, ok(json!({"output": "slow"})), T0 + 4)
        .unwrap();
    let check1 = at(&effects, "check", 2);
    let effects = e
        .complete(&style, ok(json!({"output": "neat"})), T0 + 5)
        .unwrap();
    let check2 = at(&effects, "check", 3);
    e.complete(&check1, run_ok("ok 1"), T0 + 6).unwrap();
    let effects = e.complete(&check2, run_ok("ok 2"), T0 + 7).unwrap();
    assert_eq!(started(&effects), [("report", 0)]);
    assert_eq!(
        effects.start[0].prompt.as_deref(),
        Some("3 reviews; last ok 2")
    );

    let output = row(&e, "reviews", 0).1;
    assert_eq!(output["status"], "succeeded");
    assert_eq!(output["results"][1]["steps"]["review"]["output"], "slow");
    assert!(output.get("items").is_none());
    // Iteration 0 has no body rows: the body is only read through `results`.
    assert!(!e.store().steps.contains_key(&("review".to_owned(), 0)));
}

#[test]
fn a_map_body_sees_its_own_items_steps_not_another_items() {
    let yaml = r#"
flow: own
inputs:
  names: { type: list }
steps:
  - id: each
    map: { over: inputs.names, as: name }
    steps:
      - id: draft
        agent: 'label:writer'
        prompt: 'Draft {{name}}'
      - id: polish
        agent: 'label:writer'
        prompt: 'Polish {{name}} #{{index}}: {{steps.draft.output}}'
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &obj(json!({"names": ["a", "b"]})), T0)
        .unwrap();
    let b = at(&effects, "draft", 2);
    let effects = e
        .complete(
            &at(&effects, "draft", 1),
            ok(json!({"output": "A!"})),
            T0 + 1,
        )
        .unwrap();
    assert_eq!(effects.start[0].prompt.as_deref(), Some("Polish a #0: A!"));
    let effects = e.complete(&b, ok(json!({"output": "B!"})), T0 + 2).unwrap();
    assert_eq!(effects.start[0].prompt.as_deref(), Some("Polish b #1: B!"));
}

#[test]
fn a_map_with_join_any_cancels_the_other_items() {
    let yaml = r#"
flow: first
inputs:
  hosts: { type: list }
steps:
  - id: probe
    map: { over: inputs.hosts, as: host, join: any }
    steps:
      - id: ping
        run: 'ping {{host}}'
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &obj(json!({"hosts": ["a", "b", "c"]})), T0)
        .unwrap();
    assert_eq!(started(&effects), [("ping", 1), ("ping", 2), ("ping", 3)]);
    let effects = e
        .complete(&at(&effects, "ping", 2), run_ok("pong"), T0 + 1)
        .unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
    assert_eq!(refs(&effects), [("ping", 1), ("ping", 3)]);
    let output = row(&e, "probe", 0).1;
    let statuses: Vec<_> = output["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(statuses, ["cancelled", "succeeded", "cancelled"]);
}

#[test]
fn a_map_over_an_empty_list_succeeds_with_no_results() {
    let yaml = r#"
flow: empty
inputs:
  hosts: { type: list }
steps:
  - id: probe
    map: { over: inputs.hosts, as: host }
    steps:
      - id: ping
        run: 'ping {{host}}'
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &obj(json!({"hosts": []})), T0)
        .unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
    assert_eq!(row(&e, "probe", 0).1["results"], json!([]));
}

#[test]
fn a_restart_reissues_running_members_and_keeps_finished_ones() {
    let mut e = engine();
    let effects = e.start("r", flow(LENSES), &Map::new(), T0).unwrap();
    let effects = e
        .complete(
            &at0(&effects, "plan"),
            ok(json!({"output": ["a", "b", "c"]})),
            T0 + 1,
        )
        .unwrap();
    let keys: Vec<_> = effects
        .start
        .iter()
        .map(|s| s.idempotency_key.clone())
        .collect();
    let effects = e
        .complete(
            &at(&effects, "review", 1),
            ok(json!({"output": "A"})),
            T0 + 2,
        )
        .unwrap();
    let check0 = effects.start[0].idempotency_key.clone();

    // A new engine over the same rows, as after a Durable Object restart.
    let mut e = Engine::new(e.into_store());
    let effects = e.recover(T0 + 10).unwrap();
    let mut got: Vec<_> = effects
        .start
        .iter()
        .map(|s| s.idempotency_key.clone())
        .collect();
    got.sort();
    assert_eq!(got, [check0, keys[1].clone()]);
    let check = effects
        .start
        .iter()
        .find(|s| s.step_ref.step_id == "check")
        .unwrap();
    assert_eq!(check.step_ref.iteration, 1);
    assert_eq!(check.prompt, None);
}

#[test]
fn a_paused_run_lets_members_finish_but_starts_no_new_ones() {
    let mut e = engine();
    let effects = e
        .start(
            "r",
            three_branches("all", "concurrency: 1"),
            &Map::new(),
            T0,
        )
        .unwrap();
    assert_eq!(started(&effects), [("x1", 0)]);
    e.pause(T0 + 1).unwrap();
    let effects = e
        .complete(&at0(&effects, "x1"), ok(json!({"output": 1})), T0 + 2)
        .unwrap();
    assert!(effects.start.is_empty());
    assert_eq!(row(&e, "x", 0).0, StepStatus::Succeeded);
    let effects = e.resume(T0 + 3).unwrap();
    assert_eq!(started(&effects), [("y1", 0)]);
}

#[test]
fn a_cancelled_run_cancels_leaves_inside_parallel_branches_only() {
    let mut e = engine();
    let effects = e
        .start("r", three_branches("all", ""), &Map::new(), T0)
        .unwrap();
    assert_eq!(effects.start.len(), 3);
    let effects = e.cancel(T0 + 1).unwrap();
    let mut cancelled = refs(&effects);
    cancelled.sort();
    assert_eq!(cancelled, [("x1", 0), ("y1", 0), ("z1", 0)]);
    assert_eq!(row(&e, "fan", 0).0, StepStatus::Cancelled);
}

#[test]
fn a_retry_inside_a_map_item_starts_again_with_the_items_names() {
    let yaml = r#"
flow: retry
inputs:
  hosts: { type: list }
steps:
  - id: probe
    map: { over: inputs.hosts, as: host }
    steps:
      - id: ping
        agent: 'label:worker'
        prompt: 'ping {{host}}'
        retries: 1
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &obj(json!({"hosts": ["a", "b"]})), T0)
        .unwrap();
    let b = at(&effects, "ping", 2);
    let effects = e
        .complete(
            &b,
            StepOutcome::Failed(StepFailure::new("flaky", true)),
            T0 + 1,
        )
        .unwrap();
    let due = effects.alarm_at.expect("a retry is due");
    let effects = e.alarm(due).unwrap();
    assert_eq!(started(&effects), [("ping", 2)]);
    assert_eq!(effects.start[0].prompt.as_deref(), Some("ping b"));
    assert_eq!(effects.start[0].idempotency_key, "r:ping:2:2");
}

#[test]
fn a_map_inside_a_map_is_refused_at_start() {
    let yaml = r#"
flow: nested
inputs:
  rows: { type: list }
steps:
  - id: outer
    map: { over: inputs.rows, as: row }
    steps:
      - id: inner
        map: { over: row, as: cell }
        steps:
          - id: leaf
            run: 'echo {{cell}}'
"#;
    let refused = engine().start("r", flow(yaml), &obj(json!({"rows": []})), T0);
    match refused {
        Err(error) => assert!(
            error
                .to_string()
                .contains("inner (a map inside a map or loop)"),
            "{error}"
        ),
        Ok(_) => panic!("a map inside a map started"),
    }
}
